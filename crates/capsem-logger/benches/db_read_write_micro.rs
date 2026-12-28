//! What the session ledger costs to write, open, scan and read bodies from.

use std::path::Path;
use std::ptr::NonNull;
use std::time::SystemTime;

use capsem_logger::{schema, DbHandle, DbWriter, Decision, DnsEvent, WriteOp};
use criterion::{criterion_group, criterion_main, BatchSize, Bencher, Criterion};
use memmap2::Mmap;
use rusqlite::{params, serialize::OwnedData, Connection};

#[path = "support/net_bodies.rs"]
mod net_bodies;

const WRITE_ROWS: usize = 100_000;
const READ_ROWS: usize = 1_000_000;
const SCAN: &str =
    "SELECT COUNT(*) AS count, SUM(qtype) AS qtype_sum, SUM(upstream_resolver_ms) AS upstream_sum FROM dns_events";
/// Exchanges written before the cold read: about 900 KiB of raw bodies, just
/// under the archive's 1 MiB target, so the newest body sits at the far end
/// of the block that is still being written.
const ARCHIVE_EXCHANGES: usize = 140;
/// A disk flush every this many exchanges, standing in for the writer's
/// periodic timer on a live session.
const ARCHIVE_FLUSH_EVERY: usize = 10;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("build benchmark runtime")
}

/// A ledger in its own directory. The handle comes first so that it closes
/// before the directory goes.
struct Ledger {
    db: DbHandle,
    dir: tempfile::TempDir,
}

impl Ledger {
    async fn create() -> Self {
        let dir = tempfile::tempdir().expect("temp db dir");
        let db = open(&dir.path().join("session.db")).await;
        Self { db, dir }
    }
}

async fn open(path: &Path) -> DbHandle {
    let db = DbHandle::open(path).expect("open db handle");
    db.ready().await.expect("db ready");
    db
}

async fn external_reader(path: &Path) -> DbHandle {
    let reader = DbHandle::open_external_reader(path).expect("open external reader");
    reader.ready().await.expect("reader ready");
    reader
}

async fn write_dns_rows(db: &DbHandle) {
    for idx in 0..WRITE_ROWS {
        db.write(dns_event(idx)).await.expect("write dns row");
    }
}

/// A session's bodies, with the periodic flushes of a live writer.
async fn write_bodies(db: &DbHandle) {
    for idx in 0..ARCHIVE_EXCHANGES {
        db.write(net_bodies::net_event(idx)).await.expect("write net event");
        if idx % ARCHIVE_FLUSH_EVERY == ARCHIVE_FLUSH_EVERY - 1 {
            db.flush().await.expect("flush");
        }
    }
    db.flush().await.expect("final flush");
}

async fn read_response(reader: &DbHandle, idx: usize) {
    let body = reader
        .read_body(
            &net_bodies::event_id(idx),
            "net_events",
            capsem_logger::db::BodyDirection::Response,
        )
        .await
        .expect("read body")
        .expect("body is archived");
    assert!(!body.bytes.is_empty());
}

fn dns_event(idx: usize) -> WriteOp {
    WriteOp::DnsEvent(DnsEvent {
        event_id: Some(format!("{:012x}", idx)),
        timestamp: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(idx as u64),
        qname: format!("bench-{idx}.example"),
        qtype: 1,
        qclass: 1,
        rcode: 0,
        answer_ip: Some("127.0.0.1".to_string()),
        decision: Decision::Allowed.as_str().to_string(),
        matched_rule: None,
        source_proto: Some("udp".to_string()),
        process_name: Some("bench".to_string()),
        upstream_resolver_ms: 0,
        trace_id: Some(format!("{idx:016x}")),
        policy_mode: None,
        policy_action: None,
        policy_rule: None,
        policy_reason: None,
        credential_ref: None,
    })
}

/// The writer creates the ledger -- its schema and its body archive -- and the
/// rows go in directly, so the bench measures reads rather than the writer
/// queue. `create_tables` alone names an archive generation nobody created.
fn seed_dns_rows(path: &Path, rows: usize) {
    DbWriter::open(path, 8).expect("create ledger").shutdown_blocking();
    let mut conn = Connection::open(path).expect("open seed db");
    schema::apply_pragmas(&conn).expect("apply pragmas");

    let tx = conn.transaction().expect("seed transaction");
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO dns_events (
                    event_id, timestamp, qname, qtype, qclass, rcode, answer_ip,
                    decision, source_proto, process_name, upstream_resolver_ms, trace_id, turn_id
                 )
                 VALUES (?1, ?2, ?3, 1, 1, 0, '127.0.0.1', 'allowed', 'udp', 'bench', 0, ?4, ?4)",
            )
            .expect("prepare seed insert");
        for idx in 0..rows {
            stmt.execute(params![
                format!("{:012x}", idx),
                "1970-01-01T00:00:00Z",
                format!("bench-{idx}.example"),
                format!("{idx:016x}"),
            ])
            .expect("insert seed row");
        }
    }
    tx.commit().expect("commit seed rows");
    conn.execute_batch(
        "PRAGMA wal_checkpoint(TRUNCATE);
         PRAGMA journal_mode = DELETE;",
    )
    .expect("checkpoint seed rows before image deserialize");
}

fn sqlite_owned_data_from_mmap(path: &Path) -> OwnedData {
    let file = std::fs::File::open(path).expect("open db file for mmap");
    let mmap = unsafe { Mmap::map(&file).expect("mmap db file") };
    sqlite_owned_data_from_bytes(&mmap)
}

