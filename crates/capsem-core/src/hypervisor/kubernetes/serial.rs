//! Safe serial console adapter backed by incremental Kubernetes Pod `/log` snapshots.

use std::io::Write;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;

use anyhow::{Context, Result};
use capsem_foundation::telemetry::SharedLogWriter;
use tokio::sync::broadcast;

use crate::hypervisor::SerialConsole;

/// Serial console for a Kubernetes sandbox Pod.
///
/// Guest stdout/stderr polled incrementally from the Kubernetes `/log` subresource
/// (up to the bounded 1 MiB snapshot window via `KubernetesPodHandle::sync_logs`) is
/// broadcast to subscribers and mirrored immediately to the session's durable serial
/// log when configured. A non-blocking owned Unix socket endpoint (with its peer closed)
/// supplies a valid `input_fd()` descriptor that fails fast instead of blocking
/// indefinitely when interactive serial input is unsupported.
pub struct KubernetesSerialConsole {
    tx: broadcast::Sender<Vec<u8>>,
    log_writer: Mutex<Option<SharedLogWriter>>,
    input_writer: UnixStream,
}

impl KubernetesSerialConsole {
    /// Construct a new serial console with an optional durable log sink.
    pub fn new(log_writer: Option<SharedLogWriter>) -> Result<Self> {
        let (input_writer, input_reader) = UnixStream::pair().context("failed to create serial console socket pair")?;
        input_writer
            .set_nonblocking(true)
            .context("failed to mark serial input descriptor non-blocking")?;
        // Drop the peer immediately so any unexpected write returns EPIPE rather
        // than filling kernel buffers and blocking the caller forever.
        drop(input_reader);
        let (tx, _rx) = broadcast::channel(256);
        Ok(Self {
            tx,
            log_writer: Mutex::new(log_writer),
            input_writer,
        })
    }

    /// Broadcast a chunk of Pod log bytes and mirror/flush it to the durable serial log if configured.
    pub fn push_chunk(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.log_writer.lock() {
            if let Some(writer) = guard.as_mut() {
                let _ = writer.write_all(bytes);
                let _ = writer.flush();
            }
        }
        let _ = self.tx.send(bytes.to_vec());
    }

    /// Flush the durable serial log writer, if attached.
    pub fn flush(&self) {
        if let Ok(mut guard) = self.log_writer.lock() {
            if let Some(writer) = guard.as_mut() {
                let _ = writer.flush();
            }
        }
    }
}

impl Drop for KubernetesSerialConsole {
    fn drop(&mut self) {
        self.flush();
    }
}

impl SerialConsole for KubernetesSerialConsole {
    fn subscribe(&self) -> broadcast::Receiver<Vec<u8>> {
        self.tx.subscribe()
    }

    fn input_fd(&self) -> RawFd {
        self.input_writer.as_raw_fd()
    }
}
