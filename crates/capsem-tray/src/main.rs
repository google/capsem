mod feedback;
mod gateway;
mod icons;
mod menu;

use std::sync::mpsc;

use anyhow::{Context, Result};
use clap::Parser;
use muda::MenuEvent;
use tracing::{error, info, warn};
use tray_icon::TrayIconBuilder;

use crate::gateway::GatewayClient;
use crate::icons::TrayState;
use crate::menu::Action;

#[derive(Parser)]
#[command(version, about = "Capsem system tray")]
struct Args {
    /// Gateway port (overrides discovery from gateway.port file)
    #[arg(long)]
    port: Option<u16>,

    /// Poll interval in seconds
    #[arg(long, default_value = "5")]
    interval: u64,

    /// PID of the capsem-service that spawned us. The tray is a companion
    /// process: it refuses to start without a live parent service and
    /// exits the moment that parent dies. See capsem-guard for details.
    #[arg(long)]
    parent_pid: Option<u32>,

    /// Path for the singleton lock file (overrides the default under
    /// CAPSEM_RUN_DIR). Used by tests that need an isolated namespace.
    #[arg(long)]
    lock_path: Option<std::path::PathBuf>,
}

/// Message from the async poller to the main thread.
enum PollResult {
    Status(Box<gateway::StatusResponse>),
    Unavailable(String),
    ActionResult(Option<String>),
}

