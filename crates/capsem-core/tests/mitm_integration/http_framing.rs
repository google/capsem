//! What the upstream reads must be the request the rules judged.
//!
//! A guest writes its own bytes, so any header or framing two parsers can
//! read differently is a way to have one request judged and another served.

use std::time::Duration;

use super::*;

/// Send raw bytes to a proxy with one plain-HTTP upstream. Returns what the
/// guest read and what the upstream read, `None` when it was never dialed.
pub(super) async fn exchange(rules: &str, request: impl FnOnce(u16) -> Vec<u8>) -> (String, Option<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let upstream = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_http11_request(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .unwrap();
        String::from_utf8_lossy(&request).into_owned()
    });
    let (config, _db) = make_proxy_config_with_security_rules(security_rules_from_toml(rules), &[80, port]);
    let (proxy, address) = spawn_proxy(config).await;
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    socket.write_all(&request(port)).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), socket.read_to_end(&mut response))
        .await
        .expect("the proxy answers")
        .unwrap();
    proxy.await.unwrap();
    // The proxy is done, so a dial that has not happened never will.
    let observed = if upstream.is_finished() || String::from_utf8_lossy(&response).ends_with("ok") {
        Some(upstream.await.unwrap())
    } else {
        upstream.abort();
        None
    };
    (String::from_utf8_lossy(&response).into_owned(), observed)
}

#[tokio::test]
async fn a_request_naming_two_hosts_is_refused_before_dialing() {
    for upgrade in [
        "",
        "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n",
    ] {
        let (response, upstream) = exchange("", |port| {
            format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: other.example\r\n{upgrade}Connection: close\r\n\r\n"
            )
            .into_bytes()
        })
        .await;
        assert_eq!(upstream, None, "rules judged one host and the upstream could serve the other");
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    }
}

/// The network may deliver one request in any number of pieces.
#[tokio::test]
async fn the_test_upstream_reads_a_chunked_body_to_its_last_chunk() {
    let request = b"POST / HTTP/1.1\r\ntransfer-encoding: chunked\r\n\r\n4\r\nabcd\r\n0\r\n\r\n";
    for split in 1..request.len() {
        // The pipe holds one piece, so the reader sees the two separately.
        let (mut client, mut server) = tokio::io::duplex(split.max(request.len() - split));
        let (first, second) = request.split_at(split);
        let send = async {
            client.write_all(first).await.unwrap();
            tokio::task::yield_now().await;
            client.write_all(second).await.unwrap();
        };
        let (_, received) = tokio::join!(send, read_http11_request(&mut server));
        assert_eq!(received, request, "split at {split}");
    }
}

/// The body one parser reads must be the body the other reads.
#[tokio::test]
async fn conflicting_body_framing_reaches_the_upstream_as_one_framing_or_not_at_all() {
    for framing in [
        "Content-Length: 4\r\nTransfer-Encoding: chunked",
        "Transfer-Encoding: chunked\r\nContent-Length: 4",
    ] {
        let (_, upstream) = exchange("", |port| {
            format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{framing}\r\nConnection: close\r\n\r\n4\r\nabcd\r\n0\r\n\r\n")
                .into_bytes()
        })
        .await;
        let upstream = upstream.expect("a chunked body is one body");
        assert!(upstream.contains("transfer-encoding: chunked"), "{upstream}");
        assert!(!upstream.contains("content-length"), "{framing:?}: {upstream}");
        assert!(upstream.ends_with("4\r\nabcd\r\n0\r\n\r\n"), "{upstream}");
    }
    for framing in [
        "Content-Length: 4\r\nContent-Length: 11",
        "Content-Length: +4",
        "Transfer-Encoding: chunked, identity",
        "Transfer-Encoding: xchunked",
        "Transfer-Encoding : chunked",
    ] {
        let (response, upstream) = exchange("", |port| {
            format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{framing}\r\nConnection: close\r\n\r\n4\r\nabcd\r\n0\r\n\r\n")
                .into_bytes()
        })
        .await;
        assert_eq!(upstream, None, "{framing:?}");
        assert!(response.starts_with("HTTP/1.1 400"), "{framing:?}: {response}");
    }
}
