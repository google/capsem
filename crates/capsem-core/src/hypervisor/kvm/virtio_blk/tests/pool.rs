use std::sync::Barrier;

use super::*;

fn wait_until_idle(h: &mut TestHarness) {
    write_eventfd(h.notify_raw_fd.unwrap()).unwrap();
    h.dev.quiesce().unwrap();
}

fn pool_for(h: &TestHarness) -> (BlockPool, OwnedFd) {
    let raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
    assert!(raw >= 0);
    let wake = unsafe { OwnedFd::from_raw_fd(raw) };
    let pool = BlockPool::new(&h.dev.file, h.dev.mem.as_ref().unwrap(), wake.as_raw_fd()).unwrap();
    (pool, wake)
}

fn request(head: u16) -> PoolRequest {
    PoolRequest {
        head,
        type_: VIRTIO_BLK_T_IN,
        total_data: 512,
        status_addr: RAM_BASE + DATA_AREA_OFFSET + u64::from(head),
        started: Instant::now(),
    }
}

/// Drop the file from the host page cache, so the next read misses.
fn evict(path: &std::path::Path) {
    let file = std::fs::File::open(path).unwrap();
    file.sync_all().unwrap();
    assert_eq!(
        unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) },
        0
    );
}

/// Every request waits for all the others, so this ends only if they overlap.
#[test]
fn slow_requests_run_at_the_same_time() {
    let path = temp_disk("pool-overlap.img", 512);
    let mut h = TestHarness::new(&path, true);
    let mut queue = h.dev.queue.take().unwrap();
    let (mut pool, wake) = pool_for(&h);
    let together = Arc::new(Barrier::new(8));

    for head in 0..8 {
        assert!(pool.has_room());
        let together = Arc::clone(&together);
        pool.submit(request(head), move |_, _| {
            together.wait();
            VIRTIO_BLK_S_OK
        });
    }
    assert_eq!(pool.in_flight(), 8);
    let mut reaped = 0;
    while reaped < 8 {
        read_eventfd(wake.as_raw_fd()).unwrap();
        reaped += pool.reap(&mut queue);
    }
    queue.flush_used();

    assert_eq!(pool.in_flight(), 0);
    assert_eq!(h.read_used_idx(), 8);
}

/// A guest can offer the same descriptors again before they are answered.
#[test]
fn the_backlog_is_bounded() {
    let path = temp_disk("pool-bound.img", 512);
    let h = TestHarness::new(&path, true);
    let (mut pool, _wake) = pool_for(&h);
    let gate = Arc::new(std::sync::RwLock::new(()));
    let closed = gate.write().unwrap();

    let mut accepted = 0;
    while pool.has_room() {
        let gate = Arc::clone(&gate);
        pool.submit(request(0), move |_, _| {
            drop(gate.read());
            VIRTIO_BLK_S_OK
        });
        accepted += 1;
    }
    drop(closed);
    assert_eq!(accepted, usize::from(QUEUE_SIZE));
}

/// The threads hold guest addresses, so the pool must not go before they do.
#[test]
fn dropping_the_pool_waits_for_its_requests() {
    let path = temp_disk("pool-drop.img", 512);
    let h = TestHarness::new(&path, true);
    let (mut pool, _wake) = pool_for(&h);
    let finished = Arc::new(AtomicU32::new(0));

    for head in 0..4 {
        assert!(pool.has_room());
        let finished = Arc::clone(&finished);
        pool.submit(request(head), move |_, _| {
            std::thread::sleep(Duration::from_millis(20));
            finished.fetch_add(1, Ordering::SeqCst);
            VIRTIO_BLK_S_OK
        });
    }
    drop(pool);
    assert_eq!(finished.load(Ordering::SeqCst), 4);
}

#[test]
fn an_uncached_read_returns_the_file_data() {
    let data: Vec<u8> = (0..512).map(|i| (i % 241) as u8).collect();
    let path = temp_disk_with_data("pool-cold.img", &data);
    let mut h = TestHarness::new_with_async_notify(&path, true);
    evict(&path);

    h.setup_request(VIRTIO_BLK_T_IN, 0, 512, true);
    wait_until_idle(&mut h);

    let data_offset = DATA_AREA_OFFSET + REQ_HEADER_SIZE as u64;
    assert_eq!(h.read_bytes(data_offset, 512), data);
    assert_eq!(h.read_status(data_offset + 512), VIRTIO_BLK_S_OK);
    assert_eq!(h.read_used_idx(), 1);
}

#[test]
fn a_flush_from_the_worker_is_answered() {
    let path = temp_disk("pool-flush.img", 512);
    let mut h = TestHarness::new_with_async_notify(&path, false);
    h.setup_request(VIRTIO_BLK_T_FLUSH, 0, 0, false);
    wait_until_idle(&mut h);
    assert_eq!(
        h.read_status(DATA_AREA_OFFSET + REQ_HEADER_SIZE as u64),
        VIRTIO_BLK_S_OK
    );
}

#[test]
fn an_invalid_read_is_refused_without_a_thread() {
    let path = temp_disk("pool-invalid.img", 512);
    let h = TestHarness::new(&path, true);
    let mem = h.dev.mem.as_ref().unwrap();
    let descs = [(RAM_BASE + DATA_AREA_OFFSET, 512)];
    let past_end = VirtioBlockDevice::process_cached_read(&h.dev.file, mem, 1, 1, &descs);
    assert_eq!(past_end, Some(VIRTIO_BLK_S_IOERR));
}

#[test]
fn pool_requests_are_counted() {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    let _guard = ::metrics::set_default_local_recorder(&recorder);
    let path = temp_disk("pool-metrics.img", 512);
    let mut h = TestHarness::new(&path, true);
    let mut queue = h.dev.queue.take().unwrap();
    let (mut pool, wake) = pool_for(&h);

    assert!(pool.has_room());
    pool.submit(request(0), |_, _| VIRTIO_BLK_S_OK);
    read_eventfd(wake.as_raw_fd()).unwrap();
    assert_eq!(pool.reap(&mut queue), 1);

    let snapshot = snapshotter.snapshot().into_vec();
    for name in [
        metric::ASYNC_SUBMISSIONS_TOTAL,
        metric::ASYNC_COMPLETIONS_TOTAL,
        metric::REQUESTS_TOTAL,
    ] {
        let total: u64 = snapshot
            .iter()
            .filter_map(|(key, _, _, value)| match value {
                DebugValue::Counter(count) if key.key().name() == name => Some(*count),
                _ => None,
            })
            .sum();
        assert_eq!(total, 1, "{name}");
    }
}
