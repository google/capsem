use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::Emitter;
use uuid::Uuid;

const MAX_LIFETIME_MS: u64 = capsem_proto::APPROVAL_TIMEOUT_SECONDS as u64 * 1000;
const MAX_SEEN_NOTICES: usize = 128;
const REVIEW_EVENT: &str = "capsem-approval-review";

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalTarget {
    vm_id: Uuid,
    generation: Uuid,
    ask_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ApprovalNotice {
    target: ApprovalTarget,
    expires_at_unix_ms: u64,
}

#[derive(Default)]
pub(crate) struct SeenNotices(Mutex<HashMap<ApprovalTarget, u64>>);

impl SeenNotices {
    fn admit(&self, notice: &ApprovalNotice, now: u64) -> Option<Duration> {
        let ask_id = &notice.target.ask_id;
        if ask_id.len() != 12 || !ask_id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        let lifetime = notice.expires_at_unix_ms.checked_sub(now)?.min(MAX_LIFETIME_MS);
        if lifetime == 0 {
            return None;
        }
        let mut seen = self.0.lock().ok()?;
        seen.retain(|_, expires| *expires > now);
        if seen.contains_key(&notice.target) || seen.len() >= MAX_SEEN_NOTICES {
            return None;
        }
        seen.insert(notice.target.clone(), now + lifetime);
        drop(seen);
        Some(Duration::from_millis(lifetime))
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

/// A notification can open an authenticated review. Decisions still go through the review panel.
#[tauri::command]
pub(crate) fn show_approval_notice(
    window: tauri::WebviewWindow,
    seen: tauri::State<'_, SeenNotices>,
    notice: ApprovalNotice,
) {
    if window.label() != "main" {
        return;
    }
    let Some(lifetime) = seen.admit(&notice, unix_ms()) else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        if wait_for_review(lifetime).await && notice.expires_at_unix_ms > unix_ms() {
            let _ = window.show();
            let _ = window.unminimize();
            let _ = window.set_focus();
            let _ = window.emit_to(window.label(), REVIEW_EVENT, notice.target);
        }
    });
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn notification(lifetime: Duration) -> notify_rust::Notification {
    let mut notification = notify_rust::Notification::new();
    notification
        .appname("Capsem")
        .summary("Capsem approval requested")
        .body("Open Capsem to review a waiting operation.")
        .action("review", "Review")
        .timeout(notify_rust::Timeout::Milliseconds(lifetime.as_millis() as u32));
    notification
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_review(response: &notify_rust::NotificationResponse) -> bool {
    match response {
        notify_rust::NotificationResponse::Default => true,
        notify_rust::NotificationResponse::Action(action) => action == "review",
        _ => false,
    }
}

#[cfg(target_os = "linux")]
async fn wait_for_review(lifetime: Duration) -> bool {
    let mut notification = notification(lifetime);
    notification.action("default", "Review");
    let handle = match tokio::time::timeout(Duration::from_secs(3), notification.show_async()).await {
        Ok(Ok(handle)) => handle,
        Ok(Err(error)) => {
            tracing::debug!(%error, "desktop notification service could not show approval notice");
            return false;
        }
        Err(_) => {
            tracing::debug!("desktop notification service did not respond");
            return false;
        }
    };
    let mut review = false;
    let _ = tokio::time::timeout(
        lifetime,
        handle.wait_for_action_async(|response| review = is_review(response)),
    )
    .await;
    let _ = tokio::time::timeout(Duration::from_secs(3), handle.close_async()).await;
    review
}

#[cfg(target_os = "macos")]
async fn wait_for_review(lifetime: Duration) -> bool {
    tokio::task::spawn_blocking(move || {
        let Ok(handle) = notification(lifetime).show() else {
            return false;
        };
        let mut review = false;
        let _ = handle.wait_for_response(|response: &notify_rust::NotificationResponse| review = is_review(response));
        review
    })
    .await
    .unwrap_or(false)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
async fn wait_for_review(_lifetime: Duration) -> bool {
    false
}

#[cfg(test)]
mod tests {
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
}
