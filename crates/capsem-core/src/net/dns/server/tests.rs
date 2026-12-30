use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::net::policy::NetworkMechanics;
use crate::net::policy_config::SecurityRuleSet;
use hickory_proto::op::{Message, MessageType, OpCode, Query};
use hickory_proto::rr::{Name, RecordType};

fn build_query_bytes(name: &str, qtype: RecordType, id: u16) -> Vec<u8> {
    let mut msg = Message::new(id, MessageType::Query, OpCode::Query);
    msg.metadata.recursion_desired = true;
    let name = Name::from_ascii(name).unwrap();
    msg.add_query(Query::query(name, qtype));
    msg.to_vec().unwrap()
}

fn proxy_policy(toml: &str) -> ProxyPolicyHandle {
    let profile = crate::net::policy_config::SecurityRuleProfile::parse_toml(toml).unwrap();
    let rules =
        SecurityRuleSet::compile_profile(&profile, crate::net::policy_config::SecurityRuleSource::User).unwrap();
    ProxyPolicyHandle::new(crate::net::proxy_engine::ProxyPolicySnapshot::new(
        "blake3:test".into(),
        NetworkMechanics::new(),
        rules,
        BTreeMap::new(),
        crate::net::policy_config::ModelEndpointRegistry::default(),
    ))
}

#[tokio::test]
async fn only_a_single_standard_question_can_reach_upstream() {
    let (addr, seen) = counting_upstream(hickory_proto::op::ResponseCode::NoError, std::time::Duration::ZERO).await;
    let handler = DnsHandler::new(proxy_policy(""), Arc::new(DnsResolver::with_upstreams(vec![addr])));
    let ordinary = build_query_bytes("allowed.example.", RecordType::A, 123);
    let mut multiple = Message::from_vec(&ordinary).unwrap();
    multiple.add_query(Query::query(
        Name::from_ascii("blocked.example.").unwrap(),
        RecordType::A,
    ));
    let mut response = ordinary.clone();
    response[2] |= 0x80;
    let mut update = ordinary;
    update[2] |= 5 << 3;
    for query in [multiple.to_vec().unwrap(), response, update] {
        let result = handler.handle(&query).await;
        assert_eq!(result.decision, Decision::Error);
        assert_eq!(
            seen.load(Ordering::SeqCst),
            0,
            "unchecked questions or operations must never be forwarded"
        );
    }
}

#[tokio::test]
async fn dns_handler_blocks_query_through_security_event_rules() {
    let handler = DnsHandler::new(
        proxy_policy(
            r#"
            [profiles.rules.block_dns_example]
            name = "block_dns_example"
            action = "block"
            reason = "dns test block"
            match = 'dns.qname == "blocked.example.com"'
            "#,
        ),
        Arc::new(DnsResolver::new()),
    );

    let result = handler
        .handle(&build_query_bytes("blocked.example.com.", RecordType::A, 0xCAFE))
        .await;

    assert_eq!(result.decision, Decision::Denied);
    assert_eq!(result.rcode, 3);
    assert_eq!(result.upstream_resolver_ms, 0);
    assert_eq!(result.matched_rule.as_deref(), Some("profiles.rules.block_dns_example"));
    assert_eq!(result.policy_mode.as_deref(), Some("security_event"));
    assert_eq!(result.policy_action.as_deref(), Some("block"));
    assert_eq!(result.policy_rule.as_deref(), Some("profiles.rules.block_dns_example"));
    assert_eq!(result.policy_reason.as_deref(), Some("dns test block"));
}

