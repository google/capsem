//! Virtio block device (type 2) for disk I/O.
//!
//! File-backed block device with one requestq. Supports read, write,
//! get-ID, flush, and discard operations. Read-only mode enforced via feature
//! bit and write/discard rejection. Writes land in the host page cache, so a
//! writable disk is write-back and must offer flush: without it Linux assumes
//! write-through and a guest `fsync` succeeds before the data is durable.

use std::io::{Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::AtomicU32;
use std::sync::{mpsc, Arc, Once};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use capsem_telemetry::virtio_blk as metric;

use super::memory::GuestMemoryRef;
use super::virtio_mmio::{QueueConfig, VirtioDevice};
use super::virtio_queue::{VirtQueue, VIRTIO_RING_F_EVENT_IDX};

mod control;
mod discard;
mod fd_util;
mod lifecycle;
mod pool;

use fd_util::{dup_owned_fd, read_eventfd, signal_irq, write_eventfd};
use pool::{BlockPool, PoolRequest};

/// Virtio block device ID.
const VIRTIO_ID_BLOCK: u32 = 2;

/// Maximum queue size for the requestq.
const QUEUE_SIZE: u16 = 256;

/// Sector size in bytes.
const SECTOR_SIZE: u64 = 512;

/// Maximum device ID length (virtio spec).
const VIRTIO_BLK_ID_LEN: usize = 20;

const BLOCK_CHECKPOINT_MAGIC: &[u8; 8] = b"CPSBLK\0\0";
const BLOCK_CHECKPOINT_VERSION: u32 = 1;
const BLOCK_CHECKPOINT_STATE_LEN: usize = 8 + 4 + 8 + 8 + 8 + 8 + 1 + VIRTIO_BLK_ID_LEN;

/// Size of one virtio discard segment.
const DISCARD_SEGMENT_SIZE: usize = 16;
const MAX_DISCARD_SEGMENTS: u32 = 32;
const MAX_DISCARD_BYTES: usize = MAX_DISCARD_SEGMENTS as usize * DISCARD_SEGMENT_SIZE;

// Feature bits
const VIRTIO_BLK_F_RO: u64 = 1 << 5;
const VIRTIO_BLK_F_FLUSH: u64 = 1 << 9;
const VIRTIO_BLK_F_DISCARD: u64 = 1 << 13;
const VIRTIO_F_VERSION_1: u64 = 1 << 32;

// Request types
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;
const VIRTIO_BLK_T_GET_ID: u32 = 8;
const VIRTIO_BLK_T_DISCARD: u32 = 11;

// Status bytes
const VIRTIO_BLK_S_OK: u8 = 0;
const VIRTIO_BLK_S_IOERR: u8 = 1;
const VIRTIO_BLK_S_UNSUPP: u8 = 2;

// Request header size: type(u32) + reserved(u32) + sector(u64) = 16 bytes
const REQ_HEADER_SIZE: usize = 16;

static DESCRIBE_METRICS: Once = Once::new();

/// Virtio block device backed by a file.
pub(super) struct VirtioBlockDevice {
    file: std::fs::File,
    read_only: bool,
    backing_device: u64,
    backing_inode: u64,
    backing_len: u64,
    capacity_sectors: u64,
    device_id: [u8; VIRTIO_BLK_ID_LEN],
    restore_identity_validated: bool,
    queue: Option<VirtQueue>,
    mem: Option<GuestMemoryRef>,
    irq_fd: Option<RawFd>,
    interrupt_status: Option<Arc<AtomicU32>>,
    notify_fd: Option<OwnedFd>,
    control_tx: Option<mpsc::Sender<BlockWorkerCommand>>,
    worker_handle: Option<std::thread::JoinHandle<()>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BlockCheckpointState {
    backing_device: u64,
    backing_inode: u64,
    backing_len: u64,
    capacity_sectors: u64,
    read_only: bool,
    device_id: [u8; VIRTIO_BLK_ID_LEN],
}

impl BlockCheckpointState {
    fn encode(&self) -> Vec<u8> {
        let mut encoded = Vec::with_capacity(BLOCK_CHECKPOINT_STATE_LEN);
        encoded.extend_from_slice(BLOCK_CHECKPOINT_MAGIC);
        encoded.extend_from_slice(&BLOCK_CHECKPOINT_VERSION.to_le_bytes());
        encoded.extend_from_slice(&self.backing_device.to_le_bytes());
        encoded.extend_from_slice(&self.backing_inode.to_le_bytes());
        encoded.extend_from_slice(&self.backing_len.to_le_bytes());
        encoded.extend_from_slice(&self.capacity_sectors.to_le_bytes());
        encoded.push(u8::from(self.read_only));
        encoded.extend_from_slice(&self.device_id);
        debug_assert_eq!(encoded.len(), BLOCK_CHECKPOINT_STATE_LEN);
        encoded
    }

    fn decode(encoded: &[u8]) -> Result<Self> {
        ensure!(
            encoded.len() == BLOCK_CHECKPOINT_STATE_LEN,
            "invalid virtio-blk checkpoint length: {}",
            encoded.len()
        );
        ensure!(
            &encoded[..BLOCK_CHECKPOINT_MAGIC.len()] == BLOCK_CHECKPOINT_MAGIC,
            "bad virtio-blk checkpoint magic"
        );
        let version = read_checkpoint_u32(encoded, 8);
        ensure!(
            version == BLOCK_CHECKPOINT_VERSION,
            "unsupported virtio-blk checkpoint version: {version}"
        );
        let read_only = match encoded[44] {
            0 => false,
            1 => true,
            value => bail!("invalid virtio-blk checkpoint boolean: {value}"),
        };
        let mut device_id = [0u8; VIRTIO_BLK_ID_LEN];
        device_id.copy_from_slice(&encoded[45..]);
        Ok(Self {
            backing_device: read_checkpoint_u64(encoded, 12),
            backing_inode: read_checkpoint_u64(encoded, 20),
            backing_len: read_checkpoint_u64(encoded, 28),
            capacity_sectors: read_checkpoint_u64(encoded, 36),
            read_only,
            device_id,
        })
    }
}

fn read_checkpoint_u32(encoded: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(encoded[offset..offset + 4].try_into().unwrap())
}

fn read_checkpoint_u64(encoded: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(encoded[offset..offset + 8].try_into().unwrap())
}

enum BlockWorkerCommand {
    Drain(mpsc::Sender<()>),
    Stop,
}

impl VirtioBlockDevice {
    /// Create a new virtio block device backed by a file.
    ///
    /// If `read_only` is true, the file is opened read-only and
    /// VIRTIO_BLK_F_RO is advertised. Writes are rejected.
    pub fn new(path: &Path, read_only: bool) -> Result<Self> {
        describe_metrics_once();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(!read_only)
            .open(path)
            .with_context(|| format!("open block device: {}", path.display()))?;

        let metadata = file
            .metadata()
            .with_context(|| format!("stat block device: {}", path.display()))?;
        let file_size = metadata.len();
        let capacity_sectors = file_size / SECTOR_SIZE;

        let mut device_id = [0u8; VIRTIO_BLK_ID_LEN];
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            let bytes = name.as_bytes();
            let len = bytes.len().min(VIRTIO_BLK_ID_LEN);
            device_id[..len].copy_from_slice(&bytes[..len]);
        }

        Ok(Self {
            file,
            read_only,
            backing_device: metadata.dev(),
            backing_inode: metadata.ino(),
            backing_len: file_size,
            capacity_sectors,
            device_id,
            restore_identity_validated: false,
            queue: None,
            mem: None,
            irq_fd: None,
            interrupt_status: None,
            notify_fd: None,
            control_tx: None,
            worker_handle: None,
        })
    }

    fn validate_open_backing_file(&self) -> Result<()> {
        let metadata = self.file.metadata().context("stat opened virtio-blk backing file")?;
        ensure!(
            metadata.dev() == self.backing_device && metadata.ino() == self.backing_inode,
            "opened virtio-blk backing file identity changed"
        );
        ensure!(
            metadata.len() == self.backing_len,
            "opened virtio-blk backing file length changed: expected={}, actual={}",
            self.backing_len,
            metadata.len()
        );
        ensure!(
            self.capacity_sectors == self.backing_len / SECTOR_SIZE,
            "virtio-blk backing capacity is inconsistent with its exact length"
        );
        let flags = unsafe { libc::fcntl(self.file.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(std::io::Error::last_os_error()).context("read opened virtio-blk backing file access mode");
        }
        let access_mode = flags & libc::O_ACCMODE;
        let expected_mode = if self.read_only { libc::O_RDONLY } else { libc::O_RDWR };
        ensure!(
            access_mode == expected_mode,
            "opened virtio-blk backing file access mode drifted"
        );
        Ok(())
    }

    fn activate_inner(&mut self, mem: GuestMemoryRef, queues: &[QueueConfig], fail_closed: bool) -> Result<()> {
        if self.worker_handle.is_some() || self.queue.is_some() {
            // A second activation without a reset would spawn a second worker
            // on the same eventfd and leak the first with its ring addresses.
            if fail_closed {
                bail!("virtio-blk is already active; reset before activating again");
            }
            tracing::warn!(
                event_name = "virtio.blk.activate_ignored",
                "virtio-blk activation ignored: device is already active"
            );
            return Ok(());
        }
        let Some(q) = queues.first().filter(|q| q.size > 0) else {
            if fail_closed {
                bail!("restored virtio-blk request queue is unavailable");
            }
            self.mem = Some(mem);
            return Ok(());
        };
        let queue = if q.warm_restore {
            VirtQueue::new_restored_with_event_idx(
                mem.clone(),
                q.desc_addr,
                q.driver_addr,
                q.device_addr,
                q.size,
                q.event_idx,
            )
        } else {
            VirtQueue::new_with_event_idx(
                mem.clone(),
                q.desc_addr,
                q.driver_addr,
                q.device_addr,
                q.size,
                q.event_idx,
            )
        };

        if let (Some(irq_fd), Some(interrupt_status), Some(notify_fd)) = (
            self.irq_fd,
            self.interrupt_status.as_ref().cloned(),
            self.notify_fd.as_ref(),
        ) {
            match (self.file.try_clone(), dup_owned_fd(notify_fd.as_raw_fd())) {
                (Ok(file), Ok(worker_notify_fd)) => {
                    let (tx, rx) = mpsc::channel();
                    let read_only = self.read_only;
                    let capacity_sectors = self.capacity_sectors;
                    let device_id = self.device_id;
                    let worker_mem = mem.clone();
                    let spawn_result =
                        std::thread::Builder::new()
                            .name("virtio-blk-ioeventfd".into())
                            .spawn(move || {
                                block_worker_loop(BlockWorker {
                                    file,
                                    read_only,
                                    capacity_sectors,
                                    device_id,
                                    mem: worker_mem,
                                    queue,
                                    notify_fd: worker_notify_fd,
                                    rx,
                                    irq_fd,
                                    interrupt_status,
                                })
                            });
                    let handle = if fail_closed {
                        spawn_result.context("spawn restored virtio-blk ioeventfd worker")?
                    } else {
                        spawn_result.expect("failed to spawn virtio-blk ioeventfd worker")
                    };
                    self.control_tx = Some(tx);
                    self.worker_handle = Some(handle);
                    self.queue = None;
                }
                (file_result, notify_result) => {
                    let file_error = file_result.err();
                    let notify_error = notify_result.err();
                    if fail_closed {
                        bail!(
                            "restore virtio-blk ioeventfd worker resources: file={file_error:?}, notify={notify_error:?}"
                        );
                    }
                    tracing::warn!(
                        event_name = "virtio.blk.worker_disabled",
                        ?file_error,
                        ?notify_error,
                        "virtio-blk ioeventfd worker disabled"
                    );
                    self.queue = Some(queue);
                }
            }
        } else {
            self.queue = Some(queue);
        }
        self.mem = Some(mem);
        Ok(())
    }

    /// Process a read request: file -> guest memory.
    fn process_read(
        file: &std::fs::File,
        mem: &GuestMemoryRef,
        capacity_sectors: u64,
        sector: u64,
        data_descs: &[(u64, u32)],
    ) -> u8 {
        let (offset, total_len, iovecs) = match Self::prepare_rw("read", mem, capacity_sectors, sector, data_descs) {
            Ok(prepared) => prepared,
            Err(status) => return status,
        };
        match Self::preadv_all(file.as_raw_fd(), &iovecs, offset, total_len) {
            Ok(()) => VIRTIO_BLK_S_OK,
            Err(error) => {
                log_block_ioerr("read", sector, total_len, "host_preadv", Some(&error));
                VIRTIO_BLK_S_IOERR
            }
        }
    }

    /// Answer a read without waiting for the disk: it is invalid, or the host
    /// page cache holds all of it. `None` means only a blocking read can tell.
    fn process_cached_read(
        file: &std::fs::File,
        mem: &GuestMemoryRef,
        capacity_sectors: u64,
        sector: u64,
        data_descs: &[(u64, u32)],
    ) -> Option<u8> {
        let (offset, total_len, iovecs) = match Self::prepare_rw("read", mem, capacity_sectors, sector, data_descs) {
            Ok(prepared) => prepared,
            Err(status) => return Some(status),
        };
        let read = unsafe {
            libc::preadv2(
                file.as_raw_fd(),
                iovecs.as_ptr(),
                iovecs.len() as libc::c_int,
                offset as libc::off_t,
                libc::RWF_NOWAIT,
            )
        };
        (u64::try_from(read) == Ok(total_len)).then_some(VIRTIO_BLK_S_OK)
    }

    /// Process a write request: guest memory -> file.
    fn process_write(
        file: &std::fs::File,
        mem: &GuestMemoryRef,
        read_only: bool,
        capacity_sectors: u64,
        sector: u64,
        data_descs: &[(u64, u32)],
    ) -> u8 {
        if read_only {
            let total_len: u64 = data_descs.iter().map(|&(_, l)| u64::from(l)).sum();
            log_block_ioerr("write", sector, total_len, "read_only", None);
            return VIRTIO_BLK_S_IOERR;
        }

        let (offset, total_len, iovecs) = match Self::prepare_rw("write", mem, capacity_sectors, sector, data_descs) {
            Ok(prepared) => prepared,
            Err(status) => return status,
        };
        match Self::pwritev_all(file.as_raw_fd(), &iovecs, offset, total_len) {
            Ok(()) => VIRTIO_BLK_S_OK,
            Err(error) => {
                log_block_ioerr("write", sector, total_len, "host_pwritev", Some(&error));
                VIRTIO_BLK_S_IOERR
            }
        }
    }

    fn guest_iovecs(mem: &GuestMemoryRef, data_descs: &[(u64, u32)]) -> Option<Vec<libc::iovec>> {
        let mut iovecs = Vec::with_capacity(data_descs.len());
        for &(gpa, len) in data_descs {
            if len == 0 {
                continue;
            }
            let host_ptr = mem.gpa_range_to_host(gpa, u64::from(len))?;
            iovecs.push(libc::iovec {
                iov_base: host_ptr.cast(),
                iov_len: len as usize,
            });
        }
        Some(iovecs)
    }

    /// Check a read or write against the disk and guest memory.
    fn prepare_rw(
        operation: &'static str,
        mem: &GuestMemoryRef,
        capacity_sectors: u64,
        sector: u64,
        data_descs: &[(u64, u32)],
    ) -> Result<(u64, u64, Vec<libc::iovec>), u8> {
        let total_len: u64 = data_descs.iter().map(|&(_, l)| u64::from(l)).sum();
        let refuse = |reason| {
            log_block_ioerr(operation, sector, total_len, reason, None);
            VIRTIO_BLK_S_IOERR
        };
        let offset = sector
            .checked_mul(SECTOR_SIZE)
            .ok_or_else(|| refuse("sector_overflow"))?;
        if offset
            .checked_add(total_len)
            .is_none_or(|end| end > capacity_sectors * SECTOR_SIZE)
        {
            return Err(refuse("out_of_bounds"));
        }
        let iovecs = Self::guest_iovecs(mem, data_descs).ok_or_else(|| refuse("guest_memory"))?;
        Ok((offset, total_len, iovecs))
    }

    fn iovecs_after(iovecs: &[libc::iovec], mut consumed: u64) -> Vec<libc::iovec> {
        let mut adjusted = Vec::with_capacity(iovecs.len());
        for iov in iovecs {
            if consumed >= iov.iov_len as u64 {
                consumed -= iov.iov_len as u64;
                continue;
            }
            let skip = consumed as usize;
            adjusted.push(libc::iovec {
                iov_base: unsafe { (iov.iov_base as *mut u8).add(skip).cast() },
                iov_len: iov.iov_len - skip,
            });
            consumed = 0;
        }
        adjusted
    }

    fn preadv_all(fd: std::os::fd::RawFd, iovecs: &[libc::iovec], offset: u64, total_len: u64) -> std::io::Result<()> {
        let mut done = 0_u64;
        while done < total_len {
            let adjusted = Self::iovecs_after(iovecs, done);
            let ret = unsafe {
                libc::preadv(
                    fd,
                    adjusted.as_ptr(),
                    adjusted.len() as libc::c_int,
                    (offset + done) as libc::off_t,
                )
            };
            if ret < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(err);
            }
            if ret == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "short virtio-blk read",
                ));
            }
            done += ret as u64;
        }
        Ok(())
    }

    fn pwritev_all(fd: std::os::fd::RawFd, iovecs: &[libc::iovec], offset: u64, total_len: u64) -> std::io::Result<()> {
        let mut done = 0_u64;
        while done < total_len {
            let adjusted = Self::iovecs_after(iovecs, done);
            let ret = unsafe {
                libc::pwritev(
                    fd,
                    adjusted.as_ptr(),
                    adjusted.len() as libc::c_int,
                    (offset + done) as libc::off_t,
                )
            };
            if ret < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(err);
            }
            if ret == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "short virtio-blk write",
                ));
            }
            done += ret as u64;
        }
        Ok(())
    }

    fn discard_range(file: &mut std::fs::File, offset: u64, len: u64) -> std::io::Result<()> {
        let ret = unsafe {
            libc::fallocate(
                file.as_raw_fd(),
                libc::FALLOC_FL_KEEP_SIZE | libc::FALLOC_FL_PUNCH_HOLE,
                offset as libc::off_t,
                len as libc::off_t,
            )
        };
        if ret == 0 {
            return Ok(());
        }

        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            // Keep the guest operation functional on filesystems without hole
            // punching; ext4/xfs/btrfs still reclaim blocks through fallocate.
            Some(libc::EOPNOTSUPP | libc::ENOSYS | libc::EINVAL) => {
                file.seek(SeekFrom::Start(offset))?;
                let mut remaining = len;
                let zeros = vec![0_u8; 64 * 1024];
                while remaining > 0 {
                    let n = zeros.len().min(remaining as usize);
                    file.write_all(&zeros[..n])?;
                    remaining -= n as u64;
                }
                Ok(())
            }
            _ => Err(error),
        }
    }

    /// Write a status byte to a guest physical address.
    fn write_status(mem: &GuestMemoryRef, gpa: u64, status: u8) {
        if let Some(ptr) = mem.gpa_range_to_host(gpa, 1) {
            unsafe {
                *ptr = status;
            }
        }
    }

    /// Parse a request header from guest memory.
    /// Returns (type, sector) or None if the read fails.
    fn parse_header(mem: &GuestMemoryRef, gpa: u64, len: u32) -> Option<(u32, u64)> {
        if (len as usize) < REQ_HEADER_SIZE {
            return None;
        }
        let ptr = mem.gpa_range_to_host(gpa, REQ_HEADER_SIZE as u64)?;
        unsafe {
            let header = std::slice::from_raw_parts(ptr, REQ_HEADER_SIZE);
            let type_ = u32::from_le_bytes(header[0..4].try_into().ok()?);
            // skip 4 bytes reserved
            let sector = u64::from_le_bytes(header[8..16].try_into().ok()?);
            Some((type_, sector))
        }
    }

    fn process_queue(
        file: &mut std::fs::File,
        read_only: bool,
        capacity_sectors: u64,
        device_id: &[u8; VIRTIO_BLK_ID_LEN],
        mem: &GuestMemoryRef,
        queue: &mut VirtQueue,
        mut pool: Option<&mut BlockPool>,
    ) -> QueueProcessResult {
        let drain_started = Instant::now();
        let mut processed = 0u32;
        let mut submitted = 0u32;
        let mut used_entries = pool.as_deref_mut().map_or(0, |pool| pool.reap(queue));
        let mut read_ops = 0u32;
        let mut write_ops = 0u32;
        let mut bytes_read = 0u64;
        let mut bytes_written = 0u64;
        while let Some(chain) = queue.pop_or_enable_notification() {
            let descs = &chain.descriptors;
            processed += 1;

            if descs.len() < 2 {
                tracing::warn!(
                    event_name = "virtio.blk.request_malformed",
                    head = chain.head,
                    descriptors = descs.len(),
                    "virtio-blk descriptor chain too short"
                );
                queue.push_used_deferred(chain.head, 0);
                used_entries += 1;
                continue;
            }

            let header_desc = &descs[0];
            if header_desc.is_write_only() {
                tracing::warn!(
                    event_name = "virtio.blk.request_malformed",
                    head = chain.head,
                    descriptors = descs.len(),
                    "virtio-blk request header descriptor was write-only"
                );
                queue.push_used_deferred(chain.head, 0);
                used_entries += 1;
                continue;
            }

            let (type_, sector) = match Self::parse_header(mem, header_desc.addr, header_desc.len) {
                Some(h) => h,
                None => {
                    tracing::warn!(
                        event_name = "virtio.blk.request_malformed",
                        head = chain.head,
                        header_addr = format_args!("{:#x}", header_desc.addr),
                        header_len = header_desc.len,
                        "virtio-blk request header could not be parsed"
                    );
                    queue.push_used_deferred(chain.head, 0);
                    used_entries += 1;
                    continue;
                }
            };

            let status_desc = &descs[descs.len() - 1];
            if !status_desc.is_write_only() || status_desc.len < 1 {
                tracing::warn!(
                    event_name = "virtio.blk.request_malformed",
                    head = chain.head,
                    status_addr = format_args!("{:#x}", status_desc.addr),
                    status_len = status_desc.len,
                    status_write_only = status_desc.is_write_only(),
                    "virtio-blk status descriptor was invalid"
                );
                queue.push_used_deferred(chain.head, 0);
                used_entries += 1;
                continue;
            }

            let data_descs: Vec<(u64, u32)> = descs[1..descs.len() - 1].iter().map(|d| (d.addr, d.len)).collect();
            // Sum guest-declared lengths in u64 then saturate to u32: a chain
            // can declare more than u32::MAX total, which overflows (panics in
            // debug) if summed directly as u32. A valid request is far under the
            // cap; the saturated value only ever bounds a request that fails
            // validation anyway.
            let total_data: u32 = data_descs
                .iter()
                .map(|&(_, l)| u64::from(l))
                .sum::<u64>()
                .min(u64::from(u32::MAX)) as u32;

            let request = PoolRequest {
                head: chain.head,
                type_,
                total_data,
                status_addr: status_desc.addr,
                started: Instant::now(),
            };
            let status = match type_ {
                VIRTIO_BLK_T_IN => {
                    let cached = match pool {
                        Some(_) => Self::process_cached_read(file, mem, capacity_sectors, sector, &data_descs),
                        None => None,
                    };
                    if let Some(status) = cached {
                        emit_request_metrics(type_, total_data, status, request.started.elapsed());
                        status
                    } else if let Some(pool) = pool_with_room(&mut pool) {
                        pool.submit(request, move |file, mem| {
                            Self::process_read(file, mem, capacity_sectors, sector, &data_descs)
                        });
                        submitted += 1;
                        read_ops += 1;
                        continue;
                    } else {
                        timed_request(type_, total_data, || {
                            Self::process_read(file, mem, capacity_sectors, sector, &data_descs)
                        })
                    }
                }
                VIRTIO_BLK_T_OUT => timed_request(type_, total_data, || {
                    Self::process_write(file, mem, read_only, capacity_sectors, sector, &data_descs)
                }),
                VIRTIO_BLK_T_GET_ID => {
                    timed_request(type_, total_data, || Self::process_get_id(mem, device_id, &data_descs))
                }
                // A flush covers the writes the guest saw complete. Those are
                // in the host page cache already, so it needs no ordering
                // against the requests around it.
                VIRTIO_BLK_T_FLUSH => {
                    if let Some(pool) = pool_with_room(&mut pool) {
                        pool.submit(request, move |file, _| Self::process_flush(file, read_only));
                        submitted += 1;
                        continue;
                    }
                    timed_request(type_, total_data, || Self::process_flush(file, read_only))
                }
                VIRTIO_BLK_T_DISCARD => timed_request(type_, total_data, || {
                    Self::process_discard(file, mem, read_only, capacity_sectors, &data_descs)
                }),
                _ => timed_request(type_, total_data, || VIRTIO_BLK_S_UNSUPP),
            };
            match type_ {
                VIRTIO_BLK_T_IN => {
                    read_ops += 1;
                    if status == VIRTIO_BLK_S_OK {
                        bytes_read += u64::from(total_data);
                    }
                }
                VIRTIO_BLK_T_OUT => {
                    write_ops += 1;
                    if status == VIRTIO_BLK_S_OK {
                        bytes_written += u64::from(total_data);
                    }
                }
                _ => {}
            }
            tracing::trace!(
                event_name = "virtio.blk.request_complete",
                head = chain.head,
                request_type = type_,
                sector,
                descriptor_count = descs.len(),
                total_data,
                status,
                "virtio-blk request completed"
            );

            Self::write_status(mem, status_desc.addr, status);

            queue.push_used_deferred(chain.head, used_len(type_, status, total_data));
            used_entries += 1;
        }

        if used_entries > 0 {
            queue.flush_used();
        }

        let should_interrupt = queue.prepare_kick();
        let drain_duration = drain_started.elapsed();
        QueueProcessResult {
            processed,
            submitted,
            used_entries,
            should_interrupt,
            read_ops,
            write_ops,
            bytes_read,
            bytes_written,
            drain_duration,
        }
    }
}

