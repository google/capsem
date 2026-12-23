//! File I/O FUSE operations: OPEN, READ, WRITE, CREATE, RELEASE, FLUSH, FSYNC, LSEEK.

use capsem_foundation::unix::fd;
use std::io::{Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::fs::PermissionsExt;

use super::FuseProcessor;
use crate::hypervisor::fuse::{self, *};

/// Every host open on behalf of the guest: never follow a final symlink, never
/// block on a special file, never leak the fd across exec. Regular files ignore
/// `O_NONBLOCK`, so data I/O is unchanged.
pub(super) const NO_FOLLOW_FLAGS: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;

/// The errno for opening `path` as a file: it must exist and be regular.
pub(super) fn require_regular_file(path: &std::path::Path) -> Result<(), i32> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(libc::EACCES),
        Err(e) => Err(fuse::io_error_to_errno(&e)),
    }
}

impl FuseProcessor {
    pub(super) fn do_open(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let open_in: FuseOpenIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let path = match self.inodes.get(header.nodeid) {
            Some(p) => p.clone(),
            None => return fuse::error_response(header.unique, -libc::ENOENT),
        };
        // Containment: opening follows a final symlink, and a guest symlink can
        // point outside the share. Resolve to a canonical in-share path first
        // (intra-workspace symlinks still work); refuse anything that escapes.
        let path = match self.inodes.contained_target(&path) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EACCES),
        };
        // Only regular files are opened here (the guest kernel handles FIFOs
        // and devices itself); open(2) on a FIFO would park the single FUSE
        // worker until a peer appeared, taking the whole share with it.
        if let Err(errno) = require_regular_file(&path) {
            return fuse::error_response(header.unique, -errno);
        }

        let flags = open_in.flags as i32;
        let accmode = flags & libc::O_ACCMODE;
        if self.read_only && accmode != libc::O_RDONLY {
            return fuse::error_response(header.unique, -libc::EROFS);
        }

        let readable = accmode == libc::O_RDONLY || accmode == libc::O_RDWR;
        let writable = accmode == libc::O_WRONLY || accmode == libc::O_RDWR;
        let append = flags & libc::O_APPEND != 0;
        let file = match std::fs::OpenOptions::new()
            .read(readable)
            .write(writable)
            .append(append)
            .truncate(flags & libc::O_TRUNC != 0)
            .custom_flags(NO_FOLLOW_FLAGS)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };

        let fh = match self
            .file_handles
            .alloc_file(file, header.nodeid, readable, writable, append)
        {
            Some(fh) => fh,
            None => return fuse::error_response(header.unique, -libc::EMFILE),
        };
        let open_out = FuseOpenOut {
            fh,
            open_flags: 0,
            padding: 0,
        };
        fuse::success_response(header.unique, fuse::as_bytes(&open_out))
    }

    pub(super) fn do_release(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if let Some(r) = fuse::read_struct::<FuseReleaseIn>(body) {
            self.file_handles.remove(r.fh);
        }
        fuse::success_response(header.unique, &[])
    }

    pub(super) fn do_read_into(&mut self, header: &FuseInHeader, body: &[u8], response: &mut Vec<u8>) {
        let header_len = std::mem::size_of::<FuseOutHeader>();
        let result = (|| {
            let read_in: FuseReadIn = match fuse::read_struct(body) {
                Some(s) => s,
                None => return Err(-libc::EIO),
            };
            let file = match self.file_handles.get_file(read_in.fh) {
                Some(f) => f,
                None => return Err(-libc::EBADF),
            };

            let clamped = read_in.size.min(super::MAX_READ_SIZE);
            response.resize(header_len + clamped as usize, 0);
            fd::read_at(file.as_fd(), &mut response[header_len..], read_in.offset)
                .map_err(|e| -fuse::io_error_to_errno(&e))
        })();
        let error = match result {
            Ok(n) => {
                response.truncate(header_len + n);
                0
            }
            Err(error) => {
                response.truncate(header_len);
                response.resize(header_len, 0);
                error
            }
        };
        let out = FuseOutHeader {
            len: response.len() as u32,
            error,
            unique: header.unique,
        };
        response[..header_len].copy_from_slice(fuse::as_bytes(&out));
    }

    pub(super) fn do_write(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let write_in: FuseWriteIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let write_data = &body[std::mem::size_of::<FuseWriteIn>()..];
        let to_write = (write_in.size as usize).min(write_data.len());

        if let Err(errno) = self.admit_growth(to_write as u64) {
            return fuse::error_response(header.unique, -errno);
        }
        let file = match self.file_handles.get_file(write_in.fh) {
            Some(f) => f,
            None => return fuse::error_response(header.unique, -libc::EBADF),
        };
        let mut written = 0usize;
        while written < to_write {
            // Saturation cannot wrap a guest offset into a different file
            // region; the shared FD primitive rejects values above off_t::MAX.
            let offset = write_in.offset.saturating_add(written as u64);
            match fd::write_at(file.as_fd(), &write_data[written..to_write], offset) {
                Ok(0) => return fuse::error_response(header.unique, -libc::EIO),
                Ok(n) => written += n,
                Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
            }
        }

        let write_out = FuseWriteOut {
            size: to_write as u32,
            padding: 0,
        };
        fuse::success_response(header.unique, fuse::as_bytes(&write_out))
    }

    pub(super) fn do_create(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        if self.read_only {
            return fuse::error_response(header.unique, -libc::EROFS);
        }
        let create_in: FuseCreateIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let name_buf = &body[std::mem::size_of::<FuseCreateIn>()..];
        let name = match fuse::extract_name(name_buf) {
            Some(n) => n,
            None => return fuse::error_response(header.unique, -libc::EINVAL),
        };

        let ino = match self.inodes.lookup(header.nodeid, name) {
            Ok(i) => i,
            Err(errno) if errno != libc::ENOENT => return fuse::error_response(header.unique, -errno),
            Err(_) => {
                // File doesn't exist yet -- create it
                let child_path = match self.inodes.child_path(header.nodeid, name) {
                    Some(p) => p,
                    None => return fuse::error_response(header.unique, -libc::EINVAL),
                };

                if let Err(errno) = self.inodes.ensure_room().and_then(|()| self.admit_growth(0)) {
                    return fuse::error_response(header.unique, -errno);
                }

                let flags = create_in.flags as i32;
                let accmode = flags & libc::O_ACCMODE;
                let readable = accmode == libc::O_RDONLY || accmode == libc::O_RDWR;
                let mode = create_in.mode & !create_in.umask;
                let file = match std::fs::OpenOptions::new()
                    .read(readable)
                    .write(true)
                    .append(flags & libc::O_APPEND != 0)
                    .create_new(true)
                    .mode(mode)
                    .custom_flags(NO_FOLLOW_FLAGS)
                    .open(&child_path)
                {
                    Ok(f) => f,
                    Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
                };
                if let Err(error) = self.set_guest_mode(&child_path, mode) {
                    drop(file);
                    let _ = std::fs::remove_file(&child_path);
                    return fuse::error_response(header.unique, -fuse::io_error_to_errno(&error));
                }
                let ino = match self.inodes.lookup(header.nodeid, name) {
                    Ok(i) => i,
                    Err(errno) => return fuse::error_response(header.unique, -errno),
                };
                let fh = match self
                    .file_handles
                    .alloc_file(file, ino, readable, true, flags & libc::O_APPEND != 0)
                {
                    Some(fh) => fh,
                    None => return fuse::error_response(header.unique, -libc::EMFILE),
                };
                let meta = match std::fs::symlink_metadata(&child_path) {
                    Ok(m) => m,
                    Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
                };
                return self.entry_and_open_response(header, ino, &meta, fh);
            }
        };

        // File already exists -- open it, with the same containment as OPEN:
        // a guest symlink at this name must not be followed to its target.
        let stored = match self.inodes.get(ino) {
            Some(p) => p.clone(),
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let path = match self.inodes.contained_target(&stored) {
            Some(p) => p,
            None => return fuse::error_response(header.unique, -libc::EACCES),
        };
        if let Err(errno) = require_regular_file(&path) {
            return fuse::error_response(header.unique, -errno);
        }
        let flags = create_in.flags as i32;
        let accmode = flags & libc::O_ACCMODE;
        let readable = accmode == libc::O_RDONLY || accmode == libc::O_RDWR;
        let file = match std::fs::OpenOptions::new()
            .read(readable)
            .write(true)
            .append(flags & libc::O_APPEND != 0)
            .truncate(flags & libc::O_TRUNC != 0)
            .custom_flags(NO_FOLLOW_FLAGS)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };
        let fh = match self
            .file_handles
            .alloc_file(file, ino, readable, true, flags & libc::O_APPEND != 0)
        {
            Some(fh) => fh,
            None => return fuse::error_response(header.unique, -libc::EMFILE),
        };
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => return fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        };
        self.entry_and_open_response(header, ino, &meta, fh)
    }

    pub(super) fn entry_and_open_response(
        &self,
        header: &FuseInHeader,
        ino: u64,
        meta: &std::fs::Metadata,
        fh: u64,
    ) -> Vec<u8> {
        let entry = FuseEntryOut {
            nodeid: ino,
            generation: 0,
            entry_valid: 1,
            attr_valid: fuse::ATTR_CACHE_SECONDS,
            entry_valid_nsec: 0,
            attr_valid_nsec: 0,
            attr: fuse::metadata_to_fuse_attr(ino, meta, header),
        };
        let open_out = FuseOpenOut {
            fh,
            open_flags: 0,
            padding: 0,
        };
        let mut body = fuse::as_bytes(&entry).to_vec();
        body.extend_from_slice(fuse::as_bytes(&open_out));
        fuse::success_response(header.unique, &body)
    }

    pub(super) fn do_flush(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let f: FuseFlushIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let file = match self.file_handles.get_file(f.fh) {
            Some(f) => f,
            None => return fuse::error_response(header.unique, -libc::EBADF),
        };
        match file.flush() {
            Ok(()) => fuse::success_response(header.unique, &[]),
            Err(e) => fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        }
    }

    pub(super) fn do_fsync(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let f: FuseFsyncIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let file = match self.file_handles.get_file(f.fh) {
            Some(f) => f,
            None => return fuse::error_response(header.unique, -libc::EBADF),
        };
        let result = if f.fsync_flags & 1 != 0 {
            file.sync_data()
        } else {
            file.sync_all()
        };
        match result {
            Ok(()) => fuse::success_response(header.unique, &[]),
            Err(e) => fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        }
    }

    pub(super) fn do_fsyncdir(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        // Directory handles are in-memory listings, no fd to sync.
        // Validate the request body and handle for correctness, but sync is a no-op.
        let f: FuseFsyncIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        if self.file_handles.get_dir(f.fh).is_none() {
            return fuse::error_response(header.unique, -libc::EBADF);
        }
        fuse::success_response(header.unique, &[])
    }

    pub(super) fn do_lseek(&mut self, header: &FuseInHeader, body: &[u8]) -> Vec<u8> {
        let ls: FuseLseekIn = match fuse::read_struct(body) {
            Some(s) => s,
            None => return fuse::error_response(header.unique, -libc::EIO),
        };
        let file = match self.file_handles.get_file(ls.fh) {
            Some(f) => f,
            None => return fuse::error_response(header.unique, -libc::EBADF),
        };
        let whence = match ls.whence {
            0 => SeekFrom::Start(ls.offset),
            1 => SeekFrom::Current(ls.offset as i64),
            2 => SeekFrom::End(ls.offset as i64),
            _ => return fuse::error_response(header.unique, -libc::EINVAL),
        };
        match file.seek(whence) {
            Ok(offset) => fuse::success_response(header.unique, fuse::as_bytes(&FuseLseekOut { offset })),
            Err(e) => fuse::error_response(header.unique, -fuse::io_error_to_errno(&e)),
        }
    }
}
