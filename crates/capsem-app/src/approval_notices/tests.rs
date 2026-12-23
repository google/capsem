use super::*;

fn notice(vm: u128, generation: u128, ask: u128, expires_at_unix_ms: u64) -> ApprovalNotice {
    ApprovalNotice {
        target: ApprovalTarget::Ask {
            vm_id: Uuid::from_u128(vm),
            generation: Uuid::from_u128(generation),
            ask_id: format!("{ask:012x}"),
        },
        expires_at_unix_ms,
    }
}

#[test]
fn a_live_notice_is_once_per_request_and_owner_generation() {
    let seen = SeenNotices::default();
    assert_eq!(seen.admit(&notice(1, 1, 1, 3000), 1000), Some(Duration::from_secs(2)));
    assert!(seen.admit(&notice(1, 1, 1, 3000), 2000).is_none());
    assert!(seen.admit(&notice(1, 2, 1, 3000), 2000).is_some());
    assert!(seen.admit(&notice(1, 1, 2, 3000), 2000).is_some());
    assert!(seen.admit(&notice(2, 1, 1, 3000), 2000).is_some());
    assert!(seen.admit(&notice(1, 1, 1, 3000), 3000).is_none());
}

#[test]
fn the_native_queue_can_reuse_expired_capacity() {
    let seen = SeenNotices::default();
    for ask in 0..MAX_SEEN_NOTICES {
        assert!(seen.admit(&notice(1, 1, ask as u128, 2000), 1000).is_some());
    }
    assert!(seen.admit(&notice(1, 1, 1000, 3000), 1000).is_none());
    assert_eq!(
        seen.admit(&notice(1, 1, 1000, u64::MAX), 2000),
        Some(Duration::from_millis(MAX_DISPLAY_MS))
    );
}

#[test]
fn notices_use_the_wire_formats_for_the_owner_and_approval_id() {
    let raw = serde_json::json!({
        "target": {
            "vmId": "2be093c5-231e-4e5e-9841-d805db20b643",
            "generation": "62e6cbf6-d434-46b1-af89-175c587c25b3",
            "askId": "0123456789ab",
        },
        "expiresAtUnixMs": 3000,
    });
    let request: ApprovalNotice = serde_json::from_value(raw).unwrap();
    assert!(SeenNotices::default().admit(&request, 1000).is_some());
    let ApprovalTarget::Ask { vm_id, generation, .. } = request.target else {
        panic!("an ask target names its VM generation");
    };
    let malformed = ApprovalNotice {
        target: ApprovalTarget::Ask {
            vm_id,
            generation,
            ask_id: "0123456789AB".into(),
        },
        expires_at_unix_ms: request.expires_at_unix_ms,
    };
    assert!(SeenNotices::default().admit(&malformed, 1000).is_none());
}

#[test]
fn a_durable_request_is_announced_once_for_its_whole_week() {
    let day = 24 * 60 * 60 * 1000;
    let wire = serde_json::json!({"requestId": "2be093c5-231e-4e5e-9841-d805db20b643"});
    let request: ApprovalNotice =
        serde_json::from_value(serde_json::json!({"target": wire, "expiresAtUnixMs": 7 * day})).unwrap();
    let seen = SeenNotices::default();
    assert_eq!(
        seen.admit(&request, 1),
        Some(Duration::from_millis(MAX_DISPLAY_MS)),
        "the notice leaves the screen long before the request expires"
    );
    assert!(seen.admit(&request, 6 * day).is_none());
    assert_eq!(serde_json::to_value(&request.target).unwrap(), wire);
}

#[test]
fn waiting_requests_do_not_use_up_the_notices_of_live_asks() {
    let seen = SeenNotices::default();
    for id in 1..=MAX_SEEN_NOTICES + 1 {
        let request = ApprovalNotice {
            target: ApprovalTarget::Request {
                request_id: Uuid::from_u128(id as u128),
            },
            expires_at_unix_ms: 9000,
        };
        assert_eq!(seen.admit(&request, 1000).is_some(), id <= MAX_SEEN_NOTICES);
    }
    assert!(seen.admit(&notice(1, 1, 1, 3000), 1000).is_some());
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn notification_actions_only_open_review() {
    use notify_rust::NotificationResponse;

    assert!(is_review(&NotificationResponse::Default));
    assert!(is_review(&NotificationResponse::Action("review".into())));
    assert!(!is_review(&NotificationResponse::Action("approve".into())));
    assert!(!is_review(&NotificationResponse::Reply("review".into())));
}