fn sqlite_owned_data_from_bytes(bytes: &[u8]) -> OwnedData {
    let len = bytes.len();
    assert!(len > 0, "cannot deserialize an empty SQLite file");
    let ptr = unsafe { rusqlite::ffi::sqlite3_malloc64(len as u64) } as *mut u8;
    let ptr = NonNull::new(ptr).expect("sqlite3_malloc64 returned null");
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.as_ptr(), len);
        OwnedData::from_raw_nonnull(ptr, len)
    }
}

async fn assert_rows(db: &DbHandle, query: &str, rows: usize) {
    let json = db.query(query, &[]).await.expect("scan rows");
    assert!(json.contains(&rows.to_string()), "row count mismatch: {json}");
}

/// Time `routine` and drop what it returns, untimed, before the next one: a
/// ledger has one writer, and a copy of a million rows is large.
fn each<T>(b: &mut Bencher, mut routine: impl FnMut() -> T) {
    b.iter_batched(|| (), |()| routine(), BatchSize::PerIteration);
}

/// `write()` returns when the queue takes the row; closing makes it durable;
/// reopening finds it.
fn writes(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("write");
    group.sample_size(10);
    group.bench_function("accept_dns_100k", |b| {
        b.iter_batched(
            || rt.block_on(Ledger::create()),
            |ledger| {
                rt.block_on(write_dns_rows(&ledger.db));
                ledger
            },
            BatchSize::PerIteration,
        );
    });
    let written = || {
        rt.block_on(async {
            let ledger = Ledger::create().await;
            write_dns_rows(&ledger.db).await;
            ledger
        })
    };
    group.bench_function("close_flush_100k", |b| {
        b.iter_batched(
            written,
            |ledger| {
                drop(ledger.db);
                ledger.dir
            },
            BatchSize::PerIteration,
        );
    });
    let Ledger { db, dir } = written();
    drop(db);
    let path = dir.path().join("session.db");
    group.bench_function("reopen_count_100k", |b| {
        each(b, || {
            rt.block_on(async {
                let db = open(&path).await;
                assert_rows(&db, "SELECT COUNT(*) AS count FROM dns_events", WRITE_ROWS).await;
                db
            })
        });
    });
    group.finish();
}

/// Opening and scanning a million rows in place, against copying the file
/// into an in-memory database first.
fn reads(c: &mut Criterion) {
    let rt = runtime();
    let dir = tempfile::tempdir().expect("temp db dir");
    let path = dir.path().join("session.db");
    seed_dns_rows(&path, READ_ROWS);

    let mut group = c.benchmark_group("read");
    group.sample_size(10);
    // Copies first: a handle leaves the file in WAL mode, which an in-memory
    // database cannot read.
    let from_file = || in_memory(sqlite_owned_data_from_mmap(&path));
    group.bench_function("deserialize_mmap_1m", |b| each(b, from_file));
    group.bench_function("serialize_deserialize_1m", |b| {
        each(b, || {
            let mut source = Connection::open(&path).expect("open source db for sqlite serialize");
            let data = source.serialize("main").expect("serialize source DB");
            in_memory(sqlite_owned_data_from_bytes(&data))
        });
    });
    let copy = from_file();
    group.bench_function("in_memory_scan_1m", |b| {
        b.iter(|| {
            let count: i64 = copy.query_row(SCAN, [], |row| row.get(0)).expect("scan copied rows");
            assert_eq!(count, READ_ROWS as i64);
        });
    });
    drop(copy);

    group.bench_function("handle_open_1m", |b| {
        each(b, || rt.block_on(open(&path)));
    });
    let db = rt.block_on(open(&path));
    group.bench_function("handle_scan_1m", |b| {
        b.iter(|| rt.block_on(assert_rows(&db, SCAN, READ_ROWS)));
    });
    drop(db);
    group.finish();
}

fn in_memory(data: OwnedData) -> Connection {
    let mut conn = Connection::open_in_memory().expect("open in-memory db");
    conn.deserialize("main", data, true).expect("deserialize into memory");
    conn
}

/// Bodies read from a separate external handle while the writer stays open:
/// the service's view of a live `capsem-process` ledger.
///
/// `cold_newest` is the worst case for a route: a fresh reader asked for the
/// last body of the block still being appended, which inflates everything
/// before it in that block. `warm_previous` is the next row a UI asks for.
fn archive(c: &mut Criterion) {
    let rt = runtime();
    let mut group = c.benchmark_group("archive");
    group.sample_size(20);
    group.bench_function("write_net_bodies", |b| {
        b.iter_batched(
            || rt.block_on(Ledger::create()),
            |ledger| {
                rt.block_on(write_bodies(&ledger.db));
                ledger
            },
            BatchSize::PerIteration,
        );
    });

    let live = rt.block_on(Ledger::create());
    rt.block_on(write_bodies(&live.db));
    let path = live.dir.path().join("session.db");
    let newest = ARCHIVE_EXCHANGES - 1;
    for (case, before, wanted) in [
        ("cold_read_newest_body", None, newest),
        ("warm_read_previous_body", Some(newest), newest - 1),
        ("cold_read_oldest_body", None, 0),
    ] {
        group.bench_function(case, |b| {
            b.iter_batched(
                || {
                    rt.block_on(async {
                        let reader = external_reader(&path).await;
                        if let Some(first) = before {
                            read_response(&reader, first).await;
                        }
                        reader
                    })
                },
                |reader| {
                    rt.block_on(read_response(&reader, wanted));
                    reader
                },
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, writes, reads, archive);
criterion_main!(benches);
