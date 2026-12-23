use super::super::hooks::{ChunkCtx, ChunkHook, ConnMeta, HookState};
use super::*;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::{BodyExt, Full};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn ctx_for<'a>(state: &'a mut HookState, conn: &'a ConnMeta) -> ChunkCtx<'a> {
    ChunkCtx {
        state,
        conn,
        trace_id: None,
    }
}

fn any_conn() -> ConnMeta {
    ConnMeta {
        domain: "any.example".into(),
        port: 443,
        process_name: None,
        ..Default::default()
    }
}

fn gzip(input: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(input).unwrap();
    enc.finish().unwrap()
}

fn mark_gzip(state: &mut HookState) {
    state.set(DecompressionConfig { gzip: true });
}

#[tokio::test]
async fn truncated_gzip_header_is_emitted_on_eof() {
    let truncated = Bytes::from_static(&[0x1f, 0x8b, 0x08]);
    let pipeline = Arc::new(
        super::super::pipeline::Pipeline::builder()
            .register_chunk(Arc::new(DecompressionHook::new()))
            .build(),
    );
    let body = super::super::body::ChunkDispatchBody::new(Full::new(truncated.clone()), pipeline, any_conn(), None)
        .seed(DecompressionConfig { gzip: true })
        .without_size_hint();

    let received = body.collect().await.unwrap().to_bytes();

    assert_eq!(received, truncated);
}

/// Single-chunk gzip body decompresses in place.
#[test]
fn single_chunk_gzip_is_decompressed() {
    let plaintext = b"hello world hello world hello world";
    let compressed = gzip(plaintext);

    let hook = DecompressionHook::new();
    let mut state = HookState::default();
    mark_gzip(&mut state);
    let conn = any_conn();
    let mut chunk = Bytes::from(compressed);

    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut chunk, &mut ctx);
    }
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_end(&mut ctx);
    }

    assert_eq!(chunk.as_ref(), plaintext);
}

#[test]
fn gzip_payload_without_content_encoding_is_pass_through() {
    let compressed = gzip(b"this is a gzip artifact payload, not HTTP content-encoding");

    let hook = DecompressionHook::new();
    let mut state = HookState::default();
    let conn = any_conn();
    let mut chunk = Bytes::from(compressed.clone());

    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut chunk, &mut ctx);
    }
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_end(&mut ctx);
    }

    assert_eq!(chunk.as_ref(), compressed.as_slice());
}

/// Compressed bytes split across two chunks decompress correctly --
/// the decoder retains state across calls.
#[test]
fn multi_chunk_gzip_streaming_decompress() {
    let plaintext = b"this is a test of streaming gzip across chunks of bytes oh yes";
    let compressed = gzip(plaintext);
    let mid = compressed.len() / 2;
    let mut a = Bytes::from(compressed[..mid].to_vec());
    let mut b = Bytes::from(compressed[mid..].to_vec());

    let hook = DecompressionHook::new();
    let mut state = HookState::default();
    mark_gzip(&mut state);
    let conn = any_conn();

    let mut decompressed = Vec::new();
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut a, &mut ctx);
    }
    decompressed.extend_from_slice(&a);
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut b, &mut ctx);
    }
    decompressed.extend_from_slice(&b);
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_end(&mut ctx);
    }

    assert_eq!(decompressed, plaintext);
}

/// Non-gzip body passes through untouched.
#[test]
fn non_gzip_body_is_pass_through() {
    let plaintext = b"this is plain JSON, definitely not gzip";

    let hook = DecompressionHook::new();
    let mut state = HookState::default();
    mark_gzip(&mut state);
    let conn = any_conn();
    let mut chunk = Bytes::copy_from_slice(plaintext);

    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut chunk, &mut ctx);
    }

    // First chunk arrives with a non-magic prefix, so it's
    // immediately re-emitted untouched.
    assert_eq!(chunk.as_ref(), plaintext);
}

