use super::*;

fn flush(h: &mut TestHarness) -> u8 {
    h.setup_request(VIRTIO_BLK_T_FLUSH, 0, 0, false);
    h.dev.queue_notify(0);
    h.read_status(DATA_AREA_OFFSET + REQ_HEADER_SIZE as u64)
}

#[test]
fn a_writable_disk_offers_flush_and_answers_it() {
    let path = temp_disk("flush.img", 4096);
    let mut h = TestHarness::new(&path, false);
    assert_ne!(h.dev.features() & VIRTIO_BLK_F_FLUSH, 0);
    assert_eq!(flush(&mut h), VIRTIO_BLK_S_OK);
}

#[test]
fn a_read_only_disk_neither_offers_nor_accepts_flush() {
    let path = temp_disk("flush-ro.img", 4096);
    let mut h = TestHarness::new(&path, true);
    assert_eq!(h.dev.features() & VIRTIO_BLK_F_FLUSH, 0);
    assert_eq!(flush(&mut h), VIRTIO_BLK_S_UNSUPP);
}

/// A pipe cannot be synced, so success would mean the host was never asked.
#[test]
fn a_failed_host_sync_reaches_the_guest() {
    let (_reader, writer) = std::io::pipe().unwrap();
    let file = std::fs::File::from(std::os::fd::OwnedFd::from(writer));
    assert_eq!(VirtioBlockDevice::process_flush(&file, false), VIRTIO_BLK_S_IOERR);
}

#[test]
fn block_get_id() {
    let path = temp_disk("getid-test.img", 512);
    let mut h = TestHarness::new(&path, false);

    h.setup_request(VIRTIO_BLK_T_GET_ID, 0, VIRTIO_BLK_ID_LEN as u32, true);
    h.dev.queue_notify(0);

    let data_offset = DATA_AREA_OFFSET + REQ_HEADER_SIZE as u64;
    let id_bytes = h.read_bytes(data_offset, VIRTIO_BLK_ID_LEN);
    assert_eq!(&id_bytes[..13], b"getid-test.im");

    let status_offset = data_offset + VIRTIO_BLK_ID_LEN as u64;
    assert_eq!(h.read_status(status_offset), VIRTIO_BLK_S_OK);
}
