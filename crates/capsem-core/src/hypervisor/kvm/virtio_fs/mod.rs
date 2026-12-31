//! VirtioFS device (type 26) -- embedded FUSE-over-virtio filesystem server.
//!
//! FUSE request processing runs on a dedicated worker thread, not on the vCPU.
//! `queue_notify` signals the worker via a channel; the worker processes the
//! queue and injects an IRQ into the guest via irqfd.
//!
//! Handler implementations are split across submodules:
//! - `ops_meta`: INIT, LOOKUP, GETATTR, SETATTR, STATFS, FORGET
//! - `ops_file`: OPEN, READ, WRITE, CREATE, RELEASE, FLUSH, FSYNC, LSEEK
//! - `ops_dir`:  OPENDIR, READDIR, MKDIR, RMDIR, UNLINK, RENAME, MKNOD, SYMLINK, LINK

mod checkpoint_state;
mod ops_dir;
mod ops_file;
mod ops_meta;
mod read_pool;
mod space_gate;

use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::io::RawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use tracing::{debug, trace, warn};

use super::memory::GuestMemoryRef;
use super::virtio_mmio::{QueueConfig, VirtioDevice};
use super::virtio_queue::{DescriptorChain, VirtQueue, VIRTIO_RING_F_EVENT_IDX};

use crate::host_disk::DiskReserve;
use crate::hypervisor::fuse::{self, *};
use crate::{GuestMetadataAuthority, VirtioFsShare};
use checkpoint_state::VirtioFsBackendSnapshot;
use read_pool::{ReadPool, UncachedRead};
use space_gate::SpaceGate;

const VIRTIO_ID_FS: u32 = 26;
const VIRTIO_F_VERSION_1: u64 = 1 << 32;
// A one-MiB request needs 256 data pages plus the FUSE headers. Linux
// clamps max_pages to the ring size minus four; 256 silently truncates I/O.
const QUEUE_SIZE: u16 = 512;
const TAG_LEN: usize = 36;

/// Maximum single-read size (matches FUSE_INIT max_read negotiation).
pub(super) const MAX_READ_SIZE: u32 = 1 << 20; // 1 MB

/// Maximum gathered request buffer size (header + max_write + margin).
const MAX_GATHER_SIZE: usize = 2 * 1024 * 1024; // 2 MB

// ---------------------------------------------------------------------------
// FuseProcessor -- owns all FUSE protocol state
// ---------------------------------------------------------------------------

/// FUSE processing state: inodes, file handles, and policy flags.
///
/// All `do_*` handlers in ops_meta/ops_file/ops_dir are methods on this struct.
/// Before activation, owned by `VirtioFsDevice`; after activation, moved to
/// the worker thread.
pub(super) struct FuseProcessor {
    pub(super) root_path: PathBuf,
    pub(super) read_only: bool,
    pub(super) inodes: InodeTable,
    pub(super) file_handles: FileHandleTable,
    pub(super) metadata_authority: Option<Arc<dyn GuestMetadataAuthority>>,
    space: SpaceGate,
}

impl FuseProcessor {
    fn admit_growth(&mut self, bytes: u64) -> std::result::Result<(), i32> {
        self.space.has_room(bytes).then_some(()).ok_or(libc::ENOSPC)
    }

