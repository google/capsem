use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::protocol::summarize;
use crate::scenarios::{Scenario, SCENARIOS};

fn scenario() -> Scenario {
    let base = *SCENARIOS.iter().find(|scenario| scenario.name == "tiny_http").unwrap();
    Scenario {
        expected_bytes: Some(10),
        ..base
    }
}

fn sample() -> RequestSample {
    RequestSample {
        status: scenario().expected_status,
        size: 10,
        latency_ms: 2.0,
        attempts: 1,
        error: None,
        required_text_present: true,
        secret_shaped_fixture_seen: false,
    }
}

fn measured(samples: Vec<RequestSample>, wall_time: Duration) -> Measured {
    Measured {
        samples,
        wall_time,
        ..Measured::default()
    }
}

#[tokio::test]
async fn the_clock_starts_when_every_worker_is_ready() {
    let result = run(
        4,
        4,
        || async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            Ok(())
        },
        |_, count, ()| async move { vec![sample(); count] },
    )
    .await
    .unwrap();
    assert!(result.setup_time >= Duration::from_millis(80), "{result:?}");
    assert!(result.wall_time < Duration::from_millis(80), "{result:?}");
}

#[tokio::test]
async fn every_request_is_given_to_one_worker_at_a_time() {
    let (now, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (busy, most) = (now.clone(), peak.clone());
    let result = run(
        11,
        4,
        || async { Ok(()) },
        move |_, count, ()| {
            let (busy, most) = (busy.clone(), most.clone());
            async move {
                most.fetch_max(busy.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                busy.fetch_sub(1, Ordering::SeqCst);
                vec![sample(); count]
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(result.samples.len(), 11);
    assert!(peak.load(Ordering::SeqCst) <= 4);
}

#[tokio::test]
async fn work_that_was_never_sent_is_failed_but_not_throughput() {
    let made = AtomicUsize::new(0);
    let result = run(
        10,
        2,
        || {
            let first = made.fetch_add(1, Ordering::SeqCst) == 0;
            async move {
                if first {
                    Err("dns bind: no port".to_string())
                } else {
                    Ok(())
                }
            }
        },
        |_, count, ()| async move { vec![sample(); count] },
    )
    .await
    .unwrap();
    assert_eq!((result.samples.len(), result.setup_errors.len()), (5, 1));

    let timed = Measured {
        wall_time: Duration::from_secs(1),
        ..result
    };
    let row = summarize(scenario(), &timed, 10, 2);
    assert_eq!((row.total_requests, row.attempted_requests), (10, 5));
    assert_eq!((row.successful, row.failed, row.setup_failures), (5, 5, 1));
    assert_eq!((row.requests_per_sec, row.bytes_per_sec), (5.0, 50.0));
    assert_eq!(row.errors["dns bind: no port"], 1);
}

#[test]
fn every_kind_of_failure_is_counted_once() {
    let samples = vec![
        sample(),
        RequestSample {
            attempts: 3,
            ..sample()
        },
        RequestSample {
            error: Some("timeout".into()),
            size: 0,
            ..sample()
        },
        RequestSample {
            status: 599,
            ..sample()
        },
        RequestSample {
            required_text_present: false,
            ..sample()
        },
        RequestSample { size: 7, ..sample() },
    ];
    let row = summarize(scenario(), &measured(samples, Duration::from_secs(2)), 6, 3);
    assert_eq!((row.successful, row.failed, row.transport_retries), (2, 4, 2));
    assert_eq!((row.transfer_bytes, row.requests_per_sec), (47, 3.0));
    assert_eq!(row.bytes_per_sec, 23.5);
    assert_eq!(row.total_duration_ms, 2000.0);
    let errors: Vec<_> = row.errors.iter().map(|(name, count)| (name.as_str(), *count)).collect();
    assert_eq!(
        errors,
        [
            ("bytes:7!=10", 1),
            ("required_text_missing", 1),
            ("status:599", 1),
            ("timeout", 1)
        ]
    );
}

#[test]
fn nothing_measured_is_a_rate_of_zero() {
    // A division by zero became `null` in JSON, which no reader accepts.
    for samples in [Vec::new(), vec![sample()]] {
        let row = summarize(scenario(), &measured(samples, Duration::ZERO), 1, 1);
        assert_eq!((row.requests_per_sec, row.bytes_per_sec), (0.0, 0.0));
        let text = serde_json::to_string(&row).unwrap();
        serde_json::from_str::<crate::scenarios::ScenarioResult>(&text).unwrap();
    }
}

#[test]
fn a_leaked_fixture_secret_is_reported_and_never_stored() {
    let secret = Scenario {
        secret_shaped_fixture: true,
        ..scenario()
    };
    for seen in [false, true] {
        let sample = RequestSample {
            secret_shaped_fixture_seen: seen,
            ..sample()
        };
        let row = summarize(secret, &measured(vec![sample], Duration::from_secs(1)), 1, 1);
        assert_eq!(row.secret_shaped_fixture_seen, Some(seen));
        assert_eq!(row.raw_secret_stored_in_result, Some(false));
    }
    let row = summarize(scenario(), &measured(vec![sample()], Duration::from_secs(1)), 1, 1);
    assert_eq!(row.secret_shaped_fixture_seen, None);
}
