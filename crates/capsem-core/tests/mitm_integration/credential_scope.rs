use capsem_core::credential_broker::{
    substitute_scoped_upstream_credentials, BrokeredUpstreamCredentials, HttpCredentialAuthority,
};
use capsem_core::net::policy_config::{DetectionLevel, SecurityPluginConfig, SecurityPluginMode};
use capsem_core::net::proxy_engine::{ProxyCredentials, ProxyEngine, ProxyPolicySnapshot};
use capsem_credentials::{CredentialPersistence, CredentialStore, HttpCredentialBinding, HttpCredentialPlacement};
use tokio_rustls::TlsAcceptor;

use super::resolved_upstream::{dial_probe, plain_http, resolving};
use super::*;

struct ApprovedBinding {
    store: CredentialStore,
    binding_id: uuid::Uuid,
}

impl ProxyCredentials for ApprovedBinding {
    fn substitute_upstream(
        &self,
        domain: &str,
        https_port: Option<u16>,
        _provider: Option<capsem_core::net::ai_traffic::ProviderKind>,
        headers: &mut http::HeaderMap,
        query: Option<&str>,
    ) -> Result<BrokeredUpstreamCredentials, String> {
        let origin = https_port
            .map(|port| reqwest::Url::parse(&format!("https://{domain}:{port}")))
            .transpose()
            .map_err(|error| error.to_string())?;
        let authority = origin.as_ref().map(|origin| HttpCredentialAuthority {
            store: &self.store,
            origin,
            approved: std::slice::from_ref(&self.binding_id),
        });
        substitute_scoped_upstream_credentials(headers, query, authority.as_ref())
    }
}

const SECRET: &str = "fixture-upstream-material";

/// A proxy whose session approved one credential for `origin`'s
/// authorization header, and the reference a guest holds for it.
fn proxy_with_approved_credential(
    origin: &str,
    rules: capsem_core::net::policy_config::SecurityRuleSet,
    network: NetworkMechanics,
) -> (Arc<MitmProxyConfig>, Arc<DbWriter>, String) {
    let store = CredentialStore::default();
    let record = store
        .register_http(
            HttpCredentialBinding::new(origin, HttpCredentialPlacement::Header("authorization".into())).unwrap(),
            SECRET,
            CredentialPersistence::Memory,
        )
        .unwrap();
    let reference = store.http_reference(record.id, &[record.id]).unwrap().unwrap();
    let (mut config, db) = make_proxy_config_with_mechanics(rules.clone(), network);
    let config_mut = Arc::get_mut(&mut config).unwrap();
    config_mut.upstream_tls = Arc::new(make_tls_client_config());
    let policy = config_mut.engine.policy().clone();
    let snapshot = policy.snapshot();
    policy.replace(ProxyPolicySnapshot::new(
        snapshot.digest().into(),
        snapshot.network().clone(),
        rules,
        BTreeMap::from([(
            "credential_broker".into(),
            SecurityPluginConfig {
                mode: SecurityPluginMode::Rewrite,
                detection_level: DetectionLevel::Informational,
                content: Default::default(),
            },
        )]),
        snapshot.model_endpoints().clone(),
    ));
    config_mut.engine = Arc::new(ProxyEngine::new(
        policy,
        db.clone(),
        Arc::new(ApprovedBinding {
            store,
            binding_id: record.id,
        }),
    ));
    (config, db, reference)
}

/// The guest reaches the bound host and port, but over plain HTTP. The
/// secret would cross the network in the clear, so it is never resolved.
#[tokio::test]
async fn approved_credential_is_not_resolved_over_plain_http() {
    let domain = HERMETIC_UPSTREAM_DOMAIN;
    let (port, dialed) = dial_probe().await;
    let mut network = NetworkMechanics::new();
    network.http_upstream_ports = vec![port];
    let (config, _db, reference) = proxy_with_approved_credential(
        &format!("https://{domain}:{port}"),
        security_rules_for_proxy(&[domain], &[], false),
        network,
    );
    let response = plain_http(
        resolving(config, domain, "127.0.0.1"),
        format!(
            "GET /plain HTTP/1.1\r\nHost: {domain}:{port}\r\nAuthorization: Bearer {reference}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 502"), "{response}");
    assert!(!response.contains(SECRET), "{response}");
    assert!(
        !dialed.await.unwrap(),
        "a refused credential request reached the upstream"
    );
}

