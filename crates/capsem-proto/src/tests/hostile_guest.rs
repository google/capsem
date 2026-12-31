//! Every decoder a sandbox can feed, given frames no agent sends. The guest
//! chooses each byte, so a decoder may only accept or refuse: it may not
//! panic, run out of stack, or trust a length it has not received.

use super::*;

type Decoder = (&'static str, fn(&[u8]) -> bool);

const DECODERS: &[Decoder] = &[
    ("control", |bytes| decode_guest_msg(bytes).is_ok()),
    ("audit", |bytes| decode_audit_record(bytes).is_ok()),
    ("dns", |bytes| decode_dns_session_message(bytes).is_ok()),
    ("exec", |bytes| {
        let mut framed = (bytes.len() as u32).to_be_bytes().to_vec();
        framed.extend_from_slice(bytes);
        exec_stream::read_exec_output(&mut framed.as_slice()).is_ok()
    }),
];

/// MessagePack's own markers, plus the ends of the small-integer ranges.
const MARKERS: &[u8] = &[
    0x00, 0x7f, 0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xbf, 0xc0, 0xc1, 0xc3, 0xc4, 0xc6, 0xc7, 0xc9, 0xca, 0xcb, 0xcf, 0xd3,
    0xd4, 0xd8, 0xd9, 0xdb, 0xdc, 0xdd, 0xde, 0xdf, 0xe0, 0xff,
];

fn samples() -> Vec<Vec<u8>> {
    let guest = |message| encode_guest_msg(&message).unwrap()[4..].to_vec();
    vec![
        guest(GuestToHost::Pong),
        guest(GuestToHost::ExecDone { id: 7, exit_code: -1 }),
        guest(GuestToHost::BootTiming {
            stages: vec![BootStage {
                name: "overlay".into(),
                duration_ms: 12,
            }],
        }),
        guest(GuestToHost::FileContent {
            id: 9,
            path: "a/b".into(),
            data: vec![1, 2, 3],
        }),
        guest(GuestToHost::SnapshotTransitioned {
            id: 3,
            frozen: true,
            error: Some("busy".into()),
        }),
        encode_audit_record(&AuditRecord {
            timestamp_us: 1,
            pid: 2,
            ppid: 1,
            uid: 0,
            exe: "/bin/sh".into(),
            comm: Some("sh".into()),
            argv: "sh -c true".into(),
            cwd: None,
            tty: None,
            session_id: Some(1),
            parent_exe: None,
            audit_id: "1:1".into(),
        })
        .unwrap()[4..]
            .to_vec(),
    ]
}

#[test]
fn every_truncated_or_altered_frame_is_accepted_or_refused() {
    for sample in samples() {
        for (_, decode) in DECODERS {
            for length in 0..sample.len() {
                decode(&sample[..length]);
            }
            for position in 0..sample.len() {
                let mut altered = sample.clone();
                for &marker in MARKERS {
                    altered[position] = marker;
                    decode(&altered);
                }
            }
        }
    }
}

#[test]
fn a_frame_cut_anywhere_is_never_a_message() {
    for sample in samples() {
        for length in 0..sample.len() {
            assert!(decode_guest_msg(&sample[..length]).is_err());
            assert!(decode_audit_record(&sample[..length]).is_err());
        }
    }
}

/// A frame of the largest size, nested as deeply as it can be, in the places
/// a decoder looks: the whole message, an unknown field, and the content that
/// arrives before the tag saying what it is.
#[test]
fn the_deepest_frame_the_wire_allows_is_refused_on_a_worker_stack() {
    let room = MAX_FRAME_SIZE as usize - 64;
    let mut frames = Vec::new();
    for opening in [&[0x91u8][..], &[0x81, 0xa1, b'x'], &[0x81, 0x90]] {
        let nest = opening.repeat(room / opening.len());
        for prefix in [&b""[..], b"\x82\xa1x", b"\x82\xa1d", b"\x82\xa1t\xa4Pong\xa1d"] {
            frames.push([prefix, &nest].concat());
        }
    }
    // The runtime's worker threads have this much stack.
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            for frame in &frames {
                for (name, decode) in DECODERS {
                    assert!(!decode(frame), "{name} accepted a nest");
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_length_that_promises_more_than_the_frame_holds_is_refused() {
    for marker in [0xc6u8, 0xc9, 0xdb, 0xdd, 0xdf] {
        let promise = [&[marker][..], &u32::MAX.to_be_bytes()].concat();
        for prefix in [&b""[..], b"\x82\xa1t\xaaBootTiming\xa1d\x81\xa6stages", b"\x82\xa1d"] {
            let frame = [prefix, &promise].concat();
            for (name, decode) in DECODERS {
                assert!(!decode(&frame), "{name} accepted marker {marker:#x}");
            }
        }
    }
}