/// After classifying as passthrough on the first chunk, subsequent
/// chunks are not touched even if they happen to start with bytes
/// that look like gzip magic.
#[test]
fn passthrough_classification_sticks() {
    let hook = DecompressionHook::new();
    let mut state = HookState::default();
    mark_gzip(&mut state);
    let conn = any_conn();

    // First chunk: plain text. Classifies as passthrough.
    let mut a = Bytes::from(b"hello".to_vec());
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut a, &mut ctx);
    }
    assert_eq!(a.as_ref(), b"hello");

    // Second chunk: starts with gzip magic. Should still be passthrough.
    let mut b = Bytes::from(vec![0x1f, 0x8b, 0x08, 0xff, 0xff]);
    let original = b.clone();
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut b, &mut ctx);
    }
    assert_eq!(b, original);
}

/// Many small chunks (one byte each) still decompress correctly.
#[test]
fn byte_by_byte_chunks_decompress() {
    let plaintext = b"sometimes upstream sends bytes one at a time, just to see what we do";
    let compressed = gzip(plaintext);

    let hook = DecompressionHook::new();
    let mut state = HookState::default();
    mark_gzip(&mut state);
    let conn = any_conn();
    let mut decompressed = Vec::new();

    for byte in &compressed {
        let mut chunk = Bytes::from(vec![*byte]);
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut chunk, &mut ctx);
        decompressed.extend_from_slice(&chunk);
    }
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_end(&mut ctx);
    }

    assert_eq!(decompressed, plaintext);
}

/// A first chunk shorter than 2 bytes defers classification: the
/// hook buffers it and emits an empty chunk. The next chunk
/// completes the magic-byte probe.
#[test]
fn one_byte_first_chunk_defers_classification() {
    let hook = DecompressionHook::new();
    let mut state = HookState::default();
    mark_gzip(&mut state);
    let conn = any_conn();

    // The first gzip magic byte alone cannot decide, so the hook holds
    // it back and emits empty.
    let mut a = Bytes::from(vec![0x1f]);
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut a, &mut ctx);
    }
    assert!(a.is_empty(), "deferred byte must not pass through yet");
    assert!(!has_pending_output(&state), "only the upstream can settle it");

    // Second byte: the magic doesn't match, so the hook flushes the
    // deferred prefix + this chunk untouched.
    let mut b = Bytes::from(vec![b'i']);
    {
        let mut ctx = ctx_for(&mut state, &conn);
        hook.on_response_chunk(&mut b, &mut ctx);
    }
    assert_eq!(b.as_ref(), b"\x1fi");
}

// -- bounded output per frame, with input drained before the upstream --

type Frame = hyper::body::Frame<Bytes>;

struct Forwarded {
    data: Vec<u8>,
    largest_frame: usize,
    /// Upstream frames read when the first byte came out.
    read_before_output: usize,
    trailers: Option<http::HeaderMap>,
    /// Bytes the hooks had seen when the response end was announced.
    seen_at_end: usize,
}

/// Counts what later hooks see, so an early end-of-response is visible.
struct Meter {
    seen: AtomicUsize,
    at_end: AtomicUsize,
}

