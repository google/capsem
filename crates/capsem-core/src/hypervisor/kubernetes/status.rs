//! Typed Kubernetes Pod status decoding, state mapping, and error-snippet sanitization.

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::vm::VmState;

/// Maximum bytes included in sanitized server error snippets (prevents log flooding).
pub(crate) const MAX_ERROR_SNIPPET_BYTES: usize = 512;

/// Permanent container waiting reasons that cannot self-heal under `restartPolicy: Never`.
///
/// Transient image-pull states (`ErrImagePull`, `ImagePullBackOff`, `ContainerCreating`,
/// `PodInitializing`) and `CreateContainerConfigError` (which kubelet retries before start
/// and can recover once configuration resolves) are deliberately excluded so a Pod that later
/// starts does not permanently latch a stale `stop_reason`. `CrashLoopBackOff` is unreachable
/// under `restartPolicy: Never`.
const PERMANENT_WAITING_REASONS: &[&str] = &["InvalidImageName"];

/// Decoded Kubernetes Pod lifecycle observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PodObservation {
    pub(crate) state: VmState,
    /// Populated only for genuine terminal states or disappearance (never transient retries).
    pub(crate) terminal_reason: Option<String>,
    /// Non-terminal diagnostic (e.g. `ImagePullBackOff` or `Unschedulable`), kept separate
    /// from `terminal_reason` so recovery clears it cleanly.
    pub(crate) waiting_reason: Option<String>,
    pub(crate) resource_version: Option<String>,
    pub(crate) uid: Option<String>,
    /// True when the API server explicitly confirmed the Pod no longer exists (`404`, `DELETED`, or empty `LIST`).
    pub(crate) disappeared: bool,
}

impl PodObservation {
    pub(crate) fn unknown() -> Self {
        Self {
            state: VmState::Unknown,
            terminal_reason: None,
            waiting_reason: None,
            resource_version: None,
            uid: None,
            disappeared: false,
        }
    }

    pub(crate) fn not_found() -> Self {
        Self {
            state: VmState::Stopped,
            terminal_reason: Some("pod no longer exists".to_string()),
            waiting_reason: None,
            resource_version: None,
            uid: None,
            disappeared: true,
        }
    }

    pub(crate) fn deleted() -> Self {
        Self {
            state: VmState::Stopped,
            terminal_reason: Some("pod deleted".to_string()),
            waiting_reason: None,
            resource_version: None,
            uid: None,
            disappeared: true,
        }
    }