fn main() -> Result<()> {
    let run_dir = capsem_foundation::paths::capsem_run_dir();
    let _ = std::fs::create_dir_all(&run_dir);
    let _telemetry_guard = capsem_foundation::telemetry::init(capsem_foundation::telemetry::TelemetryConfig {
        service: "capsem-tray",
        sink: capsem_foundation::telemetry::LogSink::File {
            path: run_dir.join("tray.log"),
        },
        default_filter: "capsem_tray=info",
    })?;

    let args = Args::parse();

    // Companion guards: (1) refuse to start without a live parent service,
    // (2) refuse to start if another tray already holds the singleton. Both
    // conditions are expected (stale launch, double-spawn race) and resolved
    // by exiting 0 -- not Err -- so the caller sees success.
    let lock_path = args.lock_path.clone().unwrap_or_else(tray_lock_path);
    match capsem_guard::install(args.parent_pid, &lock_path) {
        Ok(Some(_guards)) => {
            // `_guards` is bound here and held for the process's lifetime.
            // std::mem::forget would also work but keeping the binding
            // makes the ownership obvious.
            Box::leak(Box::new(_guards));
        }
        Ok(None) => {
            info!(
                lock = %lock_path.display(),
                "another capsem-tray is already running; exiting 0"
            );
            return Ok(());
        }
        Err(e) => {
            // No parent or parent dead: the tray was launched standalone or
            // re-parented to init. Not an error -- just not something we
            // should keep running for.
            info!(error = %e, "tray refusing to run without a live capsem-service; exiting 0");
            return Ok(());
        }
    }

    // Headless mode for tests: the companion-lifecycle suite exercises
    // parent-watch + singleton by spawning real tray binaries. Those runs
    // don't need a menu-bar icon, and creating real NSStatusItems on every
    // test flashes the user's menu bar. Gate the UI behind an env var;
    // when set, the tray still holds the guard/lock and idles until the
    // parent dies, which is what the tests observe.
    if std::env::var_os("CAPSEM_TRAY_HEADLESS").is_some() {
        info!("tray started in headless mode (no menu bar icon)");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }

    // tray-icon needs GTK initialised on this thread before it builds the
    // icon. GTK cannot start without a display, which is the normal state of
    // a headless host or a service started before anyone logged in: there is
    // no tray to draw, so leave quietly rather than report a failure.
    #[cfg(target_os = "linux")]
    if let Err(error) = gtk::init() {
        info!(%error, "no graphical session for the tray; exiting 0");
        return Ok(());
    }

    // Channel: async poller -> main thread (std mpsc is fine for non-tokio main thread)
    let (poll_tx, poll_rx) = mpsc::channel::<PollResult>();
    // Channel: main thread -> async runtime (tokio mpsc for async recv)
    let (action_tx, action_rx) = tokio::sync::mpsc::channel::<Action>(32);

    // Pre-decode icons
    let icon_idle = icons::load_icon(TrayState::Idle);
    let icon_error = icons::load_icon(TrayState::Error);

    // Initialize NSApplication as Accessory (no dock icon, but participates
    // in the event system so menu clicks are delivered).
    #[cfg(target_os = "macos")]
    let macos_app = {
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
        use objc2_foundation::MainThreadMarker;
        let mtm = MainThreadMarker::new().expect("must be on main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
        app
    };

    // Build initial tray icon with idle state
    let initial_state = TrayState::Idle;
    let initial_menu = menu::build_unavailable_menu();

    #[cfg(target_os = "macos")]
    let builder = TrayIconBuilder::new().with_icon_templated(icon_idle.clone());
    #[cfg(not(target_os = "macos"))]
    let builder = TrayIconBuilder::new().with_icon(icon_idle.clone());
    let tray = builder
        .with_menu(Box::new(initial_menu))
        .with_tooltip("Capsem")
        .build()
        .context("failed to build tray icon")?;

    info!(
        version = env!("CARGO_PKG_VERSION"),
        built = option_env!("CAPSEM_BUILD_TS").unwrap_or("dev"),
        "capsem-tray started"
    );
    eprintln!(
        "[capsem-tray] version={} built={}",
        env!("CARGO_PKG_VERSION"),
        option_env!("CAPSEM_BUILD_TS").unwrap_or("dev")
    );
    info!("tray icon created");

    // Spawn tokio runtime on background thread
    let interval_secs = args.interval;
    let port_override = args.port;

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("failed to build tokio runtime");

        rt.block_on(async move {
            async_worker(port_override, interval_secs, poll_tx, action_rx).await;
        });
    });

    // macOS requires the menu event loop on the main thread.
    // tray-icon uses winit/tao-compatible event handling.
    let menu_channel = MenuEvent::receiver();

    let update_icon = |icon| {
        #[cfg(target_os = "macos")]
        let result = tray.set_icon_templated(Some(icon));
        #[cfg(not(target_os = "macos"))]
        let result = tray.set_icon(Some(icon));
        result.unwrap_or_else(|e| warn!(error = %e, "failed to set icon"));
    };
    let mut last_state = Some(initial_state);
    let mut last_status: Option<gateway::StatusResponse> = None;
    let mut feedback = feedback::ActionFeedback::default();

    loop {
        // Process poll results (non-blocking)
        while let Ok(result) = poll_rx.try_recv() {
            match result {
                PollResult::Status(status) => {
                    let mut status = *status;
                    feedback.apply(&mut status);
                    let service_available = menu::service_available(&status);
                    let desired_state = if service_available {
                        TrayState::Idle
                    } else {
                        TrayState::Error
                    };
                    if last_state != Some(desired_state) {
                        let icon = if service_available {
                            icon_idle.clone()
                        } else {
                            icon_error.clone()
                        };
                        update_icon(icon);
                        last_state = Some(desired_state);
                    }

                    if last_status.as_ref() != Some(&status) {
                        let new_menu = menu::build_menu(&status);
                        tray.set_menu(Some(Box::new(new_menu)));
                        last_status = Some(status);
                    }
                }
                PollResult::Unavailable(reason) => {
                    if last_state != Some(TrayState::Error) {
                        update_icon(icon_error.clone());
                        tray.set_menu(Some(Box::new(menu::build_unavailable_menu_with_error(
                            feedback.message(),
                        ))));
                        last_state = Some(TrayState::Error);
                        last_status = None;
                    }

                    warn!("gateway unavailable: {reason}");
                }
                PollResult::ActionResult(message) => {
                    feedback.record(message);
                    let next_menu = if let Some(status) = last_status.as_mut() {
                        feedback.apply(status);
                        menu::build_menu(status)
                    } else {
                        menu::build_unavailable_menu_with_error(feedback.message())
                    };
                    tray.set_menu(Some(Box::new(next_menu)));
                }
            }
        }

        // Process menu clicks
        while let Ok(event) = menu_channel.try_recv() {
            let action = menu::parse_action(&event.id);
            info!(menu_id = %event.id.0, action = ?action, "menu click");
            match action {
                Some(Action::Quit) => {
                    info!("quit requested");
                    return Ok(());
                }
                Some(Action::OpenUi) => {
                    launch_ui(None);
                }
                Some(Action::StartService) => {
                    launch_capsem_start();
                }
                Some(action) => {
                    if action_tx.blocking_send(action).is_err() {
                        error!("async worker gone, exiting");
                        return Ok(());
                    }
                }
                None => {}
            }
        }

        // Drain pending NSEvents so macOS delivers status item clicks, menu
        // popups, and redraws. CFRunLoopRunInMode alone doesn't drive
        // NSApplication event dispatch. We pull events until none remain,
        // then sleep 16ms to avoid busy-spinning (~60 Hz).
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSEventMask;
            use objc2_foundation::NSDate;
            let until = NSDate::dateWithTimeIntervalSinceNow(0.016);
            loop {
                let mode = unsafe { objc2_foundation::NSDefaultRunLoopMode };
                let event = macos_app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&until),
                    mode,
                    true,
                );
                match event {
                    Some(event) => macos_app.sendEvent(&event),
                    None => break,
                }
            }
        }
        // tray-icon's Linux backend lives on the GTK main loop: without
        // iterating it the icon is never registered and menu clicks never
        // arrive. Drain what is pending, then sleep like the other platforms.
        #[cfg(target_os = "linux")]
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }
        #[cfg(not(target_os = "macos"))]
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
}

