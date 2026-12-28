//! What the guest channel's frames cost to encode and decode.

use capsem_proto::{
    decode_dns_request, decode_guest_msg, decode_host_msg, decode_mcp_frame_body, encode_dns_request, encode_guest_msg,
    encode_host_msg, encode_mcp_frame, DnsRequest, GuestToHost, HostToGuest,
};
use criterion::{black_box, criterion_group, criterion_main, Criterion};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
struct LegacyDnsRequest {
    id: u32,
    raw: Vec<u8>,
    proto: String,
    process_name: Option<String>,
}

fn vsock_framing(c: &mut Criterion) {
    let host_frame = encode_host_msg(&HostToGuest::Ping { epoch_secs: 123 }).unwrap();
    let host_payload = &host_frame[4..];

    let guest_frame = encode_guest_msg(&GuestToHost::FileModified {
        path: "/root/bench/file.txt".to_string(),
        size: 128,
    })
    .unwrap();
    let guest_payload = &guest_frame[4..];

    let dns_request = DnsRequest {
        id: 1,
        raw: vec![0xab; 96],
        proto: "udp".to_string(),
        process_name: Some("bench".to_string()),
    };
    let dns_frame = encode_dns_request(&dns_request).unwrap();
    let dns_payload = &dns_frame[4..];
    let legacy_dns = LegacyDnsRequest {
        id: dns_request.id,
        raw: dns_request.raw.clone(),
        proto: dns_request.proto.clone(),
        process_name: dns_request.process_name.clone(),
    };
    let legacy_dns_payload = rmp_serde::to_vec_named(&legacy_dns).unwrap();

    let mcp_frame = encode_mcp_frame(
        7,
        0,
        "bench-agent",
        br#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"write_file","arguments":{"path":"poem.md"}}}"#,
    )
    .unwrap();
    let mcp_body = &mcp_frame[4..];

    // What the payload cost as an array of integers, kept as the reference.
    c.bench_function("legacy_dns_int_array_decode_payload", |b| {
        b.iter(|| rmp_serde::from_slice::<LegacyDnsRequest>(black_box(&legacy_dns_payload)).unwrap());
    });
    c.bench_function("host_control_decode_payload", |b| {
        b.iter(|| decode_host_msg(black_box(host_payload)).unwrap());
    });
    c.bench_function("guest_control_decode_payload", |b| {
        b.iter(|| decode_guest_msg(black_box(guest_payload)).unwrap());
    });
    c.bench_function("dns_msgpack_decode_payload", |b| {
        b.iter(|| decode_dns_request(black_box(dns_payload)).unwrap());
    });
    c.bench_function("mcp_frame_decode_body", |b| {
        b.iter(|| decode_mcp_frame_body(black_box(mcp_body)).unwrap());
    });
    c.bench_function("dns_msgpack_encode_decode_roundtrip", |b| {
        b.iter(|| {
            let frame = encode_dns_request(black_box(&dns_request)).unwrap();
            decode_dns_request(&frame[4..]).unwrap()
        });
    });
}

criterion_group!(benches, vsock_framing);
criterion_main!(benches);
