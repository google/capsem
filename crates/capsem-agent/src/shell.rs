//! The terminal shell: an interactive bash on its own PTY.
//!
//! The agent starts one at boot and starts a fresh one whenever it exits
//! (`exit`, Ctrl-D, a crash). The terminal bridge used to treat the shell's
//! exit like a lost host connection: it reconnected to a PTY whose shell was
//! gone, the master hung up again at once, and the agent looped
//! reconnecting about twice a second for the life of the VM with the shell
//! left unreaped.

use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::time::{Duration, Instant};

use nix::libc;
use nix::pty::openpty;
use nix::unistd::{fork, ForkResult, Pid};

/// A shell that lived at least this long exited on purpose; one that died
/// sooner may be failing at startup, and is restarted with a growing delay.
const STABLE_SHELL: Duration = Duration::from_secs(5);
const FIRST_RESTART_DELAY: Duration = Duration::from_millis(250);
const MAX_RESTART_DELAY: Duration = Duration::from_secs(30);

/// How long a shell the PTY says is gone gets to be reaped before it is
/// killed. It has normally exited already and the reap is immediate.
pub(crate) const REAP_GRACE: Duration = Duration::from_secs(2);

/// What to exec, prepared in full before `fork`. The agent has threads by
/// the time a shell is restarted, so the child may only make
/// async-signal-safe calls: no allocation, no `set_var`.
pub(crate) struct ShellCommand {
    program: CString,
    argv: Vec<CString>,
    envp: Vec<CString>,
}

impl ShellCommand {
    pub(crate) fn new(program: &str, args: &[&str], envp: Vec<CString>) -> Self {
        let program = CString::new(program).expect("shell program path has no NUL");
        let mut argv = vec![program.clone()];
        argv.extend(
            args.iter()
                .map(|arg| CString::new(*arg).expect("shell argument has no NUL")),
        );
        Self { program, argv, envp }
    }

    /// The terminal's login shell, with the agent's environment plus the
    /// terminal defaults and the boot environment (last wins).
    pub(crate) fn terminal(boot_env: &[(String, String)]) -> Self {
        Self::new(
            "/bin/bash",
            &["--rcfile", "/etc/capsem-bashrc", "-i"],
            environment(std::env::vars_os(), boot_env),
        )
    }
}

/// `inherited`, then the terminal defaults, then `boot_env`; a later value
/// replaces an earlier one for the same key and keeps its position.
pub(crate) fn environment(
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    boot_env: &[(String, String)],
) -> Vec<CString> {
    let defaults = [("TERM", "xterm-256color"), ("HOME", "/root"), ("LANG", "C")];
    let mut vars: Vec<(OsString, OsString)> = inherited.into_iter().collect();
    let overrides = defaults
        .iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .chain(boot_env.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))));
    for (key, value) in overrides {
        match vars.iter_mut().find(|(existing, _)| *existing == key) {
            Some(slot) => slot.1 = value,
            None => vars.push((key, value)),
        }
    }
    vars.into_iter()
        .filter_map(|(key, value)| {
            let mut entry = key.as_bytes().to_vec();
            entry.push(b'=');
            entry.extend_from_slice(OsStr::as_bytes(&value));
            CString::new(entry).ok()
        })
        .collect()
}

pub(crate) struct Shell {
    pub(crate) master: OwnedFd,
    pub(crate) pid: Pid,
    started: Instant,
}

impl Shell {
    pub(crate) fn lived(&self) -> Duration {
        self.started.elapsed()
    }

    /// The terminal size the host last set, so a restarted shell keeps it.
    pub(crate) fn winsize(&self) -> Option<(u16, u16)> {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCGWINSZ, &mut ws) } == 0;
        (ok && ws.ws_col > 0 && ws.ws_row > 0).then_some((ws.ws_col, ws.ws_row))
    }
}

/// Open a PTY of `cols` x `rows` and start `command` as a session leader
/// with the PTY as its controlling terminal and stdio.
pub(crate) fn spawn(command: &ShellCommand, cols: u16, rows: u16) -> io::Result<Shell> {
    let pty = openpty(None, None).map_err(io::Error::from)?;
    crate::set_winsize(pty.master.as_raw_fd(), cols, rows);

    let mut argv: Vec<*const libc::c_char> = command.argv.iter().map(|arg| arg.as_ptr()).collect();
    argv.push(std::ptr::null());
    let mut envp: Vec<*const libc::c_char> = command.envp.iter().map(|var| var.as_ptr()).collect();
    envp.push(std::ptr::null());
    let master_fd = pty.master.as_raw_fd();
    let slave_fd = pty.slave.as_raw_fd();

    match unsafe { fork() }.map_err(io::Error::from)? {
        ForkResult::Child => unsafe {
            // Async-signal-safe calls only (see ShellCommand).
            libc::close(master_fd);
            // The shell must take the hangup that ends it at shutdown even if
            // the agent ignores SIGHUP: an ignored disposition survives exec,
            // and bash would then only die at the end of the grace period.
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            if libc::setsid() < 0 {
                libc::_exit(126);
            }
            #[cfg(target_os = "macos")]
            let tiocsctty = libc::c_ulong::from(libc::TIOCSCTTY);
            #[cfg(not(target_os = "macos"))]
            let tiocsctty = libc::TIOCSCTTY;
            libc::ioctl(slave_fd, tiocsctty, 0);
            for target in 0..3 {
                if libc::dup2(slave_fd, target) < 0 {
                    libc::_exit(126);
                }
            }
            if slave_fd > 2 {
                libc::close(slave_fd);
            }
            libc::execve(command.program.as_ptr(), argv.as_ptr(), envp.as_ptr());
            libc::_exit(127)
        },
        ForkResult::Parent { child } => {
            drop(pty.slave);
            Ok(Shell {
                master: pty.master,
                pid: child,
                started: Instant::now(),
            })
        }
    }
}

/// Reap a shell the PTY reports gone (hanging it up first if it somehow is
/// not), so it is not left a zombie.
pub(crate) fn reap(shell: &Shell) -> crate::shutdown::ShellEnd {
    crate::shutdown::hang_up_and_wait(shell.pid, REAP_GRACE)
}

/// How long to wait before starting the next shell. A shell that ran for a
/// while is replaced at once; one that keeps dying young backs off, so a
/// broken rc file cannot spin the agent the way the old reconnect loop did.
pub(crate) fn restart_delay(lived: Duration, previous: Duration) -> Duration {
    if lived >= STABLE_SHELL {
        Duration::ZERO
    } else {
        (previous * 2).clamp(FIRST_RESTART_DELAY, MAX_RESTART_DELAY)
    }
}

#[cfg(test)]
mod tests;