impl ChunkHook for Meter {
    fn name(&self) -> &'static str {
        "meter"
    }

    fn on_response_chunk(&self, chunk: &mut Bytes, _ctx: &mut ChunkCtx<'_>) {
        self.seen.fetch_add(chunk.len(), Ordering::Relaxed);
    }

    fn on_response_end(&self, _ctx: &mut ChunkCtx<'_>) {
        self.at_end.store(self.seen.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

/// Send `frames` through the body wrapper as one gzip-encoded response.
async fn forward(frames: Vec<Frame>) -> Forwarded {
    let meter = Arc::new(Meter {
        seen: AtomicUsize::new(0),
        at_end: AtomicUsize::new(usize::MAX),
    });
    let pipeline = super::super::pipeline::Pipeline::builder()
        .register_chunk(Arc::new(DecompressionHook::new()))
        .register_chunk(Arc::clone(&meter) as Arc<dyn ChunkHook>)
        .build();
    let read = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&read);
    let upstream = http_body_util::StreamBody::new(futures::stream::iter(frames.into_iter().map(move |frame| {
        counter.fetch_add(1, Ordering::Relaxed);
        Ok::<_, std::convert::Infallible>(frame)
    })));
    let mut body = super::super::body::ChunkDispatchBody::new(upstream, Arc::new(pipeline), any_conn(), None)
        .seed(DecompressionConfig { gzip: true })
        .without_size_hint();
    let mut forwarded = Forwarded {
        data: Vec::new(),
        largest_frame: 0,
        read_before_output: 0,
        trailers: None,
        seen_at_end: 0,
    };
    while let Some(frame) = body.frame().await {
        match frame.unwrap().into_data() {
            Ok(data) => {
                assert!(
                    forwarded.trailers.is_none(),
                    "data after trailers never reaches the guest"
                );
                if forwarded.data.is_empty() && !data.is_empty() {
                    forwarded.read_before_output = read.load(Ordering::Relaxed);
                }
                forwarded.largest_frame = forwarded.largest_frame.max(data.len());
                forwarded.data.extend_from_slice(&data);
            }
            Err(frame) => forwarded.trailers = Some(frame.into_trailers().unwrap()),
        }
    }
    forwarded.seen_at_end = meter.at_end.load(Ordering::Relaxed);
    forwarded
}

fn data(bytes: &[u8]) -> Frame {
    Frame::data(Bytes::copy_from_slice(bytes))
}

/// Bytes deflate cannot shrink, so the input outgrows one output frame.
fn incompressible(len: usize) -> Vec<u8> {
    let mut word = 0x9e37_79b9_7f4a_7c15_u64;
    (0..len)
        .map(|_| {
            word ^= word << 13;
            word ^= word >> 7;
            word ^= word << 17;
            word as u8
        })
        .collect()
}

#[tokio::test]
async fn one_dense_chunk_is_forwarded_whole_in_bounded_frames() {
    let plaintext = vec![0u8; 8 * 1024 * 1024];
    let compressed = gzip(&plaintext);
    assert!(compressed.len() < 16 * 1024, "sanity: one ordinary upstream read");

    let forwarded = forward(vec![data(&compressed)]).await;

    assert!(forwarded.data == plaintext, "every byte reaches the guest");
    assert!(forwarded.largest_frame <= MAX_OUTPUT, "{}", forwarded.largest_frame);
    assert_eq!(
        forwarded.seen_at_end,
        plaintext.len(),
        "the end waits for retained input"
    );
}

#[tokio::test]
async fn a_body_known_to_be_complete_still_drains_before_its_end() {
    let plaintext = vec![7u8; 1024 * 1024];
    let pipeline = super::super::pipeline::Pipeline::builder()
        .register_chunk(Arc::new(DecompressionHook::new()))
        .build();
    let body = super::super::body::ChunkDispatchBody::new(
        Full::new(Bytes::from(gzip(&plaintext))),
        Arc::new(pipeline),
        any_conn(),
        None,
    )
    .seed(DecompressionConfig { gzip: true })
    .without_size_hint();

    assert!(body.collect().await.unwrap().to_bytes() == plaintext);
}

#[tokio::test]
async fn large_incompressible_chunks_survive_the_output_bound() {
    let plaintext = incompressible(700_000);
    let compressed = gzip(&plaintext);

    let forwarded = forward(compressed.chunks(417_792).map(data).collect()).await;

    assert!(forwarded.data == plaintext);
    assert!(forwarded.largest_frame <= MAX_OUTPUT);
}

/// The bound is per frame. A long download is not cut off at a total.
#[tokio::test]
async fn a_body_larger_than_the_retired_total_cap_is_not_truncated() {
    let block = vec![0u8; 1024 * 1024];
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    for _ in 0..257 {
        encoder.write_all(&block).unwrap();
    }
    let compressed = encoder.finish().unwrap();
    let hook = DecompressionHook::new();
    let mut state = HookState::default();
    mark_gzip(&mut state);
    let conn = any_conn();

    let mut chunk = Bytes::from(compressed);
    let mut total = 0;
    loop {
        hook.on_response_chunk(&mut chunk, &mut ctx_for(&mut state, &conn));
        total += chunk.len();
        if !has_pending_output(&state) {
            break;
        }
        chunk = Bytes::new();
    }

    assert_eq!(total, 257 * 1024 * 1024);
}

#[tokio::test]
async fn trailers_follow_all_retained_output() {
    let plaintext = vec![b'x'; 1024 * 1024];
    let mut trailers = http::HeaderMap::new();
    trailers.insert("x-checksum", http::HeaderValue::from_static("ok"));

    let forwarded = forward(vec![data(&gzip(&plaintext)), Frame::trailers(trailers.clone())]).await;

    assert!(forwarded.data == plaintext);
    assert_eq!(forwarded.trailers, Some(trailers));
    assert_eq!(forwarded.seen_at_end, plaintext.len());
}

#[tokio::test]
async fn a_header_cut_short_by_trailers_is_still_forwarded_before_them() {
    let mut trailers = http::HeaderMap::new();
    trailers.insert("x-checksum", http::HeaderValue::from_static("ok"));

    let forwarded = forward(vec![data(&[0x1f, 0x8b, 0x08]), Frame::trailers(trailers.clone())]).await;

    assert_eq!(forwarded.data, [0x1f, 0x8b, 0x08]);
    assert_eq!(forwarded.trailers, Some(trailers));
}

/// FNAME and FCOMMENT end at a NUL the upstream may never send. The hook gives
/// up after a bounded prefix and forwards the bytes like any other non-gzip
/// body, instead of reading the upstream into memory while the guest waits.
#[tokio::test]
async fn unterminated_header_text_is_forwarded_after_a_bounded_prefix() {
    for flag in [FNAME, FCOMMENT, FNAME | FCOMMENT] {
        let mut upstream = vec![0x1f, 0x8b, 0x08, flag, 0, 0, 0, 0, 0, 0xff];
        upstream.resize(4 * 1024 * 1024, b'a');
        let chunk = 16 * 1024;

        let forwarded = forward(upstream.chunks(chunk).map(data).collect()).await;

        assert!(forwarded.data == upstream, "flag {flag:#x}: bytes are unchanged");
        assert!(
            forwarded.read_before_output <= MAX_HEADER / chunk + 1,
            "flag {flag:#x}: read {} upstream chunks before forwarding any",
            forwarded.read_before_output
        );
    }
}

#[tokio::test]
async fn every_optional_header_field_is_skipped_at_any_split() {
    let mut member = vec![0x1f, 0x8b, 0x08, FEXTRA | FNAME | FCOMMENT | FHCRC, 0, 0, 0, 0, 0, 0xff];
    member.extend_from_slice(&[3, 0, 0, 1, 0]);
    member.extend_from_slice(b"name\0comment\0\x12\x34");
    let plaintext = b"body after every optional field";
    member.extend_from_slice(&gzip(plaintext)[FIXED_HEADER_LEN..]);

    for split in 0..member.len() {
        let forwarded = forward(vec![data(&member[..split]), data(&member[split..])]).await;
        assert_eq!(forwarded.data, plaintext, "split at {split}");
    }

    // An empty extra field and the largest one the format allows.
    for extra in [0usize, usize::from(u16::MAX)] {
        let mut member = vec![0x1f, 0x8b, 0x08, FEXTRA, 0, 0, 0, 0, 0, 0xff];
        member.extend_from_slice(&u16::try_from(extra).unwrap().to_le_bytes());
        member.resize(member.len() + extra, 0xaa);
        member.extend_from_slice(&gzip(plaintext)[FIXED_HEADER_LEN..]);
        assert_eq!(forward(vec![data(&member)]).await.data, plaintext, "extra {extra}");
    }
}

/// RFC 1952 allows concatenated members, and the collected path decodes them
/// all. Stopping at the first silently truncated the streamed response.
#[tokio::test]
async fn every_gzip_member_is_forwarded_at_any_split() {
    let mut members = gzip(b"first ");
    members.extend(gzip(b""));
    members.extend(gzip(b"second"));
    for split in 0..members.len() {
        let forwarded = forward(vec![data(&members[..split]), data(&members[split..])]).await;
        assert_eq!(forwarded.data, b"first second", "split at {split}");
    }

    members.extend_from_slice(&[0; 512]);
    let forwarded = forward(vec![data(&members)]).await;
    assert_eq!(forwarded.data, b"first second", "padding is not content");
}

#[tokio::test]
async fn corrupt_deflate_data_ends_the_output_without_stalling() {
    let mut corrupt = gzip(b"");
    corrupt.truncate(FIXED_HEADER_LEN);
    corrupt.resize(200_000, 0xff);
    let forwarded = forward(corrupt.chunks(50_000).map(data).collect()).await;
    assert!(forwarded.data.is_empty());
}
