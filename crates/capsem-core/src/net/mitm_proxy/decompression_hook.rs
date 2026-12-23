//! `DecompressionHook`: streaming gzip decompression as a sync
//! `ChunkHook`, on `flate2::Decompress` plus an incremental gzip header
//! parser, driven inline from `poll_frame`.
//!
//! `handle_request` seeds the per-body hook state with the response
//! `Content-Encoding` decision. That header must be authoritative:
//! package artifacts such as `.tgz` files are gzip containers as data,
//! not HTTP transfer encoding, and decompressing them corrupts client
//! integrity checks. A body that claims gzip but does not start with a
//! gzip header passes through untouched.
//!
//! Memory is bounded per call, not per body. Deflate expands up to 1032
//! times, so one call produces at most [`MAX_OUTPUT`] bytes and keeps the
//! input it did not reach. `ChunkDispatchBody` drains that input through
//! [`has_pending_output`] before it reads the upstream again, so a guest
//! that stops reading stops the inflation too, and a body of any size
//! reaches a guest that keeps reading.

use bytes::{Buf, Bytes};
use flate2::{Decompress, FlushDecompress, Status};

use super::hooks::{ChunkCtx, ChunkHook, HookState};

/// Most decompressed bytes one call produces.
pub(super) const MAX_OUTPUT: usize = 64 * 1024;

/// Most header bytes held while looking for the deflate stream. FEXTRA alone
/// may take 64 KiB; the name and comment are unbounded in the format.
const MAX_HEADER: usize = 128 * 1024;

/// ID1, ID2 and CM=8 (deflate), the only method RFC 1952 defines.
const HEADER_PREFIX: [u8; 3] = [0x1f, 0x8b, 8];

/// Header size before the optional fields.
const FIXED_HEADER_LEN: usize = 10;

/// CRC32 and ISIZE after each member's deflate stream.
const TRAILER_LEN: usize = 8;

/// FLG bits we care about (per RFC 1952 §2.3.1).
const FHCRC: u8 = 0b0000_0010;
const FEXTRA: u8 = 0b0000_0100;
const FNAME: u8 = 0b0000_1000;
const FCOMMENT: u8 = 0b0001_0000;

#[derive(Clone, Copy, Default)]
enum HeaderField {
    #[default]
    Fixed,
    ExtraLen,
    Extra,
    Name,
    Comment,
    Crc,
}

#[derive(Debug, PartialEq, Eq)]
enum HeaderRead {
    Complete,
    NeedMore,
    Invalid,
}

/// A gzip header read one byte at a time, so a header split over many chunks
/// is never scanned again. The bytes are kept in case they prove not to be a
/// header and have to be forwarded.
#[derive(Default)]
struct GzipHeader {
    bytes: Vec<u8>,
    field: HeaderField,
    /// Bytes left in a field of known length.
    left: usize,
}

impl GzipHeader {
    /// Consume `input` up to the end of the header, or up to the byte that
    /// proves there is none.
    fn read(&mut self, input: &mut Bytes) -> HeaderRead {
        let mut used = 0;
        let result = loop {
            let Some(&byte) = input.get(used) else {
                break HeaderRead::NeedMore;
            };
            if self.bytes.len() == MAX_HEADER {
                break HeaderRead::Invalid;
            }
            self.bytes.push(byte);
            used += 1;
            let len = self.bytes.len();
            let field_done = match self.field {
                HeaderField::Fixed => {
                    if HEADER_PREFIX.get(len - 1).is_some_and(|expected| *expected != byte) {
                        break HeaderRead::Invalid;
                    }
                    len == FIXED_HEADER_LEN
                }
                HeaderField::ExtraLen => {
                    self.left = usize::from(u16::from_le_bytes([self.bytes[len - 2], byte]));
                    len == FIXED_HEADER_LEN + 2
                }
                HeaderField::Extra | HeaderField::Crc => {
                    self.left -= 1;
                    self.left == 0
                }
                HeaderField::Name | HeaderField::Comment => byte == 0,
            };
            if field_done && !self.next_field() {
                break HeaderRead::Complete;
            }
        };
        input.advance(used);
        result
    }

