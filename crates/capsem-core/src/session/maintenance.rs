use std::ffi::OsString;
use std::path::Path;

use capsem_foundation::unix::contained::{ContainedDir, EntryKind};

/// Directories deeper than this are not counted in a reported size. A guest
/// can nest its workspace without limit, and every level of the walk holds a
/// descriptor.
const MAX_DEPTH: usize = 64;
/// The host path limit stops a guest at about this depth in one step, but
/// moving one deep tree under another goes past it.
const MAX_WATCHED_DEPTH: usize = 2048;

/// Total bytes allocated on disk under a session directory.
///
/// The session directory holds the guest-writable workspace, so the walk goes
/// through descriptors, never paths: it used to stat an entry without following
/// it and then read it by path, and a guest that swapped a directory for a
/// symlink in between made the host walk the link's target on every `/info`.
/// `descend` refuses a symlink atomically, so a swapped entry is skipped. Sparse
/// files count their allocated blocks, not their logical size.
pub fn disk_usage_bytes(sessions_base: &Path) -> u64 {
    allocated_bytes(sessions_base, MAX_DEPTH).0
}

/// `disk_usage_bytes` for deciding which VM is filling the host disk. It
/// covers the workspace, the sparse system overlay and the session ledger.
/// `None` when directories go deeper than the walk: no ordinary workspace
/// does, and the files below could be of any size.
pub fn watched_disk_usage_bytes(session_dir: &Path) -> Option<u64> {
    let (bytes, complete) = allocated_bytes(session_dir, MAX_WATCHED_DEPTH);
    complete.then_some(bytes)
}

/// The bytes allocated down to `max_depth`, and whether that is everything.
fn allocated_bytes(base: &Path, max_depth: usize) -> (u64, bool) {
    let Ok(root) = ContainedDir::open_root(base) else {
        return (0, true);
    };
    let mut total = 0u64;
    let mut complete = true;
    // An explicit stack: the guest chooses the depth, and must not choose how
    // much of this thread's stack the walk uses.
    let children = count_files(&root, &mut total);
    let mut stack = vec![(root, children)];
    while let Some((dir, children)) = stack.last_mut() {
        let Some(name) = children.pop() else {
            stack.pop();
            continue;
        };
        let Ok(child) = dir.descend(&name) else { continue };
        if stack.len() <= max_depth {
            let children = count_files(&child, &mut total);
            stack.push((child, children));
        } else {
            complete = false;
        }
    }
    (total, complete)
}

/// Add the files in `dir` to `total` and return its subdirectories.
fn count_files(dir: &ContainedDir, total: &mut u64) -> Vec<OsString> {
    let mut children = Vec::new();
    // An unreadable directory counts what was read of it; usage is advisory.
    let _ = dir.visit_entries(|entry| {
        // What a session stores is its files; a directory's own blocks are
        // bookkeeping, and an empty session measures zero.
        if entry.kind == EntryKind::Directory {
            children.push(entry.name);
        } else {
            *total = total.saturating_add(entry.allocated);
        }
        Ok(true)
    });
    children
}

#[cfg(test)]
mod tests;