/// The guest speaks TLS to the bound origin, and an administrator's override
/// carries it to the upstream as plain HTTP. The guest's TLS does not make
/// the upstream leg safe for the secret.
#[tokio::test]
async fn approved_credential_is_not_resolved_through_an_http_upstream_override() {
    let domain = HERMETIC_UPSTREAM_DOMAIN;
    let (port, dialed) = dial_probe().await;
    let mut network = NetworkMechanics::new();
    network.upstream_overrides.insert(
        format!("{domain}:443"),
        UpstreamOverride {
            dial: format!("127.0.0.1:{port}"),
            protocol: UpstreamOverrideProtocol::Http,
        },
    );
    let (config, _db, reference) = proxy_with_approved_credential(
        &format!("https://{domain}"),
        security_rules_for_proxy(&[domain], &[], false),
        network,
    );
    let (proxy, addr) = spawn_proxy(config).await;
    let tls = TlsConnector::from(Arc::new(make_tls_client_config()))
        .connect(
            ServerName::try_from(domain).unwrap(),
            tokio::net::TcpStream::connect(addr).await.unwrap(),
        )
        .await
        .unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.unwrap();
    tokio::spawn(connection);
    let request = hyper::Request::builder()
        .uri("/override")
        .header("host", domain)
        .header("authorization", format!("Bearer {reference}"))
        .body(Full::new(Bytes::new()))
        .unwrap();
    let response = sender.send_request(request).await.unwrap();
    assert_eq!(response.status(), 502);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert!(!String::from_utf8_lossy(&body).contains(SECRET));
    drop(sender);
    proxy.await.unwrap();
    assert!(
        !dialed.await.unwrap(),
        "a refused credential request reached the upstream"
    );
}

#[tokio::test]
async fn approved_credential_reaches_only_its_bound_field_over_verified_tls() {
    let domain = HERMETIC_UPSTREAM_DOMAIN;
    let ca = Arc::new(CertAuthority::load(CA_KEY, CA_CERT).unwrap());
    let acceptor = TlsAcceptor::from(mitm_proxy::make_server_tls_config(&ca));
    let (upstream_port, upstream) = spawn_fake_upstream(move |socket| {
        Box::pin(async move {
            let mut tls = acceptor.accept(socket).await.unwrap();
            let request = read_http11_request(&mut tls).await;
            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\nfixture reply")
                .await
                .unwrap();
            tls.shutdown().await.unwrap();
            request
        })
    })
    .await;
    let mut network = NetworkMechanics::new();
    network.upstream_overrides.insert(
        format!("{domain}:443"),
        UpstreamOverride {
            dial: format!("127.0.0.1:{upstream_port}"),
            protocol: UpstreamOverrideProtocol::Tls,
        },
    );
    let (config, db, reference) = proxy_with_approved_credential(
        &format!("https://{domain}"),
        security_rules_for_proxy(&[domain], &[], false),
        network,
    );
    let (proxy, addr) = spawn_proxy(config).await;
    let client = TlsConnector::from(Arc::new(make_tls_client_config()));
    let socket = tokio::net::TcpStream::connect(addr).await.unwrap();
    let tls = client
        .connect(ServerName::try_from(domain).unwrap(), socket)
        .await
        .unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.unwrap();
    tokio::spawn(connection);

    for (header, path, upgrade, expected) in [
        ("x-other-header", "/refused", false, 502),
        ("authorization", "/upgrade", true, 502),
        ("authorization", "/approved", false, 200),
    ] {
        let mut request = hyper::Request::builder()
            .uri(path)
            .header("host", domain)
            .header(header, format!("Bearer {reference}"));
        if upgrade {
            request = request.header("connection", "upgrade").header("upgrade", "websocket");
        }
        let request = request.body(Full::new(Bytes::new())).unwrap();
        let response = sender.send_request(request).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(!String::from_utf8_lossy(&body).contains(SECRET));
        assert_eq!(status, expected, "{path}: {}", String::from_utf8_lossy(&body));
    }
    drop(sender);
    let received = tokio::time::timeout(std::time::Duration::from_secs(5), upstream)
        .await
        .unwrap()
        .unwrap();
    let received = String::from_utf8(received).unwrap();
    assert!(received.starts_with("GET /approved "));
    assert!(received.contains(&format!("authorization: Bearer {SECRET}\r\n")));
    assert!(!received.contains(&reference));
    proxy.await.unwrap();

    db.flush().await;
    let events = db.reader().unwrap().recent_net_events(10).unwrap();
    let audit: Vec<_> = events
        .iter()
        .map(|event| (event.path.as_deref(), event.status_code))
        .collect();
    assert!(audit.contains(&(Some("/approved"), Some(200))), "recorded {audit:?}");
    assert!(audit.contains(&(Some("/refused"), Some(502))), "recorded {audit:?}");
    assert!(events.iter().any(|event| {
        event.path.as_deref() == Some("/approved") && event.credential_ref.as_deref() == Some(&reference)
    }));
    assert!(events
        .iter()
        .all(|event| !event.request_headers.as_deref().unwrap_or("").contains(SECRET)));
    let ledger = rusqlite::Connection::open(db.path()).unwrap();
    let injections: i64 = ledger.query_row(
        "SELECT count(*) FROM substitution_events WHERE substitution_ref = ?1 AND outcome = 'injected' AND algorithm = 'random'",
        [&reference],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(injections, 1);
}
