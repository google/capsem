//! Background `watch=true` status watcher and `follow=true` log pump for Kubernetes Pods.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;

use super::client::{KubeApiClient, LogFetchOutcome, WatchOpenOutcome, MAX_ONESHOT_LOG_BYTES, MAX_POD_STATUS_BYTES};
use super::logs::{BoundedLineSplitter, LogCursor};
use super::serial::KubernetesSerialConsole;
use super::status::{classify_pod_status, decode_watch_event, PodObservation, WatchEventObject};
use super::LifecycleState;

fn logs_closed(lifecycle: &Mutex<LifecycleState>, allow_during_stopping: bool) -> bool {
    lifecycle
        .lock()
        .is_ok_and(|g| g.replaced || g.disappeared || (!allow_during_stopping && g.stopping))
}

struct LogDrainPolicy<'a> {
    max_total_bytes: Option<usize>,
    shutdown: Option<&'a CancellationToken>,
    lifecycle: &'a Mutex<LifecycleState>,
    allow_during_stopping: bool,
}

impl LogDrainPolicy<'_> {
    fn is_closed(&self) -> bool {
        logs_closed(self.lifecycle, self.allow_during_stopping)
    }
}

/// Perform a single-shot incremental `/log` fetch sharing `cursor` with the background pump.
pub(super) async fn sync_logs_once(
    client: &KubeApiClient,
    namespace: &str,
    pod_name: &str,
    serial: &KubernetesSerialConsole,
    cursor: &tokio::sync::Mutex<LogCursor>,
    lifecycle: &Mutex<LifecycleState>,
    allow_during_stopping: bool,
) -> Result<usize> {
    if logs_closed(lifecycle, allow_during_stopping) {
        return Ok(0);
    }
    let (stream_id, since_time, watermark) = {
        let mut guard = cursor.lock().await;
        guard.begin_stream()
    };
    match client
        .fetch_pod_logs_once(namespace, pod_name, since_time.as_deref())
        .await?
    {
        LogFetchOutcome::NotReady | LogFetchOutcome::NotFound => Ok(0),
        LogFetchOutcome::Ready(resp) => {
            if logs_closed(lifecycle, allow_during_stopping) {
                return Ok(0);
            }
            let policy = LogDrainPolicy {
                max_total_bytes: Some(MAX_ONESHOT_LOG_BYTES),
                shutdown: None,
                lifecycle,
                allow_during_stopping,
            };
            drain_log_response(resp, serial, cursor, stream_id, watermark, &policy).await
        }
    }
}

/// Bounded wait for response headers when opening `watch=true` or `follow=true` streams on
/// the timeout-free streaming HTTP client.
const STREAM_OPEN_TIMEOUT: Duration = Duration::from_secs(30);

/// Read-idle timeout for `watch=true` streams (slightly above `timeoutSeconds=300`) so a
/// silently dropped TCP connection triggers a LIST resync instead of hanging forever.
const WATCH_IDLE_TIMEOUT: Duration = Duration::from_secs(330);

