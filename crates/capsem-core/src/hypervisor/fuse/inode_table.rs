//! Inode table: maps FUSE inode numbers to host filesystem paths.
//!
//! Handles reference counting (LOOKUP increments, FORGET decrements)
//! and path traversal security (all paths must resolve under root).
//!
//! Security model: path traversal protection uses `canonicalize()` to
//! defend against a malicious guest. TOCTOU analysis and threat model
//! details are documented at `web/docs/src/content/docs/security/virtualization.md`.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, ensure, Context, Result};

const MAX_CHECKPOINT_INODES: usize = 1_048_576;
const MAX_CHECKPOINT_PATH_BYTES: usize = 4096;
const HOST_FILE_TYPE_MASK: u32 = libc::S_IFMT as _;

/// Host memory one share's table may use, as charged by `entry_bytes`.
///
/// The guest kernel holds an inode and a dentry, about 1.1 KiB, for every
/// entry it keeps here, and drops them with FORGET under memory pressure. This
/// budget is about 7 million entries with 100-byte paths, which would take a
/// guest about 8 GiB of its own RAM, so a workspace with millions of files
/// fits. A guest that never forgets stops here instead of growing the host
/// process.
const MAX_TABLE_BYTES: usize = 2 * 1024 * 1024 * 1024;

/// Both map slots at their lowest load factor, plus the shared path's header.
const ENTRY_OVERHEAD_BYTES: usize = 192;

pub struct InodeEntry {
    pub host_path: Arc<Path>,
    pub refcount: u64,
}