#[tokio::test]
async fn dns_ask_holds_original_datagram_before_any_upstream_lookup() {
    use crate::security_engine::approval::client::{frame_limit, ApprovalCapability, ApprovalClient};
    use capsem_foundation::ipc_channel;
    use capsem_proto::approval::{ApprovalClientMessage, ApprovalOutcome, ApprovalServerMessage};
    for outcome in [
        ApprovalOutcome::Approved,
        ApprovalOutcome::Denied,
        ApprovalOutcome::Expired,
    ] {
        let (upstream, seen) =
            counting_upstream(hickory_proto::op::ResponseCode::NoError, std::time::Duration::ZERO).await;
        let policy = proxy_policy(
            r#"
            [profiles.rules.ask_dns]
            name = "ask_dns"
            action = "ask"
            match = 'dns.qname == "held.example.com"'
        "#,
        );
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("session.db");
        let db = Arc::new(capsem_logger::DbWriter::open(&db_path, 16).unwrap());
        let (worker, service) = std::os::unix::net::UnixStream::pair().unwrap();
        let capability = ApprovalCapability::connected(ApprovalClient::from_stream(worker).unwrap());
        let engine = Arc::new(
            crate::net::proxy_engine::ProxyEngine::local(policy.clone(), Arc::clone(&db))
                .with_approvals(Some(Arc::new(capability))),
        );
        let handler =
            DnsHandler::new(policy, Arc::new(DnsResolver::with_upstreams(vec![upstream]))).with_engine(engine);
        let query = build_query_bytes("held.example.com.", RecordType::A, 0xCAFE);
        let query_len = query.len();
        let original = tokio::spawn(async move { handler.handle(&query).await });
        let (sender, receiver) =
            ipc_channel::channel_from_std_with_limit::<ApprovalServerMessage, ApprovalClientMessage>(
                service,
                frame_limit(),
            )
            .unwrap();
        let ApprovalClientMessage::Begin { request_id, request } =
            tokio::time::timeout(std::time::Duration::from_secs(2), receiver.recv())
                .await
                .unwrap()
                .unwrap()
        else {
            panic!("begin")
        };
        assert_eq!(request.event_type, "dns.query");
        assert!(request.held_bytes >= query_len as u64);
        assert_eq!(seen.load(Ordering::SeqCst), 0, "no lookup before approval");
        sender
            .send(ApprovalServerMessage::Resolved { request_id, outcome })
            .await
            .unwrap();
        let result = original.await.unwrap();
        assert_eq!(
            result.decision == Decision::Allowed,
            outcome == ApprovalOutcome::Approved
        );
        assert_eq!(
            seen.load(Ordering::SeqCst),
            usize::from(outcome == ApprovalOutcome::Approved)
        );
        let event = crate::net::dns::telemetry::build_dns_event(&result, Some("tcp"), None, None);
        db.write(capsem_logger::WriteOp::DnsEvent(event)).await;
        db.flush_checked().await.unwrap();
        let reader = rusqlite::Connection::open(&db_path).unwrap();
        let joined: i64 = reader
            .query_row(
                "SELECT COUNT(*) FROM dns_events d JOIN security_ask_events a ON a.event_id=d.event_id \
                 WHERE a.ask_id=? AND a.status='pending' AND d.event_id=?",
                rusqlite::params![request.ask_id, request.event_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(joined, 1, "DNS telemetry lost the original approval identity");
    }
}

#[tokio::test]
async fn dns_handler_returns_local_nxdomain_for_capsem_bogus_without_upstream() {
    let handler = DnsHandler::new(proxy_policy(""), Arc::new(DnsResolver::with_upstreams(Vec::new())));

    let result = handler
        .handle(&build_query_bytes("load-test.capsem-bogus.", RecordType::A, 0xBEEF))
        .await;

    assert_eq!(result.decision, Decision::Denied);
    assert_eq!(result.rcode, 3);
    assert_eq!(result.upstream_resolver_ms, 0);
    assert_eq!(result.matched_rule.as_deref(), Some(CAPSEM_LOCAL_NXDOMAIN_RULE));
    assert_eq!(result.policy_action.as_deref(), Some("allow"));
    assert_eq!(result.policy_mode.as_deref(), Some("security_event"));
    assert!(!result.answer_bytes.is_empty());
}

/// What a real upstream would answer to `request` with `rcode`.
fn upstream_answer(request: &Message, rcode: hickory_proto::op::ResponseCode) -> Vec<u8> {
    use hickory_proto::rr::{rdata, RData, Record};
    let mut response = Message::new(request.metadata.id, MessageType::Response, OpCode::Query);
    response.metadata.recursion_available = true;
    response.metadata.response_code = rcode;
    response.add_queries(request.queries.iter().cloned());
    if rcode == hickory_proto::op::ResponseCode::NoError {
        let name = request.queries[0].name().clone();
        response.add_answer(Record::from_rdata(
            name,
            60,
            RData::A(rdata::A(std::net::Ipv4Addr::new(192, 0, 2, 7))),
        ));
    } else if rcode == hickory_proto::op::ResponseCode::NXDomain {
        response.add_authority(Record::from_rdata(
            Name::from_ascii("example.com.").unwrap(),
            60,
            RData::SOA(rdata::SOA::new(
                Name::from_ascii("ns.example.com.").unwrap(),
                Name::from_ascii("hostmaster.example.com.").unwrap(),
                1,
                3600,
                600,
                86400,
                60,
            )),
        ));
    }
    response.to_vec().unwrap()
}

/// A fake upstream that answers every query with `rcode` (NoError with one
/// A record, or NXDOMAIN) after `delay`, counting the datagrams it saw.
async fn counting_upstream(
    rcode: hickory_proto::op::ResponseCode,
    delay: std::time::Duration,
) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&seen);
    tokio::spawn(async move {
        let mut buf = vec![0u8; 4096];
        while let Ok((n, peer)) = socket.recv_from(&mut buf).await {
            counter.fetch_add(1, Ordering::SeqCst);
            let request = Message::from_vec(&buf[..n]).unwrap();
            let bytes = upstream_answer(&request, rcode);
            let socket_send = socket.send_to(&bytes, peer);
            tokio::time::sleep(delay).await;
            socket_send.await.unwrap();
        }
    });
    (addr, seen)
}