struct QueueProcessResult {
    processed: u32,
    submitted: u32,
    used_entries: u32,
    should_interrupt: bool,
    read_ops: u32,
    write_ops: u32,
    bytes_read: u64,
    bytes_written: u64,
    drain_duration: Duration,
}

fn pool_with_room<'a>(pool: &'a mut Option<&mut BlockPool>) -> Option<&'a mut BlockPool> {
    let pool = pool.as_deref_mut()?;
    pool.has_room().then_some(pool)
}

/// Bytes the device wrote for the guest: the data of a good read, and status.
fn used_len(type_: u32, status: u8, total_data: u32) -> u32 {
    if status == VIRTIO_BLK_S_OK && type_ == VIRTIO_BLK_T_IN {
        total_data.saturating_add(1)
    } else {
        1
    }
}

fn describe_metrics_once() {
    DESCRIBE_METRICS.call_once(|| capsem_telemetry::describe(metric::SPECS));
}

fn duration_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn timed_request(type_: u32, total_data: u32, f: impl FnOnce() -> u8) -> u8 {
    let started = Instant::now();
    let status = f();
    emit_request_metrics(type_, total_data, status, started.elapsed());
    status
}

fn emit_request_metrics(type_: u32, total_data: u32, status: u8, duration: Duration) {
    let operation = request_operation_label(type_);
    let status_label = request_status_label(status);
    ::metrics::counter!(
        metric::REQUESTS_TOTAL,
        "operation" => operation,
        "status" => status_label,
    )
    .increment(1);
    if total_data > 0 {
        ::metrics::counter!(
            metric::REQUEST_BYTES_TOTAL,
            "operation" => operation,
            "status" => status_label,
        )
        .increment(u64::from(total_data));
    }
    ::metrics::histogram!(
        metric::REQUEST_DURATION_MS,
        "operation" => operation,
        "status" => status_label,
    )
    .record(duration_ms(duration));
}

