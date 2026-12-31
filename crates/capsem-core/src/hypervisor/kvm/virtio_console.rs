//! Virtio console device (type 3) for hvc0.
//!
//! Two queues: receiveq (host->guest) and transmitq (guest->host).
//! Backed by a pipe pair for integration with KvmSerialConsole.

use std::os::unix::io::{FromRawFd, RawFd};

use anyhow::{bail, Result};

use super::memory::GuestMemoryRef;
use super::serial::KvmSerialConsole;
use super::virtio_mmio::{QueueConfig, VirtioDevice};
use super::virtio_queue::VirtQueue;

/// Virtio console device ID.
const VIRTIO_ID_CONSOLE: u32 = 3;

/// Maximum queue size.
const QUEUE_SIZE: u16 = 256;

/// Most bytes copied for one guest request. Its descriptors can declare any
/// length inside guest RAM; copying gigabytes to the host on the vCPU thread,
/// under the transport lock, is not something console output needs. Longer
/// requests are truncated at the cap.
pub(super) const MAX_CONSOLE_TX_BYTES: usize = 64 * 1024;

/// Virtio console device backed by pipe I/O.
pub(super) struct VirtioConsoleDevice {
    /// Write end of the output pipe (guest output -> host reads).
    tx_fd: RawFd,
    transmitq: Option<VirtQueue>,
    mem: Option<GuestMemoryRef>,
}

impl VirtioConsoleDevice {
    /// Create a new virtio console device and its associated serial console.
    ///
    /// Returns (device, serial_console):
    /// - device: the VirtioDevice to register with MMIO transport
    /// - serial_console: the SerialConsole trait impl for the hypervisor handle
    pub fn new() -> Result<(Self, KvmSerialConsole)> {
        // Output pipe: guest writes -> host reads (broadcast)
        let (output_read_fd, output_write_fd) = make_pipe()?;

        // Input pipe: host writes -> guest reads
        let (input_read_fd, input_write_fd) = make_pipe()?;

        let device = Self {
            tx_fd: output_write_fd,
            transmitq: None,
            mem: None,
        };

        let console = KvmSerialConsole::new(output_read_fd, input_write_fd);

        // Close fds we don't need in this context
        // input_read_fd will be used when we implement receiveq processing
        // For now, we leak it (it stays open for the kernel to read from)
        let _ = input_read_fd;

        Ok((device, console))
    }
}

impl VirtioDevice for VirtioConsoleDevice {
    fn device_type(&self) -> u32 {
        VIRTIO_ID_CONSOLE
    }

    fn features(&self) -> u64 {
        // VIRTIO_F_VERSION_1 (bit 32) -- modern virtio
        1u64 << 32
    }

    fn queue_max_sizes(&self) -> &[u16] {
        &[QUEUE_SIZE, QUEUE_SIZE] // receiveq, transmitq
    }

    fn read_config(&self, _offset: u64, data: &mut [u8]) {
        // Minimal config: no multiport, no emerg_wr
        data.fill(0);
    }

    fn write_config(&self, _offset: u64, _data: &[u8]) {
        // No writable config
    }

    fn activate(&mut self, mem: GuestMemoryRef, queues: &[QueueConfig]) {
        if let Some(q) = queues.get(1).filter(|q| q.size > 0) {
            tracing::debug!(
                event_name = "virtio.console.activate",
                transmitq_size = q.size,
                transmitq_desc_addr = q.desc_addr,
                transmitq_driver_addr = q.driver_addr,
                transmitq_device_addr = q.device_addr,
                "virtio-console transmit queue activated"
            );
            self.transmitq = Some(if q.warm_restore {
                VirtQueue::new_restored(mem.clone(), q.desc_addr, q.driver_addr, q.device_addr, q.size)
            } else {
                VirtQueue::new(mem.clone(), q.desc_addr, q.driver_addr, q.device_addr, q.size)
            });
        }
        self.mem = Some(mem);
    }

    fn restore_activate(&mut self, mem: GuestMemoryRef, queues: &[QueueConfig]) -> Result<()> {
        self.activate(mem, queues);
        Ok(())
    }

    fn reset(&mut self) {
        self.transmitq = None;
        self.mem = None;
    }

    fn queue_notify(&mut self, queue_index: u32) -> bool {
        let mut completed = false;
        if queue_index == 1 {
            let Some(mem) = self.mem.as_ref() else {
                return false;
            };
            let Some(queue) = self.transmitq.as_mut() else {
                return false;
            };
            while let Some(chain) = queue.pop() {
                let mut written = 0u32;
                let mut buf = Vec::new();
                for desc in &chain.descriptors {
                    if desc.is_write_only() {
                        continue;
                    }
                    // Validate the whole [addr, addr+len) range before touching
                    // host memory: a boundary descriptor with a large len must
                    // never write host heap past the guest-RAM mmap to the fd.
                    buf.clear();
                    let len = (desc.len as usize).min(MAX_CONSOLE_TX_BYTES - written as usize);
                    if len < desc.len as usize {
                        tracing::debug!(
                            event_name = "virtio.console.tx_truncated",
                            declared = desc.len,
                            copied = len,
                            "console request longer than the copy cap; truncated"
                        );
                    }
                    if !mem.read_guest_buffer(desc.addr, len, &mut buf) {
                        continue;
                    }
                    let mut offset = 0usize;
                    while offset < buf.len() {
                        let ret = unsafe {
                            libc::write(
                                self.tx_fd,
                                buf[offset..].as_ptr() as *const libc::c_void,
                                buf.len() - offset,
                            )
                        };
                        if ret <= 0 {
                            tracing::warn!(
                                event_name = "virtio.console.write_error",
                                errno = %std::io::Error::last_os_error(),
                                "failed to write guest console output"
                            );
                            break;
                        }
                        offset += ret as usize;
                    }
                    written = written.saturating_add(offset as u32);
                }
                tracing::trace!(
                    event_name = "virtio.console.transmit_complete",
                    head = chain.head,
                    bytes = written,
                    "virtio-console transmit descriptor completed"
                );
                queue.push_used(chain.head, written);
                completed = true;
            }
        }
        completed
    }

    fn uses_mmio_interrupt(&self) -> bool {
        true
    }
}

impl Drop for VirtioConsoleDevice {
    fn drop(&mut self) {
        if self.tx_fd >= 0 {
            unsafe {
                libc::close(self.tx_fd);
            }
        }
    }
}

/// Close-on-exec: a helper process holding the write end would keep the
/// console reader, and so the VM's stop, waiting for its end of file.
pub(super) fn make_pipe() -> Result<(RawFd, RawFd)> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        bail!("pipe2() failed: {}", std::io::Error::last_os_error());
    }
    Ok((fds[0], fds[1]))
}

#[cfg(test)]
mod tests;