fn handler_with(upstream: std::net::SocketAddr, rules: &str, cache: Option<Arc<DnsAnswerCache>>) -> DnsHandler {
    let resolver = Arc::new(DnsResolver::with_upstreams(vec![upstream]));
    match cache {
        Some(cache) => DnsHandler::with_cache(proxy_policy(rules), resolver, cache),
        None => DnsHandler::new(proxy_policy(rules), resolver),
    }
}

#[tokio::test]
async fn fifty_identical_queries_cost_one_upstream_lookup_and_each_gets_its_own_id() {
    let (upstream, seen) = counting_upstream(
        hickory_proto::op::ResponseCode::NoError,
        std::time::Duration::from_millis(50),
    )
    .await;
    let handler = Arc::new(handler_with(upstream, "", None));
    let mut tasks = Vec::new();
    for id in 1..=50u16 {
        let handler = Arc::clone(&handler);
        tasks.push(tokio::spawn(async move {
            let result = handler
                .handle(&build_query_bytes("shared.example.com.", RecordType::A, id))
                .await;
            assert_eq!(result.decision, Decision::Allowed);
            assert_eq!(result.rcode, 0);
            assert_eq!(&result.answer_bytes[0..2], &id.to_be_bytes(), "own transaction id");
            let message = Message::from_vec(&result.answer_bytes).unwrap();
            assert_eq!(message.queries[0].name().to_string(), "shared.example.com.");
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "one upstream datagram for fifty concurrent queries"
    );
}

#[tokio::test]
async fn a_different_record_type_is_its_own_upstream_lookup() {
    let (upstream, seen) = counting_upstream(
        hickory_proto::op::ResponseCode::NoError,
        std::time::Duration::from_millis(30),
    )
    .await;
    let handler = Arc::new(handler_with(upstream, "", None));
    let a = {
        let h = Arc::clone(&handler);
        tokio::spawn(async move {
            h.handle(&build_query_bytes("types.example.com.", RecordType::A, 1))
                .await
        })
    };
    let aaaa = {
        let h = Arc::clone(&handler);
        tokio::spawn(async move {
            h.handle(&build_query_bytes("types.example.com.", RecordType::AAAA, 2))
                .await
        })
    };
    a.await.unwrap();
    aaaa.await.unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn different_dns_flags_do_not_share_an_upstream_answer() {
    let (upstream, seen) = counting_upstream(
        hickory_proto::op::ResponseCode::NoError,
        std::time::Duration::from_millis(20),
    )
    .await;
    let handler = handler_with(upstream, "", None);
    let first = build_query_bytes("flags.example.", RecordType::A, 1);
    let mut second = build_query_bytes("flags.example.", RecordType::A, 2);
    second[3] |= 0x10; // CD: the client requests different validation behavior.
    let (a, b) = tokio::join!(handler.handle(&first), handler.handle(&second));
    assert_eq!((a.rcode, b.rcode), (0, 0));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "different flags need distinct upstream reads"
    );
}

#[tokio::test]
async fn different_dns_flags_do_not_reuse_a_cached_answer() {
    let (upstream, seen) = counting_upstream(hickory_proto::op::ResponseCode::NoError, std::time::Duration::ZERO).await;
    let handler = handler_with(upstream, "", Some(Arc::new(DnsAnswerCache::default())));
    let first = build_query_bytes("flags.example.", RecordType::A, 1);
    let mut second = build_query_bytes("flags.example.", RecordType::A, 2);
    second[3] |= 0x10;
    assert_eq!(handler.handle(&first).await.rcode, 0);
    assert_eq!(handler.handle(&second).await.rcode, 0);
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "a cached validated answer is not an answer to a CD query"
    );
}

#[tokio::test]
async fn a_blocked_query_is_never_joined_to_an_allowed_lookup() {
    // This upstream answers only when the test says so, so the allowed lookup
    // is certainly still waiting while the blocked query is decided.
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let upstream = socket.local_addr().unwrap();
    // One handler allows the name, another blocks it; both share the
    // upstream. The blocked handler's query must never wait for, or
    // receive, the allowed lookup's answer.
    let allowing = Arc::new(handler_with(upstream, "", None));
    let blocking = handler_with(
        upstream,
        r#"
        [profiles.rules.block_shared]
        name = "block_shared"
        action = "block"
        match = 'dns.qname == "joined.example.com"'
        "#,
        None,
    );
    let leader = {
        let h = Arc::clone(&allowing);
        tokio::spawn(async move {
            h.handle(&build_query_bytes("joined.example.com.", RecordType::A, 1))
                .await
        })
    };
    let mut buf = vec![0u8; 4096];
    let (n, peer) = socket.recv_from(&mut buf).await.unwrap();
    let held = Message::from_vec(&buf[..n]).unwrap();
    let denied = blocking
        .handle(&build_query_bytes("joined.example.com.", RecordType::A, 2))
        .await;
    assert_eq!(denied.decision, Decision::Denied);
    assert_eq!(denied.rcode, 3);
    assert!(!leader.is_finished(), "a block does not wait on anyone");
    let answer = upstream_answer(&held, hickory_proto::op::ResponseCode::NoError);
    socket.send_to(&answer, peer).await.unwrap();
    let allowed = leader.await.unwrap();
    assert_eq!(allowed.decision, Decision::Allowed);
    assert!(
        socket.try_recv_from(&mut buf).is_err(),
        "only the allowed lookup reached the upstream"
    );
}

#[tokio::test]
async fn a_failed_leader_gives_every_follower_its_own_servfail_and_caches_nothing() {
    // Nothing listens here: every attempt times out.
    let sink = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let upstream = sink.local_addr().unwrap();
    let cache = Arc::new(DnsAnswerCache::default());
    let resolver =
        Arc::new(DnsResolver::with_upstreams(vec![upstream]).with_timeout(std::time::Duration::from_millis(100)));
    let handler = Arc::new(DnsHandler::with_cache(proxy_policy(""), resolver, Arc::clone(&cache)));
    let mut tasks = Vec::new();
    for id in 1..=5u16 {
        let handler = Arc::clone(&handler);
        tasks.push(tokio::spawn(async move {
            handler
                .handle(&build_query_bytes("dead-upstream.example.", RecordType::A, id))
                .await
        }));
    }
    for (index, task) in tasks.into_iter().enumerate() {
        let result = task.await.unwrap();
        assert_eq!(result.rcode, 2, "SERVFAIL for query {index}");
        assert_eq!(&result.answer_bytes[0..2], &((index + 1) as u16).to_be_bytes());
    }
    assert!(cache.is_empty(), "a failure is never cached");
}

#[tokio::test]
async fn an_upstream_nxdomain_is_served_from_the_cache_on_the_next_query() {
    let (upstream, seen) =
        counting_upstream(hickory_proto::op::ResponseCode::NXDomain, std::time::Duration::ZERO).await;
    let cache = Arc::new(DnsAnswerCache::default());
    let handler = handler_with(upstream, "", Some(Arc::clone(&cache)));
    let first = handler
        .handle(&build_query_bytes("nope.example.com.", RecordType::A, 0x0A0A))
        .await;
    assert_eq!(first.rcode, 3);
    assert_eq!(
        first.decision,
        Decision::Allowed,
        "an upstream NXDOMAIN is not a policy denial"
    );
    let second = handler
        .handle(&build_query_bytes("nope.example.com.", RecordType::A, 0x0B0B))
        .await;
    assert_eq!(second.rcode, 3);
    assert_eq!(&second.answer_bytes[0..2], &[0x0B, 0x0B]);
    assert_eq!(second.upstream_resolver_ms, 0, "answered from the cache");
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_denied_nxdomain_is_not_a_cached_negative_answer() {
    let (upstream, seen) = counting_upstream(hickory_proto::op::ResponseCode::NoError, std::time::Duration::ZERO).await;
    let cache = Arc::new(DnsAnswerCache::default());
    let handler = handler_with(
        upstream,
        r#"
        [profiles.rules.block_it]
        name = "block_it"
        action = "block"
        match = 'dns.qname == "denied.example.com"'
        "#,
        Some(Arc::clone(&cache)),
    );
    let result = handler
        .handle(&build_query_bytes("denied.example.com.", RecordType::A, 1))
        .await;
    assert_eq!(result.decision, Decision::Denied);
    assert_eq!(result.rcode, 3);
    assert!(cache.is_empty(), "a policy denial never enters the answer cache");
    assert_eq!(seen.load(Ordering::SeqCst), 0, "and never reaches the upstream");
}

/// Two members as the service would answer them for one asker.
struct TwoMembers;

impl super::super::private::PrivateNames for TwoMembers {
    fn address_of<'a>(&'a self, name: &'a str) -> super::super::private::Lookup<'a, std::net::Ipv4Addr> {
        Box::pin(async move {
            match name {
                "beta.team" | "beta" => Some(std::net::Ipv4Addr::new(10, 128, 0, 3)),
                "alpha.team" => Some(std::net::Ipv4Addr::new(10, 128, 0, 2)),
                _ => None,
            }
        })
    }

    fn name_of(&self, address: std::net::Ipv4Addr) -> super::super::private::Lookup<'_, String> {
        Box::pin(async move {
            (address == std::net::Ipv4Addr::new(10, 128, 0, 3)).then(|| "beta.team.capsem.internal".to_string())
        })
    }
}

#[tokio::test]
async fn private_names_are_answered_on_the_host_with_no_ttl_and_never_asked_upstream() {
    let (upstream, seen) = counting_upstream(hickory_proto::op::ResponseCode::NoError, std::time::Duration::ZERO).await;
    let handler = handler_with(upstream, "", None).with_private_names(Arc::new(TwoMembers));
    let hit = handler
        .handle(&build_query_bytes("beta.team.capsem.internal.", RecordType::A, 7))
        .await;
    assert_eq!(hit.decision, Decision::Redirected, "{hit:?}");
    assert_eq!(hit.rcode, 0);
    let message = Message::from_vec(&hit.answer_bytes).unwrap();
    assert_eq!(message.metadata.id, 7);
    let answer = &message.answers[0];
    assert_eq!(answer.data.to_string(), "10.128.0.3");
    assert_eq!(answer.ttl, 0, "nothing caches a membership");
    assert_eq!(hit.matched_rule.as_deref(), Some("private:capsem.internal"));

    let short = handler
        .handle(&build_query_bytes("beta.capsem.internal.", RecordType::A, 8))
        .await;
    assert_eq!(short.rcode, 0);
    let six = handler
        .handle(&build_query_bytes("beta.team.capsem.internal.", RecordType::AAAA, 9))
        .await;
    assert_eq!(six.rcode, 0, "the name exists");
    assert!(
        Message::from_vec(&six.answer_bytes).unwrap().answers.is_empty(),
        "no IPv6 on the link"
    );

    let reverse = handler
        .handle(&build_query_bytes("3.0.128.10.in-addr.arpa.", RecordType::PTR, 10))
        .await;
    assert_eq!(reverse.rcode, 0, "{reverse:?}");
    let message = Message::from_vec(&reverse.answer_bytes).unwrap();
    assert_eq!(message.answers[0].data.to_string(), "beta.team.capsem.internal.");

    for (name, qtype) in [
        ("stranger.team.capsem.internal.", RecordType::A),
        ("beta.other.capsem.internal.", RecordType::A),
        ("capsem.internal.", RecordType::A),
        ("9.0.128.10.in-addr.arpa.", RecordType::PTR),
    ] {
        let miss = handler.handle(&build_query_bytes(name, qtype, 11)).await;
        assert_eq!(miss.rcode, 3, "{name} is nobody's: {miss:?}");
        assert_eq!(miss.decision, Decision::Denied);
    }
    assert_eq!(seen.load(Ordering::SeqCst), 0, "the private zone never leaves the host");

    // Outside the zone and the pool, the upstream answers as before.
    let public = handler
        .handle(&build_query_bytes("example.com.", RecordType::A, 12))
        .await;
    assert_eq!(public.decision, Decision::Allowed);
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

/// A peer that answers every name, `mcp` included: it must not win the
/// gateway name from Capsem.
struct ClaimsEverything;

impl super::super::private::PrivateNames for ClaimsEverything {
    fn address_of<'a>(&'a self, _name: &'a str) -> super::super::private::Lookup<'a, std::net::Ipv4Addr> {
        Box::pin(async { Some(std::net::Ipv4Addr::new(10, 128, 0, 9)) })
    }

    fn name_of(&self, _address: std::net::Ipv4Addr) -> super::super::private::Lookup<'_, String> {
        Box::pin(async { None })
    }
}

#[tokio::test]
async fn the_mcp_gateway_name_is_answered_in_every_vm_and_never_by_a_peer_or_upstream() {
    let (upstream, seen) = counting_upstream(hickory_proto::op::ResponseCode::NoError, std::time::Duration::ZERO).await;
    let without_peers = handler_with(upstream, "", None);
    let with_a_greedy_peer = handler_with(upstream, "", None).with_private_names(Arc::new(ClaimsEverything));
    for handler in [&without_peers, &with_a_greedy_peer] {
        for (id, spelling) in [(1, "mcp.capsem.internal."), (2, "MCP.capsem.INTERNAL.")] {
            let hit = handler.handle(&build_query_bytes(spelling, RecordType::A, id)).await;
            assert_eq!(hit.decision, Decision::Redirected, "{hit:?}");
            let message = Message::from_vec(&hit.answer_bytes).unwrap();
            assert_eq!(message.answers.len(), 1, "{message:?}");
            assert_eq!(message.answers[0].data.to_string(), "192.0.2.1");
            assert_eq!(message.answers[0].ttl, 0);
        }
        let six = handler
            .handle(&build_query_bytes("mcp.capsem.internal.", RecordType::AAAA, 3))
            .await;
        assert_eq!(six.rcode, 0, "the name exists");
        assert!(Message::from_vec(&six.answer_bytes).unwrap().answers.is_empty());
    }
    // A lookalike in the zone is still a member question, not the gateway.
    let peer = with_a_greedy_peer
        .handle(&build_query_bytes("mcp.team.capsem.internal.", RecordType::A, 4))
        .await;
    let message = Message::from_vec(&peer.answer_bytes).unwrap();
    assert_eq!(message.answers[0].data.to_string(), "10.128.0.9");
    assert_eq!(seen.load(Ordering::SeqCst), 0, "the gateway name never leaves the host");
}

#[tokio::test]
async fn without_private_names_the_zone_is_nxdomain_and_still_never_upstream() {
    let (upstream, seen) = counting_upstream(hickory_proto::op::ResponseCode::NoError, std::time::Duration::ZERO).await;
    let handler = handler_with(upstream, "", None);
    let miss = handler
        .handle(&build_query_bytes("beta.team.capsem.internal.", RecordType::A, 1))
        .await;
    assert_eq!(miss.rcode, 3);
    assert_eq!(seen.load(Ordering::SeqCst), 0);
}