    fn set_guest_mode(&self, path: &Path, mode: u32) -> std::io::Result<()> {
        let authority = self
            .metadata_authority
            .as_ref()
            .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPERM))?;
        let relative = path
            .strip_prefix(&self.root_path)
            .map_err(|_| std::io::Error::from_raw_os_error(libc::EACCES))?;
        authority.set_mode(relative.as_os_str().as_bytes(), (mode & 0o7777) as u16)
    }

    /// Finish creating an entry whose host mode may miss bits that the umask of
    /// this process took away. The metadata authority is another process, so it
    /// is asked only when there is something to change.
    fn settle_created_mode(&self, path: &Path, created: &std::fs::Metadata, mode: u32) -> std::io::Result<()> {
        if (created.mode() ^ mode) & 0o7777 == 0 {
            return Ok(());
        }
        self.set_guest_mode(path, mode)
    }

    fn set_guest_times(
        &self,
        path: &Path,
        atime: capsem_proto::upstream_grant::GuestFileTime,
        mtime: capsem_proto::upstream_grant::GuestFileTime,
    ) -> std::io::Result<()> {
        let authority = self
            .metadata_authority
            .as_ref()
            .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPERM))?;
        let relative = path
            .strip_prefix(&self.root_path)
            .map_err(|_| std::io::Error::from_raw_os_error(libc::EACCES))?;
        authority.set_times(relative.as_os_str().as_bytes(), atime, mtime)
    }

    /// Answer a request, or hand back a read that has to wait for the disk.
    fn handle_request_into(&mut self, request_buf: &[u8], response: &mut Vec<u8>) -> Option<UncachedRead> {
        if let Some(header) = fuse::read_struct::<FuseInHeader>(request_buf) {
            if header.opcode == FUSE_READ {
                return self.do_read(&header, &request_buf[std::mem::size_of::<FuseInHeader>()..], response);
            }
        }
        response.clear();
        response.extend_from_slice(&self.handle_non_read_request(request_buf));
        None
    }

    #[cfg(test)]
    fn handle_request(&mut self, request_buf: &[u8]) -> Vec<u8> {
        let mut response = Vec::new();
        if let Some(read) = self.handle_request_into(request_buf, &mut response) {
            read.wait_into(&mut response);
        }
        response
    }

    fn handle_non_read_request(&mut self, request_buf: &[u8]) -> Vec<u8> {
        let header: FuseInHeader = match fuse::read_struct(request_buf) {
            Some(h) => h,
            None => return fuse::error_response(0, -libc::EIO),
        };
        let body = &request_buf[std::mem::size_of::<FuseInHeader>()..];

        match header.opcode {
            FUSE_INIT => self.do_init(&header, body),
            FUSE_LOOKUP => self.do_lookup(&header, body),
            FUSE_GETATTR => self.do_getattr(&header),
            FUSE_SETATTR => self.do_setattr(&header, body),
            FUSE_OPEN => self.do_open(&header, body),
            FUSE_WRITE => self.do_write(&header, body),
            FUSE_RELEASE => self.do_release(&header, body),
            FUSE_CREATE => self.do_create(&header, body),
            FUSE_MKDIR => self.do_mkdir(&header, body),
            FUSE_UNLINK => self.do_unlink(&header, body),
            FUSE_RMDIR => self.do_rmdir(&header, body),
            FUSE_RENAME => self.do_rename(&header, body),
            FUSE_RENAME2 => self.do_rename2(&header, body),
            FUSE_OPENDIR => self.do_opendir(&header),
            FUSE_READDIR => self.do_readdir(&header, body),
            FUSE_RELEASEDIR => self.do_releasedir(&header, body),
            FUSE_STATFS => self.do_statfs(&header),
            // The guest sends one of these per close. Writes are already in the
            // host page cache, so there is nothing to do; ENOSYS tells the
            // guest so, and it stops asking.
            FUSE_FLUSH => fuse::error_response(header.unique, -libc::ENOSYS),
            FUSE_FSYNC => self.do_fsync(&header, body),
            FUSE_FSYNCDIR => self.do_fsyncdir(&header, body),
            FUSE_FORGET => {
                self.do_forget(&header, body);
                Vec::new()
            }
            FUSE_BATCH_FORGET => {
                self.do_batch_forget(body);
                Vec::new()
            }
            FUSE_MKNOD => self.do_mknod(&header, body),
            FUSE_SYMLINK => self.do_symlink(&header, body),
            FUSE_READLINK => self.do_readlink(&header),
            FUSE_LINK => self.do_link(&header, body),
            FUSE_LSEEK => self.do_lseek(&header, body),
            _ => fuse::error_response(header.unique, -libc::ENOSYS),
        }
    }

    fn checkpoint_snapshot(&mut self, tag: [u8; TAG_LEN]) -> Result<VirtioFsBackendSnapshot> {
        let file_handles = self.file_handles.checkpoint(&self.inodes)?;
        let handle_inodes = file_handles.handles.iter().map(|handle| handle.inode).collect();
        let inodes = self.inodes.checkpoint(&handle_inodes)?;
        Ok(VirtioFsBackendSnapshot {
            tag,
            read_only: self.read_only,
            inodes,
            file_handles,
        })
    }

    fn encode_checkpoint_with_tag(&mut self, tag: [u8; TAG_LEN]) -> Result<Vec<u8>> {
        self.checkpoint_snapshot(tag)?.encode()
    }

    #[cfg(test)]
    fn encode_checkpoint(&mut self) -> Result<Vec<u8>> {
        self.encode_checkpoint_with_tag([0; TAG_LEN])
    }

    fn restore_snapshot(
        root_path: &Path,
        read_only: bool,
        metadata_authority: Option<Arc<dyn GuestMetadataAuthority>>,
        reserve: Option<DiskReserve>,
        snapshot: &VirtioFsBackendSnapshot,
    ) -> Result<Self> {
        ensure!(
            snapshot.read_only == read_only,
            "VirtioFS checkpoint read-only identity mismatch"
        );
        let handles = &snapshot.file_handles.handles;
        let handle_inodes = handles.iter().map(|handle| handle.inode).collect();
        let inodes = InodeTable::restore(root_path, &snapshot.inodes, &handle_inodes)?;
        let file_handles = FileHandleTable::restore(&snapshot.file_handles, &inodes, read_only)?;
        Ok(Self {
            root_path: root_path.to_path_buf(),
            read_only,
            inodes,
            file_handles,
            metadata_authority,
            space: SpaceGate::new(root_path.to_path_buf(), reserve),
        })
    }

    #[cfg(test)]
    fn restore_checkpoint(root_path: &Path, read_only: bool, encoded: &[u8]) -> Result<Self> {
        let snapshot = VirtioFsBackendSnapshot::decode(encoded)?;
        Self::restore_snapshot(root_path, read_only, None, None, &snapshot)
    }
}

