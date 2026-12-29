use super::*;

const SHORT: Patience = Patience {
    saving: Duration::from_secs(5),
    disconnected: Duration::from_millis(50),
};

fn report_after(js: &Arc<JobStore>, delay: Duration) {
    let js = Arc::clone(js);
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        js.shutdown_complete.notify_one();
    });
}

#[tokio::test]
async fn a_connected_guest_gets_the_time_it_needs_to_save() {
    let js = Arc::new(JobStore::new());
    js.guest_connected.store(true, Ordering::Release);
    report_after(&js, Duration::from_millis(400));
    assert!(
        guest_reported(&js, SHORT).await,
        "stopped a guest that was still saving its files"
    );
}

#[tokio::test]
async fn a_guest_that_is_gone_does_not_hold_the_stop() {
    let js = Arc::new(JobStore::new());
    let started = Instant::now();
    assert!(!guest_reported(&js, SHORT).await);
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[tokio::test]
async fn a_connected_guest_that_never_reports_is_still_bounded() {
    let js = Arc::new(JobStore::new());
    js.guest_connected.store(true, Ordering::Release);
    let patience = Patience {
        saving: Duration::from_millis(300),
        ..SHORT
    };
    let started = Instant::now();
    assert!(!guest_reported(&js, patience).await);
    assert!(started.elapsed() >= patience.saving);
}

#[test]
fn only_a_sandbox_that_keeps_its_files_is_waited_for() {
    let kept = Patience::for_stop(true);
    let temporary = Patience::for_stop(false);
    assert!(kept.saving >= Duration::from_secs(30), "{kept:?}");
    assert!(temporary.saving <= Duration::from_secs(3), "{temporary:?}");
    assert_eq!(kept.disconnected, temporary.disconnected);
}
