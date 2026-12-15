use super::*;

fn notice(vm: u128, generation: u128, ask: u128, expires_at_unix_ms: u64) -> ApprovalNotice {
    ApprovalNotice {
        target: ApprovalTarget {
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
        Some(Duration::from_millis(MAX_LIFETIME_MS))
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
    let malformed = ApprovalNotice {
        target: ApprovalTarget {
            ask_id: "0123456789AB".into(),
            ..request.target
        },
        expires_at_unix_ms: request.expires_at_unix_ms,
    };
    assert!(SeenNotices::default().admit(&malformed, 1000).is_none());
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
