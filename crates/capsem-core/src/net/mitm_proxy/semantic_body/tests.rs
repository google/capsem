use super::*;
use std::sync::Arc;
use tokio::sync::Semaphore;

#[tokio::test(start_paused = true)]
async fn concurrent_demo_requests_wait_for_body_capacity_instead_of_returning_502() {
    let budget = Arc::new(Semaphore::new(2));
    let first = admit(&budget).await.unwrap();
    let _second = admit(&budget).await.unwrap();
    let mut queued = tokio::spawn({
        let budget = Arc::clone(&budget);
        async move { admit(&budget).await }
    });
    tokio::task::yield_now().await;
    assert!(!queued.is_finished(), "a normal concurrency burst must wait, not fail");
    assert_eq!(budget.available_permits(), 0);
    drop(first);
    let third = (&mut queued).await.unwrap().unwrap();
    drop(queued);
    assert_eq!(budget.available_permits(), 0);
    drop(third);
    assert_eq!(budget.available_permits(), 1);
}

#[tokio::test(start_paused = true)]
async fn stalled_body_admission_is_bounded_and_does_not_bypass_inspection() {
    let budget = Arc::new(Semaphore::new(0));
    let mut queued = tokio::spawn({
        let budget = Arc::clone(&budget);
        async move { admit(&budget).await }
    });
    tokio::task::yield_now().await;
    assert!(!queued.is_finished());
    tokio::time::advance(BODY_DEADLINE).await;
    let error = (&mut queued).await.unwrap().unwrap_err();
    drop(queued);
    assert!(error.to_string().contains("timed out"));
}

fn body_after(delay: Duration) -> impl Body<Data = Bytes, Error = std::convert::Infallible> + Send + 'static {
    http_body_util::StreamBody::new(futures::stream::once(async move {
        tokio::time::sleep(delay).await;
        Ok::<_, std::convert::Infallible>(hyper::body::Frame::data(Bytes::from_static(b"done")))
    }))
}

#[tokio::test(start_paused = true)]
async fn model_response_slower_than_the_ordinary_deadline_is_collected() {
    for delay in [
        BODY_DEADLINE + Duration::from_secs(1),
        MODEL_RESPONSE_DEADLINE - Duration::from_secs(1),
    ] {
        let collected = collect(body_after(delay), response_deadline(true), tracing::Span::none()).await;
        assert_eq!(
            collected.as_deref(),
            Ok(&b"done"[..]),
            "a {delay:?} model response is valid"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn model_response_collection_is_bounded_at_five_minutes() {
    assert_eq!(MODEL_RESPONSE_DEADLINE, Duration::from_secs(300));
    let started = tokio::time::Instant::now();
    let error = collect(
        body_after(MODEL_RESPONSE_DEADLINE + Duration::from_secs(1)),
        response_deadline(true),
        tracing::Span::none(),
    )
    .await
    .unwrap_err();
    assert_eq!(started.elapsed(), MODEL_RESPONSE_DEADLINE);
    assert!(error.contains("deadline has elapsed"), "{error}");
}

#[tokio::test(start_paused = true)]
async fn ordinary_body_collection_keeps_the_sixty_second_deadline() {
    assert_eq!(BODY_DEADLINE, Duration::from_secs(60));
    assert_eq!(response_deadline(false), BODY_DEADLINE);
    let started = tokio::time::Instant::now();
    let error = collect(
        body_after(BODY_DEADLINE + Duration::from_secs(1)),
        response_deadline(false),
        tracing::Span::none(),
    )
    .await
    .unwrap_err();
    assert_eq!(started.elapsed(), BODY_DEADLINE);
    assert!(error.contains("deadline has elapsed"), "{error}");
}
