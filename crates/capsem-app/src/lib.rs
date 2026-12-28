use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tauri::{Emitter, Manager};
use tracing::{info, warn};
use tracing_subscriber::prelude::*;
use tracing_subscriber::{fmt::format::FmtSpan, EnvFilter};

mod approval_notices;
mod browser;
mod deep_link;
mod gateway;
#[cfg(target_os = "linux")]
mod nvidia_wayland;

// ---------- IPC commands ----------

#[tauri::command]
fn log_frontend(level: String, message: String) {
    // tracing handles output formatting/sinks; no eprintln -- it duplicated
    // every line in the launching terminal (once here, once from the fmt
    // subscriber) and made `just run-ui` unreadable when vmStore polls.
    match level.as_str() {
        "error" => tracing::error!(target: "frontend", "{message}"),
        "warn" => tracing::warn!(target: "frontend", "{message}"),
        "info" => tracing::info!(target: "frontend", "{message}"),
        _ => tracing::debug!(target: "frontend", "{message}"),
    }
}

/// T5/F2: return the absolute path to the most recent frontend log
/// (jsonl) under `<capsem_home>/logs/`. Console-only debug handle in
/// `tauri-log.ts` invokes this and copies the result to clipboard so
/// devs can `cat` the file from the host shell.
#[tauri::command]
async fn dump_frontend_logs() -> Result<String, String> {
    let dir = capsem_home_dir().join("logs");
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("read_dir({}): {e}", dir.display()))?;
    let mut latest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("jsonl") {
            continue;
        }
        let modified = entry.metadata().and_then(|m| m.modified()).ok();
        if let Some(m) = modified {
            match &latest {
                None => latest = Some((m, p)),
                Some((t, _)) if m > *t => latest = Some((m, p)),
                _ => {}
            }
        }
    }
    latest
        .map(|(_, p)| p.display().to_string())
        .ok_or_else(|| format!("no jsonl logs in {}", dir.display()))
}

/// Schemes the desktop shell is willing to hand to the OS opener.
///
/// `open_url` is a Tauri command, so anything running in the webview can call
/// it with any string. The page-side filter in `App.svelte` is a routing
/// convenience, not a control -- it forwards any href carrying
/// `target="_blank"` regardless of scheme -- so the trust boundary is here.
/// The list is positive: `file:` would hand the OS an arbitrary local path and
/// `javascript:`/`data:` re-enter a context holding the gateway token, and
/// neither is something a link in this UI ever needs.
const OPENABLE_URL_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

/// True when `url` carries an allowed scheme and something after it.
fn is_openable_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    !rest.is_empty()
        && OPENABLE_URL_SCHEMES
            .iter()
            .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
}

#[tauri::command]
async fn open_url(
    url: String,
    browser: Option<browser::Context>,
    callbacks: tauri::State<'_, browser::Callbacks>,
) -> Result<(), String> {
    if !is_openable_url(&url) {
        // Deliberately does not echo the URL: it is caller-controlled and this
        // string is surfaced back into the webview console.
        return Err("refused: only http, https and mailto URLs can be opened".into());
    }
    browser::open(&callbacks, &url, browser, || {
        open::that_detached(&url).map_err(|_| "could not open browser".to_owned())
    })
    .await
}

/// The desktop webview obtains gateway authority over Tauri IPC, never from
/// an unauthenticated localhost HTTP endpoint. The gateway writes this file
/// mode 0600 after its listeners and descriptor grants are ready.
#[tauri::command]
fn get_gateway_connection() -> Result<gateway::Connection, String> {
    gateway::read_connection(&capsem_foundation::paths::capsem_run_dir())
}

// ---------- Deep link handling (--connect <vm_id>, --action <name>) ----------

fn parse_flag(args: &[String], flag: &str) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn parse_connect_arg(args: &[String]) -> Option<String> {
    parse_flag(args, "--connect")
}

fn parse_action_arg(args: &[String]) -> Option<String> {
    parse_flag(args, "--action")
}

/// Build the deep-link payload as a JSON value.
///
/// AB-003: the previous implementation hand-escaped only single quotes and
/// interpolated `vm_id` / `action` directly into a single-quoted JS string
/// literal. A backslash, newline, or `'); ...; //` payload broke out of the
/// literal and ran as code in a webview that holds the gateway token --
/// effective full local capsem control. JSON is a strict subset of valid JS
/// for object/string literals, so embedding `serde_json::Value` output is
/// safe by construction: every `"`, `\`, control char, and high-bit code
/// point gets the proper escape.
fn build_deep_link_payload(vm_id: &str, action: Option<&str>) -> serde_json::Value {
    match action {
        Some(a) => serde_json::json!({ "connect": vm_id, "action": a }),
        None => serde_json::json!({ "connect": vm_id }),
    }
}

/// The link these arguments ask for. Only `new` makes sense without a session.
fn deep_link_from_args(args: &[String]) -> Option<serde_json::Value> {
    let action = parse_action_arg(args);
    match parse_connect_arg(args) {
        Some(id) => Some(build_deep_link_payload(&id, action.as_deref())),
        None if action.as_deref() == Some("new") => Some(serde_json::json!({ "action": "new" })),
        None => None,
    }
}

