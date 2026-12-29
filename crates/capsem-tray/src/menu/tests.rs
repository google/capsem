use super::*;
use capsem_sdk::models::{UpdateCompatibilityState, UpdateTrackState, UpdateTrackStatus};
use muda::MenuId;

#[test]
fn lifecycle_menu_uses_service_authority_instead_of_inferring_from_running_status() {
    let vm: VmSummary = serde_json::from_value(serde_json::json!({
        "id": "opaque-id", "name": "display-alias", "status": "Running", "persistent": true,
        "available_actions": ["delete"]
    }))
    .unwrap();
    let ids = submenu_child_ids(&vm_submenu_spec(&vm));
    assert_eq!(ids, vec!["connect:opaque-id", "delete:opaque-id"]);
}

#[test]
fn stopped_startable_image_has_start_but_blocked_suspended_image_has_no_resume() {
    let startable: VmSummary = serde_json::from_value(serde_json::json!({
        "id": "stopped", "name": "image-session", "status": "Stopped", "persistent": true,
        "available_actions": ["start", "fork", "delete"]
    }))
    .unwrap();
    assert_eq!(
        submenu_child_ids(&vm_submenu_spec(&startable)),
        vec!["start:stopped", "fork:stopped", "delete:stopped"]
    );
    let blocked: VmSummary = serde_json::from_value(serde_json::json!({
        "id": "blocked", "name": null, "status": "Suspended", "persistent": true,
        "available_actions": ["fork", "delete"], "resume_blocked_reason": "Image checkpoint incompatible"
    }))
    .unwrap();
    let MenuEntry::Sub { items, .. } = vm_submenu_spec(&blocked) else {
        panic!()
    };
    assert!(!collect_ids(&items).iter().any(|id| id.starts_with("resume:")));
    assert!(items.iter().any(|entry| matches!(entry, MenuEntry::Item { label, enabled: false, .. } if label.contains("checkpoint incompatible"))));
}

#[test]
fn incompatible_session_shows_only_advertised_delete_and_its_error() {
    let vm: VmSummary = serde_json::from_value(serde_json::json!({
        "id": "bad", "name": "failed-image", "status": "Incompatible", "persistent": true,
        "available_actions": ["delete"], "last_error": "Image runtime is incompatible"
    }))
    .unwrap();
    let MenuEntry::Sub { items, .. } = vm_submenu_spec(&vm) else {
        panic!()
    };
    assert!(!collect_ids(&items).iter().any(|id| id.starts_with("fork:")));
    assert!(items.iter().any(|entry| matches!(entry, MenuEntry::Item { label, enabled: false, .. } if label.contains("runtime is incompatible"))));
}

#[test]
fn action_feedback_preserves_session_update_and_disconnected_truth() {
    let mut status = make_status(vec![named_vm("box", "display", "Running")]);
    status.action_error = Some("Resume failed: checkpoint incompatible".into());
    status.info.updates = Some(updates_with(available_track("1", "2")));
    let spec = menu_spec(&status);
    assert!(collect_ids(&spec).contains(&"connect:box".into()));
    assert!(collect_ids(&spec).contains(&"updates".into()));
    assert!(spec.iter().any(|entry| matches!(entry, MenuEntry::Item { id, label, enabled: false } if id == "action-error" && label.contains("checkpoint incompatible"))));
    status.info.service = ServiceAvailability::Unavailable;
    let disconnected = menu_spec(&status);
    assert!(!collect_ids(&disconnected).contains(&"connect:box".into()));
    assert!(matches!(&disconnected[0], MenuEntry::Item { label, .. } if label == "Disconnected"));
    assert!(collect_ids(&disconnected).contains(&"action-error".into()));
    status.action_error = None;
    assert!(!collect_ids(&menu_spec(&status)).contains(&"action-error".into()));
}

/// A `/status` answer with only what the tray reads.
pub(crate) fn info(service: &str, vms: Vec<serde_json::Value>) -> serde_json::Value {
    serde_json::json!({
        "service": service, "gateway_version": "0.0.0", "vm_count": vms.len(), "vms": vms, "resource_summary": null
    })
}

pub(crate) fn updates(
    binary: serde_json::Value,
    assets: serde_json::Value,
    images: serde_json::Value,
) -> serde_json::Value {
    let evidence = capsem_sdk::models::SupplyChainEvidence::default();
    serde_json::json!({
        "stale": false, "binary": binary, "assets": assets, "images": images, "supply_chain": evidence
    })
}

