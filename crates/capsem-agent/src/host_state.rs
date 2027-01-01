//! Applying what the host sends for a boot: the time and files.

use std::io;
use std::io::Write as _;
use std::path::Path;

use capsem_proto::HostToGuest;

/// How far ahead of the host's message the guest clock may be.
///
/// The host sends whole seconds, so a correct guest clock is up to a second
/// ahead of what it is told, plus the time the message took. Setting it anyway
/// moved guest time backwards on every heartbeat. A guest that is behind is
/// always corrected: that only moves its time forward.
const CLOCK_AHEAD_TOLERANCE_SECS: u64 = 2;

pub(crate) fn clock_needs_setting(guest: std::time::SystemTime, epoch_secs: u64) -> bool {
    guest.duration_since(std::time::UNIX_EPOCH).map_or(true, |now| {
        now.as_secs() < epoch_secs || now.as_secs() > epoch_secs + CLOCK_AHEAD_TOLERANCE_SECS
    })
}

/// Write a file the host sent for this boot. A symlink there is replaced: the
/// image's `/etc/localtime` points into the shared time zone files, and writing
/// through it would change what a zone's name means for the whole guest.
pub(crate) fn write_boot_file(path: &str, data: &[u8]) -> io::Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
        std::fs::remove_file(path)?;
    }
    std::fs::write(path, data)
}

/// Give the guest's own name an address. Programs look up their host's name to
/// find themselves, and no DNS server knows a sandbox's.
pub(crate) fn name_loopback(hosts: &Path, name: &str) -> io::Result<()> {
    if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c == '#') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a host name"));
    }
    let mut file = std::fs::OpenOptions::new().append(true).open(hosts)?;
    file.write_all(format!("127.0.0.1 {name}\n").as_bytes())
}

/// What a host message is, without what it carries: that may be a secret, and
/// the logs are kept outside the guest.
pub(crate) fn message_name(message: &HostToGuest) -> String {
    let mut name = format!("{message:?}");
    name.truncate(name.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(name.len()));
    name
}

#[cfg(test)]
mod tests;
