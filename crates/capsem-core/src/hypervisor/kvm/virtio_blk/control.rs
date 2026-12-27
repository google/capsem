//! Requests that move no file data: identify the disk and flush it.

use super::*;

impl VirtioBlockDevice {
    /// Process a get-ID request: copy device_id to guest buffer.
    pub(super) fn process_get_id(
        mem: &GuestMemoryRef,
        device_id: &[u8; VIRTIO_BLK_ID_LEN],
        data_descs: &[(u64, u32)],
    ) -> u8 {
        if let Some(&(gpa, len)) = data_descs.first() {
            let copy_len = (len as usize).min(VIRTIO_BLK_ID_LEN);
            if copy_len == 0 {
                return VIRTIO_BLK_S_OK;
            }
            if let Some(host_ptr) = mem.gpa_range_to_host(gpa, copy_len as u64) {
                let buf = unsafe { std::slice::from_raw_parts_mut(host_ptr, copy_len) };
                buf.copy_from_slice(&device_id[..copy_len]);
            } else {
                return VIRTIO_BLK_S_IOERR;
            }
        }

        VIRTIO_BLK_S_OK
    }

    /// Make every completed write durable on the host before answering.
    pub(super) fn process_flush(file: &std::fs::File, read_only: bool) -> u8 {
        if read_only {
            return VIRTIO_BLK_S_UNSUPP;
        }
        match file.sync_data() {
            Ok(()) => VIRTIO_BLK_S_OK,
            Err(error) => {
                log_block_ioerr("flush", 0, 0, "host_fdatasync", Some(&error));
                VIRTIO_BLK_S_IOERR
            }
        }
    }
}
