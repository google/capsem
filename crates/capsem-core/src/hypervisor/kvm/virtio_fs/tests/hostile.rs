//! Requests and notifications no Linux driver sends. Each may fail, but may
//! not cost the host more than the request it is.

use super::tests::{
    build_request, lookup, make_header, open_dir, open_file, response_error, temp_share, test_device, test_processor,
};
use super::*;

#[test]
fn notifications_for_a_busy_worker_do_not_pile_up() {
    let mut device = test_device(&temp_share("hostile-notify"));
    let (tx, rx) = mpsc::channel();
    // Nothing receives, as while the worker serves a long request.
    device.notify_tx = Some(tx);
    for round in 0..10_000u32 {
        device.queue_notify(round % 2);
        device.queue_notify(round.wrapping_mul(7919).max(2));
    }
    let queued = rx.try_iter().count();
    assert!(queued <= 2, "{queued} messages wait for a worker with two queues");
}

#[test]
fn a_request_added_while_the_worker_drains_is_notified_again() {
    let mut device = test_device(&temp_share("hostile-notify-again"));
    let mem = crate::hypervisor::kvm::memory::GuestMemory::new(0x10000).unwrap();
    let base = crate::hypervisor::kvm::memory::RAM_BASE;
    let queue = |offset| QueueConfig {
        desc_addr: base + offset,
        driver_addr: base + offset + 0x100,
        device_addr: base + offset + 0x200,
        size: 8,
        warm_restore: false,
        event_idx: false,
    };
    device
        .activate_fallible(mem.clone_ref(base), &[queue(0), queue(0x1000)])
        .unwrap();
    // Each round adds one request and must see it answered.
    for round in 1..=50u16 {
        mem.write_at(0x1102, &round.to_le_bytes()).unwrap();
        device.queue_notify(1);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut used = [0; 2];
        while u16::from_le_bytes(used) != round {
            assert!(std::time::Instant::now() < deadline, "request {round} was never served");
            std::thread::yield_now();
            mem.read_at(0x1202, &mut used).unwrap();
        }
    }
}

#[test]
fn a_create_refused_for_want_of_a_handle_leaves_no_file() {
    let dir = temp_share("hostile-create-full");
    std::fs::write(dir.join("held"), b"kept").unwrap();
    let mut proc = test_processor(&dir);
    let held = lookup(&mut proc, 1, "held").unwrap();
    while open_file(&mut proc, held, libc::O_RDONLY as u32).is_ok() {}

    let create = FuseCreateIn {
        flags: libc::O_WRONLY as u32,
        mode: 0o644,
        umask: 0,
        open_flags: 0,
    };
    let body = [fuse::as_bytes(&create), b"new\0"].concat();
    let response = proc.handle_request(&build_request(&make_header(FUSE_CREATE, 1, 1), &body));
    assert_eq!(response_error(&response), -libc::EMFILE);
    assert!(!dir.join("new").exists());

    let truncate = (libc::O_WRONLY | libc::O_TRUNC) as u32;
    assert_eq!(open_file(&mut proc, held, truncate), Err(-libc::EMFILE));
    assert_eq!(std::fs::read(dir.join("held")).unwrap(), b"kept");
}

#[test]
fn a_directory_offset_past_any_listing_reads_as_the_end() {
    let mut proc = test_processor(&temp_share("hostile-readdir"));
    let fh = open_dir(&mut proc, 1).unwrap();
    for offset in [1 << 40, u64::MAX - 1, u64::MAX] {
        let read = FuseReadIn {
            fh,
            offset,
            size: 4096,
            read_flags: 0,
            lock_owner: 0,
            flags: 0,
            padding: 0,
        };
        let response = proc.handle_request(&build_request(&make_header(FUSE_READDIR, 1, 1), fuse::as_bytes(&read)));
        assert_eq!(response_error(&response), 0);
        assert_eq!(response.len(), std::mem::size_of::<FuseOutHeader>());
    }
}

#[test]
fn a_directory_the_host_replaced_with_a_file_does_not_block_the_checkpoint() {
    let dir = temp_share("hostile-replaced-directory");
    std::fs::create_dir(dir.join("d")).unwrap();
    std::fs::write(dir.join("d/child"), b"x").unwrap();
    let mut proc = test_processor(&dir);
    let parent = lookup(&mut proc, 1, "d").unwrap();
    lookup(&mut proc, parent, "child").unwrap();
    // The guest still caches both names when the host changes them.
    std::fs::remove_dir_all(dir.join("d")).unwrap();
    std::fs::write(dir.join("d"), b"a file now").unwrap();

    let encoded = proc.encode_checkpoint().unwrap();
    let mut restored = FuseProcessor::restore_checkpoint(&dir, false, &encoded).unwrap();
    assert!(lookup(&mut restored, 1, "d").is_ok());
}

#[test]
fn a_directory_the_host_replaced_during_the_suspend_does_not_block_the_resume() {
    let dir = temp_share("hostile-replaced-while-suspended");
    std::fs::create_dir(dir.join("d")).unwrap();
    std::fs::write(dir.join("d/child"), b"x").unwrap();
    let mut proc = test_processor(&dir);
    let parent = lookup(&mut proc, 1, "d").unwrap();
    let child = lookup(&mut proc, parent, "child").unwrap();
    let encoded = proc.encode_checkpoint().unwrap();
    std::fs::remove_dir_all(dir.join("d")).unwrap();
    std::fs::write(dir.join("d"), b"a file now").unwrap();

    let mut restored = FuseProcessor::restore_checkpoint(&dir, false, &encoded).unwrap();
    assert!(restored.inodes.get(child).is_none(), "the name no longer exists");
    assert!(lookup(&mut restored, 1, "d").is_ok());
}