fn emit_queue_notification_metric(backend: &'static str, count: u64) {
    ::metrics::counter!(metric::QUEUE_NOTIFICATIONS_TOTAL, "backend" => backend).increment(count);
}

fn emit_queue_drain_metrics(backend: &'static str, result: &QueueProcessResult) {
    ::metrics::counter!(metric::QUEUE_DRAINS_TOTAL, "backend" => backend).increment(1);
    if result.processed > 0 {
        ::metrics::counter!(metric::DESCRIPTORS_DRAINED_TOTAL, "backend" => backend)
            .increment(u64::from(result.processed));
    }
    if result.used_entries > 0 {
        ::metrics::counter!(metric::USED_ENTRIES_TOTAL, "backend" => backend).increment(u64::from(result.used_entries));
    }
    if result.should_interrupt {
        ::metrics::counter!(metric::INTERRUPTS_TOTAL, "backend" => backend, "decision" => "raised").increment(1);
    } else if result.processed > 0 {
        ::metrics::counter!(metric::INTERRUPTS_TOTAL, "backend" => backend, "decision" => "suppressed").increment(1);
    }
    ::metrics::histogram!(metric::QUEUE_DRAIN_DURATION_MS, "backend" => backend)
        .record(duration_ms(result.drain_duration));
}

