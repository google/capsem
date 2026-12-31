//! Requests and notifications no Linux driver sends. Each may fail, but may
//! not cost the host more than the request it is.

use super::tests::{temp_share, test_device};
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
