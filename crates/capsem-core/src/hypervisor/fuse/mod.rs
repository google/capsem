//! FUSE protocol types and portable filesystem helpers.
//!
//! Compiled on all Unix platforms (macOS + Linux) so tests run everywhere.
//! The KVM-specific VirtioFS device (`kvm/virtio_fs/`) imports from here.

pub mod dir_listing;
pub mod file_handles;
pub mod inode_table;
pub mod protocol;

#[allow(unused_imports)] // Used by KVM backend (not compiled on macOS)
pub use dir_listing::{DirBudgetExceeded, DirEntryRef, DirListing};
#[allow(unused_imports)] // Used by KVM backend (not compiled on macOS)
pub use file_handles::{FileHandleTable, OpenHandle};
#[allow(unused_imports)] // Used by KVM backend (not compiled on macOS)
pub use inode_table::{InodeEntry, InodeTable};
pub use protocol::*;

use std::os::unix::fs::{FileTypeExt, MetadataExt};

/// How long the guest may reuse a file's size, times and mode.
///
/// There is no channel to tell the guest about a host-side edit, so this is how
/// long one can stay unseen. The guest rounds it up to its clock tick, a few
/// milliseconds: enough for one `stat` or open-and-read to use the attributes
/// its own LOOKUP just returned, instead of asking for them again.
pub const ATTR_CACHE_NANOS: u32 = 1_000_000;

// ---------------------------------------------------------------------------
// Struct serialization helpers
// ---------------------------------------------------------------------------

/// Deserialize a `Copy` struct from the front of a byte buffer.
///
/// Returns `None` if `buf` is shorter than `size_of::<T>()`.
pub fn read_struct<T: Copy>(buf: &[u8]) -> Option<T> {
    if buf.len() < std::mem::size_of::<T>() {
        return None;
    }
    // Safety: bounds check above guarantees sufficient bytes.
    // read_unaligned handles any alignment.
    Some(unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const T) })
}

pub fn as_bytes<T: Sized>(val: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts(val as *const T as *const u8, std::mem::size_of::<T>()) }
}

// ---------------------------------------------------------------------------
// Response builders
// ---------------------------------------------------------------------------

pub fn error_response(unique: u64, errno: i32) -> Vec<u8> {
    let header = FuseOutHeader {
        len: std::mem::size_of::<FuseOutHeader>() as u32,
        error: errno,
        unique,
    };
    as_bytes(&header).to_vec()
}

pub fn success_response(unique: u64, body: &[u8]) -> Vec<u8> {
    let header = FuseOutHeader {
        len: (std::mem::size_of::<FuseOutHeader>() + body.len()) as u32,
        error: 0,
        unique,
    };
    let mut buf = as_bytes(&header).to_vec();
    buf.extend_from_slice(body);
    buf
}

// ---------------------------------------------------------------------------
// Utility functions
// ---------------------------------------------------------------------------

/// Stable VM-root ownership; the workload mount maps it to the image user.
pub fn metadata_to_fuse_attr(ino: u64, meta: &std::fs::Metadata, _caller: &FuseInHeader) -> FuseAttr {
    FuseAttr {
        ino,
        size: meta.size(),
        blocks: meta.blocks(),
        atime: meta.atime() as u64,
        mtime: meta.mtime() as u64,
        ctime: meta.ctime() as u64,
        atimensec: meta.atime_nsec() as u32,
        mtimensec: meta.mtime_nsec() as u32,
        ctimensec: meta.ctime_nsec() as u32,
        mode: meta.mode(),
        nlink: meta.nlink() as u32,
        // One inode cannot have a different owner for each caller: even a
        // zero attribute TTL leaves inode ownership shared by permission
        // checks. Namespace-specific ownership belongs in the mount's idmap.
        uid: 0,
        gid: 0,
        rdev: meta.rdev() as u32,
        blksize: meta.blksize() as u32,
        flags: 0,
    }
}

/// The type READDIR reports, from the directory entry itself: no `stat` per
/// entry unless the filesystem does not record types.
pub fn file_type_to_dtype(file_type: std::fs::FileType) -> u32 {
    if file_type.is_file() {
        DT_REG
    } else if file_type.is_dir() {
        DT_DIR
    } else if file_type.is_symlink() {
        DT_LNK
    } else if file_type.is_block_device() {
        DT_BLK
    } else if file_type.is_char_device() {
        DT_CHR
    } else {
        DT_UNKNOWN
    }
}

pub fn extract_name(body: &[u8]) -> Option<&[u8]> {
    let end = body.iter().position(|&b| b == 0).unwrap_or(body.len());
    if end == 0 {
        return None;
    }
    Some(&body[..end])
}

pub fn extract_two_names(body: &[u8]) -> Option<(&[u8], &[u8])> {
    let first_end = body.iter().position(|&b| b == 0)?;
    if first_end == 0 {
        return None;
    }
    let rest = &body[first_end + 1..];
    let second_end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    if second_end == 0 {
        return None;
    }
    Some((&body[..first_end], &rest[..second_end]))
}

pub fn dirent_align(size: usize) -> usize {
    (size + 7) & !7
}

pub fn io_error_to_errno(e: &std::io::Error) -> i32 {
    e.raw_os_error().unwrap_or(libc::EIO)
}

pub fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