// ---------------------------------------------------------------------------
// Gather / scatter (standalone, no state needed)
// ---------------------------------------------------------------------------

/// Gather readable descriptor data into a contiguous buffer.
/// Returns `None` if the total exceeds `MAX_GATHER_SIZE` (protocol violation).
fn gather_readable(mem: &GuestMemoryRef, chain: &DescriptorChain, buf: &mut Vec<u8>) -> Option<()> {
    buf.clear();
    for desc in &chain.descriptors {
        if !desc.is_write_only() {
            let new_len = buf.len() + desc.len as usize;
            if new_len > MAX_GATHER_SIZE {
                return None;
            }
            // Validate the whole [addr, addr+len) range, not just the first
            // byte: a guest descriptor near the RAM boundary with a large len
            // must never read host memory past the mmap.
            if !mem.read_guest_buffer(desc.addr, desc.len as usize, buf) {
                buf.clear();
                return None;
            }
        }
    }
    Some(())
}

/// Scratch storage belongs to the worker, so idle notifications and checkpoint
/// drains keep the allocation. Payload lengths are reset for every request.
#[derive(Default)]
struct IoBuffers {
    request: Vec<u8>,
    response: Vec<u8>,
}

fn write_response(mem: &GuestMemoryRef, chain: &DescriptorChain, data: &[u8]) -> u32 {
    if data.is_empty() {
        return 0;
    }
    let mut offset = 0usize;
    for desc in &chain.descriptors {
        if desc.is_write_only() && offset < data.len() {
            let n = (data.len() - offset).min(desc.len as usize);
            // write_guest_buffer validates the whole [addr, addr+n) range
            // before copying, so a boundary descriptor with a huge len can no
            // longer drive an OOB write into host heap. It writes all-or-nothing.
            let written = mem.write_guest_buffer(desc.addr, &data[offset..offset + n]);
            offset += written;
        }
    }
    offset as u32
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

/// Which queues have a `Notify` waiting for the worker. One drain serves every
/// request that is in the ring, so a second one waiting adds nothing, and the
/// guest decides how many it sends.
type PendingNotifies = Arc<[AtomicBool; 2]>;

enum WorkerCommand {
    Notify(u32),
    /// A read that waited for the disk is in guest memory, ready to publish.
    ReadDone {
        head: u16,
        written: u32,
    },
    /// Stop the worker and hand the processor back for a later activation.
    Stop {
        done: mpsc::Sender<FuseProcessor>,
    },
    Checkpoint {
        tag: [u8; TAG_LEN],
        done: mpsc::Sender<Result<Vec<u8>>>,
    },
}

/// The worker's end of the command channel.
struct WorkerInbox {
    /// The worker's own way in, for reads that finish later and kicks put off.
    tx: mpsc::Sender<WorkerCommand>,
    rx: mpsc::Receiver<WorkerCommand>,
    pending: PendingNotifies,
}

impl WorkerInbox {
    fn new((tx, rx): (mpsc::Sender<WorkerCommand>, mpsc::Receiver<WorkerCommand>), pending: PendingNotifies) -> Self {
        Self { tx, rx, pending }
    }

    /// The next command. A notify stops being pending before its drain, so a
    /// request added during the drain is notified anew.
    fn recv(&self) -> Result<WorkerCommand, mpsc::RecvError> {
        let command = self.rx.recv()?;
        if let WorkerCommand::Notify(queue) = command {
            if let Some(pending) = self.pending.get(queue as usize) {
                pending.store(false, Ordering::SeqCst);
            }
        }
        Ok(command)
    }
}

fn worker_loop(
    mut proc: FuseProcessor,
    mut request_queue: VirtQueue,
    mut hiprio_queue: VirtQueue,
    mem: GuestMemoryRef,
    inbox: WorkerInbox,
    irq_fd: RawFd,
    interrupt_status: Arc<AtomicU32>,
) {
    let mut reads = ReadPool::new(mem.clone(), inbox.tx.clone());
    debug!(event_name = "virtio.fs.worker_start", "virtio-fs worker started");
    let mut hiprio_processed_total = 0u64;
    let mut request_processed_total = 0u64;
    let mut buffers = IoBuffers::default();
    while let Ok(command) = inbox.recv() {
        match command {
            WorkerCommand::Notify(0) => {
                let processed = drain_hiprio_queue(&mut proc, &mut hiprio_queue, &mem, &mut buffers.request);
                hiprio_processed_total = hiprio_processed_total.saturating_add(u64::from(processed));
                let should_interrupt = hiprio_queue.prepare_kick();
                log_queue_drain("hiprio", processed, should_interrupt);
                if should_interrupt {
                    signal_irq(irq_fd, &interrupt_status);
                }
            }
            WorkerCommand::Notify(1) => {
                let processed = drain_request_queue(&mut proc, &mut request_queue, &mem, &mut buffers, &mut reads);
                request_processed_total = request_processed_total.saturating_add(u64::from(processed));
                let should_interrupt = request_queue.prepare_kick();
                log_queue_drain("request", processed, should_interrupt);
                if should_interrupt {
                    signal_irq(irq_fd, &interrupt_status);
                }
            }
            WorkerCommand::Notify(_) => {}
            WorkerCommand::ReadDone { head, written } => {
                publish_read(&mut reads, &mut request_queue, head, written);
                if request_queue.prepare_kick() {
                    signal_irq(irq_fd, &interrupt_status);
                }
            }
            WorkerCommand::Stop { done } => {
                // The guest may reuse its buffers once the reset is done.
                finish_reads(&mut reads, &inbox, &mut request_queue);
                debug!(
                    event_name = "virtio.fs.worker_stop",
                    hiprio_processed_total, request_processed_total, "virtio-fs worker stopping for device reset"
                );
                let _ = done.send(proc);
                return;
            }
            WorkerCommand::Checkpoint { tag, done } => {
                let hiprio = drain_hiprio_queue(&mut proc, &mut hiprio_queue, &mem, &mut buffers.request);
                let request = drain_request_queue(&mut proc, &mut request_queue, &mem, &mut buffers, &mut reads);
                // The checkpoint keeps no request, so each one is answered first.
                finish_reads(&mut reads, &inbox, &mut request_queue);
                hiprio_processed_total = hiprio_processed_total.saturating_add(u64::from(hiprio));
                request_processed_total = request_processed_total.saturating_add(u64::from(request));
                let hiprio_interrupt = hiprio_queue.prepare_kick();
                let request_interrupt = request_queue.prepare_kick();
                if hiprio_interrupt || request_interrupt {
                    signal_irq(irq_fd, &interrupt_status);
                }
                debug!(
                    event_name = "virtio.fs.quiesce",
                    hiprio_processed = hiprio,
                    request_processed = request,
                    hiprio_processed_total,
                    request_processed_total,
                    hiprio_should_interrupt = hiprio_interrupt,
                    request_should_interrupt = request_interrupt,
                    "virtio-fs queues quiesced"
                );
                let checkpoint = proc.encode_checkpoint_with_tag(tag);
                let _ = done.send(checkpoint);
            }
        }
    }
    debug!("virtio-fs worker exiting");
}

fn publish_read(reads: &mut ReadPool, request_queue: &mut VirtQueue, head: u16, written: u32) {
    reads.finished();
    request_queue.push_used(head, written);
}

/// Publish every read still out. A kick that arrives meanwhile is put back for
/// after the command that called this: dropping it would leave its requests
/// waiting for a kick the guest has no reason to repeat.
fn finish_reads(reads: &mut ReadPool, inbox: &WorkerInbox, request_queue: &mut VirtQueue) {
    let mut kicked = [false; 2];
    while !reads.is_idle() {
        match inbox.recv() {
            Ok(WorkerCommand::ReadDone { head, written }) => publish_read(reads, request_queue, head, written),
            Ok(WorkerCommand::Notify(queue)) => {
                if let Some(kicked) = kicked.get_mut(queue as usize) {
                    *kicked = true;
                }
            }
            // The device waits for its answer before it sends another command,
            // and the inbox holds a sender of its own, so it never closes.
            Ok(WorkerCommand::Stop { .. } | WorkerCommand::Checkpoint { .. }) | Err(_) => {}
        }
    }
    for (queue, kicked) in kicked.into_iter().enumerate() {
        if kicked {
            let _ = inbox.tx.send(WorkerCommand::Notify(queue as u32));
        }
    }
}

fn drain_hiprio_queue(
    proc: &mut FuseProcessor,
    hiprio_queue: &mut VirtQueue,
    mem: &GuestMemoryRef,
    buf: &mut Vec<u8>,
) -> u32 {
    // High-priority queue: FORGET ops (fire-and-forget, no response)
    let mut processed = 0u32;
    while let Some(chain) = hiprio_queue.pop_or_enable_notification() {
        processed += 1;
        if gather_readable(mem, &chain, buf).is_some() {
            if let Some(header) = fuse::read_struct::<FuseInHeader>(buf) {
                let body = &buf[std::mem::size_of::<FuseInHeader>()..];
                trace!(
                    event_name = "virtio.fs.request",
                    queue = "hiprio",
                    opcode = header.opcode,
                    unique = header.unique,
                    "virtio-fs FUSE request"
                );
                match header.opcode {
                    FUSE_FORGET => proc.do_forget(&header, body),
                    FUSE_BATCH_FORGET => proc.do_batch_forget(body),
                    _ => {}
                }
            }
        }
        hiprio_queue.push_used_deferred(chain.head, 0);
    }
    hiprio_queue.flush_used();
    processed
}

fn drain_request_queue(
    proc: &mut FuseProcessor,
    request_queue: &mut VirtQueue,
    mem: &GuestMemoryRef,
    buffers: &mut IoBuffers,
    reads: &mut ReadPool,
) -> u32 {
    // Request queue: full FUSE operations
    let mut processed = 0u32;
    while let Some(chain) = request_queue.pop_or_enable_notification() {
        processed += 1;
        match gather_readable(mem, &chain, &mut buffers.request) {
            Some(()) => {}
            None => {
                let response = fuse::error_response(0, -libc::ENOMEM);
                let written = write_response(mem, &chain, &response);
                request_queue.push_used_deferred(chain.head, written);
                continue;
            }
        }
        if let Some(header) = fuse::read_struct::<FuseInHeader>(&buffers.request) {
            trace!(
                event_name = "virtio.fs.request",
                queue = "request",
                opcode = header.opcode,
                unique = header.unique,
                "virtio-fs FUSE request"
            );
        }
        if let Some(read) = proc.handle_request_into(&buffers.request, &mut buffers.response) {
            if reads.has_room() {
                reads.submit(read, chain);
                continue;
            }
            read.wait_into(&mut buffers.response);
        }
        let written = write_response(mem, &chain, &buffers.response);
        request_queue.push_used_deferred(chain.head, written);
    }
    request_queue.flush_used();
    processed
}

fn log_queue_drain(queue: &'static str, processed: u32, should_interrupt: bool) {
    trace!(
        event_name = "virtio.fs.queue_drain",
        queue,
        processed,
        should_interrupt,
        "virtio-fs queue drained"
    );
}

fn signal_irq(irq_fd: RawFd, interrupt_status: &AtomicU32) {
    interrupt_status.fetch_or(1, Ordering::SeqCst);
    let val: u64 = 1;
    let ret = unsafe { libc::write(irq_fd, &val as *const u64 as *const libc::c_void, 8) };
    if ret < 0 {
        warn!(
            event_name = "virtio.fs.irq_signal_failed",
            error = %std::io::Error::last_os_error(),
            "failed to signal virtio-fs interrupt eventfd"
        );
    }
}

// ---------------------------------------------------------------------------
// VirtioFsDevice -- thin VirtioDevice wrapper + worker management
// ---------------------------------------------------------------------------

pub(in crate::hypervisor::kvm) struct VirtioFsDevice {
    tag: [u8; TAG_LEN],
    /// FUSE state: present before activation, moved to worker on activate.
    processor: Option<FuseProcessor>,
    /// Channel to signal the worker thread.
    notify_tx: Option<mpsc::Sender<WorkerCommand>>,
    pending_notifies: PendingNotifies,
    /// Worker thread handle (joined on drop).
    worker_handle: Option<std::thread::JoinHandle<()>>,
    /// Eventfd wired to the guest GIC for interrupt injection.
    irq_fd: RawFd,
    interrupt_status: Arc<AtomicU32>,
    checkpoint_state: Option<Vec<u8>>,
}

impl VirtioFsDevice {
    pub fn new(
        tag: &str,
        root_path: &Path,
        read_only: bool,
        metadata_authority: Option<Arc<dyn GuestMetadataAuthority>>,
        irq_fd: RawFd,
        interrupt_status: Arc<AtomicU32>,
    ) -> Result<Self> {
        let root_path = root_path
            .canonicalize()
            .with_context(|| format!("canonicalize VirtioFS root: {}", root_path.display()))?;
        let mut tag_buf = [0u8; TAG_LEN];
        let len = tag.len().min(TAG_LEN);
        tag_buf[..len].copy_from_slice(&tag.as_bytes()[..len]);

        Ok(Self {
            tag: tag_buf,
            processor: Some(FuseProcessor {
                root_path: root_path.clone(),
                read_only,
                inodes: InodeTable::new(&root_path)?,
                file_handles: FileHandleTable::new(),
                metadata_authority,
                space: SpaceGate::new(root_path, None),
            }),
            notify_tx: None,
            pending_notifies: PendingNotifies::default(),
            worker_handle: None,
            irq_fd,
            interrupt_status,
            checkpoint_state: None,
        })
    }

    /// The device for a configured share, with its host free-space reserve.
    pub fn for_share(share: &VirtioFsShare, irq_fd: RawFd, interrupt_status: Arc<AtomicU32>) -> Result<Self> {
        let mut device = Self::new(
            &share.tag,
            &share.host_path,
            share.read_only,
            share.metadata_authority.clone(),
            irq_fd,
            interrupt_status,
        )?;
        if let Some(processor) = &mut device.processor {
            processor.space = SpaceGate::new(processor.root_path.clone(), share.disk_reserve);
        }
        Ok(device)
    }
}

impl Drop for VirtioFsDevice {
    fn drop(&mut self) {
        self.reset();
        // A worker that died by itself left its handle behind.
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
    }
}

impl VirtioFsDevice {
    fn activate_fallible(&mut self, mem: GuestMemoryRef, queues: &[QueueConfig]) -> Result<()> {
        let hiprio_config = queues
            .first()
            .filter(|queue| queue.size > 0)
            .context("VirtioFS hiprio queue is unavailable for activation")?;
        let hiprio_queue = if hiprio_config.warm_restore {
            VirtQueue::new_restored_with_event_idx(
                mem.clone(),
                hiprio_config.desc_addr,
                hiprio_config.driver_addr,
                hiprio_config.device_addr,
                hiprio_config.size,
                hiprio_config.event_idx,
            )
        } else {
            VirtQueue::new_with_event_idx(
                mem.clone(),
                hiprio_config.desc_addr,
                hiprio_config.driver_addr,
                hiprio_config.device_addr,
                hiprio_config.size,
                hiprio_config.event_idx,
            )
        };
        let request_config = queues
            .get(1)
            .filter(|queue| queue.size > 0)
            .context("VirtioFS request queue is unavailable for activation")?;
        let request_queue = if request_config.warm_restore {
            VirtQueue::new_restored_with_event_idx(
                mem.clone(),
                request_config.desc_addr,
                request_config.driver_addr,
                request_config.device_addr,
                request_config.size,
                request_config.event_idx,
            )
        } else {
            VirtQueue::new_with_event_idx(
                mem.clone(),
                request_config.desc_addr,
                request_config.driver_addr,
                request_config.device_addr,
                request_config.size,
                request_config.event_idx,
            )
        };

        let processor = self
            .processor
            .take()
            .context("VirtioFS processor is unavailable for activation")?;
        let (notify_tx, notify_rx) = mpsc::channel();
        self.pending_notifies = PendingNotifies::default();
        let pending = Arc::clone(&self.pending_notifies);
        let irq_fd = self.irq_fd;
        let interrupt_status = Arc::clone(&self.interrupt_status);
        let commands = (notify_tx.clone(), notify_rx);
        let handle = std::thread::Builder::new()
            .name("virtio-fs-worker".into())
            .spawn(move || {
                worker_loop(
                    processor,
                    request_queue,
                    hiprio_queue,
                    mem,
                    WorkerInbox::new(commands, pending),
                    irq_fd,
                    interrupt_status,
                )
            })
            .context("spawn virtio-fs worker")?;
        self.notify_tx = Some(notify_tx);
        self.worker_handle = Some(handle);
        debug!(event_name = "virtio.fs.activate", "virtio-fs device activated");
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// VirtioDevice trait impl
// ---------------------------------------------------------------------------

impl VirtioDevice for VirtioFsDevice {
    fn device_type(&self) -> u32 {
        VIRTIO_ID_FS
    }
    fn features(&self) -> u64 {
        VIRTIO_F_VERSION_1 | VIRTIO_RING_F_EVENT_IDX
    }
    fn queue_max_sizes(&self) -> &[u16] {
        &[QUEUE_SIZE, QUEUE_SIZE]
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        for (i, byte) in data.iter_mut().enumerate() {
            let co = offset as usize + i;
            if co < TAG_LEN {
                *byte = self.tag[co];
            } else if co < TAG_LEN + 4 {
                *byte = 1u32.to_le_bytes()[co - TAG_LEN];
            } else {
                *byte = 0;
            }
        }
    }

    fn write_config(&self, _offset: u64, _data: &[u8]) {}

    fn activate(&mut self, mem: GuestMemoryRef, queues: &[QueueConfig]) {
        if let Err(error) = self.activate_fallible(mem, queues) {
            warn!(
                event_name = "virtio.fs.activate_failed",
                error = format!("{error:#}"),
                "virtio-fs activation failed"
            );
        }
    }

    fn restore_activate(&mut self, mem: GuestMemoryRef, queues: &[QueueConfig]) -> Result<()> {
        self.activate_fallible(mem, queues)
    }

    fn queue_notify(&mut self, queue_index: u32) -> bool {
        trace!(
            event_name = "virtio.fs.queue_notify",
            queue_index,
            "virtio-fs queue notified"
        );
        let already_pending = self
            .pending_notifies
            .get(queue_index as usize)
            .is_none_or(|pending| pending.swap(true, Ordering::SeqCst));
        if already_pending {
            return false;
        }
        let send_failed = self
            .notify_tx
            .as_ref()
            .is_some_and(|tx| tx.send(WorkerCommand::Notify(queue_index)).is_err());
        if send_failed {
            warn!(
                event_name = "virtio.fs.queue_notify_failed",
                queue_index, "virtio-fs worker unavailable; notification dropped"
            );
            self.notify_tx = None;
        }
        false
    }

    fn reset(&mut self) {
        let Some(tx) = self.notify_tx.take() else {
            return;
        };
        let (done_tx, done_rx) = mpsc::channel();
        let _ = tx.send(WorkerCommand::Stop { done: done_tx });
        drop(tx);
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
        match done_rx.recv() {
            Ok(processor) => {
                self.processor = Some(processor);
                debug!(event_name = "virtio.fs.reset", "virtio-fs device reset; worker stopped");
            }
            Err(_) => warn!(
                event_name = "virtio.fs.reset_lost_processor",
                "virtio-fs worker exited without returning its processor; device cannot re-activate"
            ),
        }
    }

    fn quiesce(&mut self) -> Result<()> {
        let Some(tx) = self.notify_tx.as_ref() else {
            let processor = self
                .processor
                .as_mut()
                .context("VirtioFS processor is unavailable for checkpoint")?;
            self.checkpoint_state = Some(processor.encode_checkpoint_with_tag(self.tag)?);
            return Ok(());
        };
        let (done_tx, done_rx) = mpsc::channel();
        tx.send(WorkerCommand::Checkpoint {
            tag: self.tag,
            done: done_tx,
        })
        .context("send virtio-fs quiesce command")?;
        self.checkpoint_state = Some(
            done_rx
                .recv_timeout(Duration::from_secs(2))
                .context("wait for virtio-fs quiesce")??,
        );
        Ok(())
    }

    fn checkpoint_state(&mut self) -> Result<Vec<u8>> {
        if let Some(state) = self.checkpoint_state.as_ref() {
            return Ok(state.clone());
        }
        let processor = self
            .processor
            .as_mut()
            .context("VirtioFS must be quiesced before checkpoint state is read")?;
        processor.encode_checkpoint_with_tag(self.tag)
    }

    fn restore_checkpoint_state(&mut self, encoded: &[u8]) -> Result<()> {
        ensure!(
            self.notify_tx.is_none() && self.worker_handle.is_none(),
            "cannot restore VirtioFS backend state after activation"
        );
        let snapshot = VirtioFsBackendSnapshot::decode(encoded)?;
        ensure!(snapshot.tag == self.tag, "VirtioFS checkpoint tag identity mismatch");
        let current = self
            .processor
            .as_ref()
            .context("VirtioFS processor is unavailable for restore")?;
        ensure!(
            snapshot.read_only == current.read_only,
            "VirtioFS checkpoint read-only identity mismatch"
        );
        let restored = FuseProcessor::restore_snapshot(
            &current.root_path,
            current.read_only,
            current.metadata_authority.clone(),
            current.space.reserve(),
            &snapshot,
        )?;
        self.processor = Some(restored);
        self.checkpoint_state = Some(encoded.to_vec());
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
#[path = "tests/budgets.rs"]
mod budget_tests;
#[cfg(test)]
#[path = "tests/containment.rs"]
mod containment_tests;
#[cfg(test)]
#[path = "tests/hostile.rs"]
mod hostile_tests;
#[cfg(test)]
#[path = "tests/metadata.rs"]
mod metadata_tests;
#[cfg(test)]
#[path = "tests/open_deleted.rs"]
mod open_deleted_tests;
#[cfg(test)]
#[path = "tests/ownership.rs"]
mod ownership_tests;
#[cfg(test)]
#[path = "tests/random_requests.rs"]
mod random_request_tests;
#[cfg(test)]
#[path = "tests/read_only.rs"]
mod read_only_tests;
#[cfg(test)]
#[path = "tests/read_pool.rs"]
mod read_pool_tests;
#[cfg(test)]
#[path = "tests/reset.rs"]
mod reset_tests;
#[cfg(test)]
#[path = "tests/space.rs"]
mod space_tests;
#[cfg(test)]
mod tests;