    /// Build a terminal observation from a `DELETED` watch event's object, preserving any
    /// genuine `Succeeded`/`Failed` reason already reported in the final Pod snapshot.
    pub(crate) fn deleted_from(body: PodStatusResponse) -> Self {
        let mut obs = classify_pod_status(body);
        if matches!(obs.state, VmState::Stopped | VmState::Error) {
            obs.waiting_reason = None;
            obs.disappeared = true;
            return obs;
        }
        Self {
            state: VmState::Stopped,
            terminal_reason: Some("pod deleted".to_string()),
            waiting_reason: None,
            resource_version: obs.resource_version,
            uid: obs.uid,
            disappeared: true,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct PodWatchEvent {
    #[serde(rename = "type")]
    pub(crate) event_type: String,
    #[serde(default)]
    pub(crate) object: WatchEventObject,
}

/// Decoded `object` inside a Kubernetes watch frame.
///
/// `ERROR` watch events carry a `meta/v1` `Status` object where `"status"` is a string
/// (e.g. `"Failure"`), which would fail to deserialize as a `PodStatusResponse` struct.
#[derive(Default, Deserialize)]
#[serde(untagged)]
pub(crate) enum WatchEventObject {
    Pod(Box<PodStatusResponse>),
    Status {
        #[serde(default)]
        code: Option<u16>,
        #[serde(default)]
        message: Option<String>,
    },
    #[default]
    Ignored,
}

#[derive(Deserialize)]
struct PodListResponse {
    metadata: MetadataIdentity,
    items: Vec<PodStatusResponse>,
}

#[derive(Default, Deserialize)]
pub(crate) struct MetadataIdentity {
    #[serde(default)]
    pub(crate) uid: Option<String>,
    #[serde(default, rename = "resourceVersion")]
    pub(crate) resource_version: Option<String>,
    #[serde(default, rename = "continue")]
    pub(crate) continue_token: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct CreatedObjectMeta {
    #[serde(default)]
    pub(crate) metadata: Option<MetadataIdentity>,
}

#[derive(Default, Deserialize)]
pub(crate) struct PodStatusResponse {
    #[serde(default)]
    metadata: PodMetadataSummary,
    #[serde(default)]
    status: PodStatusSummary,
}

#[derive(Default, Deserialize)]
struct PodMetadataSummary {
    uid: Option<String>,
    #[serde(rename = "resourceVersion")]
    resource_version: Option<String>,
    #[serde(rename = "deletionTimestamp")]
    deletion_timestamp: Option<String>,
}

#[derive(Default, Deserialize)]
struct PodStatusSummary {
    phase: Option<String>,
    reason: Option<String>,
    #[serde(default)]
    conditions: Vec<PodConditionSummary>,
    #[serde(default, rename = "initContainerStatuses")]
    init_container_statuses: Vec<ContainerStatusSummary>,
    #[serde(default, rename = "containerStatuses")]
    container_statuses: Vec<ContainerStatusSummary>,
}

#[derive(Default, Deserialize)]
struct PodConditionSummary {
    #[serde(rename = "type")]
    kind: Option<String>,
    status: Option<String>,
    reason: Option<String>,
    message: Option<String>,
}

#[derive(Default, Deserialize)]
struct ContainerStatusSummary {
    state: Option<ContainerStateSummary>,
}

#[derive(Default, Deserialize)]
struct ContainerStateSummary {
    waiting: Option<ContainerWaitingSummary>,
    terminated: Option<ContainerTerminatedSummary>,
}

#[derive(Default, Deserialize)]
struct ContainerWaitingSummary {
    reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct ContainerTerminatedSummary {
    reason: Option<String>,
    #[serde(rename = "exitCode")]
    exit_code: Option<i32>,
}

pub(crate) fn decode_pod_status(raw: &[u8]) -> Result<PodObservation> {
    let body: PodStatusResponse = serde_json::from_slice(raw).context("decoding Pod status JSON")?;
    Ok(classify_pod_status(body))
}

pub(crate) fn decode_watch_event(line: &[u8]) -> Result<PodWatchEvent> {
    serde_json::from_slice(line).context("decoding Pod watch event JSON")
}

pub(crate) fn decode_pod_list(raw: &[u8]) -> Result<(String, Option<PodObservation>)> {
    let list: PodListResponse = serde_json::from_slice(raw).context("decoding PodList JSON")?;
    anyhow::ensure!(
        list.metadata.continue_token.as_deref().is_none_or(str::is_empty),
        "PodList response was paginated (non-empty metadata.continue); refusing partial resync"
    );
    let list_rv = list
        .metadata
        .resource_version
        .filter(|s| !s.is_empty())
        .context("PodList response missing non-empty metadata.resourceVersion")?;
    let obs = list.items.into_iter().next().map(classify_pod_status);
    Ok((list_rv, obs))
}

pub(crate) fn decode_created_meta(raw: &[u8]) -> Result<(Option<String>, Option<String>)> {
    let obj: CreatedObjectMeta = serde_json::from_slice(raw).context("decoding created object metadata JSON")?;
    Ok(obj.metadata.map_or((None, None), |m| {
        (
            m.uid.filter(|s| !s.is_empty()),
            m.resource_version.filter(|s| !s.is_empty()),
        )
    }))
}

pub(crate) fn classify_pod_status(body: PodStatusResponse) -> PodObservation {
    let uid = body.metadata.uid.filter(|s| !s.is_empty());
    let resource_version = body.metadata.resource_version.filter(|s| !s.is_empty());

    // Prefer a failed (non-zero exit) terminated container over an earlier exit-0 container.
    let mut terminated_any: Option<String> = None;
    let mut terminated_failed: Option<String> = None;
    for cs in body
        .status
        .container_statuses
        .iter()
        .chain(body.status.init_container_statuses.iter())
    {
        if let Some(term) = cs.state.as_ref().and_then(|s| s.terminated.as_ref()) {
            let reason = term
                .reason
                .as_deref()
                .map(|r| sanitize_error_snippet(r.as_bytes()))
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| "Terminated".to_string());
            let desc = match term.exit_code {
                Some(code) => format!("{reason} (exit {code})"),
                None => reason,
            };
            if term.exit_code != Some(0) && terminated_failed.is_none() {
                terminated_failed = Some(desc.clone());
            }
            if terminated_any.is_none() {
                terminated_any = Some(desc);
            }
        }
    }
    let terminated_desc = terminated_failed.or(terminated_any);

    let phase = body.status.phase.as_deref().unwrap_or("Unknown");
    let vm_state = pod_phase_to_vm_state(phase);
    // Prioritize genuine terminal Pod phases (Succeeded/Failed) ahead of deletionTimestamp or
    // waiting states so Evicted/DeadlineExceeded are never masked by Stopping.
    match vm_state {
        VmState::Error => {
            let pod_reason = body
                .status
                .reason
                .as_deref()
                .map(|r| sanitize_error_snippet(r.as_bytes()))
                .filter(|r| !r.is_empty());
            let reason = match (pod_reason, terminated_desc) {
                (Some(pod), Some(term)) if pod != term => format!("{pod}: {term}"),
                (Some(pod), _) => pod,
                (None, Some(term)) => term,
                (None, None) => "pod entered Failed phase".to_string(),
            };
            return PodObservation {
                state: VmState::Error,
                terminal_reason: Some(reason),
                waiting_reason: None,
                resource_version,
                uid,
                disappeared: false,
            };
        }
        VmState::Stopped => {
            let reason = terminated_desc.unwrap_or_else(|| "pod exited normally (exit 0)".to_string());
            return PodObservation {
                state: VmState::Stopped,
                terminal_reason: Some(reason),
                waiting_reason: None,
                resource_version,
                uid,
                disappeared: false,
            };
        }
        _ => {}
    }

    if body.metadata.deletion_timestamp.is_some() {
        return PodObservation {
            state: VmState::Stopping,
            terminal_reason: None,
            waiting_reason: None,
            resource_version,
            uid,
            disappeared: false,
        };
    }

    let mut transient_waiting: Option<String> = None;
    for cs in body
        .status
        .init_container_statuses
        .iter()
        .chain(body.status.container_statuses.iter())
    {
        if let Some(reason) = cs
            .state
            .as_ref()
            .and_then(|s| s.waiting.as_ref())
            .and_then(|w| w.reason.as_deref())
        {
            let clean = sanitize_error_snippet(reason.as_bytes());
            if PERMANENT_WAITING_REASONS.contains(&reason) {
                return PodObservation {
                    state: VmState::Error,
                    terminal_reason: Some(format!("container waiting: {clean}")),
                    waiting_reason: None,
                    resource_version,
                    uid,
                    disappeared: false,
                };
            }
            if transient_waiting.is_none() && !clean.is_empty() {
                transient_waiting = Some(format!("container waiting: {clean}"));
            }
        }
    }

    match vm_state {
        VmState::Running => PodObservation {
            state: VmState::Running,
            terminal_reason: None,
            waiting_reason: None,
            resource_version,
            uid,
            disappeared: false,
        },
        VmState::Booting => {
            let unschedulable = body.status.conditions.iter().find_map(|cond| {
                if cond.kind.as_deref() == Some("PodScheduled")
                    && cond.status.as_deref() == Some("False")
                    && cond.reason.as_deref() == Some("Unschedulable")
                {
                    let detail = cond
                        .message
                        .as_deref()
                        .map(|m| sanitize_error_snippet(m.as_bytes()))
                        .filter(|m| !m.is_empty());
                    Some(match detail {
                        Some(msg) => format!("Unschedulable: {msg}"),
                        None => "Unschedulable".to_string(),
                    })
                } else {
                    None
                }
            });
            PodObservation {
                state: VmState::Booting,
                terminal_reason: None,
                waiting_reason: unschedulable.or(transient_waiting),
                resource_version,
                uid,
                disappeared: false,
            }
        }
        other => PodObservation {
            state: other,
            terminal_reason: None,
            waiting_reason: transient_waiting,
            resource_version,
            uid,
            disappeared: false,
        },
    }
}

/// Sanitize untrusted server response bytes into at most [`MAX_ERROR_SNIPPET_BYTES`] bytes
/// of printable ASCII (`0x20..=0x7e`), neutralizing ANSI escapes, CRLF, C1 controls,
/// Unicode bidi overrides, and zero-width characters.
pub(crate) fn sanitize_error_snippet(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_ERROR_SNIPPET_BYTES));
    let mut prev_space = false;
    for &b in raw {
        if out.len() >= MAX_ERROR_SNIPPET_BYTES {
            break;
        }
        if (0x21..=0x7e).contains(&b) {
            out.push(char::from(b));
            prev_space = false;
        } else if !prev_space && !out.is_empty() {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Map a Kubernetes Pod `status.phase` string onto Capsem's unified [`VmState`].
pub fn pod_phase_to_vm_state(phase: &str) -> VmState {
    match phase {
        "Pending" => VmState::Booting,
        "Running" => VmState::Running,
        "Succeeded" => VmState::Stopped,
        "Failed" => VmState::Error,
        _ => VmState::Unknown,
    }
}