async fn async_worker(
    port_override: Option<u16>,
    interval_secs: u64,
    poll_tx: mpsc::Sender<PollResult>,
    mut action_rx: tokio::sync::mpsc::Receiver<Action>,
) {
    let interval_duration = std::time::Duration::from_secs(interval_secs);
    let mut poll_interval = tokio::time::interval(interval_duration);

    // Initial discovery -- retry until gateway is reachable
    let mut client = loop {
        match GatewayClient::discover(port_override).await {
            Ok(c) => break c,
            Err(e) => {
                warn!(error = %e, "gateway discovery failed");
                let _ = poll_tx.send(PollResult::Unavailable(e.to_string()));
                tokio::time::sleep(interval_duration).await;
            }
        }
    };

    info!("gateway discovered at port {}", client.port());

    loop {
        tokio::select! {
            _ = poll_interval.tick() => {
                // Poll status
                let _ = poll_tx.send(poll(&mut client, GatewayClient::discover(port_override)).await);
            }
            Some(action) = action_rx.recv() => {
                if let Some(result) = dispatch_action(&client, action).await {
                    let message = result.err().map(|error| {
                        error!(%error, "tray action failed");
                        format!("Action failed: {error}")
                    });
                    let _ = poll_tx.send(PollResult::ActionResult(message));
                }
                // After an action, trigger an immediate status poll to update UI
                poll_interval.reset(); // Optional: reset interval if we want to delay next poll
                // OR just poll immediately:
                if let Ok(status) = client.status().await {
                     let _ = poll_tx.send(PollResult::Status(Box::new(status)));
                }
            }
        }
    }
}

/// Ask the gateway for its status, looking for a new one if this one fails.
///
/// Its port and token files outlive a killed gateway, so finding them again
/// proves nothing: only an answer does.
async fn poll(
    client: &mut GatewayClient,
    discovery: impl std::future::Future<Output = Result<GatewayClient>>,
) -> PollResult {
    let mut error = match client.status().await {
        Ok(status) => return PollResult::Status(Box::new(status)),
        Err(error) => error,
    };
    warn!(%error, "status poll failed");
    if let Ok(found) = discovery.await {
        *client = found;
        match client.status().await {
            Ok(status) => {
                info!("gateway re-discovered at port {}", client.port());
                return PollResult::Status(Box::new(status));
            }
            Err(again) => error = again,
        }
    }
    PollResult::Unavailable(error.to_string())
}

