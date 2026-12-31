//! Threads for the reads that wait on the host disk.
//!
//! The FUSE worker answers what the host page cache holds. A read that misses
//! it would stop every other request on the share for a disk round trip, so it
//! runs here. Threads start on demand: a share read from the cache has none.

use std::os::fd::AsFd as _;
use std::sync::{Mutex, PoisonError};

use capsem_foundation::unix::fd;

use super::*;

/// Reads in flight per share, and so also buffers of `MAX_READ_SIZE`.
pub(super) const MAX_READS: usize = 32;

/// A read the host page cache could not answer whole.
pub(super) struct UncachedRead {
    pub(super) file: std::fs::File,
    pub(super) offset: u64,
    pub(super) size: usize,
    pub(super) unique: u64,
}

impl UncachedRead {
    /// Answer it, waiting for the disk.
    pub(super) fn wait_into(&self, response: &mut Vec<u8>) {
        read_reply(self.unique, self.size, response, |bytes| {
            Some(fd::read_at(self.file.as_fd(), bytes, self.offset))
        });
    }
}

pub(super) struct Job {
    read: UncachedRead,
    chain: DescriptorChain,
}

pub(super) struct ReadPool {
    mem: GuestMemoryRef,
    jobs: Option<mpsc::Sender<Job>>,
    pub(super) pending: Arc<Mutex<mpsc::Receiver<Job>>>,
    /// The worker's own commands, so one blocking receive covers both.
    worker: mpsc::Sender<WorkerCommand>,
    threads: Vec<std::thread::JoinHandle<()>>,
    in_flight: usize,
}

impl ReadPool {
    pub(super) fn new(mem: GuestMemoryRef, worker: mpsc::Sender<WorkerCommand>) -> Self {
        let (jobs, pending) = mpsc::channel();
        Self {
            mem,
            jobs: Some(jobs),
            pending: Arc::new(Mutex::new(pending)),
            worker,
            threads: Vec::new(),
            in_flight: 0,
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        self.in_flight == 0
    }

    /// Whether another read can be taken. If not, the worker reads it itself,
    /// so neither a busy guest nor a host out of threads grows a backlog.
    pub(super) fn has_room(&mut self) -> bool {
        if self.in_flight == MAX_READS {
            return false;
        }
        if self.in_flight == self.threads.len() {
            match self.spawn() {
                Ok(thread) => self.threads.push(thread),
                Err(error) => {
                    warn!(event_name = "virtio.fs.read_thread_failed", %error, "virtio-fs could not start a read thread");
                    return false;
                }
            }
        }
        true
    }

    fn spawn(&self) -> std::io::Result<std::thread::JoinHandle<()>> {
        let (mem, worker, pending) = (self.mem.clone(), self.worker.clone(), Arc::clone(&self.pending));
        std::thread::Builder::new()
            .name("virtio-fs-read".into())
            .spawn(move || loop {
                // The lock is held only to take a job, never to run one.
                let job = pending.lock().unwrap_or_else(PoisonError::into_inner).recv();
                let Ok(Job { read, chain }) = job else { return };
                let mut response = Vec::new();
                read.wait_into(&mut response);
                let written = write_response(&mem, &chain, &response);
                if worker
                    .send(WorkerCommand::ReadDone {
                        head: chain.head,
                        written,
                    })
                    .is_err()
                {
                    return;
                }
            })
    }

    /// Call only after `has_room`.
    pub(super) fn submit(&mut self, read: UncachedRead, chain: DescriptorChain) {
        let jobs = self.jobs.as_ref().expect("the job channel is open until drop");
        jobs.send(Job { read, chain })
            .expect("the pool holds the receiving end");
        self.in_flight += 1;
    }

    pub(super) fn finished(&mut self) {
        self.in_flight -= 1;
    }
}

impl Drop for ReadPool {
    /// The threads write to guest memory, so none may outlive the worker.
    fn drop(&mut self) {
        self.jobs = None;
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Write the reply to a read of up to `size` bytes, from what `read` stores
/// after the header. False, with no reply, if `read` has no answer yet.
pub(super) fn read_reply(
    unique: u64,
    size: usize,
    response: &mut Vec<u8>,
    read: impl FnOnce(&mut [u8]) -> Option<std::io::Result<usize>>,
) -> bool {
    let header_len = std::mem::size_of::<FuseOutHeader>();
    response.resize(header_len + size, 0);
    let Some(result) = read(&mut response[header_len..]) else {
        return false;
    };
    let (len, error) = match result {
        Ok(len) => (len, 0),
        Err(error) => (0, -fuse::io_error_to_errno(&error)),
    };
    response.truncate(header_len + len);
    let header = FuseOutHeader {
        len: response.len() as u32,
        error,
        unique,
    };
    response[..header_len].copy_from_slice(fuse::as_bytes(&header));
    true
}
