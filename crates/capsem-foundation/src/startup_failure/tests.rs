use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn a_recorded_failure_is_read_back_until_the_next_start_clears_it() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read(dir.path()), None);
    record(dir.path(), "file is not a database");
    assert_eq!(read(dir.path()).as_deref(), Some("file is not a database"));
    let mode = std::fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "an error can quote private paths");
    clear(dir.path());
    clear(dir.path());
    assert_eq!(read(dir.path()), None);
}

#[test]
fn a_reason_is_bounded_and_cannot_drive_the_terminal() {
    let dir = tempfile::tempdir().unwrap();
    record(dir.path(), &"\u{e9}".repeat(MAX_BYTES));
    assert_eq!(read(dir.path()).unwrap().len(), MAX_BYTES);
    record(dir.path(), "bad\u{1b}[2J name\nnext\r");
    assert_eq!(read(dir.path()).as_deref(), Some("bad[2J name\nnext"));
}
