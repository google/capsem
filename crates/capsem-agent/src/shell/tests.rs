use std::ffi::OsString;
use std::os::fd::AsRawFd;
use std::time::Duration;

use nix::sys::wait::waitpid;

use super::*;
use crate::shutdown::{HostShutdown, ShellEnd};
use crate::terminal_bridge::{bridge_loop, BridgeEnd};

fn os(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs
        .iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

fn strings(envp: &[CString]) -> Vec<String> {
    envp.iter().map(|var| var.to_str().unwrap().to_string()).collect()
}

#[test]
fn environment_applies_defaults_then_boot_env_over_the_inherited_one() {
    let envp = environment(
        os(&[("PATH", "/bin"), ("TERM", "dumb"), ("FOO", "old")]),
        &[("FOO".into(), "new".into()), ("BAR".into(), "1".into())],
    );
    assert_eq!(
        strings(&envp),
        [
            "PATH=/bin",
            "TERM=xterm-256color",
            "FOO=new",
            "HOME=/root",
            "LANG=C",
            "BAR=1"
        ]
    );
}

#[test]
fn environment_lets_boot_env_override_the_terminal_defaults() {
    let envp = environment(Vec::new(), &[("LANG".into(), "C.UTF-8".into())]);
    assert_eq!(strings(&envp), ["TERM=xterm-256color", "HOME=/root", "LANG=C.UTF-8"]);
}

#[test]
fn restart_delay_is_zero_after_a_shell_that_ran_and_backs_off_for_one_that_did_not() {
    assert_eq!(
        restart_delay(Duration::from_secs(60), Duration::from_secs(8)),
        Duration::ZERO
    );
    let first = restart_delay(Duration::from_millis(10), Duration::ZERO);
    assert_eq!(first, FIRST_RESTART_DELAY);
    let second = restart_delay(Duration::from_millis(10), first);
    assert_eq!(second, FIRST_RESTART_DELAY * 2);
    assert_eq!(restart_delay(Duration::ZERO, MAX_RESTART_DELAY), MAX_RESTART_DELAY);
}

fn read_until(master: &OwnedFd, needle: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    let mut buf = [0u8; 1024];
    while std::time::Instant::now() < deadline {
        match nix::unistd::read(master.as_raw_fd(), &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => seen.extend_from_slice(&buf[..n]),
        }
        if String::from_utf8_lossy(&seen).contains(needle) {
            break;
        }
    }
    String::from_utf8_lossy(&seen).into_owned()
}

#[test]
fn spawn_runs_the_command_on_its_own_controlling_terminal_with_the_prepared_env() {
    let command = ShellCommand::new(
        "/bin/sh",
        &["-c", "tty -s && echo \"tty:$CAPSEM_TEST_VAR\""],
        environment(
            os(&[("PATH", "/usr/bin:/bin")]),
            &[("CAPSEM_TEST_VAR".into(), "ok".into())],
        ),
    );
    let shell = spawn(&command, 100, 30).expect("spawn");
    assert_eq!(shell.winsize(), Some((100, 30)));
    let out = read_until(&shell.master, "tty:ok");
    assert!(out.contains("tty:ok"), "unexpected shell output: {out:?}");
    assert!(matches!(reap(&shell), ShellEnd::Exited { .. }));
}

/// The #66 regression: a shell that exits ends the bridge as a shell exit,
/// not a lost connection, and is reaped rather than left a zombie.
#[test]
fn a_shell_exit_ends_the_bridge_as_a_shell_exit_and_the_shell_is_reaped() {
    use std::os::unix::io::IntoRawFd;
    use std::os::unix::net::UnixStream;

    let command = ShellCommand::new("/bin/sh", &["-c", "exit 0"], Vec::new());
    let shell = spawn(&command, 80, 24).expect("spawn");
    let (_vsock_host, vsock_guest) = UnixStream::pair().unwrap();
    let vsock_fd = vsock_guest.into_raw_fd();

    let master_fd = shell.master.as_raw_fd();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let bridge = std::thread::spawn(move || {
        done_tx
            .send(bridge_loop(master_fd, vsock_fd, &HostShutdown::default()))
            .unwrap();
    });
    let end = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the bridge did not return after the shell exited");
    bridge.join().unwrap();
    assert_eq!(end, BridgeEnd::ShellExited);

    assert!(matches!(reap(&shell), ShellEnd::Exited { .. }));
    assert_eq!(
        waitpid(shell.pid, Some(nix::sys::wait::WaitPidFlag::WNOHANG)),
        Err(nix::errno::Errno::ECHILD),
        "the exited shell was left unreaped"
    );
    unsafe {
        libc::close(vsock_fd);
    }
}
