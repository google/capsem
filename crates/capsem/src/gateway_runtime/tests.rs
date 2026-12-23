use super::*;

#[tokio::test]
async fn gateway_runtime_url_rejects_cross_instance_fallbacks() {
    let run_dir = tempfile::tempdir().unwrap();
    assert!(gateway_url_from_runtime(run_dir.path()).await.is_none());

    std::fs::write(run_dir.path().join("gateway.port"), "not-a-port\n").unwrap();
    assert!(gateway_url_from_runtime(run_dir.path()).await.unwrap().is_err());

    std::fs::write(run_dir.path().join("gateway.port"), "0\n").unwrap();
    assert!(gateway_url_from_runtime(run_dir.path()).await.unwrap().is_err());

    std::fs::write(run_dir.path().join("gateway.port"), "49152\n").unwrap();
    assert_eq!(
        gateway_url_from_runtime(run_dir.path()).await.unwrap().unwrap(),
        "http://127.0.0.1:49152"
    );
}

#[tokio::test]
async fn gateway_runtime_rejects_symlinks_and_authority_injection_in_port_file() {
    use std::os::unix::fs::symlink;

    let run_dir = tempfile::tempdir().unwrap();
    let target = run_dir.path().join("real.port");
    std::fs::write(&target, "49152\n").unwrap();
    let port_link = run_dir.path().join("gateway.port");
    symlink(&target, &port_link).unwrap();
    let token_path = run_dir.path().join("gateway.token");

    assert!(gateway_url_from_runtime(run_dir.path()).await.unwrap().is_err());
    assert!(matches!(
        read_local_gateway_credentials(&port_link, &token_path).await,
        LocalGatewayCredentials::Invalid(_)
    ));

    std::fs::remove_file(&port_link).unwrap();
    assert_eq!(
        read_local_gateway_credentials(&port_link, &token_path).await,
        LocalGatewayCredentials::Missing
    );

    std::fs::write(&port_link, "19222@evil.example\n").unwrap();
    std::fs::write(&token_path, "top-secret-token\n").unwrap();
    assert!(matches!(
        read_local_gateway_credentials(&port_link, &token_path).await,
        LocalGatewayCredentials::Invalid(_)
    ));

    std::fs::remove_file(&token_path).unwrap();
    std::fs::write(&port_link, "19222\n").unwrap();
    symlink(&target, &token_path).unwrap();
    assert!(matches!(
        read_local_gateway_credentials(&port_link, &token_path).await,
        LocalGatewayCredentials::Invalid(_)
    ));

    std::fs::remove_file(&token_path).unwrap();
    std::fs::write(&token_path, "top-secret-token\n").unwrap();
    let creds = read_local_gateway_credentials(&port_link, &token_path).await;
    assert!(!format!("{creds:?}").contains("top-secret-token"), "{creds:?}");
    assert_eq!(
        creds,
        LocalGatewayCredentials::Ready {
            port: 19222,
            token: "top-secret-token".into()
        }
    );
}

#[tokio::test]
async fn loopback_http_client_does_not_follow_redirects() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 512];
        let _ = stream.read(&mut buf).await;
        stream
            .write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/leak\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });
    let resp = loopback_http_client()
        .unwrap()
        .get(format!("http://{addr}/vms/list"))
        .header("Authorization", "Bearer top-secret")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::FOUND);
    server.await.unwrap();
}