fn log_block_ioerr(
    operation: &'static str,
    sector: u64,
    bytes: u64,
    reason: &'static str,
    error: Option<&std::io::Error>,
) {
    tracing::warn!(
        event_name = "virtio.blk.ioerr",
        operation,
        sector,
        bytes,
        reason,
        error = error.map(tracing::field::display),
        "virtio-blk request failed"
    );
}

fn request_operation_label(type_: u32) -> &'static str {
    match type_ {
        VIRTIO_BLK_T_IN => "read",
        VIRTIO_BLK_T_OUT => "write",
        VIRTIO_BLK_T_FLUSH => "flush",
        VIRTIO_BLK_T_GET_ID => "get_id",
        VIRTIO_BLK_T_DISCARD => "discard",
        _ => "unsupported",
    }
}

fn request_status_label(status: u8) -> &'static str {
    match status {
        VIRTIO_BLK_S_OK => "ok",
        VIRTIO_BLK_S_IOERR => "ioerr",
        VIRTIO_BLK_S_UNSUPP => "unsupported",
        _ => "unknown",
    }
}

impl VirtioDevice for VirtioBlockDevice {
    fn device_type(&self) -> u32 {
        VIRTIO_ID_BLOCK
    }

    fn features(&self) -> u64 {
        let mut f = VIRTIO_F_VERSION_1 | VIRTIO_RING_F_EVENT_IDX;
        if self.read_only {
            f |= VIRTIO_BLK_F_RO;
        } else {
            f |= VIRTIO_BLK_F_FLUSH | VIRTIO_BLK_F_DISCARD;
        }
        f
    }

