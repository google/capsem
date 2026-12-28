//! What the body codecs cost a session's writer, and what they save.

use capsem_logger::{DbHandle, Decision, NetEvent, WriteOp};
use criterion::{criterion_group, criterion_main, BatchSize, Criterion};

#[path = "../src/codec/implementation.rs"]
mod codec;

const EXCHANGES: usize = 1_000;
const FLUSH_EVERY: usize = 20;

fn ledger_codec(c: &mut Criterion) {
    let runtime = tokio::runtime::Runtime::new().expect("create benchmark runtime");
    let events: Vec<_> = (0..EXCHANGES).map(benchmark_event).collect();
    let raw_bytes: usize = events.iter().map(|(_, bytes)| bytes).sum();
    let write = |ledger: &Ledger| {
        runtime.block_on(async {
            for (index, (event, _)) in events.iter().enumerate() {
                ledger.db.write(event.clone()).await.expect("write benchmark exchange");
                if index % FLUSH_EVERY == FLUSH_EVERY - 1 {
                    ledger.db.flush().await.expect("flush benchmark ledger");
                }
            }
            ledger.db.flush().await.expect("final benchmark flush");
        });
    };

    let mut group = c.benchmark_group("ledger_codec");
    group.sample_size(10);
    for codec in ["deflate", "zstd"] {
        // Size is exact, so one run says it. Only the time needs samples.
        let ledger = Ledger::open(codec);
        write(&ledger);
        let archive_bytes = ledger.close();
        println!(
            "codec={codec} exchanges={EXCHANGES} raw_bytes={raw_bytes} archive_bytes={archive_bytes} ratio={:.4}",
            archive_bytes as f64 / raw_bytes as f64,
        );
        group.bench_function(format!("write_1k_exchanges_{codec}"), |b| {
            b.iter_batched(
                || Ledger::open(codec),
                |ledger| {
                    write(&ledger);
                    ledger
                },
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

struct Ledger {
    db: DbHandle,
    dir: tempfile::TempDir,
}

impl Ledger {
    fn open(codec: &str) -> Self {
        let dir = tempfile::tempdir().expect("create benchmark directory");
        let path = dir.path().join("session.db");
        let db = match codec {
            "deflate" => DbHandle::open(&path).expect("open deflate ledger"),
            "zstd" => DbHandle::open_with_codecs(&path, codec::archive_codecs().expect("initialize zstd codec"))
                .expect("open zstd ledger"),
            _ => unreachable!(),
        };
        Self { db, dir }
    }

    /// Close the ledger and return what its archive takes on disk.
    fn close(self) -> u64 {
        drop(self.db);
        std::fs::read_dir(self.dir.path().join("session.bodies"))
            .expect("read archive generations")
            .map(|entry| {
                entry
                    .expect("read archive generation")
                    .metadata()
                    .expect("read archive metadata")
                    .len()
            })
            .sum()
    }
}

fn benchmark_event(index: usize) -> (WriteOp, usize) {
    let request = benchmark_text(index, 2048);
    let response = benchmark_text(index.wrapping_mul(31) + 7, 4096);
    let bytes = request.len() + response.len();
    (
        WriteOp::NetEvent(NetEvent {
            event_id: Some(format!("{index:012x}")),
            timestamp: std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(index as u64),
            domain: "api.bench.example".into(),
            port: 443,
            decision: Decision::Allowed,
            process_name: Some("codec-bench".into()),
            pid: Some(1),
            method: Some("POST".into()),
            path: Some("/v1/messages".into()),
            query: None,
            status_code: Some(200),
            bytes_sent: request.len() as u64,
            bytes_received: response.len() as u64,
            duration_ms: 1,
            matched_rule: None,
            request_headers: Some("content-type: application/json".into()),
            response_headers: Some("content-type: application/json".into()),
            request_body: Some(request.into_bytes()),
            response_body: Some(response.into_bytes()),
            conn_type: Some("https".into()),
            policy_mode: None,
            policy_action: None,
            policy_rule: None,
            policy_reason: None,
            trace_id: Some(format!("{index:016x}")),
            credential_ref: None,
        }),
        bytes,
    )
}

fn benchmark_text(seed: usize, len: usize) -> String {
    const WORDS: [&str; 12] = [
        "assistant",
        "content",
        "stream",
        "delta",
        "tool",
        "result",
        "input",
        "output",
        "usage",
        "message",
        "role",
        "index",
    ];
    let mut state = (seed as u64).wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut output = String::with_capacity(len + 16);
    while output.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        output.push_str(WORDS[(state % WORDS.len() as u64) as usize]);
        output.push(if state.is_multiple_of(7) { ',' } else { ' ' });
    }
    output.truncate(len);
    output
}

criterion_group!(benches, ledger_codec);
criterion_main!(benches);
