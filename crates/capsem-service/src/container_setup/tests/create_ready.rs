use super::*;
use ready::{wait_for_create, CREATE_READY_TIMEOUT};

#[tokio::test]
async fn create_wait_uses_shared_exponential_polling_until_running() {
    let fx = fixture(images());
    let generation = fx.state.containers.begin("box", "registry.example/app:1");
    let state = Arc::clone(&fx.state);
    let update = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        state
            .containers
            .advance("box", generation, |status| status.state = ContainerState::Running);
    });
    let status = wait_observed(
        &fx.state,
        "box",
        capsem_foundation::poll::PollOpts {
            label: "container-create-test",
            timeout: std::time::Duration::from_secs(1),
            initial_delay: std::time::Duration::from_millis(1),
            max_delay: std::time::Duration::from_millis(4),
        },
    )
    .await
    .unwrap();
    update.await.unwrap();
    assert_eq!(status.state, ContainerState::Running);
}

#[tokio::test(start_paused = true)]
async fn create_observes_readiness_without_a_half_second_backoff() {
    let fx = fixture(images());
    let generation = fx.state.containers.begin("box", "registry.example/app:1");
    let state = Arc::clone(&fx.state);
    let ready_at = tokio::time::Instant::now() + std::time::Duration::from_millis(800);
    let update = tokio::spawn(async move {
        tokio::time::sleep_until(ready_at).await;
        state
            .containers
            .advance("box", generation, |status| status.state = ContainerState::Running);
    });
    let status = wait_for_create(&fx.state, "box").await.unwrap();
    update.await.unwrap();
    assert_eq!(status.state, ContainerState::Running);
    assert!(
        tokio::time::Instant::now() - ready_at <= std::time::Duration::from_millis(50),
        "local workload readiness must be observed within the VM readiness poll budget"
    );
}

/// Downloading a large image has its own limit. Counting it here failed the
/// first create of an image that was still arriving, and a slow download left
/// the sandbox no time to start (#348).
#[tokio::test(start_paused = true)]
async fn a_slow_image_download_does_not_use_up_the_time_to_start() {
    let fx = fixture(images());
    let generation = fx.state.containers.begin("box", "registry.example/app:1");
    let state = Arc::clone(&fx.state);
    let update = tokio::spawn(async move {
        tokio::time::sleep(CREATE_READY_TIMEOUT * 2).await;
        state
            .containers
            .advance("box", generation, |status| status.state = ContainerState::Staging);
        tokio::time::sleep(CREATE_READY_TIMEOUT / 10 * 9).await;
        state
            .containers
            .advance("box", generation, |status| status.state = ContainerState::Running);
    });
    let status = wait_for_create(&fx.state, "box").await.unwrap();
    update.await.unwrap();
    assert_eq!(status.state, ContainerState::Running);
}

#[tokio::test(start_paused = true)]
async fn a_downloaded_image_that_never_starts_still_times_out() {
    let fx = fixture(images());
    let generation = fx.state.containers.begin("box", "registry.example/app:1");
    fx.state
        .containers
        .advance("box", generation, |status| status.state = ContainerState::Starting);
    let started = tokio::time::Instant::now();
    assert!(wait_for_create(&fx.state, "box").await.is_err());
    assert!(started.elapsed() < CREATE_READY_TIMEOUT * 2);
}

#[tokio::test]
async fn create_wait_returns_terminal_failure_without_retrying_setup() {
    let fx = fixture(images());
    let generation = fx.state.containers.begin("box", "registry.example/app:1");
    fx.state.containers.advance("box", generation, |status| {
        status.state = ContainerState::Failed;
        status.error = Some("pull refused".into());
    });
    let status = wait_observed(
        &fx.state,
        "box",
        capsem_foundation::poll::PollOpts::new("container-create-test", std::time::Duration::from_secs(1)),
    )
    .await
    .unwrap();
    assert_eq!(status.state, ContainerState::Failed);
    assert_eq!(status.error.as_deref(), Some("pull refused"));
}