    fn queue_max_sizes(&self) -> &[u16] {
        &[QUEUE_SIZE]
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let mut config = [0_u8; 48];
        config[0..8].copy_from_slice(&self.capacity_sectors.to_le_bytes());
        if !self.read_only {
            let max_discard_sectors = self.capacity_sectors.min(u64::from(u32::MAX)) as u32;
            config[36..40].copy_from_slice(&max_discard_sectors.to_le_bytes());
            config[40..44].copy_from_slice(&MAX_DISCARD_SEGMENTS.to_le_bytes());
            config[44..48].copy_from_slice(&1_u32.to_le_bytes());
        }

        for (i, byte) in data.iter_mut().enumerate() {
            *byte = config.get(offset as usize + i).copied().unwrap_or_default();
        }
    }

    fn write_config(&self, _offset: u64, _data: &[u8]) {
        // Block device config is read-only
    }

    fn activate(&mut self, mem: GuestMemoryRef, queues: &[QueueConfig]) {
        self.activate_inner(mem, queues, false)
            .expect("cold virtio-blk activation is infallible");
    }

    fn queue_notify(&mut self, queue_index: u32) -> bool {
        if queue_index != 0 {
            tracing::warn!(
                event_name = "virtio.blk.queue_notify_ignored",
                queue_index,
                "virtio-blk ignored notification for unknown queue"
            );
            return false;
        }

        let mut queue = match self.queue.take() {
            Some(q) => q,
            None => {
                tracing::warn!(
                    event_name = "virtio.blk.queue_notify_unconfigured",
                    "virtio-blk notified before queue was configured"
                );
                return false;
            }
        };

        let mem = match self.mem.as_ref() {
            Some(mem) => mem,
            None => return false,
        };
        emit_queue_notification_metric("mmio", 1);
        let result = Self::process_queue(
            &mut self.file,
            self.read_only,
            self.capacity_sectors,
            &self.device_id,
            mem,
            &mut queue,
            None,
        );
        emit_queue_drain_metrics("mmio", &result);

        self.queue = Some(queue);
        tracing::trace!(
            event_name = "virtio.blk.queue_drain",
            backend = "mmio",
            processed = result.processed,
            used_entries = result.used_entries,
            should_interrupt = result.should_interrupt,
            read_ops = result.read_ops,
            write_ops = result.write_ops,
            bytes_read = result.bytes_read,
            bytes_written = result.bytes_written,
            duration_ms = duration_ms(result.drain_duration),
            "virtio-blk queue notification drained"
        );
        result.should_interrupt
    }

