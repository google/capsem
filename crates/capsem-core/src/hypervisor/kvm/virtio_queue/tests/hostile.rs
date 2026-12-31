//! Rings a driver never writes: the device answers with a bounded amount of
//! work and touches nothing outside the ring it was given.

use super::*;

/// Chains one drain may take when the driver is not adding more.
fn drain(queue: &mut VirtQueue) -> usize {
    std::iter::from_fn(|| queue.pop_or_enable_notification()).count()
}

#[test]
fn an_available_index_past_the_ring_offers_nothing() {
    for event_idx in [false, true] {
        for ahead in [17u16, 256, 0x7fff, u16::MAX] {
            let (mem, desc, avail, used) = setup_queue(16);
            write_avail_idx(&mem, avail, ahead);
            let mut queue = VirtQueue::new_with_event_idx(mem.clone_ref(RAM_BASE), desc, avail, used, 16, event_idx);
            assert_eq!(drain(&mut queue), 0, "index {ahead} is not a full ring of 16");
        }
    }
}

#[test]
fn a_full_ring_is_served_across_the_index_wrap() {
    let (mem, desc, avail, used) = setup_queue(16);
    let start = u16::MAX - 5;
    write_used_idx(&mem, used, start);
    write_avail_idx(&mem, avail, start.wrapping_add(16));
    let mut queue = VirtQueue::new(mem.clone_ref(RAM_BASE), desc, avail, used, 16);
    assert_eq!(drain(&mut queue), 16);
}

mod random_rings {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    proptest! {
        #![proptest_config(ProptestConfig {
            rng_seed: RngSeed::Fixed(0x0ca9_5e81),
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// Whatever bytes the three rings hold, one drain ends within a ring
        /// of chains, no chain is longer than the ring, and the bytes after
        /// the used ring stay as they were.
        #[test]
        fn a_ring_of_random_bytes_costs_at_most_one_ring_of_work(
            bytes in proptest::collection::vec(any::<u8>(), 16 * 16 + 6 + 16 * 2 + 6 + 16 * 8),
            event_idx in any::<bool>(),
        ) {
            let (mem, desc, avail, used) = setup_queue(16);
            mem.write_at(desc - RAM_BASE, &bytes).unwrap();
            let after = used - RAM_BASE + 6 + 16 * 8;
            mem.write_at(after, &[0xa5; 64]).unwrap();
            let mut queue = VirtQueue::new_with_event_idx(mem.clone_ref(RAM_BASE), desc, avail, used, 16, event_idx);
            let mut chains = 0;
            while let Some(chain) = queue.pop_or_enable_notification() {
                chains += 1;
                prop_assert!(chains <= 16, "one drain replayed the ring");
                prop_assert!(chain.descriptors.len() <= 16);
                queue.push_used(chain.head, u32::MAX);
            }
            queue.prepare_kick();
            let mut tail = [0; 64];
            mem.read_at(after, &mut tail).unwrap();
            prop_assert_eq!(tail, [0xa5; 64]);
        }
    }
}
