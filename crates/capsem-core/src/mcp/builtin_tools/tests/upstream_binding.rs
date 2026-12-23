//! The built-in HTTP tools judge the addresses a host resolves to, refuse
//! non-public addresses no rule allowed, and pin the connection to the
//! addresses they judged. Before this the rules saw only the name: a name
//! that resolved to 127.0.0.1 or 169.254.169.254 reached it, and a name
//! whose answer changed between check and dial reached anything.

use super::*;

#[tokio::test]
async fn denied_header_get_is_recorded_as_get() {
    let rules = rules(
        r#"
        [profiles.rules.block_get]
        name = "block_get"
        action = "block"
        match = 'http.method == "GET"'
    "#,
    );
    let mut ledger = Vec::new();
    let response = call_builtin_tool(
        "http_headers",
        &serde_json::json!({"url": "http://127.0.0.1:9/", "method": "GET"}),
        &test_client(),
        &rules,
        &BTreeMap::new(),
        None,
        &mut ledger,
    )
    .await;
    assert_eq!(response.result.unwrap()["isError"], true);
    let BuiltinLedgerRecord::HttpRequest(record) = &ledger[0];
    assert_eq!(record.method, "GET");
    assert_eq!(record.decision, HttpDecision::Denied);
}

#[tokio::test]
async fn headers_fallback_cannot_authorize_post_and_then_send_a_blocked_head() {
    let fixture = spawn_builtin_http_fixture().await;
    let rules = rules(
        r#"
        [profiles.rules.allow_fixture]
        name = "allow_fixture"
        priority = 100
        action = "allow"
        match = 'http.host == "127.0.0.1"'
        [profiles.rules.block_head]
        name = "block_head"
        priority = 10
        action = "block"
        match = 'http.method == "HEAD"'
    "#,
    );
    for method in ["POST", "get"] {
        let mut ledger = Vec::new();
        let response = call_builtin_tool(
            "http_headers",
            &serde_json::json!({"url": format!("{}/", fixture.base_url), "method": method}),
            &test_client(),
            &rules,
            &BTreeMap::new(),
            Some(serde_json::json!(1)),
            &mut ledger,
        )
        .await;
        assert_eq!(
            response.result.unwrap()["isError"],
            true,
            "{method} bypassed the HEAD block"
        );
        assert!(fixture.state.requests().is_empty(), "blocked HEAD reached upstream");
        let BuiltinLedgerRecord::HttpRequest(record) = &ledger[0];
        assert_eq!(record.method, "HEAD");
        assert_eq!(record.decision, HttpDecision::Denied);
    }
    let response = call_builtin_tool(
        "http_headers",
        &serde_json::json!({"url": format!("{}/", fixture.base_url), "method": "GET"}),
        &test_client(),
        &rules,
        &BTreeMap::new(),
        None,
        &mut Vec::new(),
    )
    .await;
    assert_ne!(response.result.unwrap()["isError"], true);
    assert_eq!(fixture.state.requests().len(), 1);
    assert_eq!(fixture.state.requests()[0].method, http::Method::GET);
}
use std::net::SocketAddr;

fn rules(toml: &str) -> SecurityRuleSet {
    crate::net::policy_config::SecurityRuleProfile::parse_toml(toml)
        .and_then(|profile| {
            SecurityRuleSet::compile_profile(&profile, crate::net::policy_config::SecurityRuleSource::User)
        })
        .expect("test security rules compile")
}

#[tokio::test]
async fn a_name_that_resolves_to_loopback_needs_an_explicit_allow_rule() {
    let no_matching_rule = rules(
        r#"
        [profiles.rules.block_elsewhere]
        name = "block_elsewhere"
        action = "block"
        reason = "unrelated"
        match = 'http.host == "elsewhere.example"'
        "#,
    );
    for url in [
        "http://localhost:1/",
        "http://127.0.0.1:1/",
        "http://[::1]:1/",
        "http://0x7f000001:1/",
    ] {
        let refused = authorize_upstream(url, "GET", &no_matching_rule, &BTreeMap::new())
            .await
            .expect_err(&format!("{url} reaches a non-public address without an allow rule"));
        assert!(refused.contains("non-public"), "{url}: {refused}");
    }
}

