use super::*;

#[tokio::test(start_paused = true)]
async fn stalled_admission_times_out_before_upstream_without_bypassing_inspection() {
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_port = upstream_listener.local_addr().unwrap().port();
    let (config, _db) = make_proxy_config_full(&["127.0.0.1"], &[], false, &[80, upstream_port]);
    let _held = config.semantic_body_budget.exhaust().await;
    let (proxy_task, proxy_addr) = spawn_proxy(config).await;

    let mut tcp = tokio::net::TcpStream::connect(proxy_addr).await.unwrap();
    let request = format!(
        "POST /api/generate HTTP/1.1\r\nHost: 127.0.0.1:{upstream_port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(120), tcp.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    proxy_task.await.unwrap();
    assert!(String::from_utf8_lossy(&response).contains("HTTP/1.1 502"));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), upstream_listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn queued_model_request_reaches_upstream_after_body_capacity_returns() {
    let (upstream_port, upstream) = spawn_fake_upstream(|mut socket| {
        Box::pin(async move {
            let request = read_http11_request(&mut socket).await;
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await
                .unwrap();
            request
        })
    })
    .await;
    let (config, _db) = make_proxy_config_full(&["127.0.0.1"], &[], false, &[80, upstream_port]);
    let held = config.semantic_body_budget.exhaust().await;
    let (proxy, addr) = spawn_proxy(config).await;
    let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
    socket.write_all(format!("POST /api/generate HTTP/1.1\r\nHost: 127.0.0.1:{upstream_port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").as_bytes()).await.unwrap();
    let mut byte = [0];
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), socket.read(&mut byte))
            .await
            .is_err(),
        "capacity pressure must wait instead of returning 502"
    );
    drop(held);
    let mut response = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(5), socket.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    proxy.await.unwrap();
    assert!(String::from_utf8_lossy(&response).contains("HTTP/1.1 200"));
    assert!(String::from_utf8_lossy(&upstream.await.unwrap()).contains("POST /api/generate"));
}

/// Exchange one model request, returning what the upstream and the guest saw.
async fn model_exchange(path: &str, request_body: &[u8], response: Vec<u8>) -> (Vec<u8>, Vec<u8>) {
    let (upstream_port, upstream) = spawn_fake_upstream(move |mut socket| {
        Box::pin(async move {
            let request = read_http11_request(&mut socket).await;
            socket.write_all(&response).await.unwrap();
            request
        })
    })
    .await;
    let (config, _db) = make_proxy_config_full(&["127.0.0.1"], &[], false, &[80, upstream_port]);
    let (proxy, addr) = spawn_proxy(config).await;
    let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{upstream_port}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        request_body.len()
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(request_body).await.unwrap();
    let mut received = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), socket.read_to_end(&mut received))
        .await
        .unwrap()
        .unwrap();
    proxy.await.unwrap();
    (http_body(&upstream.await.unwrap()), http_body(&received))
}

fn http_body(message: &[u8]) -> Vec<u8> {
    let head = message.windows(4).position(|window| window == b"\r\n\r\n").unwrap();
    message[head + 4..].to_vec()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut encoder, bytes).unwrap();
    encoder.finish().unwrap()
}

/// Audio uploads and generated audio travel over collected model endpoints.
/// Policy sees them as lossy text, which must never replace the real bytes.
#[tokio::test]
async fn binary_model_bodies_cross_the_proxy_unchanged_in_both_directions() {
    let upload = b"RIFF\xff\xfe\x00\x80upload".to_vec();
    let audio = b"ID3\xff\xfb\x90\x00audio".to_vec();
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        audio.len()
    )
    .into_bytes();
    response.extend_from_slice(&audio);

    let (sent, received) = model_exchange("/api/generate", &upload, response).await;

    assert_eq!(sent, upload, "the upstream must receive the guest's exact bytes");
    assert_eq!(received, audio, "the guest must receive the upstream's exact bytes");
}

/// Content-Encoding describes one gzip layer. The collected path removes it
/// before policy runs, so the forwarding hook must not remove a second one.
#[tokio::test]
async fn collected_model_response_is_decoded_exactly_once() {
    let artifact = gzip(b"a gzip artifact returned by a model endpoint");
    let wire = gzip(&artifact);
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        wire.len()
    )
    .into_bytes();
    response.extend_from_slice(&wire);

    let (_, received) = model_exchange("/api/generate", b"{}", response).await;

    assert_eq!(received, artifact);
}

/// Each turn stays open until the provider has seen all of them, so a limit on
/// concurrent turns shows as a deadlock here rather than as a late 502.
#[tokio::test]
async fn concurrent_model_turns_do_not_wait_for_each_other() {
    const TURNS: usize = 6;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_port = listener.local_addr().unwrap().port();
    let all_open = Arc::new(tokio::sync::Barrier::new(TURNS));
    let upstream = tokio::spawn(async move {
        let mut turns = tokio::task::JoinSet::new();
        for _ in 0..TURNS {
            let (mut socket, _) = listener.accept().await.unwrap();
            let all_open = Arc::clone(&all_open);
            turns.spawn(async move {
                read_http11_request(&mut socket).await;
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nturn")
                    .await
                    .unwrap();
                all_open.wait().await;
                socket.write_all(b" end").await.unwrap();
            });
        }
        while let Some(turn) = turns.join_next().await {
            turn.unwrap();
        }
    });
    let (config, _db) = make_proxy_config_full(&["127.0.0.1"], &[], false, &[80, upstream_port]);
    let mut guests = tokio::task::JoinSet::new();
    for _ in 0..TURNS {
        let (_proxy, addr) = spawn_proxy(Arc::clone(&config)).await;
        guests.spawn(async move {
            let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
            let request = format!(
                "POST /api/generate HTTP/1.1\r\nHost: 127.0.0.1:{upstream_port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
            socket.write_all(request.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            socket.read_to_end(&mut response).await.unwrap();
            http_body(&response)
        });
    }
    let served = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while let Some(body) = guests.join_next().await {
            assert_eq!(body.unwrap(), b"turn end");
        }
    });
    served.await.expect("every turn is in flight at the same time");
    upstream.await.unwrap();
}
