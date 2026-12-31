//! Directory and namespace FUSE operations: OPENDIR, READDIR, RELEASEDIR,
//! MKDIR, RMDIR, UNLINK, RENAME, MKNOD, SYMLINK, READLINK, LINK.

use capsem_foundation::unix::contained::ContainedDir;
use std::ffi::OsStr;
use std::os::unix::{
    ffi::OsStrExt,
    fs::{DirBuilderExt as _, DirEntryExt as _, MetadataExt},
};

use super::FuseProcessor;
use crate::hypervisor::fuse::{self, *};

impl FuseProcessor {
    pub(super) fn do_opendir(&mut self, header: &FuseInHeader) -> Vec<u8> {
        if self.inodes.get(header.nodeid).is_none() {
            return fuse::error_response(header.unique, -libc::ENOENT);
        }
        if self.file_handles.is_full() {
            return fuse::error_response(header.unique, -libc::EMFILE);
        }
        // A symlink inode (or a directory since replaced by a link) is never
        // listed through: that would enumerate whatever it points at.
        let path = match self.inodes.contained_dir(header.nodeid) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EACCES),
        };
        let read_dir = match std::fs::read_dir(&path) {
            Ok(rd) => rd,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };
        let dir_metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };

        // The whole listing stays in memory until RELEASEDIR, so it is charged
        // to the share's budget while it is read, not once it is complete.
        let budget = self.file_handles.dir_budget_remaining();
        let mut entries = DirListing::default();
        let listed = entries
            .push(b".", header.nodeid, DT_DIR, budget)
            .and_then(|()| entries.push(b"..", header.nodeid, DT_DIR, budget))
            .and_then(|()| {
                read_dir.flatten().try_for_each(|entry| {
                    let type_ = entry.file_type().map_or(DT_UNKNOWN, fuse::file_type_to_dtype);
                    entries.push(entry.file_name().as_bytes(), entry.ino(), type_, budget)
                })
            });
        if listed.is_err() {
            return fuse::error_response(header.unique, -libc::ENOMEM);
        }
        entries.shrink();

        let fh = match self
            .file_handles
            .alloc_dir(header.nodeid, dir_metadata.dev(), dir_metadata.ino(), entries)
        {
            Some(fh) => fh,
            None => return fuse::error_response(header.unique, -libc::EMFILE),
        };
        fuse::success_response(
            header.unique,
            fuse::as_bytes(&FuseOpenOut {
                fh,
                open_flags: 0,
                padding: 0,
            }),
        )
    }

    pub(super) fn do_readdir(&self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let read_in: FuseReadIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let entries = match self.file_handles.get_dir(read_in.fh) {
            Some(e) => e,
            None => return fuse::error_response(header.unique, -libc::EBADF),
        };

        let max_size = read_in.size.min(super::MAX_READ_SIZE) as usize;
        let start = usize::try_from(read_in.offset).unwrap_or(usize::MAX).min(entries.len());
        let dirent_hdr = std::mem::size_of::<FuseDirent>();
        let mut buf = Vec::new();

        for (i, entry) in (start..).zip(entries.iter_from(start)) {
            let entry_size = fuse::dirent_align(dirent_hdr + entry.name.len());
            if buf.len() + entry_size > max_size {
                break;
            }

            let dirent = FuseDirent {
                ino: entry.ino,
                off: (i + 1) as u64,
                namelen: entry.name.len() as u32,
                type_: entry.type_,
            };
            buf.extend_from_slice(fuse::as_bytes(&dirent));
            buf.extend_from_slice(entry.name);
            buf.extend(std::iter::repeat_n(0u8, entry_size - dirent_hdr - entry.name.len()));
        }

        fuse::success_response(header.unique, &buf)
    }

    pub(super) fn do_releasedir(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if let Some(r) = fuse::read_struct::<FuseReleaseIn>(body) {
            self.file_handles.remove(r.fh);
        }
        fuse::success_response(header.unique, &[])
    }

    pub(super) fn do_mkdir(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let mkdir_in: FuseMkdirIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let name = match fuse::extract_name(&body[std::mem::size_of::<FuseMkdirIn>()..]) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let child_path = match self.inodes.child_path(header.nodeid, name) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };

        if let Err(errno) = self.inodes.ensure_room().and_then(|()| self.admit_growth(0)) {
            return fuse::error_response(header.unique, -errno);
        }
        if let Err(e) = std::fs::DirBuilder::new()
            .mode(mkdir_in.mode & !mkdir_in.umask)
            .create(&child_path)
        {
            return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e));
        }
        if let Err(error) = std::fs::symlink_metadata(&child_path)
            .and_then(|created| self.settle_created_mode(&child_path, &created, mkdir_in.mode & !mkdir_in.umask))
        {
            let _ = std::fs::remove_dir(&child_path);
            return fuse::error_response(header.unique, -fuse::io_error_to_errno(&error));
        }

        let ino = match self.inodes.lookup(header.nodeid, name) {
            Ok(i) => i,
            Err(errno) => return fuse::error_response(header.unique, -errno),
        };
        let meta = match std::fs::symlink_metadata(&child_path) {
            Ok(m) => m,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };
        let entry = FuseEntryOut {
            nodeid: ino,
            generation: 0,
            entry_valid: 1,
            attr_valid: 0,
            entry_valid_nsec: 0,
            attr_valid_nsec: fuse::ATTR_CACHE_NANOS,
            attr: fuse::metadata_to_fuse_attr(ino, &meta, header),
        };
        fuse::success_response(header.unique, fuse::as_bytes(&entry))
    }

    pub(super) fn do_unlink(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let name = match fuse::extract_name(body) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let path = match self.inodes.child_path(header.nodeid, name) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        match std::fs::remove_file(&path) {
            Ok(()) => {
                self.inodes.invalidate_file(&path);
                fuse::success_response(header.unique, &[])
            }
            Err(e) => fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        }
    }

    pub(super) fn do_rmdir(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let name = match fuse::extract_name(body) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let path = match self.inodes.child_path(header.nodeid, name) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        match std::fs::remove_dir(&path) {
            Ok(()) => {
                self.inodes.invalidate_tree(&path);
                fuse::success_response(header.unique, &[])
            }
            Err(e) => fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        }
    }

    pub(super) fn do_rename(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let r: FuseRenameIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        self.rename_impl(header, r.newdir, &body[std::mem::size_of::<FuseRenameIn>()..], false)
    }

    pub(super) fn do_rename2(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let r: FuseRename2In = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        if !matches!(r.flags, 0 | libc::RENAME_NOREPLACE) {
            return fuse::error_response(header.unique, -libc::ENOSYS);
        }
        self.rename_impl(
            header,
            r.newdir,
            &body[std::mem::size_of::<FuseRename2In>()..],
            r.flags == libc::RENAME_NOREPLACE,
        )
    }

    fn rename_impl(&mut self, header: &FuseInHeader, newdir: u64, names_buf: &[u8], no_replace: bool) -> Vec<u8> {
        let (old_name, new_name) = match fuse::extract_two_names(names_buf) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let old_path = match self.inodes.child_path(header.nodeid, old_name) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let new_path = match self.inodes.child_path(newdir, new_name) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        if let Err(errno) = self.inodes.ensure_room_for_rename(&old_path, &new_path) {
            return fuse::error_response(header.unique, -errno);
        }
        let moved = if no_replace {
            let (Some(old_parent), Some(new_parent)) = (old_path.parent(), new_path.parent()) else {
                return fuse::error_response(header.unique, -libc::EINVAL);
            };
            (|| {
                // The worker can read the share directory. Walking from the
                // system root would require directory access outside the share.
                let root = ContainedDir::open_root(&self.root_path)?;
                let reopen = |parent: &std::path::Path| {
                    let relative = parent
                        .strip_prefix(root.path())
                        .map_err(|_| std::io::Error::from_raw_os_error(libc::EACCES))?;
                    root.walk(relative)
                };
                let source = reopen(old_parent)?;
                let destination = reopen(new_parent)?;
                source.rename_to_if_absent(OsStr::from_bytes(old_name), &destination, OsStr::from_bytes(new_name))
            })()
        } else {
            std::fs::rename(&old_path, &new_path)
        };
        match moved {
            Ok(()) => {
                self.inodes.rename_path(&old_path, &new_path);
                fuse::success_response(header.unique, &[])
            }
            Err(e) => fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        }
    }

    pub(super) fn do_mknod(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let mk: FuseMknodIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let name = match fuse::extract_name(&body[std::mem::size_of::<FuseMknodIn>()..]) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let child_path = match self.inodes.child_path(header.nodeid, name) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        if let Err(errno) = self.inodes.ensure_room().and_then(|()| self.admit_growth(0)) {
            return fuse::error_response(header.unique, -errno);
        }
        let c_path = match std::ffi::CString::new(child_path.as_os_str().as_encoded_bytes()) {
            Ok(c) => c,
            Err(_) => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        if unsafe { libc::mknod(c_path.as_ptr(), mk.mode & !mk.umask, libc::dev_t::from(mk.rdev)) } != 0 {
            return fuse::error_response(header.unique, -fuse::errno());
        }
        let ino = match self.inodes.lookup(header.nodeid, name) {
            Ok(i) => i,
            Err(errno) => return fuse::error_response(header.unique, -errno),
        };
        let meta = match std::fs::symlink_metadata(&child_path) {
            Ok(m) => m,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };
        let entry = FuseEntryOut {
            nodeid: ino,
            generation: 0,
            entry_valid: 1,
            attr_valid: 0,
            entry_valid_nsec: 0,
            attr_valid_nsec: fuse::ATTR_CACHE_NANOS,
            attr: fuse::metadata_to_fuse_attr(ino, &meta, header),
        };
        fuse::success_response(header.unique, fuse::as_bytes(&entry))
    }

    pub(super) fn do_symlink(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let (name, target) = match fuse::extract_two_names(body) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let target_str = match std::str::from_utf8(target) {
            Ok(s) => s,
            Err(_) => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let link_path = match self.inodes.child_path(header.nodeid, name) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        if let Err(errno) = self.inodes.ensure_room().and_then(|()| self.admit_growth(0)) {
            return fuse::error_response(header.unique, -errno);
        }
        if let Err(e) = std::os::unix::fs::symlink(target_str, &link_path) {
            return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e));
        }
        let ino = match self.inodes.lookup(header.nodeid, name) {
            Ok(i) => i,
            Err(errno) => {
                let _ = std::fs::remove_file(&link_path);
                return fuse::error_response(header.unique, -errno);
            }
        };
        let meta = match std::fs::symlink_metadata(&link_path) {
            Ok(m) => m,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };
        let entry = FuseEntryOut {
            nodeid: ino,
            generation: 0,
            entry_valid: 1,
            attr_valid: 0,
            entry_valid_nsec: 0,
            attr_valid_nsec: fuse::ATTR_CACHE_NANOS,
            attr: fuse::metadata_to_fuse_attr(ino, &meta, header),
        };
        fuse::success_response(header.unique, fuse::as_bytes(&entry))
    }

    pub(super) fn do_readlink(&self, header: &FuseInHeader) -> Vec<u8> {
        let path = match self.inodes.get(header.nodeid) {
            Some(p) => p.clone(),
            None => return fuse::error_response(header.unique, -libc::ENOENT),
        };
        if !self.inodes.is_contained_entry(&path) {
            return fuse::error_response(header.unique, -libc::EACCES);
        }
        match std::fs::read_link(&path) {
            Ok(t) => fuse::success_response(header.unique, t.as_os_str().as_encoded_bytes()),
            Err(e) => fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        }
    }

    pub(super) fn do_link(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let link_in: FuseLinkIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let name = match fuse::extract_name(&body[std::mem::size_of::<FuseLinkIn>()..]) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        let old_path = match self.inodes.get(link_in.oldnodeid) {
            Some(p) => p.clone(),
            None => return fuse::error_response(header.unique, -libc::ENOENT),
        };
        if !self.inodes.is_contained_entry(&old_path) {
            return fuse::error_response(header.unique, -libc::EACCES);
        }
        let new_path = match self.inodes.child_path(header.nodeid, name) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        if let Err(errno) = self.inodes.ensure_room().and_then(|()| self.admit_growth(0)) {
            return fuse::error_response(header.unique, -errno);
        }
        if let Err(e) = std::fs::hard_link(&old_path, &new_path) {
            return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e));
        }
        let ino = match self.inodes.lookup(header.nodeid, name) {
            Ok(i) => i,
            Err(errno) => return fuse::error_response(header.unique, -errno),
        };
        let meta = match std::fs::symlink_metadata(&new_path) {
            Ok(m) => m,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };
        let entry = FuseEntryOut {
            nodeid: ino,
            generation: 0,
            entry_valid: 1,
            attr_valid: 0,
            entry_valid_nsec: 0,
            attr_valid_nsec: fuse::ATTR_CACHE_NANOS,
            attr: fuse::metadata_to_fuse_attr(ino, &meta, header),
        };
        fuse::success_response(header.unique, fuse::as_bytes(&entry))
    }
}
