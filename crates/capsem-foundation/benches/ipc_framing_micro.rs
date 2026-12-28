//! What one service-to-process message costs to encode and decode.

use capsem_proto::ipc::ServiceToProcess;
use criterion::{black_box, criterion_group, criterion_main, Criterion};

fn ipc_framing(c: &mut Criterion) {
    let ping = ServiceToProcess::Ping;
    let encoded_ping = rmp_serde::to_vec_named(&ping).unwrap();
    let file = ServiceToProcess::WriteFile {
        id: 7,
        path: "/root/bench.bin".into(),
        data: vec![0xff; 1024 * 1024],
    };

    c.bench_function("bounded_msgpack_ping_encode", |b| {
        b.iter(|| rmp_serde::to_vec_named(black_box(&ping)).unwrap());
    });
    c.bench_function("bounded_msgpack_ping_decode", |b| {
        b.iter(|| rmp_serde::from_slice::<ServiceToProcess>(black_box(&encoded_ping)).unwrap());
    });
    c.bench_function("bounded_msgpack_file_1m_roundtrip", |b| {
        b.iter(|| {
            let bytes = rmp_serde::to_vec_named(black_box(&file)).unwrap();
            rmp_serde::from_slice::<ServiceToProcess>(black_box(&bytes)).unwrap()
        });
    });
}

criterion_group!(benches, ipc_framing);
criterion_main!(benches);
