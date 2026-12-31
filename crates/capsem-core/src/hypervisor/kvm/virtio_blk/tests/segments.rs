//! Requests whose data is scattered over guest memory.

use super::*;

const RINGS: [u64; 3] = [0, 8192, 12288];
const PAGE: u64 = 4096;
const SCATTERED: u64 = 64 * 1024;
const HEADER: u64 = SCATTERED - PAGE;
const STATUS: u64 = HEADER + REQ_HEADER_SIZE as u64;

/// A disk whose ring is as large as the device allows, as Linux sets it up.
struct FullRing {
    dev: VirtioBlockDevice,
    mem: GuestMemory,
}

impl FullRing {
    fn new(path: &std::path::Path) -> Self {
        let mem = GuestMemory::new(4 * 1024 * 1024).unwrap();
        let mut dev = VirtioBlockDevice::new(path, false).unwrap();
        let [desc, driver, device] = RINGS.map(|offset| RAM_BASE + offset);
        dev.activate(
            mem.clone_ref(RAM_BASE),
            &[QueueConfig {
                desc_addr: desc,
                driver_addr: driver,
                device_addr: device,
                size: QUEUE_SIZE,
                warm_restore: false,
                event_idx: false,
            }],
        );
        Self { dev, mem }
    }

    fn describe(&self, index: u16, addr: u64, len: u32, flags: u16) {
        let mut desc = [0u8; 16];
        desc[0..8].copy_from_slice(&addr.to_le_bytes());
        desc[8..12].copy_from_slice(&len.to_le_bytes());
        desc[12..14].copy_from_slice(&flags.to_le_bytes());
        desc[14..16].copy_from_slice(&(index + 1).to_le_bytes());
        self.mem.write_at(RINGS[0] + u64::from(index) * 16, &desc).unwrap();
    }

    /// Submit one request over `segments` and return its status byte.
    fn submit(&mut self, type_: u32, segments: &[(u64, u32)]) -> u8 {
        let mut header = [0u8; REQ_HEADER_SIZE];
        header[0..4].copy_from_slice(&type_.to_le_bytes());
        self.mem.write_at(HEADER, &header).unwrap();
        self.mem.write_at(STATUS, &[0xFF]).unwrap();
        self.describe(0, RAM_BASE + HEADER, REQ_HEADER_SIZE as u32, VRING_DESC_F_NEXT);
        let direction = if type_ == VIRTIO_BLK_T_IN {
            VRING_DESC_F_WRITE
        } else {
            0
        };
        for (index, &(addr, len)) in (1..).zip(segments) {
            self.describe(index, addr, len, VRING_DESC_F_NEXT | direction);
        }
        self.describe(segments.len() as u16 + 1, RAM_BASE + STATUS, 1, VRING_DESC_F_WRITE);

        let mut used = [0u8; 2];
        self.mem.read_at(RINGS[2] + 2, &mut used).unwrap();
        self.mem
            .write_at(RINGS[1] + 4 + u64::from(u16::from_le_bytes(used)) * 2, &[0, 0])
            .unwrap();
        self.mem
            .write_at(RINGS[1] + 2, &(u16::from_le_bytes(used) + 1).to_le_bytes())
            .unwrap();
        self.dev.queue_notify(0);
        let mut status = [0u8; 1];
        self.mem.read_at(STATUS, &mut status).unwrap();
        status[0]
    }
}

/// Every other page, so no two segments are neighbours in guest memory.
fn scattered(count: u32) -> Vec<(u64, u32)> {
    (0..u64::from(count))
        .map(|page| (RAM_BASE + SCATTERED + page * 2 * PAGE, PAGE as u32))
        .collect()
}

fn offered_segments(dev: &VirtioBlockDevice) -> u32 {
    let mut seg_max = [0u8; 4];
    dev.read_config(12, &mut seg_max);
    u32::from_le_bytes(seg_max)
}

/// Without this Linux assumes one segment and sends one request per page.
#[test]
fn the_guest_is_told_how_many_segments_fit_in_a_request() {
    for read_only in [false, true] {
        let path = temp_disk("segments-offer.img", 512);
        let dev = VirtioBlockDevice::new(&path, read_only).unwrap();
        assert_ne!(dev.features() & VIRTIO_BLK_F_SEG_MAX, 0);
        assert_eq!(offered_segments(&dev) + 2, u32::from(dev.queue_max_sizes()[0]));
    }
}

#[test]
fn the_largest_offered_request_is_written_and_read_whole() {
    let path = temp_disk("segments-full.img", (u64::from(MAX_DATA_SEGMENTS) * PAGE) as usize);
    let mut disk = FullRing::new(&path);
    let segments = scattered(offered_segments(&disk.dev));
    let page_of = |index: usize| vec![index as u8 ^ 0xA5; PAGE as usize];
    for (index, &(addr, _)) in segments.iter().enumerate() {
        disk.mem.write_at(addr - RAM_BASE, &page_of(index)).unwrap();
    }

    assert_eq!(disk.submit(VIRTIO_BLK_T_OUT, &segments), VIRTIO_BLK_S_OK);
    let written = std::fs::read(&path).unwrap();
    for (index, page) in written.chunks(PAGE as usize).enumerate() {
        assert_eq!(page, page_of(index), "page {index} on the host");
        disk.mem
            .write_at(segments[index].0 - RAM_BASE, &[0; PAGE as usize])
            .unwrap();
    }

    assert_eq!(disk.submit(VIRTIO_BLK_T_IN, &segments), VIRTIO_BLK_S_OK);
    let mut page = vec![0u8; PAGE as usize];
    for (index, &(addr, _)) in segments.iter().enumerate() {
        disk.mem.read_at(addr - RAM_BASE, &mut page).unwrap();
        assert_eq!(page, page_of(index), "page {index} in the guest");
    }
}

/// The last segment decides as much as the first: nothing may reach the disk.
#[test]
fn one_segment_outside_guest_memory_refuses_the_whole_request() {
    let path = temp_disk("segments-escape.img", (u64::from(MAX_DATA_SEGMENTS) * PAGE) as usize);
    let mut disk = FullRing::new(&path);
    let mut segments = scattered(MAX_DATA_SEGMENTS);
    for &(addr, _) in &segments {
        disk.mem.write_at(addr - RAM_BASE, &[0xEE; PAGE as usize]).unwrap();
    }
    segments.last_mut().unwrap().0 = RAM_BASE + 4 * 1024 * 1024 - 512;

    assert_eq!(disk.submit(VIRTIO_BLK_T_OUT, &segments), VIRTIO_BLK_S_IOERR);
    assert_eq!(disk.submit(VIRTIO_BLK_T_IN, &segments), VIRTIO_BLK_S_IOERR);
    assert!(std::fs::read(&path).unwrap().iter().all(|&byte| byte == 0));
}
