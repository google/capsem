use super::*;
use std::sync::Arc;

type Infallible = std::convert::Infallible;

/// A body that sends `piece` after each of `gaps`.
fn paced(gaps: Vec<Duration>, piece: &'static [u8]) -> impl Body<Data = Bytes, Error = Infallible> + Send + 'static {
    http_body_util::StreamBody::new(futures::stream::unfold(gaps.into_iter(), move |mut gaps| async move {
        tokio::time::sleep(gaps.next()?).await;
        Some((Ok(hyper::body::Frame::data(Bytes::from_static(piece))), gaps))
    }))
}

async fn collect_paced(gaps: Vec<Duration>, deadline: Deadline) -> Result<Bytes, String> {
    let mut reservation = Arc::new(SemanticBodyBudget::new()).reservation();
    collect(
        paced(gaps, b"piece "),
        BODY_LIMIT,
        deadline,
        &mut reservation,
        tracing::Span::none(),
    )
    .await
}

const MINUTE: Duration = Duration::from_secs(60);

#[tokio::test(start_paused = true)]
async fn a_model_turn_may_last_as_long_as_the_provider_keeps_sending() {
    let started = Instant::now();
    let body = collect_paced(vec![4 * MINUTE; 5], response_deadline(true))
        .await
        .unwrap();
    assert_eq!(started.elapsed(), 20 * MINUTE);
    assert_eq!(body, "piece ".repeat(5));
}

#[tokio::test(start_paused = true)]
async fn a_model_turn_that_goes_silent_is_cut_off_after_five_minutes() {
    let started = Instant::now();
    let gaps = vec![MINUTE, 5 * MINUTE + Duration::from_secs(1)];
    let error = collect_paced(gaps, response_deadline(true)).await.unwrap_err();
    assert_eq!(started.elapsed(), 6 * MINUTE);
    assert!(error.contains("deadline has elapsed"), "{error}");
}

#[tokio::test(start_paused = true)]
async fn ordinary_bodies_keep_a_total_deadline_that_trickling_cannot_extend() {
    assert_eq!(response_deadline(false), BODY_DEADLINE);
    let started = Instant::now();
    let error = collect_paced(vec![Duration::from_secs(25); 10], BODY_DEADLINE)
        .await
        .unwrap_err();
    assert_eq!(started.elapsed(), MINUTE);
    assert!(error.contains("deadline has elapsed"), "{error}");
}

/// Agents run several model turns at once. Each is slower than the time any
/// other request would wait for admission, and none may delay another.
#[tokio::test(start_paused = true)]
async fn slow_model_turns_are_collected_side_by_side() {
    const PIECE: &[u8] = &[b'x'; 256 * 1024];
    let budget = Arc::new(SemanticBodyBudget::new());
    let started = Instant::now();
    let mut turns = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let mut reservation = budget.reservation();
        turns.spawn(async move {
            reservation.judge(1024 * 1024).await.unwrap();
            reservation.keep(1024 * 1024);
            let body = paced(vec![2 * MINUTE; 4], PIECE);
            let deadline = response_deadline(true);
            let body = collect(body, BODY_LIMIT, deadline, &mut reservation, tracing::Span::none()).await;
            assert_eq!(body.unwrap().len(), 4 * PIECE.len());
        });
    }
    while let Some(turn) = turns.join_next().await {
        turn.unwrap();
    }
    assert_eq!(started.elapsed(), 8 * MINUTE);
}

#[tokio::test(start_paused = true)]
async fn an_exhausted_budget_leaves_the_body_unread() {
    let budget = Arc::new(SemanticBodyBudget::new());
    let _held = budget.exhaust().await;
    let body = http_body_util::StreamBody::new(futures::stream::poll_fn(
        |_| -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Infallible>>> {
            panic!("the body was read before admission")
        },
    ));
    let mut reservation = budget.reservation();
    let error = collect(body, BODY_LIMIT, BODY_DEADLINE, &mut reservation, tracing::Span::none())
        .await
        .unwrap_err();
    assert!(error.contains("timed out"), "{error}");
}

#[tokio::test]
async fn a_body_over_the_limit_is_refused() {
    let mut reservation = Arc::new(SemanticBodyBudget::new()).reservation();
    let body = Full::new(Bytes::from_static(b"four"));
    let error = collect(body, 3, BODY_DEADLINE, &mut reservation, tracing::Span::none())
        .await
        .unwrap_err();
    assert!(error.contains("limit"), "{error}");
}

#[test]
fn typed_policy_body_admission_keeps_plugin_directions_and_media_types() {
    let options = toml::from_str(
        r#"
[pii_filter.inbound]
mode = "block"
[pii_filter.outbound]
mode = "disable"
[utf8_guard]
mode = "block"
[utf8_guard.options]
inbound = false
outbound = true
"#,
    )
    .unwrap();
    let plugins =
        Arc::new(crate::environment::CompiledEnvironmentPlugins::resolve(&options, &Default::default()).unwrap());
    let snapshot = crate::net::proxy_engine::ProxyPolicySnapshot::new(
        "typed-admission".into(),
        crate::net::policy::NetworkMechanics::new(),
        crate::net::policy_config::SecurityRuleSet::new(Vec::new()),
        plugins,
        crate::net::policy_config::ModelEndpointRegistry::default(),
    );
    assert!(inspection_enabled(&snapshot, true));
    assert!(!inspection_enabled(&snapshot, false));
    let mut headers = http::HeaderMap::new();
    assert!(!utf8_enabled(&snapshot, true, &headers));
    assert!(utf8_enabled(&snapshot, false, &headers));
    headers.insert(http::header::CONTENT_TYPE, "application/octet-stream".parse().unwrap());
    assert!(!utf8_enabled(&snapshot, false, &headers));
    headers.insert(
        http::header::CONTENT_TYPE,
        "application/problem+json; charset=utf-8".parse().unwrap(),
    );
    assert!(utf8_enabled(&snapshot, false, &headers));
}