pub(super) async fn run_status_watcher(
    client: KubeApiClient,
    namespace: String,
    pod_name: String,
    mut resource_version: Option<String>,
    lifecycle: Arc<Mutex<LifecycleState>>,
    shutdown: CancellationToken,
) {
    let mut backoff = Duration::from_millis(100);
    // Pair `watch_gen` with `resource_version` across reconnects so an independent `refresh_state()`
    // during backoff forces a LIST resync instead of replaying events from an older resourceVersion.
    let mut watch_gen = lifecycle.lock().ok().map(|g| g.generation());
    let mut needs_resync = resource_version.as_deref().is_none_or(str::is_empty);
    loop {
        if shutdown.is_cancelled() || lifecycle.lock().is_ok_and(|g| g.stopping || g.terminal) {
            return;
        }
        if !needs_resync && lifecycle.lock().is_ok_and(|g| Some(g.generation()) != watch_gen) {
            needs_resync = true;
        }
        if needs_resync {
            let synced = tokio::select! {
                () = shutdown.cancelled() => return,
                ok = resync_pod_via_list(&client, &namespace, &pod_name, &mut resource_version, &mut watch_gen, &lifecycle) => ok,
            };
            if lifecycle.lock().is_ok_and(|g| g.stopping || g.terminal) {
                return;
            }
            if synced {
                needs_resync = false;
            } else {
                // Stay in resync rather than reopening a watch without a collection
                // resourceVersion (which would miss a Pod deleted during the gap).
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    () = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(Duration::from_secs(5));
                continue;
            }
        }
        let open = tokio::select! {
            () = shutdown.cancelled() => return,
            res = tokio::time::timeout(
                STREAM_OPEN_TIMEOUT,
                client.open_pod_watch(&namespace, &pod_name, resource_version.as_deref()),
            ) => res,
        };
        let open = match open {
            Ok(res) => res,
            Err(_) => {
                tracing::debug!(pod = %pod_name, "opening Pod watch timed out; resyncing via LIST");
                needs_resync = true;
                Err(anyhow::anyhow!("Pod watch open timed out"))
            }
        };
        match open {
            Ok(WatchOpenOutcome::Unsupported) => {
                tracing::debug!(pod = %pod_name, "Pod watch endpoint unavailable; stopping background status watcher");
                return;
            }
            Ok(WatchOpenOutcome::Gone) => {
                needs_resync = true;
            }
            Ok(WatchOpenOutcome::Stream(mut resp)) => {
                backoff = Duration::from_millis(100);
                let mut buf = Vec::new();
                loop {
                    let next = tokio::select! {
                        () = shutdown.cancelled() => return,
                        chunk = tokio::time::timeout(WATCH_IDLE_TIMEOUT, resp.chunk()) => chunk,
                    };
                    let chunk = match next {
                        Ok(Ok(Some(chunk))) => chunk,
                        Ok(Ok(None) | Err(_)) => break,
                        Err(_) => {
                            tracing::debug!(pod = %pod_name, "Pod watch stream timed out idle; resyncing via LIST");
                            needs_resync = true;
                            break;
                        }
                    };
                    for &byte in &chunk {
                        if byte == b'\n' {
                            if !buf.is_empty() {
                                if let Ok(ev) = decode_watch_event(&buf) {
                                    match ev.event_type.as_str() {
                                        "ADDED" | "MODIFIED" => {
                                            if let WatchEventObject::Pod(pod) = ev.object {
                                                let obs = classify_pod_status(*pod);
                                                let obs_rv = obs.resource_version.clone();
                                                if let Ok(mut guard) = lifecycle.lock() {
                                                    let (_, applied) = guard.try_apply_observation(watch_gen, obs);
                                                    if applied {
                                                        watch_gen = Some(guard.generation());
                                                        if obs_rv.is_some() {
                                                            resource_version = obs_rv;
                                                        }
                                                    } else if !guard.stopping && !guard.terminal {
                                                        // An independent refresh advanced the lifecycle snapshot;
                                                        // fence this watch and reconcile via LIST.
                                                        needs_resync = true;
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        "BOOKMARK" => {
                                            if let WatchEventObject::Pod(pod) = ev.object {
                                                let obs = classify_pod_status(*pod);
                                                if obs.resource_version.is_some() {
                                                    resource_version.clone_from(&obs.resource_version);
                                                }
                                            }
                                        }
                                        "DELETED" => {
                                            let obs = match ev.object {
                                                WatchEventObject::Pod(pod) => PodObservation::deleted_from(*pod),
                                                _ => PodObservation::deleted(),
                                            };
                                            if let Ok(mut guard) = lifecycle.lock() {
                                                let (_, applied) = guard.try_apply_observation(watch_gen, obs);
                                                if applied || guard.stopping || guard.terminal {
                                                    return;
                                                }
                                                needs_resync = true;
                                                break;
                                            }
                                            return;
                                        }
                                        "ERROR" => {
                                            if let WatchEventObject::Status { code, message } = ev.object {
                                                tracing::debug!(
                                                    pod = %pod_name,
                                                    ?code,
                                                    ?message,
                                                    "Pod watch received ERROR event; resyncing via LIST"
                                                );
                                            }
                                            needs_resync = true;
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                                buf.clear();
                            }
                        } else if buf.len() < MAX_POD_STATUS_BYTES {
                            buf.push(byte);
                        } else {
                            // Oversized watch line; drop and resync via LIST.
                            buf.clear();
                            needs_resync = true;
                            break;
                        }
                    }
                    if needs_resync || lifecycle.lock().is_ok_and(|g| g.stopping || g.terminal) {
                        break;
                    }
                }
            }
            Err(err) => {
                tracing::debug!(pod = %pod_name, error = %err, "Pod status watch failed; retrying");
            }
        }
        if needs_resync {
            let synced = tokio::select! {
                () = shutdown.cancelled() => return,
                ok = resync_pod_via_list(&client, &namespace, &pod_name, &mut resource_version, &mut watch_gen, &lifecycle) => ok,
            };
            if synced {
                needs_resync = false;
            }
            if lifecycle.lock().is_ok_and(|g| g.stopping || g.terminal) {
                return;
            }
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

/// Reconcile Pod state and collection `resourceVersion` via a name-filtered `LIST`.
///
/// Returns `true` when `LIST` succeeded. On `LIST` failure, falls back to `GET Pod` so a
/// `404` still detects deletion promptly, while returning `false` so the caller stays in
/// resync instead of reopening an un-versioned watch.
async fn resync_pod_via_list(
    client: &KubeApiClient,
    namespace: &str,
    pod_name: &str,
    resource_version: &mut Option<String>,
    watch_gen: &mut Option<u64>,
    lifecycle: &Mutex<LifecycleState>,
) -> bool {
    let expected_gen = lifecycle.lock().ok().map(|g| g.generation());
    match client.list_pod_for_watch(namespace, pod_name).await {
        Ok((list_rv, maybe_obs)) => {
            let obs = maybe_obs.unwrap_or_else(PodObservation::not_found);
            let Ok(mut guard) = lifecycle.lock() else {
                return false;
            };
            let (_, applied) = guard.try_apply_observation(expected_gen, obs);
            if applied {
                *resource_version = Some(list_rv);
                *watch_gen = Some(guard.generation());
                true
            } else {
                false
            }
        }
        Err(err) => {
            tracing::debug!(pod = %pod_name, error = %err, "LIST resync after watch reset failed; checking GET Pod and retrying resync");
            let get_gen = lifecycle.lock().ok().map(|g| g.generation());
            if let Ok(obs) = client.get_pod_status(namespace, pod_name).await {
                if let Ok(mut guard) = lifecycle.lock() {
                    guard.apply_observation(get_gen, obs);
                }
            }
            false
        }
    }
}

pub(super) async fn run_log_pump(
    client: KubeApiClient,
    namespace: String,
    pod_name: String,
    serial: Arc<KubernetesSerialConsole>,
    cursor: Arc<tokio::sync::Mutex<LogCursor>>,
    lifecycle: Arc<Mutex<LifecycleState>>,
    shutdown: CancellationToken,
) {
    let mut backoff = Duration::from_millis(50);
    loop {
        if shutdown.is_cancelled()
            || lifecycle
                .lock()
                .is_ok_and(|g| g.stopping || g.replaced || g.disappeared)
        {
            return;
        }
        let (stream_id, since_time, watermark) = {
            let mut guard = cursor.lock().await;
            guard.begin_stream()
        };
        let open = tokio::select! {
            () = shutdown.cancelled() => return,
            res = tokio::time::timeout(
                STREAM_OPEN_TIMEOUT,
                client.fetch_pod_logs_stream(&namespace, &pod_name, since_time.as_deref()),
            ) => res,
        };
        match open {
            Ok(Ok(LogFetchOutcome::NotFound)) => return,
            Ok(Ok(LogFetchOutcome::NotReady)) => {
                if lifecycle
                    .lock()
                    .is_ok_and(|g| g.terminal || g.stopping || g.replaced || g.disappeared)
                {
                    return;
                }
            }
            Ok(Ok(LogFetchOutcome::Ready(resp))) => {
                if logs_closed(&lifecycle, false) {
                    return;
                }
                let policy = LogDrainPolicy {
                    max_total_bytes: None,
                    shutdown: Some(&shutdown),
                    lifecycle: &lifecycle,
                    allow_during_stopping: false,
                };
                match drain_log_response(resp, &serial, &cursor, stream_id, watermark, &policy).await {
                    Ok(emitted) if emitted > 0 => {
                        backoff = Duration::from_millis(50);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::debug!(pod = %pod_name, error = %err, "Pod log stream interrupted; will reconnect");
                    }
                }
                if lifecycle
                    .lock()
                    .is_ok_and(|g| g.terminal || g.stopping || g.replaced || g.disappeared)
                {
                    return;
                }
            }
            Ok(Err(err)) => {
                tracing::debug!(pod = %pod_name, error = %err, "Pod log stream request failed; retrying");
                if lifecycle
                    .lock()
                    .is_ok_and(|g| g.terminal || g.stopping || g.replaced || g.disappeared)
                {
                    return;
                }
            }
            Err(_) => {
                tracing::debug!(pod = %pod_name, "opening Pod log stream timed out; retrying");
                if lifecycle
                    .lock()
                    .is_ok_and(|g| g.terminal || g.stopping || g.replaced || g.disappeared)
                {
                    return;
                }
            }
        }
        tokio::select! {
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(2));
    }
}

async fn drain_log_response(
    mut resp: reqwest::Response,
    serial: &KubernetesSerialConsole,
    cursor: &tokio::sync::Mutex<LogCursor>,
    stream_id: u64,
    watermark: Option<i128>,
    policy: &LogDrainPolicy<'_>,
) -> Result<usize> {
    let mut splitter = BoundedLineSplitter::default();
    let mut emitted_bytes = 0usize;
    let mut read_bytes = 0usize;
    let mut skip_continuation = false;

    loop {
        if policy.is_closed() || policy.max_total_bytes.is_some_and(|cap| read_bytes >= cap) {
            break;
        }
        let next = if let Some(token) = policy.shutdown {
            tokio::select! {
                () = token.cancelled() => break,
                chunk = resp.chunk() => chunk,
            }
        } else {
            resp.chunk().await
        };
        let Some(chunk) = next.context("reading Pod log stream chunk")? else {
            break;
        };
        if policy.is_closed() {
            return Ok(emitted_bytes);
        }
        let slice = if let Some(cap) = policy.max_total_bytes {
            let remaining = cap.saturating_sub(read_bytes);
            &chunk[..chunk.len().min(remaining)]
        } else {
            &chunk[..]
        };
        read_bytes = read_bytes.saturating_add(slice.len());
        for (line, is_cont) in splitter.push(slice) {
            if policy.is_closed() {
                return Ok(emitted_bytes);
            }
            emitted_bytes += emit_log_line(
                serial,
                cursor,
                &line,
                is_cont,
                stream_id,
                watermark,
                &mut skip_continuation,
            )
            .await?;
        }
    }
    if policy.is_closed()
        || policy.shutdown.is_some_and(CancellationToken::is_cancelled)
        || policy.max_total_bytes.is_some_and(|cap| read_bytes >= cap)
    {
        return Ok(emitted_bytes);
    }
    if let Some((tail, is_cont)) = splitter.finish() {
        emitted_bytes += emit_log_line(
            serial,
            cursor,
            &tail,
            is_cont,
            stream_id,
            watermark,
            &mut skip_continuation,
        )
        .await?;
    }
    Ok(emitted_bytes)
}

async fn emit_log_line(
    serial: &KubernetesSerialConsole,
    cursor: &tokio::sync::Mutex<LogCursor>,
    line: &[u8],
    is_continuation: bool,
    stream_id: u64,
    watermark: Option<i128>,
    skip_continuation: &mut bool,
) -> Result<usize> {
    if is_continuation && *skip_continuation {
        return Ok(0);
    }
    let mut guard = cursor.lock().await;
    let Some((payload, commit)) = guard.plan_line(line, is_continuation, stream_id, watermark) else {
        *skip_continuation = true;
        return Ok(0);
    };
    *skip_continuation = false;
    let len = payload.len();
    serial
        .push_chunk_async(payload)
        .await
        .context("writing Pod serial log chunk")?;
    guard.commit(commit);
    drop(guard);
    Ok(len)
}
