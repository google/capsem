//! Storage limits for guest-supplied process-audit text.
//!
//! The guest writes these strings, and `exe` is stored twice because it is
//! indexed. Rules are evaluated on the full record before it reaches the
//! ledger, so a limit here bounds what is kept, not what policy sees.

use std::borrow::Cow;

/// A path: `PATH_MAX`, so no real path is cut.
pub const AUDIT_PATH_BYTES: usize = 4 * 1024;
/// A command line. Compiler and linker invocations fit.
pub const AUDIT_ARGV_BYTES: usize = 16 * 1024;
/// `comm`, `tty` and the audit id, all short kernel-generated names.
pub const AUDIT_NAME_BYTES: usize = 256;

/// `value` within `max` bytes. A cut value ends with a marker naming its
/// original size, so a reader never takes a prefix for the whole.
#[must_use]
pub fn cap_audit_text(value: &str, max: usize) -> Cow<'_, str> {
    if value.len() <= max {
        return Cow::Borrowed(value);
    }
    let marker = format!(" [truncated from {} bytes]", value.len());
    let mut end = max.saturating_sub(marker.len());
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    Cow::Owned(format!("{}{marker}", &value[..end]))
}
