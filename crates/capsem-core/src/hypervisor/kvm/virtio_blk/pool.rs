//! Threads for the requests that wait on the host disk.
//!
//! The queue worker answers everything the host page cache can serve. A read
//! that misses the cache, or a flush, would stop it for a whole disk round
//! trip, so those run here and the host sees as many requests in flight as the
//! guest sent. Threads start on demand: an idle disk has none.

use std::sync::Mutex;

use super::*;

/// Host requests in flight per disk. Network storage needs depth to be fast.
const MAX_THREADS: usize = 32;

type Work = Box<dyn FnOnce(&std::fs::File, &GuestMemoryRef) -> u8 + Send>;

/// What the guest needs back once the work is done.
pub(super) struct PoolRequest {
    pub head: u16,
    pub type_: u32,
    pub total_data: u32,
    pub status_addr: u64,
    pub started: Instant,
}

pub(super) struct BlockPool {
    file: Arc<std::fs::File>,
    mem: GuestMemoryRef,
    /// The worker's own notify eventfd, so one blocking read covers both the
    /// guest's requests and the finished ones.
    wake_fd: Arc<OwnedFd>,
    jobs: Option<mpsc::Sender<(PoolRequest, Work)>>,
    pending: Arc<Mutex<mpsc::Receiver<(PoolRequest, Work)>>>,
    done_tx: mpsc::Sender<(PoolRequest, u8)>,
    done: mpsc::Receiver<(PoolRequest, u8)>,
    threads: Vec<std::thread::JoinHandle<()>>,
    in_flight: usize,
}

impl BlockPool {
    pub(super) fn new(file: &std::fs::File, mem: &GuestMemoryRef, notify_fd: RawFd) -> std::io::Result<Self> {
        let (jobs, pending) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        Ok(Self {
            file: Arc::new(file.try_clone()?),
            mem: mem.clone(),
            wake_fd: Arc::new(dup_owned_fd(notify_fd)?),
            jobs: Some(jobs),
            pending: Arc::new(Mutex::new(pending)),
            done_tx,
            done,
            threads: Vec::new(),
            in_flight: 0,
        })
    }

    pub(super) fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Whether another request can be taken. A guest that reuses descriptors
    /// still in flight must not grow the backlog without limit, and a host that
    /// refuses threads leaves the worker to do the work itself.
    pub(super) fn has_room(&mut self) -> bool {
        if self.in_flight >= usize::from(QUEUE_SIZE) {
            return false;
        }
        if self.in_flight >= self.threads.len() && self.threads.len() < MAX_THREADS {
            match self.spawn() {
                Ok(thread) => self.threads.push(thread),
                Err(error) => tracing::warn!(
                    event_name = "virtio.blk.pool_thread_failed",
                    %error,
                    threads = self.threads.len(),
                    "virtio-blk could not start another disk thread"
                ),
            }
        }
        !self.threads.is_empty()
    }

    fn spawn(&self) -> std::io::Result<std::thread::JoinHandle<()>> {
        let (file, mem) = (Arc::clone(&self.file), self.mem.clone());
        let (pending, done) = (Arc::clone(&self.pending), self.done_tx.clone());
        let wake_fd = Arc::clone(&self.wake_fd);
        std::thread::Builder::new()
            .name("virtio-blk-io".into())
            .spawn(move || loop {
                // The lock is held only to take a job, never to run one.
                let job = pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).recv();
                let Ok((request, work)) = job else { return };
                let status = work(&file, &mem);
                if done.send((request, status)).is_err() {
                    return;
                }
                if let Err(error) = write_eventfd(wake_fd.as_raw_fd()) {
                    tracing::warn!(
                        event_name = "virtio.blk.pool_wake_failed",
                        %error,
                        "virtio-blk could not report a finished request"
                    );
                }
            })
    }

    /// Run `work` on a pool thread. Call only after `has_room`.
    pub(super) fn submit(
        &mut self,
        request: PoolRequest,
        work: impl FnOnce(&std::fs::File, &GuestMemoryRef) -> u8 + Send + 'static,
    ) {
        let operation = request_operation_label(request.type_);
        let jobs = self.jobs.as_ref().expect("the job channel is open until drop");
        jobs.send((request, Box::new(work)))
            .expect("the pool holds the receiving end");
        self.in_flight += 1;
        ::metrics::counter!(metric::ASYNC_SUBMISSIONS_TOTAL, "operation" => operation).increment(1);
        ::metrics::histogram!(metric::ASYNC_IN_FLIGHT).record(self.in_flight as f64);
    }

    /// Hand finished requests back to the guest. The caller publishes them.
    pub(super) fn reap(&mut self, queue: &mut VirtQueue) -> u32 {
        let mut reaped = 0;
        while let Ok((request, status)) = self.done.try_recv() {
            self.in_flight -= 1;
            emit_request_metrics(request.type_, request.total_data, status, request.started.elapsed());
            ::metrics::counter!(
                metric::ASYNC_COMPLETIONS_TOTAL,
                "operation" => request_operation_label(request.type_),
                "status" => request_status_label(status),
            )
            .increment(1);
            VirtioBlockDevice::write_status(&self.mem, request.status_addr, status);
            queue.push_used_deferred(request.head, used_len(request.type_, status, request.total_data));
            reaped += 1;
        }
        reaped
    }
}

impl Drop for BlockPool {
    /// The threads write to guest memory, so none may outlive the worker.
    fn drop(&mut self) {
        self.jobs = None;
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