pub struct InodeTable {
    entries: HashMap<u64, InodeEntry>,
    /// The inode at each path. LOOKUP runs for every name the guest touches,
    /// so it must not scan the table.
    by_path: HashMap<Arc<Path>, u64>,
    charged_bytes: usize,
    max_bytes: usize,
    next_ino: u64,
    root_canonical: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InodeSnapshot {
    pub(crate) ino: u64,
    pub(crate) relative_path: Vec<u8>,
    pub(crate) refcount: u64,
    pub(crate) device: u64,
    pub(crate) host_inode: u64,
    pub(crate) file_type: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InodeTableSnapshot {
    pub(crate) entries: Vec<InodeSnapshot>,
    pub(crate) next_ino: u64,
}

impl InodeTable {
    /// Create an empty sentinel table (placeholder after state transfer to worker).
    pub fn empty() -> Self {
        Self {
            entries: HashMap::new(),
            by_path: HashMap::new(),
            charged_bytes: 0,
            max_bytes: MAX_TABLE_BYTES,
            next_ino: 2,
            root_canonical: PathBuf::new(),
        }
    }

    pub fn new(root_path: &Path) -> Result<Self> {
        let root_canonical = root_path
            .canonicalize()
            .with_context(|| format!("canonicalize VirtioFS root: {}", root_path.display()))?;
        let mut table = Self {
            root_canonical: root_canonical.clone(),
            ..Self::empty()
        };
        table.insert(1, root_canonical.into(), u64::MAX / 2);
        Ok(table)
    }

    #[cfg(test)]
    pub(crate) fn set_max_bytes(&mut self, max_bytes: usize) {
        self.max_bytes = max_bytes;
    }

    #[cfg(test)]
    pub(crate) fn charged_bytes(&self) -> usize {
        self.charged_bytes
    }

    fn insert(&mut self, ino: u64, host_path: Arc<Path>, refcount: u64) {
        self.charged_bytes += entry_bytes(&host_path);
        self.by_path.insert(Arc::clone(&host_path), ino);
        self.entries.insert(ino, InodeEntry { host_path, refcount });
    }

    fn remove(&mut self, ino: u64) {
        if let Some(entry) = self.entries.remove(&ino) {
            self.charged_bytes -= entry_bytes(&entry.host_path);
            self.by_path.remove(&entry.host_path);
        }
    }

    /// Whether a new entry of any path length still fits. Operations that
    /// create a host file check this first, so a refused lookup cannot leave
    /// behind a file the guest was told does not exist.
    pub(crate) fn ensure_room(&self) -> Result<(), i32> {
        self.ensure_room_for(ENTRY_OVERHEAD_BYTES + MAX_CHECKPOINT_PATH_BYTES)
    }

    fn ensure_room_for(&self, bytes: usize) -> Result<(), i32> {
        if self.charged_bytes.saturating_add(bytes) > self.max_bytes {
            return Err(libc::ENOMEM);
        }
        Ok(())
    }

    pub fn get(&self, ino: u64) -> Option<&Arc<Path>> {
        self.entries.get(&ino).map(|e| &e.host_path)
    }

    pub(crate) fn reopen_path(&self, ino: u64) -> Result<PathBuf> {
        let path = self
            .get(ino)
            .with_context(|| format!("VirtioFS handle references missing inode {ino}"))?;
        let canonical = path
            .canonicalize()
            .with_context(|| format!("canonicalize reopened VirtioFS inode {ino}"))?;
        ensure!(
            canonical.starts_with(&self.root_canonical),
            "reopened inode {ino} is outside VirtioFS root: {}",
            canonical.display()
        );
        Ok(canonical)
    }

    /// Join `name` under `parent_ino`, only if the parent is a real in-share
    /// directory reached without any symlink (see `contained_dir`). Every
    /// namespace operation builds its host path here, so a symlink inode --
    /// or a directory the guest has since replaced with a link -- can never be
    /// the parent of a create, unlink, rename, mkdir, mknod, symlink or link.
    pub fn child_path(&self, parent_ino: u64, name: &[u8]) -> Option<PathBuf> {
        let name_str = valid_child_name(name)?;
        Some(self.contained_dir(parent_ino)?.join(name_str))
    }

    /// The inode's stored path, if it is a directory inside the share whose
    /// path contains no symlink component.
    ///
    /// The host must never follow a guest-controlled symlink. A symlink inode
    /// stores its own link path, and a guest can also remove a directory and
    /// put a link at its old name after the inode was looked up, so the stored
    /// path is re-verified at use: it must canonicalize to itself. The FUSE
    /// worker is single-threaded, so the guest cannot change the tree between
    /// this check and the operation that follows it.
    pub(crate) fn contained_dir(&self, ino: u64) -> Option<PathBuf> {
        let path = self.get(ino)?;
        if !self.is_contained_real_path(path) {
            return None;
        }
        std::fs::symlink_metadata(path)
            .ok()
            .filter(std::fs::Metadata::is_dir)
            .map(|_| path.to_path_buf())
    }

    /// `path` is inside the share and no component of it is a symlink.
    pub(crate) fn is_contained_real_path(&self, path: &Path) -> bool {
        path.starts_with(&self.root_canonical) && path.canonicalize().is_ok_and(|canonical| canonical == path)
    }

    /// `path` names an existing entry (regular file, directory, symlink, or
    /// special file) whose parent directory is contained and symlink-free, so
    /// a no-follow operation on the entry itself stays inside the share. The
    /// share root is checked directly because its parent is outside the share.
    pub(crate) fn is_contained_entry(&self, path: &Path) -> bool {
        let parent_contained = if path == self.root_canonical {
            self.is_contained_real_path(path)
        } else {
            path.parent().is_some_and(|parent| self.is_contained_real_path(parent))
        };
        parent_contained && std::fs::symlink_metadata(path).is_ok()
    }

    /// Canonicalize `path` and return it only if it resolves inside the share.
    ///
    /// A symlink inode stores its own in-root path (so readlink et al. operate
    /// on the link, not its target), so any operation that *follows* the link
    /// to a real file must first prove the target stays within the share. Guest
    /// symlinks can point anywhere; without this a `ln -s /etc/passwd escape`
    /// inside the workspace would be followed straight to the host file.
    pub(crate) fn contained_target(&self, path: &Path) -> Option<PathBuf> {
        let canonical = path.canonicalize().ok()?;
        canonical.starts_with(&self.root_canonical).then_some(canonical)
    }

    /// Resolve a child name under a parent inode. Returns the inode number, or
    /// the errno: `ENOENT` for a name that is missing or not allowed, `ENOMEM`
    /// when the table is full.
    /// Validates path traversal security: the resolved path must be under root.
    pub fn lookup(&mut self, parent_ino: u64, name: &[u8]) -> Result<u64, i32> {
        let entry_path = self.resolve_child(parent_ino, name).ok_or(libc::ENOENT)?;
        if let Some(&ino) = self.by_path.get(entry_path.as_path()) {
            if let Some(entry) = self.entries.get_mut(&ino) {
                entry.refcount = entry.refcount.saturating_add(1);
            }
            return Ok(ino);
        }
        self.ensure_room_for(entry_bytes(&entry_path))?;
        let ino = self.next_ino;
        self.next_ino += 1;
        self.insert(ino, entry_path.into(), 1);
        Ok(ino)
    }

    fn resolve_child(&self, parent_ino: u64, name: &[u8]) -> Option<PathBuf> {
        let child_path = self.child_path(parent_ino, name)?;
        let meta = std::fs::symlink_metadata(&child_path).ok()?;
        if meta.file_type().is_symlink() {
            return Some(child_path);
        }
        self.contained_target(&child_path)
    }

    pub fn forget(&mut self, ino: u64, nlookup: u64) {
        if ino <= 1 {
            return;
        }
        let remove = if let Some(entry) = self.entries.get_mut(&ino) {
            entry.refcount = entry.refcount.saturating_sub(nlookup);
            entry.refcount == 0
        } else {
            false
        };
        if remove {
            self.remove(ino);
        }
    }

    /// Drop a removed non-directory name, even if the guest has not sent
    /// FORGET. A later file at the same path must get a fresh FUSE nodeid.
    pub(crate) fn invalidate_file(&mut self, path: &Path) {
        if let Some(&ino) = self.by_path.get(path).filter(|&&ino| ino != 1) {
            self.remove(ino);
        }
    }

    /// `invalidate_file` for a directory: its descendants go too.
    pub(crate) fn invalidate_tree(&mut self, path: &Path) {
        for ino in self.tree_inodes(path) {
            self.remove(ino);
        }
    }

    /// Follow a completed host rename. Only a directory has descendants to
    /// move, so renaming a file never scans the table.
    /// Whether the longer paths `rename_path` would store still fit. Checked
    /// before the host rename, so a refusal leaves both sides unchanged.
    pub(crate) fn ensure_room_for_rename(&self, old_path: &Path, new_path: &Path) -> Result<(), i32> {
        let growth = new_path.as_os_str().len().saturating_sub(old_path.as_os_str().len());
        if growth == 0 {
            return Ok(());
        }
        let moved = if std::fs::symlink_metadata(old_path).is_ok_and(|meta| meta.is_dir()) {
            self.tree_inodes(old_path).len()
        } else {
            1
        };
        self.ensure_room_for(growth.saturating_mul(moved))
    }

    pub fn rename_path(&mut self, old_path: &Path, new_path: &Path) {
        if old_path == new_path {
            return;
        }
        let is_file = std::fs::symlink_metadata(new_path).is_ok_and(|meta| !meta.is_dir());
        let moved = if is_file {
            self.invalidate_file(new_path);
            self.by_path.get(old_path).copied().into_iter().collect()
        } else {
            let moved = self.tree_inodes(old_path);
            self.invalidate_tree(new_path);
            moved
        };
        for ino in moved {
            let Some(entry) = self.entries.get(&ino) else { continue };
            let Ok(suffix) = entry.host_path.strip_prefix(old_path) else {
                continue;
            };
            let host_path = if suffix.as_os_str().is_empty() {
                new_path.to_path_buf()
            } else {
                new_path.join(suffix)
            };
            let refcount = entry.refcount;
            self.remove(ino);
            self.insert(ino, host_path.into(), refcount);
        }
    }

    fn tree_inodes(&self, path: &Path) -> Vec<u64> {
        self.entries
            .iter()
            .filter_map(|(&ino, entry)| (ino != 1 && entry.host_path.starts_with(path)).then_some(ino))
            .collect()
    }

    pub(crate) fn checkpoint(&self, handle_inodes: &HashSet<u64>) -> Result<InodeTableSnapshot> {
        ensure!(
            self.entries.len() <= MAX_CHECKPOINT_INODES,
            "VirtioFS inode checkpoint count exceeds limit"
        );
        let mut entries = Vec::with_capacity(self.entries.len());
        for (&ino, entry) in &self.entries {
            let relative = entry.host_path.strip_prefix(&self.root_canonical).with_context(|| {
                format!(
                    "VirtioFS inode {ino} path is outside VirtioFS root: {}",
                    entry.host_path.display()
                )
            })?;
            let relative_path = relative.as_os_str().as_bytes().to_vec();
            ensure!(
                relative_path.len() <= MAX_CHECKPOINT_PATH_BYTES,
                "VirtioFS inode {ino} checkpoint path exceeds limit"
            );
            let metadata = match std::fs::symlink_metadata(&entry.host_path) {
                Ok(metadata) => metadata,
                Err(error) if is_gone(&error) && ino != 1 && !handle_inodes.contains(&ino) => {
                    tracing::debug!(
                        inode = ino,
                        path = %entry.host_path.display(),
                        "omitting unlinked cache-only VirtioFS inode from checkpoint"
                    );
                    continue;
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("VirtioFS inode {ino} is not reopenable: {}", entry.host_path.display())
                    });
                }
            };
            entries.push(InodeSnapshot {
                ino,
                relative_path,
                refcount: entry.refcount,
                device: metadata.dev(),
                host_inode: metadata.ino(),
                file_type: metadata.mode() & HOST_FILE_TYPE_MASK,
            });
        }
        entries.sort_by_key(|entry| entry.ino);
        Ok(InodeTableSnapshot {
            entries,
            next_ino: self.next_ino,
        })
    }