pub(crate) fn make_service_status(service: &str, vms: Vec<VmSummary>) -> StatusResponse {
    let mut info: capsem_sdk::models::HypervisorInfo = serde_json::from_value(info(service, vec![])).unwrap();
    info.vms = vms;
    StatusResponse {
        info,
        latency_ms: 5,
        action_error: None,
    }
}

fn make_status(vms: Vec<VmSummary>) -> StatusResponse {
    make_service_status("running", vms)
}

fn current_track() -> UpdateTrackStatus {
    UpdateTrackStatus {
        current: Some("1.4.0".into()),
        latest: Some("1.4.0".into()),
        blocked_reason: None,
        update_available: false,
        state: UpdateTrackState::Current,
        compatibility: UpdateCompatibilityState::Compatible,
    }
}

fn available_track(current: &str, latest: &str) -> UpdateTrackStatus {
    UpdateTrackStatus {
        current: Some(current.into()),
        latest: Some(latest.into()),
        blocked_reason: None,
        update_available: true,
        state: UpdateTrackState::UpdateAvailable,
        compatibility: UpdateCompatibilityState::Compatible,
    }
}

fn blocked_track(current: &str, latest: &str, reason: &str) -> UpdateTrackStatus {
    UpdateTrackStatus {
        current: Some(current.into()),
        latest: Some(latest.into()),
        blocked_reason: Some(reason.into()),
        update_available: false,
        state: UpdateTrackState::Current,
        compatibility: UpdateCompatibilityState::Unknown,
    }
}

fn update_status() -> UpdateStatusResponse {
    let track = serde_json::to_value(current_track()).unwrap();
    serde_json::from_value(updates(track.clone(), track.clone(), track)).unwrap()
}

fn updates_with(binary: UpdateTrackStatus) -> UpdateStatusResponse {
    UpdateStatusResponse {
        binary,
        ..update_status()
    }
}

fn with_updates(mut status: StatusResponse, updates: UpdateStatusResponse) -> StatusResponse {
    status.info.updates = Some(updates);
    status
}

fn vm(id: &str, name: Option<&str>, status: &str, persistent: bool) -> VmSummary {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": name, "status": status, "persistent": persistent, "available_actions": actions(status, persistent)
    }))
    .unwrap()
}

fn named_vm(id: &str, name: &str, status: &str) -> VmSummary {
    vm(id, Some(name), status, true)
}

fn temp_vm(id: &str, status: &str) -> VmSummary {
    vm(id, None, status, false)
}

fn actions(status: &str, persistent: bool) -> Vec<capsem_sdk::models::VmAction> {
    use capsem_sdk::models::VmLifecycleState;
    match status.to_ascii_lowercase().as_str() {
        "running" => VmLifecycleState::Running.available_actions(persistent, false),
        "suspended" => VmLifecycleState::Suspended.available_actions(persistent, true),
        "stopped" => VmLifecycleState::Stopped.available_actions(persistent, false),
        _ => VmLifecycleState::Defunct.available_actions(persistent, false),
    }
}

/// Whether a named VM can be paused on this platform.
fn warm() -> bool {
    use capsem_sdk::models::{VmAction, VmLifecycleState};
    VmLifecycleState::Running
        .available_actions(true, false)
        .contains(&VmAction::Pause)
}

/// The entries a named VM shows where its memory can be saved, elsewhere without `id`.
fn with_warm<'a>(id: &'a str, position: usize, mut ids: Vec<&'a str>) -> Vec<&'a str> {
    if warm() {
        ids.insert(position, id);
    }
    ids
}

/// Collect all item IDs from a spec, flattening submenus.
fn collect_ids(spec: &[MenuEntry]) -> Vec<String> {
    let mut ids = Vec::new();
    for entry in spec {
        match entry {
            MenuEntry::Item { id, .. } => ids.push(id.clone()),
            MenuEntry::Sub { label, items } => {
                ids.push(format!("submenu:{label}"));
                for child in items {
                    if let MenuEntry::Item { id, .. } = child {
                        ids.push(id.clone());
                    }
                }
            }
            MenuEntry::Separator => {}
        }
    }
    ids
}

