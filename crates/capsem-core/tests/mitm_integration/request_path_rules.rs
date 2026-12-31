//! A rule on `http.path` holds however the guest spells the path.

use super::http_framing::exchange;

const NO_ADMIN: &str = r#"
[profiles.rules.no_admin]
name = "no_admin"
action = "block"
match = 'http.path == "/admin"'
"#;

fn get(port: u16, path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").into_bytes()
}

#[tokio::test]
async fn a_path_rule_stops_another_spelling_before_the_server_sees_it() {
    for path in [
        "/admin",
        "//admin",
        "/%61dmin",
        "/a/../admin",
        "/a/%2e%2e/admin",
        "/admin?q=1",
    ] {
        let (response, upstream) = exchange(NO_ADMIN, |port| get(port, path)).await;
        assert_eq!(upstream, None, "{path} reached the server");
        assert!(response.starts_with("HTTP/1.1 403"), "{path}: {response}");
    }
}

#[tokio::test]
async fn an_allowed_path_is_forwarded_exactly_as_sent() {
    for path in ["/a//b", "/%61dmins", "/a%2Fb/../c"] {
        let (response, upstream) = exchange(NO_ADMIN, |port| get(port, path)).await;
        assert!(response.starts_with("HTTP/1.1 200"), "{path}: {response}");
        let upstream = upstream.expect("an allowed request is forwarded");
        assert!(upstream.starts_with(&format!("GET {path} HTTP/1.1")), "{upstream}");
    }
}
