//! Metadata FUSE operations: INIT, LOOKUP, GETATTR, SETATTR, STATFS, FORGET.

use std::os::unix::fs::OpenOptionsExt;

use super::FuseProcessor;
use crate::hypervisor::fuse::{self, *};
use tracing::debug;

const MAX_FUSE_IO_SIZE: u32 = 1024 * 1024;
const MAX_FUSE_IO_PAGES: u16 = (MAX_FUSE_IO_SIZE / 4096) as u16;
const SUPPORTED_INIT_FLAGS: u32 = FUSE_ASYNC_READ | FUSE_BIG_WRITES | FUSE_MAX_PAGES;

/// Block and fragment size reported by virtualized `FUSE_STATFS` (4 KiB).
pub(super) const VIRTUAL_STATFS_BLOCK_SIZE: u32 = 4096;
/// Maximum filename length reported by virtualized `FUSE_STATFS` (POSIX `NAME_MAX`).
pub(super) const VIRTUAL_STATFS_NAME_MAX: u32 = 255;
/// Virtual block capacity per share (64 GiB in 4 KiB blocks).
pub(super) const VIRTUAL_STATFS_BLOCKS: u64 = (64 * 1024 * 1024 * 1024) / VIRTUAL_STATFS_BLOCK_SIZE as u64;
/// Virtual inode capacity per share (matches VirtioFS checkpoint limit).
pub(super) const VIRTUAL_STATFS_FILES: u64 = 1_048_576;

/// Build a bounded virtual `FUSE_STATFS` reply without querying host `statvfs`.
///
/// Reporting fixed per-share constants rather than host filesystem counters
/// prevents co-resident VMs from observing host free-block or free-inode
/// changes across shares.
fn virtual_kstatfs(read_only: bool) -> FuseKStatfs {
    let (bfree, bavail, ffree) = if read_only {
        (0, 0, 0)
    } else {
        (VIRTUAL_STATFS_BLOCKS, VIRTUAL_STATFS_BLOCKS, VIRTUAL_STATFS_FILES)
    };
    FuseKStatfs {
        blocks: VIRTUAL_STATFS_BLOCKS,
        bfree,
        bavail,
        files: VIRTUAL_STATFS_FILES,
        ffree,
        bsize: VIRTUAL_STATFS_BLOCK_SIZE,
        namelen: VIRTUAL_STATFS_NAME_MAX,
        frsize: VIRTUAL_STATFS_BLOCK_SIZE,
        padding: 0,
        spare: [0; 6],
    }
}

impl FuseProcessor {
    pub(super) fn do_init(&self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let Some(init_in) = fuse::read_struct::<FuseInitIn>(body) else {
            return fuse::error_response(header.unique, -libc::EIO);
        };
        let flags = init_in.flags & SUPPORTED_INIT_FLAGS;
        let max_readahead = init_in.max_readahead.min(MAX_FUSE_IO_SIZE);

        let init_out = FuseInitOut {
            major: FUSE_KERNEL_VERSION,
            minor: FUSE_KERNEL_MINOR_VERSION,
            max_readahead,
            flags,
            max_background: 16,
            congestion_threshold: 12,
            max_write: MAX_FUSE_IO_SIZE,
            time_gran: 1,
            max_pages: if flags & FUSE_MAX_PAGES != 0 {
                MAX_FUSE_IO_PAGES
            } else {
                0
            },
            map_alignment: 0,
            unused: [0; 8],
        };

        debug!(
            event_name = "virtio.fs.init",
            kernel_major = init_in.major,
            kernel_minor = init_in.minor,
            requested_flags = init_in.flags,
            negotiated_flags = init_out.flags,
            requested_max_readahead = init_in.max_readahead,
            negotiated_max_readahead = init_out.max_readahead,
            max_write = init_out.max_write,
            max_pages = init_out.max_pages,
            max_background = init_out.max_background,
            "virtio-fs FUSE init negotiated"
        );

        fuse::success_response(header.unique, fuse::as_bytes(&init_out))
    }

