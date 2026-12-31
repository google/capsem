//! Applying what the host sends for a boot: the time.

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

#[cfg(test)]
mod tests;
