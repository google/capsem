//! Refuses guest writes to the share once the host volume is nearly full.
//!
//! The service stops a VM that fills the disk, but only after it has seen it
//! grow. Until then this keeps the last of the volume out of a guest's reach.
//! Free space is read at most every `RECHECK_INTERVAL` or
//! `RECHECK_BYTES` written, so a write costs a clock read.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use capsem_foundation::unix::fs::{filesystem_space, FilesystemSpace};

use crate::host_disk::DiskReserve;

const RECHECK_INTERVAL: Duration = Duration::from_millis(250);
const RECHECK_BYTES: u64 = 64 * 1024 * 1024;

pub(super) struct SpaceGate {
    volume: PathBuf,
    reserve: Option<DiskReserve>,
    checked_at: Option<Instant>,
    written: u64,
    full: bool,
    #[cfg(test)]
    pub(super) measured: Option<FilesystemSpace>,
}

impl SpaceGate {
    /// Without a reserve every write is allowed.
    pub(super) fn new(volume: PathBuf, reserve: Option<DiskReserve>) -> Self {
        Self {
            volume,
            reserve,
            checked_at: None,
            written: 0,
            full: false,
            #[cfg(test)]
            measured: None,
        }
    }

    pub(super) fn reserve(&self) -> Option<DiskReserve> {
        self.reserve
    }

    /// Whether `bytes` more may be written.
    pub(super) fn has_room(&mut self, bytes: u64) -> bool {
        let Some(reserve) = self.reserve else { return true };
        self.written = self.written.saturating_add(bytes);
        let stale = self
            .checked_at
            .is_none_or(|checked| checked.elapsed() >= RECHECK_INTERVAL);
        if stale || self.written >= RECHECK_BYTES {
            self.checked_at = Some(Instant::now());
            self.written = bytes;
            // A volume that cannot be read reports its own write errors.
            self.full = self
                .space()
                .is_ok_and(|space| space.available_bytes < reserve.write_floor(space.total_bytes));
        }
        !self.full
    }

    /// Bytes this share never lets the guest use, for `statfs`.
    pub(super) fn withheld(&self, total_bytes: u64) -> u64 {
        self.reserve.map_or(0, |reserve| reserve.write_floor(total_bytes))
    }

    fn space(&self) -> std::io::Result<FilesystemSpace> {
        #[cfg(test)]
        if let Some(space) = self.measured {
            return Ok(space);
        }
        filesystem_space(&self.volume)
    }
}