async fn dispatch_action(client: &GatewayClient, action: Action) -> Option<Result<()>> {
    info!(action = ?action, "dispatching tray action");
    let result = match &action {
        Action::Connect(id) => {
            launch_ui(Some(id));
            return None;
        }
        Action::Stop(id) => {
            let r = client.stop_vm(id).await;
            info!(id = %id, ok = r.is_ok(), "stop_vm");
            r
        }
        Action::Delete(id) => {
            let r = client.delete_vm(id).await;
            info!(id = %id, ok = r.is_ok(), "delete_vm");
            r
        }
        Action::Suspend(id) => {
            let r = client.suspend_vm(id).await;
            info!(id = %id, ok = r.is_ok(), "suspend_vm");
            r
        }
        Action::Resume(id) => {
            let r = client.resume_vm(id).await;
            info!(id = %id, ok = r.is_ok(), "resume_vm");
            r
        }
        Action::Start(id) => {
            let r = client.start_vm(id).await;
            info!(id = %id, ok = r.is_ok(), "start_vm");
            r
        }
        Action::NewSession => {
            info!("opening the new session launcher");
            launch_capsem_app(None, Some("new"));
            return None;
        }
        Action::Save(id) => {
            launch_ui_action(id, "save");
            return None;
        }
        Action::Fork(id) => {
            launch_ui_action(id, "fork");
            return None;
        }
        Action::OpenUi | Action::StartService | Action::Quit => return None,
    };

    Some(result)
}

fn launch_ui(vm_id: Option<&str>) {
    launch_capsem_app(vm_id, None);
}

/// Launch the UI with a VM deep-link plus an action hint (e.g. "save", "fork").
/// The UI opens the VM tab and dispatches the action (opens the relevant modal)
/// -- actions requiring a user-supplied name belong in the UI, not the tray.
fn launch_ui_action(vm_id: &str, action: &str) {
    launch_capsem_app(Some(vm_id), Some(action));
}

fn launch_capsem_start() {
    std::thread::spawn(move || {
        let binary = find_capsem_cli_binary();
        let (program, args) = build_start_service_invocation(binary.as_deref());
        let mut cmd = std::process::Command::new(&program);
        cmd.args(&args);
        match cmd.spawn() {
            Ok(mut child) => {
                info!("capsem start dispatched from tray");
                let _ = child.wait();
            }
            Err(e) => warn!(error = %e, "failed to start Capsem service from tray"),
        }
    });
}

fn find_capsem_cli_binary() -> Option<std::path::PathBuf> {
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|parent| parent.join("capsem")));
    let mut candidates = Vec::new();
    if let Some(sibling) = sibling {
        candidates.push(sibling);
    }
    candidates.push(std::path::PathBuf::from("/usr/local/bin/capsem"));
    candidates.push(std::path::PathBuf::from("/opt/homebrew/bin/capsem"));
    candidates.into_iter().find(|p| p.exists())
}

fn build_start_service_invocation(binary: Option<&std::path::Path>) -> (std::ffi::OsString, Vec<std::ffi::OsString>) {
    match binary {
        Some(path) => (path.as_os_str().to_owned(), vec!["start".into()]),
        None => ("capsem".into(), vec!["start".into()]),
    }
}

/// Platform-specific install candidates for the Capsem.app binary.
///
/// Kept separate from `build_launch_invocation` so the construction logic
/// stays pure and unit-testable -- filesystem probes happen here.
fn find_capsem_app_binary() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    let candidates: [std::path::PathBuf; 2] = [
        std::path::PathBuf::from("/Applications/Capsem.app/Contents/MacOS/capsem-app"),
        std::env::var("HOME")
            .map(|h| std::path::PathBuf::from(h).join("Applications/Capsem.app/Contents/MacOS/capsem-app"))
            .unwrap_or_default(),
    ];
    #[cfg(target_os = "linux")]
    let candidates: [std::path::PathBuf; 2] = [
        std::path::PathBuf::from("/usr/bin/capsem-app"),
        std::path::PathBuf::from("/usr/local/bin/capsem-app"),
    ];
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let candidates: [std::path::PathBuf; 0] = [];

    candidates.into_iter().find(|p| p.exists())
}

