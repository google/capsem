use super::*;
use std::path::Path;

#[tokio::test]
async fn retiring_installed_helpers_spares_command_line_lookalikes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let installed = bin.join("capsem-service");
    std::fs::copy("/bin/sleep", &installed).unwrap();
    std::fs::set_permissions(&installed, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut owned = tokio::process::Command::new(&installed).arg("30").spawn().unwrap();
    let mut lookalike = tokio::process::Command::new("python3")
        .args(["-c", "import time; time.sleep(30)", installed.to_str().unwrap()])
        .spawn()
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;

    let result = retire_installed_helpers(&bin).await;
    let unsupported = result.as_ref().is_err_and(|error| {
        error
            .root_cause()
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::Unsupported)
    });
    let owned_exited = if unsupported {
        owned.try_wait().unwrap().is_some()
    } else {
        tokio::time::timeout(std::time::Duration::from_secs(2), owned.wait())
            .await
            .is_ok()
    };
    let lookalike_alive = lookalike.try_wait().unwrap().is_none();
    let _ = owned.start_kill();
    let _ = lookalike.start_kill();
    let _ = owned.wait().await;
    let _ = lookalike.wait().await;

    if unsupported {
        // macOS 14 lacks native PID-version guarded signaling. Refuse the
        // orphan without falling back to a race-prone raw PID kill.
        #[cfg(not(target_os = "macos"))]
        panic!("orphan retirement is unsupported on this host");
        #[cfg(target_os = "macos")]
        assert!(!owned_exited, "an unsupported host signaled the orphan");
    } else {
        result.unwrap();
        assert!(owned_exited, "the installed helper was not retired");
    }
    assert!(lookalike_alive, "a command-line lookalike was killed");
}

fn service_paths(bin_dir: &Path) -> paths::CapsemPaths {
    paths::CapsemPaths {
        service_bin: bin_dir.join("capsem-service"),
        process_bin: bin_dir.join("capsem-process"),
        ledger_bin: bin_dir.join("capsem-ledger"),
        proxy_bin: bin_dir.join("capsem-proxy"),
        gateway_bin: bin_dir.join("capsem-gateway"),
        tray_bin: bin_dir.join("capsem-tray"),
        assets_dir: bin_dir.join("assets"),
    }
}

#[test]
fn service_install_refuses_missing_confined_workers() {
    for missing in ["capsem-ledger", "capsem-proxy"] {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "capsem-service",
            "capsem-process",
            "capsem-ledger",
            "capsem-proxy",
            "capsem-gateway",
            "capsem-tray",
        ] {
            if name != missing {
                std::fs::write(dir.path().join(name), b"binary").unwrap();
            }
        }
        let error = validate_service_binaries(&service_paths(dir.path())).unwrap_err();
        assert!(error.to_string().contains(missing), "{error:#}");
    }
}

#[test]
fn test_generate_plist_absolute_paths() {
    let plist = generate_plist(
        ServiceBinaries::new(
            Path::new("/Users/test/.capsem/bin/capsem-service"),
            Path::new("/Users/test/.capsem/bin/capsem-process"),
            Path::new("/Users/test/.capsem/bin/capsem-ledger"),
            Path::new("/Users/test/.capsem/bin/capsem-proxy"),
            Path::new("/Users/test/.capsem/bin/capsem-gateway"),
            Path::new("/Users/test/.capsem/bin/capsem-tray"),
        ),
        Path::new("/Users/test/.capsem/assets"),
        "/Users/test",
    );
    // ProgramArguments binary and path args must be absolute
    assert!(plist.contains("<string>/Users/test/.capsem/bin/capsem-service</string>"));
    assert!(plist.contains("<string>/Users/test/.capsem/bin/capsem-process</string>"));
    assert!(plist.contains("<string>--ledger-binary</string>"));
    assert!(plist.contains("<string>/Users/test/.capsem/bin/capsem-ledger</string>"));
    assert!(plist.contains("<string>--proxy-binary</string>"));
    assert!(plist.contains("<string>/Users/test/.capsem/bin/capsem-proxy</string>"));
    assert!(plist.contains("<string>/Users/test/.capsem/assets</string>"));
    // Log path must be absolute
    assert!(plist.contains("<string>/Users/test/Library/Logs/capsem/service.log</string>"));
    // No tilde in paths
    assert!(!plist.contains("~"), "plist should not contain ~");
}