/// Build the JS one-liner that hands `payload` to the page. See [`build_deep_link_payload`] for the safety
/// rationale.
fn build_deep_link_script(payload: &serde_json::Value) -> String {
    format!("if (window.__capsemDeepLink) {{ window.__capsemDeepLink({payload}) }}")
}

fn dispatch_deep_link(app: &tauri::AppHandle, link: serde_json::Value) {
    let Some(link) = app.state::<deep_link::DeepLinks>().hold(link) else {
        return;
    };
    match app.get_webview_window("main") {
        Some(window) => {
            let _ = window.eval(build_deep_link_script(&link));
        }
        None => warn!("deep link: main window missing"),
    }
}

// ---------- Log housekeeping ----------

fn cleanup_old_logs(dir: &Path, max_days: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let cutoff = now.saturating_sub(max_days * 86400);
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let Ok(mtime) = modified.duration_since(std::time::UNIX_EPOCH) else {
            continue;
        };
        if mtime.as_secs() < cutoff {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn log_filename() -> String {
    let secs = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_log_filename(secs)
}

fn format_log_filename(secs: u64) -> String {
    let t = secs % 86400;
    let days = secs / 86400;
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}-{:02}-{:02}.jsonl",
        t / 3600,
        (t % 3600) / 60,
        t % 60
    )
}

/// Open (or create-truncate) the per-launch app log at `path`.
///
/// Logs contain tracing spans with VM ids, filesystem paths, provider API
/// metadata, and tool-call arguments. On a shared macOS/Linux box a
/// world-readable log is a user-to-user information leak, so the file is
/// always created with mode 0o600 on Unix. Mirrors the pattern used for
/// serial.log, the gateway auth token, and per-VM sockets (see
/// `/dev-rust-patterns` lesson 14).
fn open_log_file(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)
    }
}

/// Resolve the capsem home dir without pulling in capsem-core (thin-shell invariant).
/// Mirrors `capsem_foundation::paths::capsem_home` priority: CAPSEM_HOME > $HOME/.capsem.
fn capsem_home_dir() -> PathBuf {
    if let Ok(h) = std::env::var("CAPSEM_HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".capsem")
}

pub fn run(context: tauri::Context<tauri::Wry>) {
    #[cfg(target_os = "linux")]
    nvidia_wayland::avoid_startup_crash();

    // Log to <capsem_home>/logs/<timestamp>.jsonl
    let log_dir = capsem_home_dir().join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    cleanup_old_logs(&log_dir, 7);

    let log_path = log_dir.join(log_filename());
    let file_layer = open_log_file(&log_path).ok().map(|f| {
        let (nb, guard) = tracing_appender::non_blocking(f);
        // Leak the guard — we want logs flushed for the entire process lifetime.
        Box::leak(Box::new(guard));
        tracing_subscriber::fmt::layer()
            .json()
            .with_writer(nb)
            .with_span_events(FmtSpan::CLOSE)
    });

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("capsem_app=info,frontend=info"));

    let stdout_layer = tracing_subscriber::fmt::layer().with_span_events(FmtSpan::CLOSE);

    tracing_subscriber::registry()
        .with(filter)
        .with(stdout_layer)
        .with(file_layer)
        .init();

    let cli_args: Vec<String> = std::env::args().skip(1).collect();
    info!(
        version = env!("CARGO_PKG_VERSION"),
        built = option_env!("CAPSEM_BUILD_TS").unwrap_or("dev"),
        args = ?cli_args,
        "starting capsem-app"
    );
    // C3: emit a `service.start` line that mirrors what other capsem
    // binaries log via capsem_foundation::telemetry::init(). Lets the support
    // bundle parser key on cross-version-mix detection for capsem-app
    // too -- without taking a capsem-core dep (project invariant).
    info!(
        target: "service",
        service = "capsem-app",
        protocol_version = capsem_proto::PROTOCOL_VERSION,
        schema_hash = format!("{:016x}", capsem_proto::SCHEMA_HASH),
        parent_traceparent = std::env::var("TRACEPARENT").unwrap_or_default(),
        "service.start",
    );

    let initial_link = deep_link_from_args(&cli_args);

    tauri::Builder::default()
        .manage(approval_notices::SeenNotices::default())
        .manage(browser::Callbacks::default())
        .manage(deep_link::DeepLinks::default())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            info!(args = ?args, "single-instance: second launch");
            let Some(window) = app.get_webview_window("main") else {
                warn!("single-instance: main window missing");
                return;
            };
            let _ = window.set_focus();
            if let Some(link) = deep_link_from_args(&args) {
                dispatch_deep_link(app, link);
            }
        }))
        .setup(move |app| {
            if let Some(link) = initial_link {
                dispatch_deep_link(app.handle(), link);
            }

            // Emit an init event for the frontend so it can detect Tauri context.
            let _ = app.handle().emit("capsem-ready", ());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            approval_notices::show_approval_notice,
            log_frontend,
            open_url,
            dump_frontend_logs,
            get_gateway_connection,
            deep_link::take_deep_links,
        ])
        .run(context)
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests;