    /// Rebuild the table from `snapshot`. An inode in `handle_inodes` must still
    /// be the same host file. Any other inode names a path, as it did before the
    /// checkpoint, so a host edit that replaced the file is simply seen. One
    /// whose file is gone or changed type is forgotten, as `checkpoint` omits
    /// one unlinked earlier.
    pub(crate) fn restore(
        root_path: &Path,
        snapshot: &InodeTableSnapshot,
        handle_inodes: &HashSet<u64>,
    ) -> Result<Self> {
        Self::restore_with_budget(root_path, snapshot, handle_inodes, MAX_TABLE_BYTES)
    }

    #[cfg(test)]
    pub(crate) fn restore_with_max_bytes(
        root_path: &Path,
        snapshot: &InodeTableSnapshot,
        handle_inodes: &HashSet<u64>,
        max_bytes: usize,
    ) -> Result<Self> {
        Self::restore_with_budget(root_path, snapshot, handle_inodes, max_bytes)
    }

    fn restore_with_budget(
        root_path: &Path,
        snapshot: &InodeTableSnapshot,
        handle_inodes: &HashSet<u64>,
        max_bytes: usize,
    ) -> Result<Self> {
        ensure!(
            !snapshot.entries.is_empty() && snapshot.entries.len() <= MAX_CHECKPOINT_INODES,
            "invalid VirtioFS inode checkpoint count: {}",
            snapshot.entries.len()
        );
        let root_canonical = root_path
            .canonicalize()
            .with_context(|| format!("canonicalize VirtioFS root: {}", root_path.display()))?;
        let mut table = Self {
            root_canonical: root_canonical.clone(),
            max_bytes,
            ..Self::empty()
        };
        let mut max_ino = 0u64;
        for entry in &snapshot.entries {
            ensure!(entry.ino != 0, "VirtioFS inode checkpoint contains inode zero");
            ensure!(entry.refcount != 0, "VirtioFS inode {} has zero refcount", entry.ino);
            ensure!(
                entry.relative_path.len() <= MAX_CHECKPOINT_PATH_BYTES,
                "VirtioFS inode {} checkpoint path exceeds limit",
                entry.ino
            );
            let host_path = restore_path(&root_canonical, &entry.relative_path)
                .with_context(|| format!("restore VirtioFS inode {}", entry.ino))?;
            let required = entry.ino == 1 || handle_inodes.contains(&entry.ino);
            let metadata = match std::fs::symlink_metadata(&host_path) {
                Ok(metadata) => Some(metadata),
                Err(error) if is_gone(&error) && !required => None,
                Err(error) => {
                    return Err(error).with_context(|| format!("restored VirtioFS inode {} is missing", entry.ino));
                }
            };
            max_ino = max_ino.max(entry.ino);
            let same_type = |metadata: &std::fs::Metadata| (metadata.mode() & HOST_FILE_TYPE_MASK) == entry.file_type;
            let same_file =
                |metadata: &std::fs::Metadata| metadata.dev() == entry.device && metadata.ino() == entry.host_inode;
            if !metadata.is_some_and(|metadata| same_type(&metadata) && (!required || same_file(&metadata))) {
                ensure!(!required, "restored VirtioFS inode {} identity changed", entry.ino);
                tracing::debug!(inode = entry.ino, path = %host_path.display(), "forgetting removed VirtioFS inode");
                continue;
            }
            ensure!(
                !table.by_path.contains_key(host_path.as_path()),
                "VirtioFS inode checkpoint contains duplicate path: {}",
                host_path.display()
            );
            if table.entries.contains_key(&entry.ino) {
                bail!("VirtioFS inode checkpoint contains duplicate inode {}", entry.ino);
            }
            ensure!(
                table.ensure_room_for(entry_bytes(&host_path)).is_ok(),
                "VirtioFS inode checkpoint exceeds memory limit"
            );
            table.insert(entry.ino, host_path.into(), entry.refcount);
        }
        let root = table
            .entries
            .get(&1)
            .context("VirtioFS inode checkpoint is missing root inode")?;
        ensure!(
            *root.host_path == *root_canonical,
            "VirtioFS root inode path does not identify the share root"
        );
        ensure!(
            snapshot.next_ino > max_ino && snapshot.next_ino < u64::MAX,
            "invalid VirtioFS next inode id: {}",
            snapshot.next_ino
        );
        table.next_ino = snapshot.next_ino;
        Ok(table)
    }
}

