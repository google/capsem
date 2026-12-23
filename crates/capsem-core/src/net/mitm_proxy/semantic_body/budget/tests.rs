use super::*;

const MIB: usize = 1024 * 1024;

fn budget() -> Arc<SemanticBodyBudget> {
    Arc::new(SemanticBodyBudget::new())
}

fn available(budget: &SemanticBodyBudget) -> usize {
    budget.shared.available_permits() * UNIT
}

#[tokio::test(start_paused = true)]
async fn a_charge_follows_the_bodies_a_request_holds() {
    let budget = budget();
    let mut request = budget.reservation();
    assert_eq!(available(&budget), SHARED_BYTES, "a request without a body is free");
    request.hold(3 * MIB).await.unwrap();
    assert_eq!(available(&budget), SHARED_BYTES - 3 * MIB);
    request.judge(3 * MIB).await.unwrap();
    assert_eq!(available(&budget), SHARED_BYTES - 12 * MIB);
    request.keep(3 * MIB);
    assert_eq!(available(&budget), SHARED_BYTES - 6 * MIB);
    request.hold(MIB).await.unwrap();
    assert_eq!(
        available(&budget),
        SHARED_BYTES - 7 * MIB,
        "a response adds to the request"
    );
    drop(request);
    assert_eq!(available(&budget), SHARED_BYTES);
}

#[tokio::test(start_paused = true)]
async fn an_exhausted_budget_waits_for_capacity_and_never_exceeds_it() {
    let budget = budget();
    let held = budget.exhaust().await;
    let mut waiting = budget.reservation();
    let mut growth = std::pin::pin!(waiting.hold(1));
    assert!(
        tokio::time::timeout(ADMISSION_DEADLINE / 2, growth.as_mut())
            .await
            .is_err(),
        "a concurrency burst waits instead of failing"
    );
    drop(held);
    growth.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn waiting_for_capacity_is_bounded() {
    let budget = budget();
    let _held = budget.exhaust().await;
    let started = tokio::time::Instant::now();
    let error = budget.reservation().hold(1).await.unwrap_err();
    assert_eq!(started.elapsed(), ADMISSION_DEADLINE);
    assert!(error.to_string().contains("timed out"));
}

/// Every holder below wants more than is left. Without the overflow slot they
/// would wait for each other until the deadline failed one of them.
#[tokio::test(start_paused = true)]
async fn requests_growing_past_the_budget_together_all_finish() {
    let budget = budget();
    let started = tokio::time::Instant::now();
    let barrier = Arc::new(tokio::sync::Barrier::new(4));
    let mut turns = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let mut request = budget.reservation();
        let barrier = Arc::clone(&barrier);
        turns.spawn(async move {
            request.hold(SHARED_BYTES / 4).await.unwrap();
            barrier.wait().await;
            request.hold(SHARED_BYTES / 2).await.unwrap();
            tokio::time::sleep(Duration::from_secs(1)).await;
        });
    }
    while let Some(turn) = turns.join_next().await {
        turn.unwrap();
    }
    assert!(started.elapsed() < ADMISSION_DEADLINE);
    assert_eq!(available(&budget), SHARED_BYTES);
    assert_eq!(budget.overflow.available_permits(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_overflow_slot_returns_once_shared_bytes_are_enough() {
    let budget = budget();
    let mut large = budget.reservation();
    large.hold(SHARED_BYTES).await.unwrap();
    let mut second = budget.reservation();
    second.hold(MIB).await.unwrap();
    assert_eq!(budget.overflow.available_permits(), 0);
    second.hold(2 * MIB).await.unwrap();
    assert_eq!(
        budget.overflow.available_permits(),
        0,
        "its owner grows without waiting"
    );
    drop(large);
    second.hold(3 * MIB).await.unwrap();
    assert_eq!(budget.overflow.available_permits(), 1);
    assert_eq!(available(&budget), SHARED_BYTES - 3 * MIB);
}