    /// Move to the next field the flags announce; false when there is none.
    fn next_field(&mut self) -> bool {
        let flags = self.bytes[3];
        loop {
            let (field, present) = match self.field {
                HeaderField::Fixed => (HeaderField::ExtraLen, flags & FEXTRA != 0),
                HeaderField::ExtraLen => (HeaderField::Extra, self.left > 0),
                HeaderField::Extra => (HeaderField::Name, flags & FNAME != 0),
                HeaderField::Name => (HeaderField::Comment, flags & FCOMMENT != 0),
                HeaderField::Comment => {
                    self.left = 2;
                    (HeaderField::Crc, flags & FHCRC != 0)
                }
                HeaderField::Crc => return false,
            };
            self.field = field;
            if present {
                return true;
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
enum Stage {
    #[default]
    Header,
    Inflate,
    /// Bytes of the member trailer still to skip.
    Trailer(usize),
    /// Never was gzip: forward everything as it came.
    PassThrough,
    /// Corrupt deflate data, or bytes after the last member.
    Discard,
}

enum Inflated {
    NeedInput,
    OutputFull,
    MemberEnd,
    Corrupt,
}

/// Per-response decoder state.
#[derive(Default)]
struct DecompressionState {
    stage: Stage,
    header: GzipHeader,
    /// Set once the first member's header is complete.
    decoder: Option<Decompress>,
    /// Input the last call did not reach.
    input: Bytes,
    /// The last call stopped at `MAX_OUTPUT`; the decoder may hold more.
    output_full: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DecompressionConfig {
    pub gzip: bool,
}

/// Whether another call with an empty chunk will release retained bytes.
pub(super) fn has_pending_output(state: &HookState) -> bool {
    state
        .peek::<DecompressionState>()
        .is_some_and(|state| state.output_full || !state.input.is_empty())
}

/// Inflate `input` into `out` until one of them runs out.
fn inflate(decoder: &mut Decompress, input: &mut Bytes, out: &mut Vec<u8>) -> Inflated {
    loop {
        let room = MAX_OUTPUT.saturating_sub(out.len());
        if room == 0 {
            return Inflated::OutputFull;
        }
        if out.len() == out.capacity() {
            let guess = out.len().max(input.len().saturating_mul(4)).max(1024);
            out.reserve_exact(guess.min(room));
        }
        let (consumed, produced) = (decoder.total_in(), out.len());
        let status = decoder.decompress_vec(input, out, FlushDecompress::None);
        let consumed = (decoder.total_in() - consumed) as usize;
        input.advance(consumed);
        match status {
            Err(_) => return Inflated::Corrupt,
            Ok(Status::StreamEnd) => return Inflated::MemberEnd,
            Ok(_) if consumed > 0 || out.len() > produced => {}
            // No progress with room to write: the decoder waits for input.
            Ok(_) if input.is_empty() => return Inflated::NeedInput,
            Ok(_) => return Inflated::Corrupt,
        }
    }
}

impl DecompressionState {
    /// Turn retained input into the next bytes to forward.
    fn advance(&mut self) -> Bytes {
        let mut out = Vec::new();
        self.output_full = false;
        loop {
            match self.stage {
                Stage::Header => {
                    let unread = self.header.bytes.is_empty().then(|| self.input.clone());
                    match self.header.read(&mut self.input) {
                        HeaderRead::NeedMore => break,
                        HeaderRead::Complete => {
                            self.header = GzipHeader::default();
                            match self.decoder.as_mut() {
                                Some(decoder) => decoder.reset(false),
                                None => self.decoder = Some(Decompress::new(false)),
                            }
                            self.stage = Stage::Inflate;
                        }
                        // Bytes after a complete member that are not another one.
                        HeaderRead::Invalid if self.decoder.is_some() => self.stage = Stage::Discard,
                        HeaderRead::Invalid => {
                            self.stage = Stage::PassThrough;
                            let held = std::mem::take(&mut self.header.bytes);
                            let Some(unread) = unread else {
                                return Bytes::from(held);
                            };
                            self.input = unread;
                        }
                    }
                }
                Stage::Inflate => {
                    let decoder = self.decoder.as_mut().expect("a complete header created the decoder");
                    match inflate(decoder, &mut self.input, &mut out) {
                        Inflated::NeedInput => break,
                        Inflated::OutputFull => {
                            self.output_full = true;
                            break;
                        }
                        Inflated::MemberEnd => self.stage = Stage::Trailer(TRAILER_LEN),
                        Inflated::Corrupt => self.stage = Stage::Discard,
                    }
                }
                Stage::Trailer(left) => {
                    // The checksum is not verified: earlier bytes of this
                    // stream have already been forwarded.
                    let skipped = left.min(self.input.len());
                    self.input.advance(skipped);
                    if skipped < left {
                        self.stage = Stage::Trailer(left - skipped);
                        break;
                    }
                    self.stage = Stage::Header;
                }
                Stage::PassThrough => return std::mem::take(&mut self.input),
                Stage::Discard => {
                    self.input = Bytes::new();
                    break;
                }
            }
        }
        Bytes::from(out)
    }
}

/// Streaming gzip decompression `ChunkHook`. Mutates response chunks
/// in place: gzip-encoded input is replaced with decompressed bytes.
pub struct DecompressionHook;

impl DecompressionHook {
    pub fn new() -> Self {
        Self
    }
}

impl Default for DecompressionHook {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkHook for DecompressionHook {
    fn name(&self) -> &'static str {
        "decompression"
    }

    fn on_response_chunk(&self, chunk: &mut Bytes, ctx: &mut ChunkCtx<'_>) {
        if !ctx.state::<DecompressionConfig>(DecompressionConfig::default).gzip {
            return;
        }
        let state = ctx.state::<DecompressionState>(DecompressionState::default);
        let chunk_input = std::mem::take(chunk);
        if state.input.is_empty() {
            state.input = chunk_input;
        } else if !chunk_input.is_empty() {
            state.input = [std::mem::take(&mut state.input), chunk_input].concat().into();
        }
        *chunk = state.advance();
    }

    /// A body that ended inside its first header was never decoded: forward
    /// the bytes held while waiting for the rest.
    fn take_response_tail(&self, ctx: &mut ChunkCtx<'_>) -> Bytes {
        let state = ctx.state::<DecompressionState>(DecompressionState::default);
        if state.decoder.is_some() {
            return Bytes::new();
        }
        Bytes::from(std::mem::take(&mut state.header.bytes))
    }
}

#[cfg(test)]
mod tests;
