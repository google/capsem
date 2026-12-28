//! Host free-space policy: how much space Capsem leaves on the volume that
//! holds its sessions, and which VM to stop when a guest eats into it.
//!
//! Everything here is pure. The service supplies measurements and time, and
//! carries out the stop.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use capsem_config::VmSettings;
use capsem_foundation::unix::fs::FilesystemSpace;

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

/// Faster than a guest fills an NVMe disk through a VM. Checks are spaced so
/// that a guest writing at this rate cannot cross the reserve between two.
const MAX_FILL_BYTES_PER_SEC: u64 = 4 * GIB;
const MIN_CHECK_INTERVAL: Duration = Duration::from_millis(250);
/// Below the reserve, how long growth is observed before it is judged again.
const LOW_CHECK_INTERVAL: Duration = Duration::from_secs(1);
/// VMs are measured only once free space is within this many reserves.
const NEAR_RESERVES: u64 = 4;
/// Growth below this is ordinary bookkeeping, not a VM filling the disk.
const MIN_GROWTH_BYTES: u64 = 16 * MIB;
/// An older sample says nothing about who is growing now.
const SAMPLE_LIFETIME: Duration = Duration::from_secs(60);
/// Measuring walks workspaces; keep it to at most a fifth of the time.
const MEASURE_BACKOFF: u32 = 4;

/// The configured reserve, from `vm.resources.disk_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskReserve {
    max_bytes: u64,
    percent: u64,
    check_interval: Duration,
}

impl DiskReserve {
    pub fn from_settings(settings: &VmSettings) -> Self {
        let value = |value: Option<u32>, default: u32, max: u32| u64::from(value.unwrap_or(default).clamp(1, max));
        Self {
            max_bytes: value(settings.disk_reserve_gb, 5, 1000) * GIB,
            percent: value(settings.disk_reserve_percent, 5, 50),
            check_interval: Duration::from_secs(value(settings.disk_check_secs, 10, 300)),
        }
    }

    /// Free bytes to keep on a volume of `total_bytes`: the smaller of the
    /// configured size and share.
    pub fn bytes(&self, total_bytes: u64) -> u64 {
        self.max_bytes.min(total_bytes / 100 * self.percent)
    }

    /// Free bytes below which a VM's own workspace writes fail. Half the
    /// reserve, so the growing VM is stopped first and this is the backstop
    /// for a guest that writes faster than it can be stopped.
    pub fn write_floor(&self, total_bytes: u64) -> u64 {
        self.bytes(total_bytes) / 2
    }
}

/// One launch of one VM. A resumed VM is measured afresh.
pub type VmGeneration = (String, uuid::Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Check {
    /// Free space is under the reserve: a growing VM must be stopped.
    pub below_reserve: bool,
    /// Measure every VM now and pass the result to `judge`.
    pub measure: bool,
    pub next: Duration,
}

/// The VM to stop, with what was measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrowingVm {
    pub vm: VmGeneration,
    pub grown_bytes: u64,
    pub over: Duration,
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    bytes: u64,
    at: Instant,
}

#[derive(Debug, Default)]
pub struct HostDiskGuard {
    refusing: bool,
    samples: HashMap<VmGeneration, Sample>,
    /// When VMs were last judged, if free space has been below the reserve
    /// since.
    judged_low_at: Option<Instant>,
    /// Free space when the VMs were last measured.
    measured_at_free: Option<u64>,
}

impl HostDiskGuard {
    /// Take one free-space reading. Costs no measurement of any VM.
    pub fn observe(&mut self, reserve: &DiskReserve, space: FilesystemSpace) -> Check {
        let reserved = reserve.bytes(space.total_bytes);
        let free = space.available_bytes;
        self.refuses_launch(reserve, space);
        if free < reserved {
            return Check {
                below_reserve: true,
                measure: true,
                next: LOW_CHECK_INTERVAL,
            };
        }
        self.judged_low_at = None;
        let near = free < reserved.saturating_mul(NEAR_RESERVES);
        // A volume that is simply small stays near for good. Only falling
        // free space is worth a walk of the workspaces.
        let step = (reserved / 16).max(MIN_GROWTH_BYTES);
        let measure = near
            && self
                .measured_at_free
                .is_none_or(|measured| free.saturating_add(step) <= measured);
        if near {
            // Space freed since then moves the mark up, so the next fall is
            // seen from where it starts.
            self.measured_at_free = Some(if measure {
                free
            } else {
                self.measured_at_free.map_or(free, |measured| measured.max(free))
            });
        } else {
            self.measured_at_free = None;
            self.samples.clear();
        }
        let until_reserve = (free - reserved) as f64 / MAX_FILL_BYTES_PER_SEC as f64 / 2.0;
        Check {
            below_reserve: false,
            measure,
            next: Duration::from_secs_f64(until_reserve).clamp(MIN_CHECK_INTERVAL, reserve.check_interval),
        }
    }

    /// Whether a VM may start with this much space. Once refused, launches
    /// stay refused until a tenth more than the reserve is free, so a volume
    /// hovering at the line does not start VMs only to stop them.
    pub fn refuses_launch(&mut self, reserve: &DiskReserve, space: FilesystemSpace) -> bool {
        let reserved = reserve.bytes(space.total_bytes);
        let needed = if self.refusing {
            reserved + reserved / 10
        } else {
            reserved
        };
        self.refusing = space.available_bytes < needed;
        self.refusing
    }

    /// Record what each VM has allocated and, below the reserve, name the one
    /// that has grown most since its previous sample. A VM seen for the first
    /// time, or neither since `SAMPLE_LIFETIME` nor at the last check, is only
    /// sampled. Checks spread out when measuring is slow, and the guest decides
    /// how slow, so the last check always counts.
    pub fn judge(&mut self, below_reserve: bool, measured: &[(VmGeneration, u64)], now: Instant) -> Option<GrowingVm> {
        self.samples
            .retain(|vm, _| measured.iter().any(|(current, _)| current == vm));
        let growing = measured
            .iter()
            .filter(|_| below_reserve)
            .filter_map(|(vm, bytes)| {
                let sample = self.samples.get(vm)?;
                let over = now.saturating_duration_since(sample.at);
                let grown_bytes = bytes.saturating_sub(sample.bytes);
                ((over <= SAMPLE_LIFETIME || self.judged_low_at == Some(sample.at)) && grown_bytes >= MIN_GROWTH_BYTES)
                    .then(|| GrowingVm {
                        vm: vm.clone(),
                        grown_bytes,
                        over,
                    })
            })
            .max_by_key(|growing| growing.grown_bytes);
        for (vm, bytes) in measured {
            // Below the reserve a sample is kept while it is fresh, so slow
            // growth adds up instead of resetting on every check. After a
            // choice everyone starts again: the next VM must grow since.
            let keep = below_reserve
                && growing.is_none()
                && self
                    .samples
                    .get(vm)
                    .is_some_and(|sample| now.saturating_duration_since(sample.at) < SAMPLE_LIFETIME);
            if !keep {
                self.samples.insert(vm.clone(), Sample { bytes: *bytes, at: now });
            }
        }
        self.judged_low_at = below_reserve.then_some(now);
        growing
    }
}

/// How long to wait after a check whose measurement took `measuring`.
pub fn next_check(check: Check, measuring: Duration) -> Duration {
    check.next.max(measuring * MEASURE_BACKOFF)
}

/// `bytes` for a message a person reads.
pub fn display_bytes(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else {
        format!("{} MiB", bytes / MIB)
    }
}

#[cfg(test)]
mod tests;
