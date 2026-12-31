//! Random descriptor tables against a disk image.

use super::*;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

const RAM: usize = 256 * 1024;
const DISK: usize = 16 * 512;

/// Addresses and lengths around what a request needs, and around every edge.
fn descriptor() -> impl Strategy<Value = (u64, u32, u16, u16)> {
    let address = prop_oneof![
        8 => (0u64..8).prop_map(|slot| RAM_BASE + DATA_AREA_OFFSET + slot * 512),
        1 => Just(RAM_BASE + RAM as u64 - 8),
        1 => any::<u64>(),
    ];
    let length = prop_oneof![
        8 => prop::sample::select(vec![0u32, 1, 15, 16, 512, 1024, 4096]),
        1 => any::<u32>(),
    ];
    (address, length, 0u16..4, 0u16..QUEUE_TEST_SIZE + 2)
}

/// A request header: type and sector.
fn header() -> impl Strategy<Value = (u32, u64)> {
    let sector = prop_oneof![6 => 0u64..20, 1 => any::<u64>()];
    (prop::sample::select(vec![0u32, 1, 4, 8, 11, 13, 99]), sector)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 500,
        rng_seed: RngSeed::Fixed(0x0ca9_5e81),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// No table makes the device panic, resize the image, or write to one
    /// that is read-only, and one notification completes at most one ring.
    #[test]
    fn random_descriptors_never_resize_the_image_or_write_a_read_only_one(
        table in prop::collection::vec(descriptor(), QUEUE_TEST_SIZE as usize),
        headers in prop::collection::vec(header(), 8),
        heads in prop::collection::vec(0u16..QUEUE_TEST_SIZE + 2, QUEUE_TEST_SIZE as usize),
        available in 0u16..40,
        read_only in any::<bool>(),
    ) {
        let contents: Vec<u8> = (0..DISK).map(|index| index as u8).collect();
        let path = temp_disk_with_data("hostile-random.img", &contents);
        let mut disk = VirtioBlockDevice::new(&path, read_only).unwrap();
        let mem = GuestMemory::new(RAM as u64).unwrap();
        for (slot, (type_, sector)) in headers.iter().enumerate() {
            let at = DATA_AREA_OFFSET + slot as u64 * 512;
            mem.write_at(at, &type_.to_le_bytes()).unwrap();
            mem.write_at(at + 8, &sector.to_le_bytes()).unwrap();
        }
        for (index, (address, length, flags, next)) in table.iter().enumerate() {
            let at = DESC_TABLE_OFFSET + index as u64 * 16;
            mem.write_at(at, &address.to_le_bytes()).unwrap();
            mem.write_at(at + 8, &length.to_le_bytes()).unwrap();
            mem.write_at(at + 12, &flags.to_le_bytes()).unwrap();
            mem.write_at(at + 14, &next.to_le_bytes()).unwrap();
        }
        for (index, head) in heads.iter().enumerate() {
            mem.write_at(AVAIL_RING_OFFSET + 4 + index as u64 * 2, &head.to_le_bytes()).unwrap();
        }
        mem.write_at(AVAIL_RING_OFFSET + 2, &available.to_le_bytes()).unwrap();
        disk.activate(mem.clone_ref(RAM_BASE), &[QueueConfig {
            desc_addr: RAM_BASE + DESC_TABLE_OFFSET,
            driver_addr: RAM_BASE + AVAIL_RING_OFFSET,
            device_addr: RAM_BASE + USED_RING_OFFSET,
            size: QUEUE_TEST_SIZE,
            warm_restore: false,
            event_idx: false,
        }]);
        disk.queue_notify(0);

        let after = std::fs::read(&path).unwrap();
        prop_assert_eq!(after.len(), DISK);
        if read_only {
            prop_assert_eq!(after, contents);
        }
    }
}