    pub(super) fn do_lookup(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let name = match fuse::extract_name(body) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::ENOENT),
        };
        let ino = match self.inodes.lookup(header.nodeid, name) {
            Some(i) => i,
            None => return fuse::error_response(header.unique, -libc::ENOENT),
        };
        let path = match self.inodes.get(ino) {
            Some(p) => p.clone(),
            None => return fuse::error_response(header.unique, -libc::ENOENT),
        };
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => return fuse::error_response(header.unique, -libc::ENOENT),
        };

        let entry = FuseEntryOut {
            nodeid: ino,
            generation: 0,
            entry_valid: 1,
            attr_valid: fuse::ATTR_CACHE_SECONDS,
            entry_valid_nsec: 0,
            attr_valid_nsec: 0,
            attr: fuse::metadata_to_fuse_attr(ino, &meta, header),
        };
        fuse::success_response(header.unique, fuse::as_bytes(&entry))
    }

    pub(super) fn do_getattr(&self, header: &FuseInHeader) -> Vec<u8> {
        let path = match self.inodes.get(header.nodeid) {
            Some(p) => p.clone(),
            None => return fuse::error_response(header.unique, -libc::ENOENT),
        };
        if !self.inodes.is_contained_entry(&path) {
            return fuse::error_response(header.unique, -libc::EACCES);
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };

        let attr_out = FuseAttrOut {
            attr_valid: fuse::ATTR_CACHE_SECONDS,
            attr_valid_nsec: 0,
            dummy: 0,
            attr: fuse::metadata_to_fuse_attr(header.nodeid, &meta, header),
        };
        fuse::success_response(header.unique, fuse::as_bytes(&attr_out))
    }

    pub(super) fn do_setattr(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let attr_in: FuseSetAttrIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let path = match self.inodes.get(header.nodeid) {
            Some(p) => p.clone(),
            None => return fuse::error_response(header.unique, -libc::ENOENT),
        };
        // Attributes are set on the inode itself, never on what a guest
        // symlink points at: the parent path must be contained and every
        // syscall below is the no-follow variant. chmod has none on Linux, so
        // a mode change on a symlink is refused rather than applied elsewhere.
        if !self.inodes.is_contained_entry(&path) {
            return fuse::error_response(header.unique, -libc::EACCES);
        }
        let is_symlink = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink());

        if attr_in.valid & FATTR_MODE != 0 {
            if is_symlink {
                return fuse::error_response(header.unique, -libc::EPERM);
            }
            if let Err(e) = self.set_guest_mode(&path, attr_in.mode) {
                return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e));
            }
        }
        if attr_in.valid & FATTR_SIZE != 0 {
            if let Err(errno) = super::ops_file::require_regular_file(&path) {
                return fuse::error_response(header.unique, -errno);
            }
            let file = match std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(super::ops_file::NO_FOLLOW_FLAGS)
                .open(&path)
            {
                Ok(f) => f,
                Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
            };
            if let Err(e) = file.set_len(attr_in.size) {
                return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e));
            }
        }
        // Ownership is not part of the share: every entry reads back as 0:0,
        // and the guest never changes host ownership. A chown is accepted
        // without effect, as tools running as guest root (cp -a, tar -x)
        // require; it used to reach an unprivileged host
        // lchown and fail with EPERM.
        if attr_in.valid & (FATTR_ATIME | FATTR_MTIME | FATTR_ATIME_NOW | FATTR_MTIME_NOW) != 0 {
            use capsem_proto::upstream_grant::GuestFileTime;
            let atime = if attr_in.valid & FATTR_ATIME_NOW != 0 {
                GuestFileTime::Now
            } else if attr_in.valid & FATTR_ATIME != 0 {
                GuestFileTime::Exact {
                    seconds: attr_in.atime as i64,
                    nanoseconds: attr_in.atimensec,
                }
            } else {
                GuestFileTime::Omit
            };
            let mtime = if attr_in.valid & FATTR_MTIME_NOW != 0 {
                GuestFileTime::Now
            } else if attr_in.valid & FATTR_MTIME != 0 {
                GuestFileTime::Exact {
                    seconds: attr_in.mtime as i64,
                    nanoseconds: attr_in.mtimensec,
                }
            } else {
                GuestFileTime::Omit
            };
            if let Err(error) = self.set_guest_times(&path, atime, mtime) {
                return fuse::error_response(header.unique, -fuse::io_error_to_errno(&error));
            }
        }

        self.do_getattr(header)
    }

    pub(super) fn do_statfs(&self, header: &FuseInHeader) -> Vec<u8> {
        let kstatfs = virtual_kstatfs(self.read_only);
        fuse::success_response(header.unique, fuse::as_bytes(&kstatfs))
    }

    pub(super) fn do_forget(&mut self, header: &FuseInHeader, body: &[u8]) {
        if let Some(f) = fuse::read_struct::<FuseForgetIn>(body) {
            self.inodes.forget(header.nodeid, f.nlookup);
        }
    }

    pub(super) fn do_batch_forget(&mut self, body: &[u8]) {
        let batch: FuseBatchForgetIn = match fuse::read_struct(body) {
            Some(b) => b,
            None => return,
        };
        let entries_buf = &body[std::mem::size_of::<FuseBatchForgetIn>()..];
        let esz = std::mem::size_of::<FuseForgetOne>();
        for i in 0..batch.count as usize {
            let off = i * esz;
            let e: FuseForgetOne = match fuse::read_struct(&entries_buf[off..]) {
                Some(e) => e,
                None => break,
            };
            self.inodes.forget(e.nodeid, e.nlookup);
        }
    }
}