#[test]
fn test_generate_plist_valid_xml() {
    let plist = generate_plist(
        ServiceBinaries::new(
            Path::new("/usr/local/bin/capsem-service"),
            Path::new("/usr/local/bin/capsem-process"),
            Path::new("/usr/local/bin/capsem-ledger"),
            Path::new("/usr/local/bin/capsem-proxy"),
            Path::new("/usr/local/bin/capsem-gateway"),
            Path::new("/usr/local/bin/capsem-tray"),
        ),
        Path::new("/home/test/.capsem/assets"),
        "/home/test",
    );
    assert!(plist.starts_with("<?xml"));
    assert!(plist.contains("<plist version=\"1.0\">"));
    assert!(plist.contains("</plist>"));
    // Balanced dict tags
    let open_dicts = plist.matches("<dict>").count();
    let close_dicts = plist.matches("</dict>").count();
    assert_eq!(open_dicts, close_dicts, "unbalanced <dict> tags");
}

#[test]
fn test_generate_plist_has_keep_alive() {
    let plist = generate_plist(
        ServiceBinaries::new(
            Path::new("/bin/capsem-service"),
            Path::new("/bin/capsem-process"),
            Path::new("/bin/capsem-ledger"),
            Path::new("/bin/capsem-proxy"),
            Path::new("/bin/capsem-gateway"),
            Path::new("/bin/capsem-tray"),
        ),
        Path::new("/assets"),
        "/home",
    );
    assert!(plist.contains("<key>KeepAlive</key>"));
    assert!(plist.contains("<true/>"));
    assert!(plist.contains("<key>RunAtLoad</key>"));
}