#[tokio::test]
async fn an_ip_rule_blocks_a_name_that_resolves_to_it() {
    // The host rule allows the name; the address rule blocks what it
    // resolves to. The address is what the socket reaches, so it wins.
    let allow_name_block_address = rules(
        r#"
        [profiles.rules.a_block_loopback]
        name = "a_block_loopback"
        action = "block"
        reason = "no loopback"
        match = 'ip.value == "127.0.0.1" || ip.value == "::1"'

        [profiles.rules.z_allow_localhost]
        name = "z_allow_localhost"
        action = "allow"
        reason = "test"
        match = 'http.host == "localhost"'
        "#,
    );
    let refused = authorize_upstream(
        "http://localhost:1/",
        "GET",
        &allow_name_block_address,
        &BTreeMap::new(),
    )
    .await
    .expect_err("the resolved address is judged");
    assert!(refused.contains("blocked"), "{refused}");
}

#[tokio::test]
async fn an_explicit_allow_rule_reaches_loopback_through_the_tool() {
    let fixture = spawn_builtin_http_fixture().await;
    let port = fixture.base_url.rsplit(':').next().unwrap().parse::<u16>().unwrap();
    let allow_localhost = rules(
        r#"
        [profiles.rules.allow_localhost]
        name = "allow_localhost"
        action = "allow"
        reason = "local fixture"
        match = 'http.host == "localhost"'
        "#,
    );
    let resp = call_builtin_tool(
        "fetch_http",
        &serde_json::json!({ "url": format!("http://localhost:{port}/about") }),
        &test_client(),
        &allow_localhost,
        &BTreeMap::new(),
        Some(serde_json::json!(1)),
        &mut Vec::new(),
    )
    .await;
    assert!(!is_tool_error(&resp), "{resp:?}");
    assert!(extract_tool_text(&resp).contains("Elie"), "{resp:?}");
}

fn builtin_defaults() -> SecurityRuleSet {
    SecurityRuleSet::compile_profile(
        crate::net::policy_config::ProviderRuleProfile::builtin_security_defaults(),
        crate::net::policy_config::SecurityRuleSource::BuiltinDefault,
    )
    .expect("built-in rules compile")
}

fn literal_url(address: &str) -> String {
    let host = if address.contains(':') {
        format!("[{address}]")
    } else {
        address.to_owned()
    };
    format!("http://{host}:1/")
}

/// The untouched defaults allow HTTP wherever it goes. That is no reason to
/// reach an address inside the host's network, whatever form it is written in.
#[tokio::test]
async fn built_in_defaults_reach_only_public_addresses() {
    use crate::net::upstream_address::tests::{NON_PUBLIC, PUBLIC};
    let defaults = builtin_defaults();
    for address in NON_PUBLIC {
        let refused = authorize_upstream(&literal_url(address), "GET", &defaults, &BTreeMap::new()).await;
        assert!(refused.is_err(), "{address} was authorized: {refused:?}");
    }
    for address in PUBLIC {
        authorize_upstream(&literal_url(address), "GET", &defaults, &BTreeMap::new())
            .await
            .unwrap_or_else(|error| panic!("{address}: {error}"));
    }
}

/// Without the local-network guard, the catch-all is the only rule that
/// matches, and it still does not speak for the address.
#[tokio::test]
async fn a_default_catch_all_never_authorizes_a_non_public_address() {
    use crate::net::upstream_address::tests::NON_PUBLIC;
    let catch_all = rules(
        r#"
        [default.http]
        name = "http"
        action = "allow"
        priority = "default"
        match = 'has(http.host)'
        "#,
    );
    for address in NON_PUBLIC {
        let refused = authorize_upstream(&literal_url(address), "GET", &catch_all, &BTreeMap::new())
            .await
            .expect_err(address);
        assert!(refused.contains("non-public"), "{address}: {refused}");
    }
    let refused = authorize_upstream("http://localhost:1/", "GET", &catch_all, &BTreeMap::new()).await;
    assert!(refused.unwrap_err().contains("non-public"));
}

