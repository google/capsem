//! Serial console adapter backed by streamed Kubernetes Pod `/log` output.

use std::io::Write;
use std::os::unix::io::RawFd;

use capsem_foundation::telemetry::SharedLogWriter;
use tokio::sync::broadcast;

use crate::hypervisor::SerialConsole;

/// Maximum broadcast chunk size emitted per message, matching the VZ/KVM convention.
pub(crate) const SERIAL_CHUNK_BYTES: usize = 4096;

/// Serial console for a Kubernetes sandbox Pod.
///
/// Guest stdout/stderr streamed from the Kubernetes `/log` subresource is split into
/// bounded chunks, written and flushed to the session's durable `SharedLogWriter`
/// (off-worker via `spawn_blocking` when called from async code), and broadcast to
/// subscribers.
///
/// Interactive serial input is unsupported for Kubernetes Pods; [`SerialConsole::input_fd`]
/// returns `-1`, matching `AppleVzSerialConsole` and `KvmSerialConsole` when no input
/// descriptor is attached.
pub struct KubernetesSerialConsole {
    tx: broadcast::Sender<Vec<u8>>,
    log_writer: Option<SharedLogWriter>,
}

impl KubernetesSerialConsole {
    /// Construct a new serial console with an optional durable log sink.
    pub fn new(log_writer: Option<SharedLogWriter>) -> Self {
        let (tx, _rx) = broadcast::channel(256);
        Self { tx, log_writer }
    }

    /// Write a chunk of Pod log bytes to the durable serial log (if configured), flush it,
    /// and broadcast it in bounded `4096`-byte slices.
    pub fn push_chunk(&self, bytes: &[u8]) -> std::io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        if let Some(writer) = &self.log_writer {
            let mut sink = writer.clone();
            sink.write_all(bytes)?;
            sink.flush()?;
        }
        for slice in bytes.chunks(SERIAL_CHUNK_BYTES) {
            let _ = self.tx.send(slice.to_vec());
        }
        Ok(())
    }

    /// Async-safe variant of [`Self::push_chunk`] that runs durable log file I/O on Tokio's
    /// blocking pool instead of stalling a worker thread.
    pub async fn push_chunk_async(&self, bytes: Vec<u8>) -> std::io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let bytes = if let Some(writer) = &self.log_writer {
            let mut sink = writer.clone();
            tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
                sink.write_all(&bytes)?;
                sink.flush()?;
                Ok(bytes)
            })
            .await
            .map_err(|err| std::io::Error::other(format!("serial log writer task failed: {err}")))??
        } else {
            bytes
        };
        if bytes.len() <= SERIAL_CHUNK_BYTES {
            let _ = self.tx.send(bytes);
        } else {
            for slice in bytes.chunks(SERIAL_CHUNK_BYTES) {
                let _ = self.tx.send(slice.to_vec());
            }
        }
        Ok(())
    }

    /// Flush the durable serial log writer, if attached.
    pub fn flush(&self) -> std::io::Result<()> {
        if let Some(writer) = &self.log_writer {
            let mut sink = writer.clone();
            sink.flush()?;
        }
        Ok(())
    }

    /// Async-safe variant of [`Self::flush`] executed on Tokio's blocking pool.
    pub async fn flush_async(&self) -> std::io::Result<()> {
        if let Some(writer) = &self.log_writer {
            let mut sink = writer.clone();
            tokio::task::spawn_blocking(move || sink.flush())
                .await
                .map_err(|err| std::io::Error::other(format!("serial log flush task failed: {err}")))??;
        }
        Ok(())
    }
}

impl Drop for KubernetesSerialConsole {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

impl SerialConsole for KubernetesSerialConsole {
    fn subscribe(&self) -> broadcast::Receiver<Vec<u8>> {
        self.tx.subscribe()
    }

    fn input_fd(&self) -> RawFd {
        -1
    }
}