#[test]
fn test_generate_plist_pins_file_backed_credential_store() {
    let plist = generate_plist(
        ServiceBinaries::new(
            Path::new("/Users/test/.capsem/bin/capsem-service"),
            Path::new("/Users/test/.capsem/bin/capsem-process"),
            Path::new("/Users/test/.capsem/bin/capsem-ledger"),
            Path::new("/Users/test/.capsem/bin/capsem-proxy"),
            Path::new("/Users/test/.capsem/bin/capsem-gateway"),
            Path::new("/Users/test/.capsem/bin/capsem-tray"),
        ),
        Path::new("/Users/test/.capsem/assets"),
        "/Users/test",
    );

    assert!(plist.contains("<key>EnvironmentVariables</key>"));
    assert!(plist.contains("<key>CAPSEM_CREDENTIAL_STORE_PATH</key>"));
    assert!(plist.contains("<string>/Users/test/.capsem/credentials/credential-store.json</string>"));
    let retired_test_store = concat!("CAPSEM_CREDENTIAL", "_BROKER_TEST_STORE");
    let retired_keychain_namespace = concat!("org.capsem", ".credentials");
    let retired_keychain_service = concat!("com.capsem", ".credential");
    assert!(
        !plist.contains(retired_test_store),
        "installed service must not expose the retired credential test-store rail"
    );
    assert!(
        !plist.contains(retired_keychain_namespace) && !plist.contains(retired_keychain_service),
        "installed service must not expose a native Keychain namespace"
    );
    assert!(
        !plist.to_lowercase().contains("keychain"),
        "runtime LaunchAgent must not mention or select native Keychain storage"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_stop_uses_bootout_so_keepalive_does_not_restart_service() {
    let _lock = crate::lock_test_env();
    let _home = EnvGuard::set("HOME", "/Users/tester");
    let (primary, fallback) = macos_stop_launchagent_plan(501);

    assert_eq!(primary.program, "launchctl");
    assert_eq!(
        primary.args,
        vec!["bootout".to_string(), "gui/501/com.capsem.service".to_string()]
    );
    assert!(
        !primary.args.iter().any(|arg| arg == "kill" || arg == "SIGTERM"),
        "capsem stop must unload the LaunchAgent, not SIGTERM a KeepAlive job"
    );

    let fallback = fallback.expect("installed macOS stop path should have plist fallback");
    assert_eq!(fallback.program, "launchctl");
    assert_eq!(fallback.args[0], "unload");
    assert_eq!(
        fallback.args[1],
        "/Users/tester/Library/LaunchAgents/com.capsem.service.plist"
    );
}

#[test]
fn test_generate_systemd_unit_absolute_paths() {
    let unit = generate_systemd_unit(
        ServiceBinaries::new(
            Path::new("/home/test/.capsem/bin/capsem-service"),
            Path::new("/home/test/.capsem/bin/capsem-process"),
            Path::new("/home/test/.capsem/bin/capsem-ledger"),
            Path::new("/home/test/.capsem/bin/capsem-proxy"),
            Path::new("/home/test/.capsem/bin/capsem-gateway"),
            Path::new("/home/test/.capsem/bin/capsem-tray"),
        ),
        Path::new("/home/test/.capsem/assets"),
    );
    // ExecStart line should have absolute path
    let exec_line = unit.lines().find(|l| l.starts_with("ExecStart=")).unwrap();
    assert!(
        exec_line.starts_with("ExecStart=/"),
        "ExecStart must use absolute path: {}",
        exec_line
    );
    // --process-binary value should be absolute
    assert!(exec_line.contains("--process-binary /"));
    assert!(exec_line.contains("--ledger-binary /"));
    assert!(exec_line.contains("--proxy-binary /"));
    // --assets-dir value should be absolute
    assert!(exec_line.contains("--assets-dir /"));
}

#[test]
fn test_generate_systemd_unit_restart_policy() {
    let unit = generate_systemd_unit(
        ServiceBinaries::new(
            Path::new("/bin/svc"),
            Path::new("/bin/proc"),
            Path::new("/bin/ledger"),
            Path::new("/bin/proxy"),
            Path::new("/bin/gw"),
            Path::new("/bin/tray"),
        ),
        Path::new("/assets"),
    );
    assert!(unit.contains("Restart=always"));
    assert!(unit.contains("RestartSec=2"));
}

/// systemd signals every process of a unit by default. That ends each sandbox
/// directly, before the service can ask it to save its files.
#[test]
fn systemd_leaves_the_sandboxes_for_the_service_to_stop() {
    let path = Path::new("/bin/capsem");
    let unit = generate_systemd_unit(ServiceBinaries::new(path, path, path, path, path, path), path);
    assert!(unit.lines().any(|line| line == "KillMode=mixed"), "{unit}");
    let limit = format!("TimeoutStopSec={}", SERVICE_STOP_DEADLINE.as_secs());
    assert!(unit.lines().any(|line| line == limit), "{unit}");
}

#[test]
fn launchd_waits_for_the_sandboxes_to_save() {
    let path = Path::new("/bin/capsem");
    let plist = generate_plist(
        ServiceBinaries::new(path, path, path, path, path, path),
        path,
        "/Users/tester",
    );
    let limit = format!(
        "<key>ExitTimeOut</key>\n    <integer>{}</integer>",
        SERVICE_STOP_DEADLINE.as_secs()
    );
    assert!(plist.contains(&limit), "{plist}");
}

/// Sandboxes stop one after another, each with its own time to save.
#[test]
fn the_service_gets_time_to_stop_several_slow_sandboxes() {
    assert!(SERVICE_STOP_DEADLINE.as_secs() >= 5 * capsem_proto::SHUTDOWN_COMPLETE_TIMEOUT_SECS);
}

#[test]
fn test_generate_systemd_unit_wanted_by() {
    let unit = generate_systemd_unit(
        ServiceBinaries::new(
            Path::new("/bin/svc"),
            Path::new("/bin/proc"),
            Path::new("/bin/ledger"),
            Path::new("/bin/proxy"),
            Path::new("/bin/gw"),
            Path::new("/bin/tray"),
        ),
        Path::new("/assets"),
    );
    assert!(unit.contains("[Install]"));
    assert!(unit.contains("WantedBy=default.target"));
}

// -- XML escaping ---------------------------------------------------------

#[test]
fn test_xml_escape_clean_path() {
    assert_eq!(xml_escape("/usr/local/bin"), "/usr/local/bin");
}

#[test]
fn test_xml_escape_ampersand() {
    assert_eq!(xml_escape("/Users/AT&T/bin"), "/Users/AT&amp;T/bin");
}

#[test]
fn test_xml_escape_angle_brackets() {
    assert_eq!(xml_escape("a<b>c"), "a&lt;b&gt;c");
}

#[test]
fn test_plist_with_special_chars_in_path() {
    let plist = generate_plist(
        ServiceBinaries::new(
            Path::new("/Users/AT&T Corp/.capsem/bin/capsem-service"),
            Path::new("/Users/AT&T Corp/.capsem/bin/capsem-process"),
            Path::new("/Users/AT&T Corp/.capsem/bin/capsem-ledger"),
            Path::new("/Users/AT&T Corp/.capsem/bin/capsem-proxy"),
            Path::new("/Users/AT&T Corp/.capsem/bin/capsem-gateway"),
            Path::new("/Users/AT&T Corp/.capsem/bin/capsem-tray"),
        ),
        Path::new("/Users/AT&T Corp/.capsem/assets"),
        "/Users/AT&T Corp",
    );
    // Must contain escaped ampersands, not raw &
    assert!(plist.contains("AT&amp;T"), "plist must XML-escape ampersands");
    assert!(!plist.contains("AT&T "), "plist must not have unescaped &");
    // Must still be valid-ish XML (balanced tags)
    assert!(plist.contains("</plist>"));
}

// -- systemd space escaping -----------------------------------------------

#[test]
fn systemd_escapes_spaces_and_leaves_ordinary_paths_alone() {
    for escape in [systemd_escape_program, systemd_escape_argument] {
        let plain = "/home/user/.capsem/bin/capsem-service";
        assert_eq!(escape(Path::new(plain)), plain);
        assert_eq!(
            escape(Path::new("/home/John Doe/.capsem/bin/capsem-service")),
            "/home/John\\x20Doe/.capsem/bin/capsem-service"
        );
    }
}

/// Checked against systemd 259: `systemd-analyze verify` finds the program
/// `a$x b%h;c` only when its `$` is single, and a started unit receives the
/// argument `a$HOME/p` only when it is doubled.
#[test]
fn systemd_escapes_syntax_and_doubles_a_dollar_only_in_arguments() {
    let path = Path::new("/opt/a\\b\"c'd%h$VAR;e\tf\ng\rh");
    assert_eq!(
        systemd_escape_program(path),
        "/opt/a\\\\b\\\"c\\'d%%h$VAR\\x3be\\x09f\\x0ag\\x0dh"
    );
    assert_eq!(
        systemd_escape_argument(path),
        "/opt/a\\\\b\\\"c\\'d%%h$$VAR\\x3be\\x09f\\x0ag\\x0dh"
    );
}

#[test]
fn systemd_unit_escapes_the_program_and_its_arguments_differently() {
    let path = Path::new("/opt/$x");
    let unit = generate_systemd_unit(ServiceBinaries::new(path, path, path, path, path, path), path);
    assert!(
        unit.contains("ExecStart=/opt/$x --foreground --assets-dir /opt/$$x --process-binary /opt/$$x "),
        "{unit}"
    );
}

#[test]
fn test_systemd_unit_with_spaces_in_path() {
    let unit = generate_systemd_unit(
        ServiceBinaries::new(
            Path::new("/home/John Doe/.capsem/bin/capsem-service"),
            Path::new("/home/John Doe/.capsem/bin/capsem-process"),
            Path::new("/home/John Doe/.capsem/bin/capsem-ledger"),
            Path::new("/home/John Doe/.capsem/bin/capsem-proxy"),
            Path::new("/home/John Doe/.capsem/bin/capsem-gateway"),
            Path::new("/home/John Doe/.capsem/bin/capsem-tray"),
        ),
        Path::new("/home/John Doe/.capsem/assets"),
    );
    let exec_line = unit.lines().find(|l| l.starts_with("ExecStart=")).unwrap();
    // Spaces must be escaped as \x20 in ExecStart
    assert!(
        !exec_line.contains("John Doe"),
        "unescaped space in ExecStart: {}",
        exec_line
    );
    assert!(
        exec_line.contains("John\\x20Doe"),
        "missing \\x20 escape: {}",
        exec_line
    );
}

// -- test-isolation guard -------------------------------------------------

struct EnvGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let prev = std::env::var(key).ok();
        std::env::set_var(key, value);
        Self { key, prev }
    }
    fn unset(key: &'static str) -> Self {
        let prev = std::env::var(key).ok();
        std::env::remove_var(key);
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

#[test]
fn reject_test_isolation_env_accepts_clean_env() {
    let _lock = crate::lock_test_env();
    let _h = EnvGuard::unset("CAPSEM_HOME");
    let _r = EnvGuard::unset("CAPSEM_RUN_DIR");
    let _a = EnvGuard::unset("CAPSEM_ASSETS_DIR");
    assert!(reject_test_isolation_env().is_ok());
}

#[test]
fn explicit_stop_marker_roundtrips_under_run_dir() {
    let _lock = crate::lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    let _r = EnvGuard::set("CAPSEM_RUN_DIR", run_dir.to_str().unwrap());

    assert!(!service_explicitly_stopped());
    write_explicit_stop_marker().unwrap();
    assert!(service_explicitly_stopped());
    assert_eq!(explicit_stop_marker_path(), run_dir.join(EXPLICIT_STOP_MARKER));

    clear_explicit_stop_marker().unwrap();
    assert!(!service_explicitly_stopped());
}

#[test]
fn reject_test_isolation_env_refuses_capsem_home() {
    let _lock = crate::lock_test_env();
    let _h = EnvGuard::set("CAPSEM_HOME", "/tmp/fake");
    let _r = EnvGuard::unset("CAPSEM_RUN_DIR");
    let _a = EnvGuard::unset("CAPSEM_ASSETS_DIR");
    let err = reject_test_isolation_env().unwrap_err().to_string();
    assert!(err.contains("CAPSEM_HOME"), "missing CAPSEM_HOME in error: {err}");
    assert!(err.contains("unset"), "error should tell user to unset: {err}");
}

#[test]
fn reject_test_isolation_env_ignores_empty() {
    // Empty value means "not set" per env_nonempty convention -- must not refuse.
    let _lock = crate::lock_test_env();
    let _h = EnvGuard::set("CAPSEM_HOME", "");
    let _r = EnvGuard::unset("CAPSEM_RUN_DIR");
    let _a = EnvGuard::unset("CAPSEM_ASSETS_DIR");
    assert!(reject_test_isolation_env().is_ok());
}

#[test]
fn reject_test_isolation_env_lists_all_set_vars() {
    let _lock = crate::lock_test_env();
    let _h = EnvGuard::set("CAPSEM_HOME", "/tmp/a");
    let _r = EnvGuard::set("CAPSEM_RUN_DIR", "/tmp/b");
    let _a = EnvGuard::set("CAPSEM_ASSETS_DIR", "/tmp/c");
    let err = reject_test_isolation_env().unwrap_err().to_string();
    assert!(err.contains("CAPSEM_HOME"));
    assert!(err.contains("CAPSEM_RUN_DIR"));
    assert!(err.contains("CAPSEM_ASSETS_DIR"));
}

/// Stopping the managed unit is not the end of the story: a directly started
/// service on the same socket kept answering while `capsem stop` said it had
/// stopped.
#[test]
fn a_service_still_answering_on_its_socket_is_not_reported_stopped() {
    // A child forked by a parallel test between socket() and FIOCLEX keeps
    // this listener open past its drop; macOS has no SOCK_CLOEXEC.
    let _spawning = crate::lock_test_env();
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("service.sock");
    assert!(
        ensure_service_stopped(&socket).is_ok(),
        "no socket is a stopped service"
    );

    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let still = ensure_service_stopped(&socket).unwrap_err().to_string();
    assert!(still.contains(&socket.display().to_string()), "{still}");

    drop(listener);
    let after = ensure_service_stopped(&socket);
    assert!(
        after.is_ok(),
        "a socket file nothing listens on is a stopped service: {after:?}"
    );
}

mod a_directly_started_service {
    use super::super::stop_direct_service;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;

    /// A process that serves `socket` until SIGTERM, or past it when `stubborn`.
    fn serving(socket: &Path, stubborn: bool) -> Child {
        let script = format!(
            "import signal, socket, sys, time\n\
             {}\n\
             s = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen(8)\n\
             print('ready', flush=True)\n\
             while True:\n    conn, _ = s.accept(); conn.close()\n",
            if stubborn {
                "signal.signal(signal.SIGTERM, signal.SIG_IGN)"
            } else {
                ""
            }
        );
        let mut child = Command::new("python3")
            .args(["-c", &script, &socket.display().to_string()])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.as_mut().unwrap()), &mut ready).unwrap();
        assert_eq!(ready.trim(), "ready");
        child
    }

    /// Reaped the moment it exits, as an unrelated service would be by its
    /// own parent: an unreaped child stays a zombie that still probes alive.
    fn reaped(mut child: Child) -> (u32, std::sync::mpsc::Receiver<()>) {
        let (pid, (exited, observed)) = (child.id(), std::sync::mpsc::channel());
        std::thread::spawn(move || {
            child.wait().unwrap();
            exited.send(()).unwrap();
        });
        (pid, observed)
    }

    /// Every test here forks; see `a_service_still_answering_on_its_socket_is_not_reported_stopped`.
    fn serialized(test: impl std::future::Future<Output = ()>) {
        let _spawning = crate::lock_test_env();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }

    fn kill(pid: u32) {
        let pid = capsem_foundation::unix::process::ProcessId::try_from(pid).unwrap();
        capsem_foundation::unix::process::send_signal(pid, capsem_foundation::unix::process::Signal::Kill).unwrap();
    }

    #[test]
    fn is_stopped_through_the_pid_its_socket_owner_recorded() {
        serialized(async {
            let dir = tempfile::tempdir().unwrap();
            let (socket, pidfile) = (dir.path().join("service.sock"), dir.path().join("service.pid"));
            let (pid, exited) = reaped(serving(&socket, false));
            std::fs::write(&pidfile, pid.to_string()).unwrap();

            stop_direct_service(&pidfile, &socket, Duration::from_secs(10))
                .await
                .unwrap();
            assert!(
                exited.try_recv().is_ok(),
                "stop returned before the service it signalled had exited"
            );
        });
    }

    #[test]
    fn nothing_answering_is_already_stopped_and_a_stale_pid_is_never_signalled() {
        serialized(async {
            let dir = tempfile::tempdir().unwrap();
            let (socket, pidfile) = (dir.path().join("service.sock"), dir.path().join("service.pid"));
            stop_direct_service(&pidfile, &socket, Duration::from_secs(1))
                .await
                .unwrap();

            // A crashed service leaves its pid behind; that number may now be anyone's.
            let mut bystander = Command::new("sleep").arg("30").spawn().unwrap();
            std::fs::write(&pidfile, bystander.id().to_string()).unwrap();
            stop_direct_service(&pidfile, &socket, Duration::from_secs(1))
                .await
                .unwrap();
            assert!(
                bystander.try_wait().unwrap().is_none(),
                "a pid nothing vouches for was signalled"
            );
            bystander.kill().unwrap();
            bystander.wait().unwrap();
        });
    }

    #[test]
    fn an_owner_it_cannot_name_or_stop_is_reported() {
        serialized(async {
            let dir = tempfile::tempdir().unwrap();
            let (socket, pidfile) = (dir.path().join("service.sock"), dir.path().join("service.pid"));
            let (pid, exited) = reaped(serving(&socket, true));

            let unnamed = stop_direct_service(&pidfile, &socket, Duration::from_secs(1))
                .await
                .unwrap_err();
            assert!(
                format!("{unnamed:#}").contains(&socket.display().to_string()),
                "{unnamed:#}"
            );

            std::fs::write(&pidfile, pid.to_string()).unwrap();
            let refused = stop_direct_service(&pidfile, &socket, Duration::from_millis(500))
                .await
                .unwrap_err();
            let reported = format!("{refused:#}");
            assert!(
                reported.contains(&pid.to_string()) && reported.contains("did not stop"),
                "{reported}"
            );
            kill(pid);
            exited.recv_timeout(Duration::from_secs(5)).unwrap();
        });
    }
}