    fn quiesce(&mut self) -> Result<()> {
        let Some(tx) = self.control_tx.as_ref() else {
            return Ok(());
        };
        let Some(notify_fd) = self.notify_fd.as_ref() else {
            return Ok(());
        };
        let (done_tx, done_rx) = mpsc::channel();
        let started = Instant::now();
        tx.send(BlockWorkerCommand::Drain(done_tx))
            .context("send virtio-blk drain command")?;
        write_eventfd(notify_fd.as_raw_fd()).context("wake virtio-blk worker for drain")?;
        let result = done_rx
            .recv_timeout(Duration::from_secs(2))
            .context("wait for virtio-blk drain");
        ::metrics::histogram!(metric::QUIESCE_DRAIN_DURATION_MS, "backend" => "ioeventfd")
            .record(duration_ms(started.elapsed()));
        result.map(|_| ())
    }

    fn checkpoint_state(&mut self) -> Result<Vec<u8>> {
        self.validate_open_backing_file()?;
        Ok(BlockCheckpointState {
            backing_device: self.backing_device,
            backing_inode: self.backing_inode,
            backing_len: self.backing_len,
            capacity_sectors: self.capacity_sectors,
            read_only: self.read_only,
            device_id: self.device_id,
        }
        .encode())
    }

    fn restore_checkpoint_state(&mut self, encoded: &[u8]) -> Result<()> {
        ensure!(
            self.queue.is_none() && self.mem.is_none() && self.control_tx.is_none() && self.worker_handle.is_none(),
            "cannot restore virtio-blk checkpoint identity after activation"
        );
        self.restore_identity_validated = false;
        let checkpoint = BlockCheckpointState::decode(encoded)?;
        self.validate_open_backing_file()?;
        ensure!(
            checkpoint.backing_device == self.backing_device && checkpoint.backing_inode == self.backing_inode,
            "virtio-blk backing file identity mismatch"
        );
        ensure!(
            checkpoint.backing_len == self.backing_len,
            "virtio-blk backing file length mismatch: checkpoint={}, current={}",
            checkpoint.backing_len,
            self.backing_len
        );
        ensure!(
            checkpoint.capacity_sectors == self.capacity_sectors,
            "virtio-blk backing capacity mismatch: checkpoint={}, current={}",
            checkpoint.capacity_sectors,
            self.capacity_sectors
        );
        ensure!(
            checkpoint.read_only == self.read_only,
            "virtio-blk read-only role mismatch"
        );
        ensure!(
            checkpoint.device_id == self.device_id,
            "virtio-blk guest-visible device ID mismatch"
        );
        self.restore_identity_validated = true;
        Ok(())
    }