/// Build the (program, args) pair for launching the Capsem desktop app.
///
/// Pure, unit-tested. Exists so we can verify deep-link construction
/// (--connect / --action forwarding, `open --args` fallback) without
/// actually executing a binary.
///
/// On macOS, `open -a Capsem --args X` only delivers X when the app is
/// NOT already running. Invoking the binary path directly always spawns
/// a process; tauri-plugin-single-instance then forwards argv to the
/// running instance via its IPC socket.
fn build_launch_invocation(
    binary: Option<&std::path::Path>,
    vm_id: Option<&str>,
    action: Option<&str>,
) -> (std::ffi::OsString, Vec<std::ffi::OsString>) {
    let mut deep_link: Vec<std::ffi::OsString> = Vec::new();
    if let Some(id) = vm_id {
        deep_link.push("--connect".into());
        deep_link.push(id.into());
    }
    if let Some(a) = action {
        deep_link.push("--action".into());
        deep_link.push(a.into());
    }

    match binary {
        Some(path) => (path.as_os_str().to_owned(), deep_link),
        None => {
            let mut args: Vec<std::ffi::OsString> = vec!["-a".into(), "Capsem".into()];
            if !deep_link.is_empty() {
                args.push("--args".into());
                args.extend(deep_link);
            }
            ("open".into(), args)
        }
    }
}

/// Spawn the Capsem desktop app on a dedicated OS thread.
///
/// Two reasons this is `std::thread::spawn`, not `tokio::spawn_blocking`:
///
/// 1. The tray's tokio runtime is `new_current_thread` (a single worker).
///    `std::process::Command::spawn` invokes `posix_spawn`/`fork+exec`,
///    which counts as blocking I/O per `/dev-rust-patterns`. Blocking
///    the single worker would freeze status polling and action dispatch.
/// 2. The reaper `wait()` below blocks for the Capsem.app lifetime
///    (minutes to hours). Tokio's docs explicitly warn that
///    `spawn_blocking` workers should not be held that long -- they come
///    from a bounded pool meant for short operations. A plain OS thread
///    is the right tool for a long-lived reaper.
///
/// The reaper is why we hold onto the `Child` instead of dropping it --
/// a dropped `std::process::Child` leaves a zombie until the tray itself
/// exits, which on a long-running companion process means zombies
/// accumulate for every user-initiated action.
fn launch_capsem_app(vm_id: Option<&str>, action: Option<&str>) {
    info!(?vm_id, ?action, "launching Capsem.app");

    let vm_id = vm_id.map(str::to_string);
    let action = action.map(str::to_string);

    std::thread::spawn(move || {
        let binary = find_capsem_app_binary();
        if binary.is_none() {
            warn!("capsem-app binary not found in install locations; falling back to `open -a Capsem`");
        }
        let (program, args) = build_launch_invocation(binary.as_deref(), vm_id.as_deref(), action.as_deref());

        let mut cmd = std::process::Command::new(&program);
        cmd.args(&args);
        match cmd.spawn() {
            Ok(mut child) => {
                info!(?vm_id, ?action, "Capsem.app launch dispatched");
                let _ = child.wait();
            }
            Err(e) => warn!(error = %e, "failed to launch UI"),
        }
    });
}

/// Default path for the tray singleton lockfile.
///
/// The macOS menu bar is a shared global resource: a second NSStatusItem
/// shows up as a duplicate icon. The tray must therefore be a SYSTEM-WIDE
/// singleton, not scoped to CAPSEM_RUN_DIR. Parallel test workers each have
/// their own service + gateway (scoped per run_dir), but only one tray icon
/// ever lives in the menu bar -- the first one that wins the global lock.
/// When its parent service exits, the tray exits, and the next service's
/// tray can acquire. Tests that need strict isolation override with
/// `--lock-path`.
fn tray_lock_path() -> std::path::PathBuf {
    capsem_foundation::paths::capsem_run_dir().join("tray.lock")
}

#[cfg(test)]
mod tests;