/// The doctor's mock server is a default rule about one exact address, not
/// a catch-all, and stays reachable.
#[tokio::test]
async fn a_default_rule_about_one_address_authorizes_that_address() {
    let defaults = builtin_defaults();
    authorize_upstream("http://127.0.0.1:3713/", "GET", &defaults, &BTreeMap::new())
        .await
        .expect("the mock server rule names this address");
}

/// The connection goes to the judged host at the judged addresses. Every
/// other name, the same one with its root dot included, has no address.
#[tokio::test]
async fn a_pinned_client_connects_only_to_the_judged_address() {
    let fixture = spawn_builtin_http_fixture().await;
    let port = fixture.base_url.rsplit(':').next().unwrap().parse::<u16>().unwrap();
    // `pinned.invalid` never resolves, so reaching the fixture through it
    // proves the connection went where the boundary looked.
    let decision = BuiltinHttpDecision {
        domain: "pinned.invalid".into(),
        url: format!("http://pinned.invalid:{port}/about").parse().unwrap(),
        addresses: vec![SocketAddr::from(([127, 0, 0, 1], port))],
        decision: SecurityEnforcementDecision::allow(),
    };
    let client = decision.pin(reqwest::Client::builder().no_proxy()).build().unwrap();
    let response = client.get(decision.url.clone()).send().await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert!(response.text().await.unwrap().contains("Elie"));
    for unjudged in ["localhost", "localhost.", "pinned.invalid."] {
        let result = client.get(format!("http://{unjudged}:{port}/about")).send().await;
        assert!(result.is_err(), "{unjudged} was resolved again");
    }
    assert_eq!(fixture.state.requests().len(), 1);
}

#[tokio::test]
async fn a_trailing_dot_is_sent_as_the_host_that_was_judged() {
    let fixture = spawn_builtin_http_fixture().await;
    let port = fixture.base_url.rsplit(':').next().unwrap();
    let allow_localhost = rules(
        r#"
        [profiles.rules.allow_localhost]
        name = "allow_localhost"
        action = "allow"
        match = 'http.host == "localhost"'
        "#,
    );
    for (tool, host) in [
        ("fetch_http", "localhost."),
        ("grep_http", "LOCALHOST.."),
        ("http_headers", "localhost."),
    ] {
        let resp = call_builtin_tool(
            tool,
            &serde_json::json!({ "url": format!("http://{host}:{port}/about"), "pattern": "Elie" }),
            &test_client(),
            &allow_localhost,
            &BTreeMap::new(),
            Some(serde_json::json!(1)),
            &mut Vec::new(),
        )
        .await;
        assert!(!is_tool_error(&resp), "{tool} {host}: {resp:?}");
    }
    let requests = fixture.state.requests();
    assert_eq!(requests.len(), 3);
    for request in requests {
        assert_eq!(request.header("host"), Some(format!("localhost:{port}").as_str()));
    }
}

#[tokio::test]
async fn refusals_are_recorded_as_denied_requests() {
    let mut ledger = Vec::new();
    let resp = call_builtin_tool(
        "fetch_http",
        &serde_json::json!({ "url": "http://localhost:1/" }),
        &test_client(),
        &default_dev_security_rules(),
        &BTreeMap::new(),
        Some(serde_json::json!(1)),
        &mut ledger,
    )
    .await;
    assert!(is_tool_error(&resp), "{resp:?}");
    let [BuiltinLedgerRecord::HttpRequest(request)] = ledger.as_slice() else {
        panic!("a refusal owes exactly one request record: {ledger:?}");
    };
    assert_eq!(request.decision, HttpDecision::Denied);
    assert_eq!(request.domain, "localhost");
    assert_eq!(request.policy_action, "block");
}
