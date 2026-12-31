//! A rule on `http.body` holds for every body, not only the JSON ones the
//! proxy reads for its own reasons.

use super::http_framing::exchange;

const BLOCK_MARKER: &str = r#"
[profiles.rules.block_marker]
name = "block_marker"
action = "block"
match = 'http.method == "POST" && http.body.contains("MARKER")'
"#;

fn gzip(body: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut encoder, body).unwrap();
    encoder.finish().unwrap()
}

fn post(port: u16, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut request = format!(
        "POST /upload HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    request
}

#[tokio::test]
async fn a_body_rule_blocks_whatever_the_body_is_called() {
    for (headers, body) in [
        ("", b"a MARKER".to_vec()),
        ("Content-Type: text/plain\r\n", b"a MARKER".to_vec()),
        (
            "Content-Type: application/octet-stream\r\n",
            b"\xff\x00 MARKER".to_vec(),
        ),
        ("Content-Type: application/json\r\n", b"\"\xff MARKER\"".to_vec()),
        ("Content-Encoding: gzip\r\n", gzip(b"a MARKER")),
    ] {
        let (response, upstream) = exchange(BLOCK_MARKER, |port| post(port, headers, &body)).await;
        assert_eq!(upstream, None, "{headers:?} reached the upstream");
        assert!(response.starts_with("HTTP/1.1 403"), "{headers:?}: {response}");
    }
    let (response, upstream) = exchange(BLOCK_MARKER, |port| {
        format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nMAR\r\n3\r\nKER\r\n0\r\n\r\n").into_bytes()
    })
    .await;
    assert_eq!(upstream, None, "a marker split across chunks reached the upstream");
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
}

#[tokio::test]
async fn a_body_the_rule_does_not_match_is_forwarded_as_sent() {
    let body = gzip(b"nothing to see");
    let (response, upstream) = exchange(BLOCK_MARKER, |port| {
        post(port, "Content-Encoding: gzip\r\nX-Signed: yes\r\n", &body)
    })
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let upstream = upstream.expect("an allowed upload is forwarded");
    assert!(upstream.contains("content-encoding: gzip\r\n"), "{upstream}");
    assert!(
        upstream.contains(&format!("content-length: {}\r\n", body.len())),
        "{upstream}"
    );
    assert!(upstream.ends_with(&*String::from_utf8_lossy(&body)), "{upstream}");

    let (response, upstream) = exchange(BLOCK_MARKER, |port| {
        format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n0\r\n\r\n").into_bytes()
    })
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let upstream = upstream.unwrap();
    assert!(upstream.contains("transfer-encoding: chunked"), "{upstream}");
    assert!(upstream.contains("3\r\nabc\r\n"), "{upstream}");
}

/// What a rule looks for may lie in a body it cannot read.
#[tokio::test]
async fn a_body_no_rule_can_read_is_refused_only_when_a_rule_needs_it() {
    let request = |port| post(port, "Content-Encoding: br\r\n", b"opaque");
    let (response, upstream) = exchange(BLOCK_MARKER, request).await;
    assert_eq!(upstream, None);
    assert!(
        response.contains("block_marker"),
        "the refusal names the rule: {response}"
    );

    let elsewhere = r#"
[profiles.rules.block_marker]
name = "block_marker"
action = "block"
match = 'http.host == "elsewhere.example" && http.body.contains("MARKER")'
"#;
    let (response, upstream) = exchange(elsewhere, request).await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(upstream.is_some());
}
