use super::*;
use crate::test_gateway::Server;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn binary_response_preserves_content_type_and_bytes() {
    let mut server = Server::respond(|_| {
        axum::http::Response::builder()
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(axum::body::Body::from(vec![0, 255, 13, 10]))
            .unwrap()
    })
    .await;
    let response = server
        .client()
        .request_response(Method::GET, "/files", Request::default())
        .await
        .unwrap();
    assert_eq!(response.body, [0, 255, 13, 10]);
    assert_eq!(response.content_type.as_deref(), Some("application/octet-stream"));
    let (parts, _) = server.received.recv().await.unwrap();
    assert_eq!(parts.headers[AUTHORIZATION], "Bearer private-token");
}

#[test]
fn invalid_configuration_fails_without_network() {
    for url in [
        "broken",
        "file:///tmp/sock",
        "ftp://host",
        "http://user@host",
        "http://u:p@host",
        "http://host?a=1",
        "http://host#hash",
    ] {
        assert!(matches!(
            Transport::new(url, "token", Duration::from_secs(1)),
            Err(Error::InvalidInput(_))
        ));
    }
    for token in ["", "abc\r\nevil", "abc\0"] {
        assert!(matches!(
            Transport::new("http://localhost", token, Duration::from_secs(1)),
            Err(Error::InvalidInput(_))
        ));
    }
    assert!(Transport::new("http://localhost", "token", Duration::ZERO).is_err());
    let client = Transport::new("https://localhost", "private-token", Duration::from_secs(1)).unwrap();
    assert!(!format!("{client:?}").contains("private-token"));
}

#[tokio::test]
async fn path_query_auth_and_binary_payload_survive_http() {
    let mut server = Server::reply(200, b"\0\xff\r\n", None).await;
    let client = Transport::new(
        &format!("{}/prefix/", server.url),
        "private-token",
        Duration::from_secs(2),
    )
    .unwrap();
    let result = client
        .request(
            Method::POST,
            "/vms/{id}/copy",
            Request {
                parameters: &[("id", "a/b ?#%é")],
                query: &[
                    ("path", "/space here/é".into()),
                    ("layers", "net,model".into()),
                    ("enabled", "false".into()),
                ],
                body: Some(vec![0, 255, 13, 10]),
                content_type: MediaType::Binary,
                accept: MediaType::Binary,
                options: CallOptions {
                    timeout: Some(Duration::from_secs(1)),
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(result, b"\0\xff\r\n");
    let (parts, body) = server.received.recv().await.unwrap();
    assert_eq!(parts.method, Method::POST);
    assert_eq!(parts.uri.path(), "/prefix/vms/a%2Fb%20%3F%23%25%C3%A9/copy");
    assert_eq!(
        parts.uri.query(),
        Some("path=%2Fspace+here%2F%C3%A9&layers=net%2Cmodel&enabled=false")
    );
    assert_eq!(parts.headers[AUTHORIZATION], "Bearer private-token");
    assert_eq!(parts.headers[ACCEPT], "application/octet-stream");
    assert_eq!(parts.headers[CONTENT_TYPE], "application/octet-stream");
    assert_eq!(body, result);
}

#[tokio::test]
async fn json_content_and_no_body_requests() {
    let mut server = Server::reply(200, b"{}", None).await;
    let client = server.client();
    for body in [None, Some(b"{\"confirm\":true}".to_vec())] {
        client
            .request(
                Method::DELETE,
                "/vm",
                Request {
                    body: body.clone(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let (parts, actual) = server.received.recv().await.unwrap();
        assert_eq!(parts.headers[ACCEPT], "application/json");
        assert_eq!(parts.headers.contains_key(CONTENT_TYPE), body.is_some());
        assert_eq!(actual, body.unwrap_or_default());
    }
}

#[tokio::test]
async fn invalid_requests_do_not_reach_gateway() {
    let mut server = Server::reply(200, b"{}", None).await;
    let client = server.client();
    for path in [
        "relative",
        "/a?query",
        "/a#hash",
        "/{missing}",
        "/a{bad}",
        "/{bad",
        "/a//b",
        "/../b",
    ] {
        assert!(matches!(
            client.request(Method::GET, path, Request::default()).await,
            Err(Error::InvalidInput(_))
        ));
    }
    for value in ["", ".", ".."] {
        assert!(matches!(
            client
                .request(
                    Method::GET,
                    "/{id}",
                    Request {
                        parameters: &[("id", value)],
                        ..Default::default()
                    }
                )
                .await,
            Err(Error::InvalidInput(_))
        ));
    }
    let request = Request {
        options: CallOptions {
            timeout: Some(Duration::ZERO),
        },
        ..Default::default()
    };
    assert!(matches!(
        client.request(Method::GET, "/vm", request).await,
        Err(Error::InvalidInput(_))
    ));
    assert!(server.received.try_recv().is_err());
}

#[tokio::test]
async fn errors_and_redirects_are_returned_once_without_following() {
    let mut destination = Server::reply(200, b"secret", None).await;
    for status in [301, 302, 303, 307, 308, 401, 403, 404, 409, 429, 500, 503] {
        let mut server = Server::reply(status, b"denied\xff", Some(destination.url.clone())).await;
        let error = server
            .client()
            .request(Method::POST, "/mutate", Request::default())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Http { status: actual, body } if actual == status && body == b"denied\xff"));
        assert!(server.received.recv().await.is_some());
        assert!(server.received.try_recv().is_err());
        assert!(destination.received.try_recv().is_err());
    }
}

#[tokio::test]
async fn refused_connection_is_typed() {
    let mut server = Server::reply(200, b"{}", None).await;
    let client = server.client();
    server.task.abort();
    let _ = (&mut server.task).await;
    assert!(matches!(
        client.request(Method::GET, "/vm", Request::default()).await,
        Err(Error::Transport(_))
    ));
}

#[tokio::test]
async fn deadlines_cover_headers_and_body_and_dropped_futures_disconnect() {
    for (headers, cancel) in [(false, false), (true, false), (true, true)] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let client = Transport::new(&url, "token", Duration::from_secs(1)).unwrap();
        let (started, ready) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 4096];
            let mut received = Vec::new();
            while !received.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let count = socket.read(&mut buffer).await.unwrap();
                assert!(count > 0);
                received.extend_from_slice(&buffer[..count]);
            }
            if headers {
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\na")
                    .await
                    .unwrap();
            }
            started.send(()).unwrap();
            match socket.read(&mut buffer).await {
                Ok(count) => assert_eq!(count, 0),
                Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
            }
        });
        let mut request = tokio::spawn(async move { client.request(Method::GET, "/vm", Request::default()).await });
        ready.await.unwrap();
        if cancel {
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
        } else {
            let error = tokio::time::timeout(Duration::from_secs(5), &mut request)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(matches!(error, Error::Transport(error) if error.is_timeout()));
        }
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn a_refusal_is_readable_and_never_repeats_the_token() {
    for (body, expected) in [
        (
            r#"{"error":"busy: private-token\nprivate-token"}"#,
            Some("busy: [redacted][redacted]"),
        ),
        (r#"{"error":""}"#, None),
        ("denied\n", Some("denied")),
    ] {
        let server = Server::reply(409, body.as_bytes(), None).await;
        let error = server
            .client()
            .request(Method::GET, "/status", Request::default())
            .await
            .unwrap_err();
        assert_eq!(error.gateway_message().as_deref(), expected);
        assert!(!format!("{error:?}").contains("private-token"));
    }
    assert_eq!(Error::Cancelled.gateway_message(), None);
}