    fn restore_activate(&mut self, mem: GuestMemoryRef, queues: &[QueueConfig]) -> Result<()> {
        ensure!(
            self.restore_identity_validated,
            "virtio-blk checkpoint identity was not validated before activation"
        );
        self.validate_open_backing_file()?;
        self.restore_identity_validated = false;
        self.activate_inner(mem, queues, true)
    }

    fn uses_mmio_interrupt(&self) -> bool {
        self.control_tx.is_none()
    }

    fn reset(&mut self) {
        self.stop_worker();
        self.queue = None;
        self.mem = None;
    }
}

struct BlockWorker {
    file: std::fs::File,
    read_only: bool,
    capacity_sectors: u64,
    device_id: [u8; VIRTIO_BLK_ID_LEN],
    mem: GuestMemoryRef,
    queue: VirtQueue,
    notify_fd: OwnedFd,
    rx: mpsc::Receiver<BlockWorkerCommand>,
    irq_fd: RawFd,
    interrupt_status: Arc<AtomicU32>,
}

fn block_worker_loop(mut worker: BlockWorker) {
    let mut pool = match BlockPool::new(&worker.file, &worker.mem, worker.notify_fd.as_raw_fd()) {
        Ok(pool) => Some(pool),
        Err(error) => {
            tracing::warn!(
                event_name = "virtio.blk.pool_disabled",
                %error,
                "virtio-blk disk threads unavailable; serving one request at a time"
            );
            None
        }
    };
    let mut stop = false;
    let mut drain_replies = Vec::new();
    loop {
        let notify_count = match read_eventfd(worker.notify_fd.as_raw_fd()) {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!(
                    event_name = "virtio.blk.ioeventfd_read_failed",
                    %error,
                    "virtio-blk worker failed to read notify eventfd"
                );
                return;
            }
        };
        emit_queue_notification_metric("ioeventfd", notify_count);

        while let Ok(command) = worker.rx.try_recv() {
            match command {
                BlockWorkerCommand::Drain(done) => drain_replies.push(done),
                BlockWorkerCommand::Stop => stop = true,
            }
        }

        let result = VirtioBlockDevice::process_queue(
            &mut worker.file,
            worker.read_only,
            worker.capacity_sectors,
            &worker.device_id,
            &worker.mem,
            &mut worker.queue,
            pool.as_mut(),
        );
        emit_queue_drain_metrics("ioeventfd", &result);
        if result.should_interrupt {
            signal_irq(worker.irq_fd, &worker.interrupt_status);
        }
        tracing::trace!(
            event_name = "virtio.blk.queue_drain",
            backend = "ioeventfd",
            notify_count,
            processed = result.processed,
            submitted = result.submitted,
            used_entries = result.used_entries,
            should_interrupt = result.should_interrupt,
            read_ops = result.read_ops,
            write_ops = result.write_ops,
            bytes_read = result.bytes_read,
            bytes_written = result.bytes_written,
            duration_ms = duration_ms(result.drain_duration),
            "virtio-blk ioeventfd worker drained queue notification"
        );

        // A drained or stopped disk has answered everything it accepted. Each
        // request still out wakes this loop again when it finishes.
        if pool.as_ref().is_none_or(|pool| pool.in_flight() == 0) {
            for done in drain_replies.drain(..) {
                let _ = done.send(());
            }
            if stop {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests;
