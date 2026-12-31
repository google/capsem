//! Bounded final storage for internal MessagePack and external JSON records.
use std::io::{self, Cursor, Write};

use serde::{de::DeserializeOwned, Serialize};

pub use limited_writer::LimitedWriter;
mod limited_writer;

/// Append directly to final storage, stopping serialization before excess writes.
fn append_record<T: Serialize>(bytes: &mut Vec<u8>, message: &T, limit: usize) -> io::Result<()> {
    let maximum = bytes
        .len()
        .checked_add(limit)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "frame byte budget overflow"))?;
    let mut writer = LimitedWriter::new(FinalBuffer { bytes, maximum }, limit);
    let encoded = rmp_serde::encode::write_named(&mut writer, message);
    let exceeded = writer.exceeded();
    encoded.map_err(|error| {
        if exceeded {
            io::Error::new(io::ErrorKind::InvalidData, TooLarge(limit))
        } else {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("encode MessagePack record: {error}"),
            )
        }
    })
}

#[derive(Debug)]
struct TooLarge(usize);

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "encoded frame too large: {}", self.0)
    }
}
impl std::error::Error for TooLarge {}

/// Distinguish a transport byte refusal from an ordinary serialization failure.
pub fn is_frame_too_large(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|error| error.is::<TooLarge>())
}

// Vec's ordinary amortized growth may double a nearly complete final frame
// beyond its budget for one small trailing field. Keep amortization, capped at
// the selected final ceiling, without eagerly allocating MAX_FRAME_SIZE per ping.
pub struct FinalBuffer<'a> {
    bytes: &'a mut Vec<u8>,
    maximum: usize,
}

impl<'a> FinalBuffer<'a> {
    /// Borrow final storage with checked, capped allocation growth. The caller
    /// retains the buffer and can append protocol fragments without a copy.
    pub fn new(bytes: &'a mut Vec<u8>, maximum: usize) -> Self {
        Self { bytes, maximum }
    }
}

impl Write for FinalBuffer<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let needed = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .filter(|needed| *needed <= self.maximum)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "frame byte budget exceeded"))?;
        if needed > self.bytes.capacity() {
            let capacity = self
                .bytes
                .capacity()
                .saturating_mul(2)
                .max(8)
                .max(needed)
                .min(self.maximum);
            self.bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .map_err(io::Error::other)?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Serialize once after a reserved header, without a payload-to-frame copy.
pub fn encode_frame<T: Serialize>(message: &T, limit: u32) -> io::Result<Vec<u8>> {
    let mut frame = vec![0; 4];
    append_record(&mut frame, message, limit as usize)?;
    let len = (frame.len() - 4) as u32;
    frame[..4].copy_from_slice(&len.to_be_bytes());
    Ok(frame)
}

/// Encode a record whose transport already supplies its boundary.
pub fn encode_record<T: Serialize>(message: &T, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    append_record(&mut bytes, message, limit)?;
    Ok(bytes)
}

/// Levels a message from a sandbox may nest. The messages need fewer than ten;
/// the library's 1024 is more than a worker thread's stack holds.
const GUEST_MESSAGE_DEPTH: usize = 32;

/// Decode a message whose bytes a sandbox chose.
pub(crate) fn decode_from_guest<T: DeserializeOwned>(payload: &[u8]) -> Result<T, rmp_serde::decode::Error> {
    let mut decoder = rmp_serde::Deserializer::from_read_ref(payload);
    decoder.set_max_depth(GUEST_MESSAGE_DEPTH);
    T::deserialize(&mut decoder)
}

/// Decode one complete MessagePack record within the producer's byte budget.
pub fn decode_record<T: DeserializeOwned>(payload: &[u8], limit: usize) -> io::Result<T> {
    decode_record_with_depth(payload, limit, 1024)
}

pub(crate) fn decode_record_with_depth<T: DeserializeOwned>(
    payload: &[u8],
    limit: usize,
    max_depth: usize,
) -> io::Result<T> {
    if payload.is_empty() || payload.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid MessagePack record length",
        ));
    }
    let mut input = Cursor::new(payload);
    let mut decoder = rmp_serde::Deserializer::new(&mut input);
    decoder.set_max_depth(max_depth);
    let record = T::deserialize(&mut decoder).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("decode MessagePack record: {error}"),
        )
    })?;
    if input.position() != payload.len() as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "trailing MessagePack record bytes",
        ));
    }
    Ok(record)
}

/// Encode an external JSON protocol record directly into bounded final storage.
/// MCP JSON-RPC requires JSON on its external wire; internal records continue
/// using MessagePack. No sizing serialization or intermediate payload is made.
pub fn encode_json_record<T: Serialize>(message: &T, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut writer = LimitedWriter::new(
        FinalBuffer {
            bytes: &mut bytes,
            maximum: limit,
        },
        limit,
    );
    let encoded = serde_json::to_writer(&mut writer, message);
    let exceeded = writer.exceeded();
    encoded.map_err(|error| {
        if exceeded {
            io::Error::new(io::ErrorKind::InvalidData, TooLarge(limit))
        } else {
            io::Error::new(io::ErrorKind::InvalidData, format!("encode JSON record: {error}"))
        }
    })?;
    Ok(bytes)
}

/// Typed immutable final bytes cross queue/replay boundaries together. Original
/// payload ownership is not retained; clones share only the encoded frame.
pub struct PreparedFrame<T> {
    bytes: std::sync::Arc<Vec<u8>>,
    marker: std::marker::PhantomData<fn() -> T>,
}

impl<T> Clone for PreparedFrame<T> {
    fn clone(&self) -> Self {
        Self {
            bytes: self.bytes.clone(),
            marker: std::marker::PhantomData,
        }
    }
}

impl<T> std::fmt::Debug for PreparedFrame<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedFrame")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl<T: Serialize> PreparedFrame<T> {
    pub fn new(message: &T, limit: u32) -> io::Result<Self> {
        Ok(Self {
            bytes: std::sync::Arc::new(encode_frame(message, limit)?),
            marker: std::marker::PhantomData,
        })
    }
}

impl<T> PreparedFrame<T> {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
mod tests;