/// Extract child IDs from a submenu entry.
fn submenu_child_ids(entry: &MenuEntry) -> Vec<String> {
    match entry {
        MenuEntry::Sub { items, .. } => items
            .iter()
            .filter_map(|e| {
                if let MenuEntry::Item { id, .. } = e {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect(),
        _ => vec![],
    }
}

// -- parse_action --

#[test]
fn parse_connect() {
    assert_eq!(
        parse_action(&MenuId::new("connect:abc123")),
        Some(Action::Connect("abc123".into()))
    );
}

#[test]
fn parse_stop() {
    assert_eq!(
        parse_action(&MenuId::new("stop:vm-99")),
        Some(Action::Stop("vm-99".into()))
    );
}

#[test]
fn parse_delete() {
    assert_eq!(
        parse_action(&MenuId::new("delete:xyz")),
        Some(Action::Delete("xyz".into()))
    );
}

#[test]
fn parse_suspend() {
    assert_eq!(
        parse_action(&MenuId::new("suspend:s1")),
        Some(Action::Suspend("s1".into()))
    );
}

#[test]
fn parse_resume() {
    assert_eq!(
        parse_action(&MenuId::new("resume:s1")),
        Some(Action::Resume("s1".into()))
    );
}

#[test]
fn parse_start() {
    assert_eq!(
        parse_action(&MenuId::new("start:opaque-id")),
        Some(Action::Start("opaque-id".into()))
    );
}

#[test]
fn parse_new_session() {
    assert_eq!(parse_action(&MenuId::new("new-session")), Some(Action::NewSession));
}

#[test]
fn parse_open() {
    assert_eq!(parse_action(&MenuId::new("open")), Some(Action::OpenUi));
}

#[test]
fn parse_start_service() {
    assert_eq!(parse_action(&MenuId::new("start-service")), Some(Action::StartService));
}

#[test]
fn parse_quit() {
    assert_eq!(parse_action(&MenuId::new("quit")), Some(Action::Quit));
}

#[test]
fn parse_unknown_returns_none() {
    assert_eq!(parse_action(&MenuId::new("bogus")), None);
    assert_eq!(parse_action(&MenuId::new("")), None);
    assert_eq!(parse_action(&MenuId::new("unavailable")), None);
}

#[test]
fn parse_action_with_colon_in_vm_id() {
    assert_eq!(
        parse_action(&MenuId::new("connect:vm:with:colons")),
        Some(Action::Connect("vm:with:colons".into()))
    );
}

// -- vm_label --

#[test]
fn label_named_vm() {
    assert_eq!(vm_label(&named_vm("abc123def456", "dev", "Running")), "dev -- Running");
}

#[test]
fn label_unnamed_vm_shows_full_id() {
    assert_eq!(vm_label(&temp_vm("abc123def456", "Running")), "abc123def456 -- Running");
}

#[test]
fn label_short_unnamed_id() {
    let vm = temp_vm("ab", "Stopped");
    assert_eq!(vm_label(&vm), "ab -- Stopped");
}

#[test]
fn label_suspended_vm() {
    assert_eq!(
        vm_label(&named_vm("deadbeef1234", "test-env", "Suspended")),
        "test-env -- Suspended"
    );
}

// -- menu_spec structure --

#[test]
fn spec_empty_has_global_actions_only() {
    let spec = menu_spec(&make_status(vec![]));
    let ids = collect_ids(&spec);
    assert!(!ids.contains(&"header-sessions".into()));
    assert!(!ids.contains(&"updates".into()));
    assert!(ids.contains(&"new-session".into()));
    assert!(ids.contains(&"open".into()));
    assert!(ids.contains(&"quit".into()));
}

#[test]
fn spec_current_updates_stays_quiet() {
    let spec = menu_spec(&with_updates(make_status(vec![]), update_status()));
    let ids = collect_ids(&spec);
    assert!(!ids.contains(&"updates".into()));
}

#[test]
fn spec_binary_update_shows_update_indicator() {
    let mut updates = update_status();
    updates.binary = available_track("1.4.0", "1.4.1");

    let spec = menu_spec(&with_updates(make_status(vec![]), updates));

    assert!(spec.iter().any(|entry| matches!(
        entry,
        MenuEntry::Item { id, label, enabled: false }
            if id == "updates" && label == "Updates: Binary"
    )));
}

#[test]
fn spec_asset_and_image_updates_share_indicator() {
    let mut updates = update_status();
    updates.assets = available_track("assets-1", "assets-2");
    updates.images = available_track("images-1", "images-2");

    let spec = menu_spec(&with_updates(make_status(vec![]), updates));

    assert!(spec.iter().any(|entry| matches!(
        entry,
        MenuEntry::Item { id, label, enabled: false }
            if id == "updates" && label == "Updates: VM assets, Images"
    )));
}

#[test]
fn spec_mixed_binary_and_asset_updates_share_indicator() {
    let mut updates = update_status();
    updates.binary = available_track("1.4.0", "1.4.1");
    updates.assets = available_track("2026.0627.1", "2030.0101.1");

    let spec = menu_spec(&with_updates(make_status(vec![]), updates));

    assert!(spec.iter().any(|entry| matches!(
        entry,
        MenuEntry::Item { id, label, enabled: false }
            if id == "updates" && label == "Updates: Binary, VM assets"
    )));
}

#[test]
fn spec_blocked_asset_update_shows_blocked_indicator() {
    let mut updates = update_status();
    updates.assets = blocked_track("2026.0627.1", "2030.0101.1", "requires binary 99.99.99 or newer");

    let spec = menu_spec(&with_updates(make_status(vec![]), updates));

    assert!(spec.iter().any(|entry| matches!(
        entry,
        MenuEntry::Item { id, label, enabled: false }
            if id == "updates" && label == "Updates blocked: VM assets"
    )));
}

#[test]
fn spec_binary_update_keeps_blocked_assets_visible() {
    let mut updates = update_status();
    updates.binary = available_track("1.4.0", "1.4.1");
    updates.assets = blocked_track("2030.0101.0", "2030.0101.1", "requires binary 1.4.1 or newer");

    let spec = menu_spec(&with_updates(make_status(vec![]), updates));

    assert!(spec.iter().any(|entry| matches!(
        entry,
        MenuEntry::Item { id, label, enabled: false }
            if id == "updates" && label == "Updates: Binary; blocked: VM assets"
    )));
}

#[test]
fn spec_non_running_service_does_not_offer_dead_session_actions() {
    let spec = menu_spec(&make_service_status(
        "unavailable",
        vec![named_vm("n1", "dev", "Running")],
    ));
    let ids = collect_ids(&spec);

    assert_eq!(ids, vec!["status", "start-service", "quit"]);
    assert!(!ids.contains(&"header-sessions".into()));
    assert!(!ids.contains(&"connect:n1".into()));
    assert!(!ids.contains(&"new-session".into()));
    assert!(!ids.contains(&"open".into()));
    assert!(matches!(&spec[0], MenuEntry::Item { label, enabled: false, .. } if label == "Disconnected"));
}

#[test]
fn spec_with_vms_shows_sessions_header() {
    let spec = menu_spec(&make_status(vec![temp_vm("vm1", "Running")]));
    let ids = collect_ids(&spec);
    assert!(ids.contains(&"header-sessions".into()));
}

#[test]
fn spec_sessions_header_is_disabled() {
    let spec = menu_spec(&make_status(vec![temp_vm("vm1", "Running")]));
    let hdr = spec
        .iter()
        .find(|e| matches!(e, MenuEntry::Item { id, .. } if id == "header-sessions"))
        .unwrap();
    assert!(matches!(hdr, MenuEntry::Item { enabled: false, .. }));
}

#[test]
fn persistent_running_vm_has_connect_stop_fork_delete() {
    let spec = menu_spec(&make_status(vec![named_vm("n1", "prod", "Running")]));
    let sub = spec.iter().find(|e| matches!(e, MenuEntry::Sub { .. })).unwrap();
    let ids = submenu_child_ids(sub);
    assert_eq!(
        ids,
        with_warm("suspend:n1", 1, vec!["connect:n1", "stop:n1", "fork:n1", "delete:n1"])
    );
}

#[test]
fn ephemeral_running_vm_has_connect_save_delete() {
    // Ephemeral VMs cannot be stopped (stopping == destruction).
    // Save converts to persistent; delete destroys.
    let spec = menu_spec(&make_status(vec![temp_vm("t1", "Running")]));
    let sub = spec.iter().find(|e| matches!(e, MenuEntry::Sub { .. })).unwrap();
    let ids = submenu_child_ids(sub);
    assert_eq!(ids, vec!["connect:t1", "save:t1", "delete:t1"]);
}

#[test]
fn persistent_suspended_vm_resumes_only_where_memory_can_be_restored() {
    let spec = menu_spec(&make_status(vec![named_vm("s1", "staging", "Suspended")]));
    let sub = spec.iter().find(|e| matches!(e, MenuEntry::Sub { .. })).unwrap();
    let ids = submenu_child_ids(sub);
    assert_eq!(ids, with_warm("resume:s1", 0, vec!["fork:s1", "delete:s1"]));
}

#[test]
fn ephemeral_suspended_vm_has_delete() {
    // Edge case: ephemeral VM in a suspended state. No save (ephemeral
    // must be running to save), no fork (fork is persistent-only).
    let spec = menu_spec(&make_status(vec![temp_vm("t2", "Suspended")]));
    let sub = spec.iter().find(|e| matches!(e, MenuEntry::Sub { .. })).unwrap();
    let ids = submenu_child_ids(sub);
    assert_eq!(ids, with_warm("resume:t2", 0, vec!["delete:t2"]));
}

#[test]
fn persistent_stopped_vm_has_fork_delete_no_connect() {
    // Stopped persistent (not suspended) -- needs explicit resume from
    // the UI dialog, but fork and delete remain.
    let spec = menu_spec(&make_status(vec![named_vm("s2", "prod", "Stopped")]));
    let sub = spec.iter().find(|e| matches!(e, MenuEntry::Sub { .. })).unwrap();
    let ids = submenu_child_ids(sub);
    assert_eq!(ids, vec!["fork:s2", "delete:s2"]);
}

#[test]
fn unavailable_spec_has_disconnected_and_quit() {
    let spec = unavailable_spec();
    let ids = collect_ids(&spec);
    assert_eq!(ids, vec!["status", "start-service", "quit"]);
    // status shows "Disconnected" and is disabled
    assert!(matches!(&spec[0], MenuEntry::Item { label, enabled: false, .. } if label == "Disconnected"));
}

#[test]
fn spec_many_vms_preserves_order() {
    let spec = menu_spec(&make_status(vec![
        temp_vm("t1", "Running"),
        named_vm("n1", "dev", "Running"),
        temp_vm("t2", "Suspended"),
        named_vm("n2", "prod", "Running"),
    ]));
    let ids = collect_ids(&spec);
    let t1_pos = ids.iter().position(|id| id.contains("t1")).unwrap();
    let n1_pos = ids.iter().position(|id| id.contains("n1")).unwrap();
    let t2_pos = ids.iter().position(|id| id.contains("t2")).unwrap();
    let n2_pos = ids.iter().position(|id| id.contains("n2")).unwrap();
    assert!(t1_pos < n1_pos);
    assert!(n1_pos < t2_pos);
    assert!(t2_pos < n2_pos);
}

#[test]
fn spec_global_actions_always_present() {
    for vms in [
        vec![],
        vec![named_vm("n", "x", "Running")],
        vec![temp_vm("t", "Running")],
    ] {
        let spec = menu_spec(&make_status(vms));
        let ids = collect_ids(&spec);
        assert!(ids.contains(&"new-session".into()));
        assert!(ids.contains(&"open".into()));
        assert!(ids.contains(&"quit".into()));
    }
}

#[test]
fn spec_sessions_header_disabled_with_mixed_vms() {
    let spec = menu_spec(&make_status(vec![
        named_vm("n1", "dev", "Running"),
        temp_vm("t1", "Running"),
    ]));
    let hdr = spec
        .iter()
        .find(|e| matches!(e, MenuEntry::Item { id, .. } if id == "header-sessions"))
        .unwrap();
    assert!(matches!(hdr, MenuEntry::Item { enabled: false, .. }));
}

// ── Status casing from a real gateway ──────────────────────────────
//
// The gateway serializes VmState through its Display impl, which is
// capitalized: "Running", "Suspended", "Stopped". Every test above uses the
// lowercase form, so the shape the tray actually receives in production was
// the one shape nothing exercised. Both comparison sites fold case on purpose;
// if either regressed to `==`, a live service would render as unavailable and
// every running VM would lose its Connect entry.

#[test]
fn a_capitalized_running_vm_still_offers_connect() {
    let spec = menu_spec(&make_status(vec![named_vm("vm1", "dev", "Running")]));

    assert!(
        collect_ids(&spec).iter().any(|id| id == "connect:vm1"),
        "the gateway's own casing must not hide Connect: {:?}",
        collect_ids(&spec)
    );
}

#[test]
fn a_capitalized_suspended_vm_reads_like_a_lowercase_one() {
    let spec = menu_spec(&make_status(vec![named_vm("vm2", "dev", "Suspended")]));

    assert_eq!(
        collect_ids(&spec).iter().any(|id| id == "resume:vm2"),
        warm(),
        "got {:?}",
        collect_ids(&spec)
    );
}

#[test]
fn a_broken_session_offers_no_reachability_action() {
    let spec = menu_spec(&make_status(vec![named_vm("vm3", "dev", "Defunct")]));
    let ids = collect_ids(&spec);

    assert!(!ids.iter().any(|id| id == "connect:vm3"), "{ids:?}");
    assert!(!ids.iter().any(|id| id == "resume:vm3"), "{ids:?}");
}