/// The path names nothing: it was removed, or a directory on the way to it is
/// a file now.
fn is_gone(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

fn restore_path(root: &Path, relative_bytes: &[u8]) -> Result<PathBuf> {
    if relative_bytes.is_empty() {
        return Ok(root.to_path_buf());
    }
    let relative = PathBuf::from(OsString::from_vec(relative_bytes.to_vec()));
    ensure!(
        relative
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_))),
        "checkpoint path contains a non-child component"
    );

    let components: Vec<_> = relative.components().collect();
    let mut resolved = root.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        let std::path::Component::Normal(name) = component else {
            unreachable!("components validated above")
        };
        let candidate = resolved.join(name);
        match std::fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata.file_type().is_symlink() && index + 1 == components.len() => {
                resolved = candidate;
            }
            Ok(_) => {
                let canonical = candidate
                    .canonicalize()
                    .with_context(|| format!("canonicalize restored VirtioFS path: {}", candidate.display()))?;
                ensure!(
                    canonical.starts_with(root),
                    "restored path is outside VirtioFS root: {}",
                    canonical.display()
                );
                resolved = canonical;
            }
            Err(err) if is_gone(&err) => {
                resolved = candidate;
            }
            Err(err) => {
                return Err(err).with_context(|| format!("inspect restored VirtioFS path: {}", candidate.display()))
            }
        }
    }
    ensure!(
        resolved.starts_with(root),
        "restored path is outside VirtioFS root: {}",
        resolved.display()
    );
    Ok(resolved)
}

fn valid_child_name(name: &[u8]) -> Option<&str> {
    let name_str = std::str::from_utf8(name).ok()?;
    if name_str.is_empty() || name_str == "." || name_str == ".." || name_str.contains('/') || name_str.contains('\0') {
        return None;
    }
    Some(name_str)
}

fn entry_bytes(host_path: &Path) -> usize {
    ENTRY_OVERHEAD_BYTES + host_path.as_os_str().len()
}

#[cfg(test)]
mod tests;
