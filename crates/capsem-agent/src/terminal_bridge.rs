//! The terminal bridge: master PTY <-> vsock terminal port, one host
//! connection at a time.

use std::os::unix::io::RawFd;
use std::time::{Duration, Instant};

use nix::libc;
use nix::poll::{poll, PollFd, PollFlags, PollTimeout};

use crate::shutdown::{HostShutdown, HOLD_FOR_REPORT};
use crate::vsock_io::write_all_fd;

/// During a host shutdown the shell's exit is the shutdown doing its job: hold the
/// connection until the writer has put `ShutdownComplete` on the wire (or
/// `HOLD_FOR_REPORT` passes), so the report is not torn down with it.
fn hold_for_shutdown_report(shutdown: &HostShutdown) {
    if shutdown.is_requested() && !shutdown.wait_reported(HOLD_FOR_REPORT) {
        eprintln!("[capsem-agent] shutdown report was not written before the bridge closed");
    }
}

/// How often the end of the shell is reported while the host has not begun a
/// shutdown: the report can be lost while the host is suspended or restarting.
const SHELL_END_REPORT_INTERVAL: Duration = Duration::from_secs(5);

/// How often the shell is checked for exit.
const SHELL_CHECK_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) struct Shell<'a> {
    /// Whether the shell process itself is gone. The terminal does not say:
    /// it stays open for as long as a background job holds it.
    pub(crate) has_exited: &'a dyn Fn() -> bool,
    /// Called when the shell has ended, and again until the host reacts.
    pub(crate) ended: &'a dyn Fn(),
}

/// Copy between the shell and the host until the host's connection ends or a
/// host shutdown is reported.
///
/// The shell ending does not end the bridge. Its terminal never works again,
/// so ending here made the agent reconnect to a dead shell several times a
/// second for as long as the VM ran. The connection also carries control
/// messages: `Shell::ended` is called instead, and the host's answer, a
/// shutdown, arrives over it.
pub(crate) fn bridge_loop(master_fd: RawFd, vsock_fd: RawFd, shutdown: &HostShutdown, shell: &Shell<'_>) {
    let mut buf = [0u8; 8192];

    // Spawn a dedicated thread for vsock -> Master PTY (stdin direction)
    // This prevents deadlocks when both master_fd and vsock_fd buffers are full.
    let master_fd_clone = master_fd;
    let vsock_fd_clone = vsock_fd;
    std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut local_buf = [0u8; 8192];
            loop {
                let mut poll_fds = [PollFd::new(
                    unsafe { std::os::unix::io::BorrowedFd::borrow_raw(vsock_fd_clone) },
                    PollFlags::POLLIN,
                )];

                match poll(&mut poll_fds, PollTimeout::from(1000u16)) {
                    Ok(0) => continue,
                    Ok(_) => {}
                    Err(nix::errno::Errno::EINTR) => continue,
                    Err(_) => break,
                }

                if let Some(revents) = poll_fds[0].revents() {
                    if revents.contains(PollFlags::POLLIN) {
                        match nix::unistd::read(vsock_fd_clone, &mut local_buf) {
                            Ok(0) => {
                                eprintln!("[capsem-agent] terminal bridge: vsock read ended");
                                break;
                            }
                            Ok(n) => {
                                if let Err(error) = write_all_fd(master_fd_clone, &local_buf[..n]) {
                                    eprintln!("[capsem-agent] terminal bridge: pty write failed: {error}");
                                    break;
                                }
                            }
                            Err(nix::errno::Errno::EAGAIN) => {}
                            Err(error) => {
                                eprintln!("[capsem-agent] terminal bridge: vsock read failed: {error}");
                                break;
                            }
                        }
                    }
                    if revents.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL) {
                        eprintln!("[capsem-agent] terminal bridge: vsock reader saw {revents:?}");
                        break;
                    }
                }
            }
        });

        let mut terminal_open = true;
        let mut shell_running = true;
        let mut next_check = Instant::now();
        let mut next_report = Instant::now();
        loop {
            if terminal_open && shell_running && Instant::now() >= next_check {
                shell_running = !(shell.has_exited)();
                next_check = Instant::now() + SHELL_CHECK_INTERVAL;
            }
            if !(terminal_open && shell_running) {
                if shutdown.is_requested() {
                    hold_for_shutdown_report(shutdown);
                    break;
                }
                if Instant::now() >= next_report {
                    (shell.ended)();
                    next_report = Instant::now() + SHELL_END_REPORT_INTERVAL;
                }
            }
            // Poll vsock_fd too so a local shutdown (triggered by the heartbeat
            // detecting host death) wakes us up via POLLHUP. Otherwise we'd sit
            // in poll forever waiting for PTY activity that never comes.
            let mut poll_fds = [
                PollFd::new(
                    unsafe { std::os::unix::io::BorrowedFd::borrow_raw(vsock_fd) },
                    PollFlags::empty(),
                ),
                PollFd::new(
                    unsafe { std::os::unix::io::BorrowedFd::borrow_raw(master_fd) },
                    PollFlags::POLLIN,
                ),
            ];
            // A hung-up master stays ready for good, so it is left out.
            let watched = if terminal_open { 2 } else { 1 };

            match poll(&mut poll_fds[..watched], PollTimeout::from(1000u16)) {
                Ok(0) => continue,
                Ok(_) => {}
                Err(nix::errno::Errno::EINTR) => continue,
                Err(e) => {
                    eprintln!("[capsem-agent] poll error: {e}");
                    break;
                }
            }

            if let Some(revents) = poll_fds[0].revents() {
                if revents.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL) {
                    eprintln!("[capsem-agent] terminal bridge: vsock saw {revents:?}");
                    break;
                }
            }

            // Master PTY -> vsock (stdout direction)
            if !terminal_open {
                continue;
            }
            if let Some(revents) = poll_fds[1].revents() {
                if revents.contains(PollFlags::POLLIN) {
                    match nix::unistd::read(master_fd, &mut buf) {
                        Ok(0) => {
                            eprintln!("[capsem-agent] terminal bridge: pty closed");
                            terminal_open = false;
                        }
                        Ok(n) => {
                            if let Err(error) = write_all_fd(vsock_fd, &buf[..n]) {
                                eprintln!("[capsem-agent] terminal bridge: vsock write failed: {error}");
                                break;
                            }
                        }
                        Err(nix::errno::Errno::EAGAIN) => {}
                        Err(error) => {
                            eprintln!("[capsem-agent] terminal bridge: pty read failed: {error}");
                            terminal_open = false;
                        }
                    }
                } else if revents.intersects(PollFlags::POLLHUP | PollFlags::POLLERR) {
                    // The usual way a shell's exit shows up: a hangup on the
                    // master, once the last output has been read.
                    eprintln!("[capsem-agent] terminal bridge: pty hung up");
                    terminal_open = false;
                }
            }
        }

        unsafe {
            libc::shutdown(vsock_fd, libc::SHUT_RDWR);
        }
        if reader.join().is_err() {
            eprintln!("[capsem-agent] terminal reader thread panicked");
        }
    });
}
