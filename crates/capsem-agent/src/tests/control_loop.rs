use super::*;

// -------------------------------------------------------------------
// control_loop integration tests
// -------------------------------------------------------------------

/// A shell that keeps running, for tests about the rest of the bridge.
pub(super) const LIVE_SHELL: terminal_bridge::Shell<'static> = terminal_bridge::Shell {
    has_exited: &|| false,
    ended: &|| {},
};

#[test]
fn correlated_thaw_reports_completion_and_is_idempotent() {
    let replies = run_control_loop_with_messages(vec![
        HostToGuest::SnapshotTransition { id: 41, frozen: false },
        HostToGuest::SnapshotTransition { id: 42, frozen: false },
    ]);
    assert_eq!(replies.len(), 2, "{replies:?}");
    for (reply, expected) in replies.into_iter().zip([41, 42]) {
        assert!(
            matches!(reply, GuestToHost::SnapshotTransitioned { id, frozen: false, error: None } if id == expected)
        );
    }
}

/// Feed host messages into control_loop and collect guest responses.
fn run_control_loop_with_messages(messages: Vec<HostToGuest>) -> Vec<GuestToHost> {
    run_control_loop_with_messages_and_pending(messages, None).0
}

/// Same as `run_control_loop_with_messages` but also returns a clone of the
/// sender so tests can inspect the shutdown handshake.
fn run_control_loop_with_messages_and_sender(messages: Vec<HostToGuest>) -> (Vec<GuestToHost>, CtrlSender) {
    let (responses, _, sender) = run_control_loop_full(messages, None);
    (responses, sender)
}

/// Same as `run_control_loop_with_messages` but exposes the
/// pending_responses map so AckReply tests can inspect it.
fn run_control_loop_with_messages_and_pending(
    messages: Vec<HostToGuest>,
    seed: Option<Vec<(u64, GuestToHost)>>,
) -> (Vec<GuestToHost>, PendingResponses) {
    let (responses, pending, _) = run_control_loop_full(messages, seed);
    (responses, pending)
}

fn run_control_loop_full(
    messages: Vec<HostToGuest>,
    seed: Option<Vec<(u64, GuestToHost)>>,
) -> (Vec<GuestToHost>, PendingResponses, CtrlSender) {
    let (ctrl_read_fd, ctrl_write_fd) = make_pipe();
    let pty = openpty(None, None).expect("openpty");
    let master_fd = pty.master.as_raw_fd();
    // Spawn a child so we have a real PID for control_loop.
    let mut child = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .expect("spawn sleep");
    let child_pid = Pid::from_raw(child.id() as i32);

    let (ctrl_tx, ctrl_rx) = test_ctrl_channel();
    let sender = ctrl_tx.clone();

    // Write all messages then close the write end so control_loop
    // sees EOF and exits.
    for msg in &messages {
        let frame = capsem_proto::encode_host_msg(msg).unwrap();
        write_all_fd(ctrl_write_fd, &frame).unwrap();
    }
    unsafe {
        libc::close(ctrl_write_fd);
    }

    let pending = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(entries) = seed {
        let mut p = pending.lock().unwrap();
        for (id, msg) in entries {
            p.insert(id, crate::control_writer::Queued::prepare(&msg).unwrap());
        }
    }
    let pending_for_loop = std::sync::Arc::clone(&pending);

    let handle = thread::spawn(move || {
        control_loop(
            ctrl_read_fd,
            master_fd,
            child_pid,
            &[],
            ctrl_tx,
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            pending_for_loop,
        );
    });

    handle.join().unwrap();

    // Kill the sleep process immediately using std (handles waitpid internally).
    let _ = child.kill();
    let _ = child.wait();
    unsafe {
        libc::close(ctrl_read_fd);
    }

    // Drain the channel.
    let mut responses = Vec::new();
    while let Ok(msg) = ctrl_rx.lock().unwrap().try_recv() {
        responses.push(msg.message());
    }
    (responses, pending, sender)
}

#[test]
fn control_loop_ping_responds_with_pong() {
    let responses = run_control_loop_with_messages(vec![HostToGuest::Ping { epoch_secs: 0 }]);
    assert_eq!(responses.len(), 1);
    assert!(matches!(responses[0], GuestToHost::Pong));
}

#[test]
fn control_loop_multiple_pings() {
    let responses = run_control_loop_with_messages(vec![
        HostToGuest::Ping { epoch_secs: 0 },
        HostToGuest::Ping { epoch_secs: 0 },
        HostToGuest::Ping { epoch_secs: 0 },
    ]);
    assert_eq!(responses.len(), 3);
    for r in &responses {
        assert!(matches!(r, GuestToHost::Pong));
    }
}

#[test]
fn control_loop_resize_changes_pty_winsize() {
    let (ctrl_read_fd, ctrl_write_fd) = make_pipe();
    let pty = openpty(None, None).expect("openpty");
    let master_fd = pty.master.as_raw_fd();
    let mut child = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .expect("spawn sleep");
    let child_pid = Pid::from_raw(child.id() as i32);
    let (ctrl_tx, _ctrl_rx) = test_ctrl_channel();

    // Send resize then close.
    let frame = capsem_proto::encode_host_msg(&HostToGuest::Resize { cols: 132, rows: 43 }).unwrap();
    write_all_fd(ctrl_write_fd, &frame).unwrap();
    unsafe {
        libc::close(ctrl_write_fd);
    }

    let master_fd_check = master_fd;
    let handle = thread::spawn(move || {
        control_loop(
            ctrl_read_fd,
            master_fd,
            child_pid,
            &[],
            ctrl_tx,
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        );
    });
    handle.join().unwrap();

    // Verify the PTY was resized.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let ret = unsafe { libc::ioctl(master_fd_check, libc::TIOCGWINSZ, &mut ws) };
    assert_eq!(ret, 0);
    assert_eq!(ws.ws_col, 132);
    assert_eq!(ws.ws_row, 43);

    let _ = child.kill();
    let _ = child.wait();
    unsafe {
        libc::close(ctrl_read_fd);
    }
}

#[test]
fn control_loop_file_write_path_traversal_rejected() {
    // Path traversal is rejected by validate_file_path (before workspace check),
    // so this works on macOS even though /root doesn't exist.
    let responses = run_control_loop_with_messages(vec![HostToGuest::FileWrite {
        id: 20,
        path: "/etc/../etc/passwd".into(),
        data: b"evil".to_vec(),
        mode: 0o644,
    }]);
    // First response is the Ack (sent on receipt before processing,
    // so the host bridge can clear the pending-ack map even when
    // the agent later rejects the request); second is the Error.
    assert_eq!(responses.len(), 2);
    assert!(matches!(responses[0], GuestToHost::Ack { id: 20 }));
    match &responses[1] {
        GuestToHost::Error { id, message } => {
            assert_eq!(*id, 20);
            assert!(
                message.contains("rejected") || message.contains("traversal"),
                "got: {message}"
            );
        }
        other => panic!("expected Error for traversal, got {other:?}"),
    }
}

#[test]
fn control_loop_file_read_rejected_outside_workspace() {
    // /etc/hostname is outside /root workspace, rejected by validate_file_path_safe
    // (or by workspace root canonicalization failure on macOS).
    let responses = run_control_loop_with_messages(vec![HostToGuest::FileRead {
        id: 10,
        path: "/etc/hostname".into(),
    }]);
    assert_eq!(responses.len(), 2);
    assert!(matches!(responses[0], GuestToHost::Ack { id: 10 }));
    match &responses[1] {
        GuestToHost::Error { id, .. } => assert_eq!(*id, 10),
        other => panic!("expected Error, got {other:?}"),
    }
}

#[test]
fn control_loop_file_delete_rejected_outside_workspace() {
    let responses = run_control_loop_with_messages(vec![HostToGuest::FileDelete {
        id: 30,
        path: "/tmp/some-file".into(),
    }]);
    assert_eq!(responses.len(), 2);
    assert!(matches!(responses[0], GuestToHost::Ack { id: 30 }));
    match &responses[1] {
        GuestToHost::Error { id, .. } => assert_eq!(*id, 30),
        other => panic!("expected Error, got {other:?}"),
    }
}

#[test]
fn control_loop_unhandled_message_does_not_crash() {
    // BootConfig is unexpected during control_loop (it's a boot-phase message).
    // control_loop should log it and continue.
    let responses = run_control_loop_with_messages(vec![
        HostToGuest::BootConfig {
            epoch_secs: 12345,
            traceparent: String::new(),
        },
        HostToGuest::Ping { epoch_secs: 0 },
    ]);
    // The BootConfig is just logged, only the Ping produces a response.
    assert_eq!(responses.len(), 1);
    assert!(matches!(responses[0], GuestToHost::Pong));
}

#[test]
fn control_loop_eof_exits_cleanly() {
    // Empty message list = immediate EOF on the pipe = control_loop exits.
    let responses = run_control_loop_with_messages(vec![]);
    assert!(responses.is_empty());
}

#[test]
fn control_loop_ack_reply_removes_pending_entry() {
    // Seed pending_responses with two entries, send AckReply for one,
    // verify only the matching entry was removed.
    let seed = vec![
        (42, GuestToHost::ExecDone { id: 42, exit_code: 0 }),
        (43, GuestToHost::FileOpDone { id: 43 }),
    ];
    let (_responses, pending) =
        run_control_loop_with_messages_and_pending(vec![HostToGuest::AckReply { id: 42 }], Some(seed));
    let p = pending.lock().unwrap();
    assert_eq!(p.len(), 1);
    assert!(!p.contains_key(&42));
    assert!(p.contains_key(&43));
    drop(p);
}

#[test]
fn control_loop_ack_reply_for_unknown_id_is_no_op() {
    // AckReply for an id that is not in pending_responses should be a no-op
    // (e.g. a duplicate AckReply from a replayed response that landed twice).
    let (_responses, pending) =
        run_control_loop_with_messages_and_pending(vec![HostToGuest::AckReply { id: 9999 }], None);
    assert!(pending.lock().unwrap().is_empty());
}

#[test]
fn ackable_response_id_covers_response_variants() {
    assert_eq!(
        ackable_response_id(&GuestToHost::ExecDone { id: 1, exit_code: 0 }),
        Some(1)
    );
    assert_eq!(ackable_response_id(&GuestToHost::FileOpDone { id: 2 }), Some(2));
    assert_eq!(
        ackable_response_id(&GuestToHost::FileContent {
            id: 3,
            path: "/x".into(),
            data: vec![]
        }),
        Some(3)
    );
    assert_eq!(
        ackable_response_id(&GuestToHost::Error {
            id: 4,
            message: "x".into()
        }),
        Some(4)
    );
    // Non-ackable variants
    assert_eq!(ackable_response_id(&GuestToHost::Pong), None);
    assert_eq!(ackable_response_id(&GuestToHost::Ack { id: 5 }), None);
    assert_eq!(
        ackable_response_id(&GuestToHost::SnapshotTransitioned {
            id: 1,
            frozen: true,
            error: None
        }),
        None
    );
    assert_eq!(ackable_response_id(&GuestToHost::Ready { version: "x".into() }), None);
}

// Every per-connection thread must end promptly once the connection's lease
// drops, so run_bridge can join them before the outer loop closes the fds:
// a thread that outlived the connection kept using fd numbers the next
// connection was handed.
#[test]
fn heartbeat_thread_ends_promptly_when_the_lease_drops() {
    let (sender, _rx) = test_ctrl_channel();
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let handle = {
        let alive = std::sync::Arc::clone(&alive);
        thread::spawn(move || heartbeat_loop(&sender, &alive))
    };
    thread::sleep(std::time::Duration::from_millis(100));
    alive.store(false, std::sync::atomic::Ordering::SeqCst);
    let started = std::time::Instant::now();
    handle.join().unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "the heartbeat must notice the dropped lease within one poll, took {:?}",
        started.elapsed()
    );
}

/// Shutdown flags the handshake, ends the shell, and reports completion.
/// Timing is asserted in `shutdown::tests`, where no disk sync is involved:
/// this path calls sync(2) twice, which on a loaded host takes seconds.
#[test]
fn control_loop_shutdown_reports_complete_once_the_shell_exits() {
    let (responses, ctrl_tx) = run_control_loop_with_messages_and_sender(vec![HostToGuest::Shutdown]);
    assert!(
        matches!(responses.last(), Some(GuestToHost::ShutdownComplete)),
        "expected ShutdownComplete last, got {responses:?}"
    );
    assert!(
        ctrl_tx.shutdown.is_requested(),
        "the bridge was never told to hold the connection"
    );
}

/// With a writer confirming the report, the loop returns without waiting
/// out `REPORT_WRITE_WAIT`.
#[test]
fn control_loop_shutdown_returns_once_the_writer_confirms_the_report() {
    let (ctrl_read_fd, ctrl_write_fd) = make_pipe();
    let pty = openpty(None, None).expect("openpty");
    let master_fd = pty.master.as_raw_fd();
    let mut child = std::process::Command::new("sleep")
        .arg("300")
        .spawn()
        .expect("spawn sleep");
    let child_pid = Pid::from_raw(child.id() as i32);
    let (ctrl_tx, ctrl_rx) = test_ctrl_channel();
    let frame = capsem_proto::encode_host_msg(&HostToGuest::Shutdown).unwrap();
    write_all_fd(ctrl_write_fd, &frame).unwrap();
    unsafe {
        libc::close(ctrl_write_fd);
    }
    // A stand-in for control_writer_loop: mark the report written on receipt
    // and remember when, so the loop's return can be timed from there rather
    // than from the shell teardown (whose disk syncs are host-dependent).
    let confirm = ctrl_tx.clone();
    let writer = thread::spawn(move || {
        let msg = ctrl_rx.lock().unwrap().recv().expect("the report");
        assert!(matches!(msg.message(), GuestToHost::ShutdownComplete), "{msg:?}");
        drop(msg);
        confirm.shutdown.mark_reported();
        std::time::Instant::now()
    });
    control_loop(
        ctrl_read_fd,
        master_fd,
        child_pid,
        &[],
        ctrl_tx,
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    );
    let returned = std::time::Instant::now();
    let confirmed = writer.join().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    unsafe {
        libc::close(ctrl_read_fd);
    }
    let after_confirmation = returned.saturating_duration_since(confirmed);
    assert!(
        after_confirmation < shutdown::REPORT_WRITE_WAIT / 2,
        "loop ran {after_confirmation:?} past the confirmation; it should return at once"
    );
}

/// The writer marks the report written only after the bytes are on the wire.
#[test]
fn control_writer_marks_the_shutdown_report_written_after_the_write() {
    let (host_fd, guest_fd) = make_pipe();
    let (sender, rx) = test_ctrl_channel();
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let writer = {
        let (sender, alive) = (sender.clone(), std::sync::Arc::clone(&alive));
        std::thread::spawn(move || control_writer_loop(&rx, &sender, guest_fd, -1, &alive))
    };
    sender.send(GuestToHost::Pong).unwrap();
    sender.send(GuestToHost::ShutdownComplete).unwrap();
    assert!(sender.shutdown.wait_reported(std::time::Duration::from_secs(5)));
    // Both frames are readable on the host side, in order.
    let mut file = unsafe { std::fs::File::from_raw_fd(host_fd) };
    let mut decoded = Vec::new();
    for _ in 0..2 {
        let mut len = [0u8; 4];
        file.read_exact(&mut len).unwrap();
        let mut payload = vec![0u8; u32::from_be_bytes(len) as usize];
        file.read_exact(&mut payload).unwrap();
        decoded.push(capsem_proto::decode_guest_msg(&payload).unwrap());
    }
    assert!(matches!(decoded[0], GuestToHost::Pong), "{decoded:?}");
    assert!(matches!(decoded[1], GuestToHost::ShutdownComplete), "{decoded:?}");
    alive.store(false, std::sync::atomic::Ordering::SeqCst);
    writer.join().unwrap();
    unsafe {
        libc::close(guest_fd);
    }
}

/// Nothing after Shutdown is processed: the loop is over.
#[test]
fn control_loop_stops_processing_after_shutdown() {
    let responses = run_control_loop_with_messages(vec![HostToGuest::Shutdown, HostToGuest::Ping { epoch_secs: 0 }]);
    assert_eq!(responses.len(), 1, "{responses:?}");
    assert!(matches!(responses[0], GuestToHost::ShutdownComplete));
}

/// During a host shutdown the shell's exit must not end the bridge: the
/// connection stays up until the writer confirms the report, then closes.
#[test]
fn bridge_holds_the_connection_after_the_shell_exits_until_the_report_is_written() {
    use std::os::unix::io::IntoRawFd;
    use std::os::unix::net::UnixStream;

    let (master_host, master_guest) = UnixStream::pair().unwrap();
    let (vsock_host, vsock_guest) = UnixStream::pair().unwrap();
    let master_fd = master_guest.into_raw_fd();
    let vsock_fd = vsock_guest.into_raw_fd();
    let shutdown = std::sync::Arc::new(HostShutdown::default());
    shutdown.request();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let bridge = {
        let shutdown = std::sync::Arc::clone(&shutdown);
        std::thread::spawn(move || {
            bridge_loop(master_fd, vsock_fd, &shutdown, &LIVE_SHELL);
            done_tx.send(()).unwrap();
        })
    };

    // The shell exits.
    drop(master_host);
    assert!(
        done_rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(),
        "the bridge ended the connection before the shutdown report was written"
    );

    // The writer confirms the report; now the bridge may go.
    shutdown.mark_reported();
    done_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("the bridge did not return once the report was written");
    bridge.join().unwrap();
    drop(vsock_host);
    unsafe {
        libc::close(master_fd);
        libc::close(vsock_fd);
    }
}

/// The connection used to end with the shell, so the agent reconnected to a
/// dead shell in a loop. It stays up now: the shell's end is reported, once,
/// after its last output, and the host's shutdown then ends the bridge.
#[test]
fn a_shell_that_exits_is_reported_once_and_keeps_the_connection() {
    use std::io::{Read, Write};
    use std::os::unix::io::IntoRawFd;
    use std::os::unix::net::UnixStream;

    let (mut master_host, master_guest) = UnixStream::pair().unwrap();
    let (mut vsock_host, vsock_guest) = UnixStream::pair().unwrap();
    let master_fd = master_guest.into_raw_fd();
    let vsock_fd = vsock_guest.into_raw_fd();
    let shutdown = std::sync::Arc::new(HostShutdown::default());
    let (ended_tx, ended_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let bridge = {
        let shutdown = std::sync::Arc::clone(&shutdown);
        std::thread::spawn(move || {
            let shell = terminal_bridge::Shell {
                has_exited: &|| false,
                ended: &|| ended_tx.send(()).unwrap(),
            };
            bridge_loop(master_fd, vsock_fd, &shutdown, &shell);
            done_tx.send(()).unwrap();
        })
    };

    // More than one read's worth, so output is still queued at the hangup.
    let last_words = vec![b'x'; 20 * 1024];
    master_host.write_all(&last_words).unwrap();
    drop(master_host);
    let mut received = vec![0u8; last_words.len()];
    vsock_host
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    vsock_host.read_exact(&mut received).unwrap();
    assert!(received == last_words, "the shell's last output was cut");
    ended_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the shell's end was not reported");
    assert!(
        done_rx.recv_timeout(std::time::Duration::from_millis(1500)).is_err(),
        "the connection ended with the shell"
    );
    assert!(ended_rx.try_recv().is_err(), "the end was reported in a loop");

    // The host answers with a shutdown, over the connection that stayed up.
    shutdown.request();
    shutdown.mark_reported();
    done_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the bridge did not return after the shutdown");
    bridge.join().unwrap();
    unsafe {
        libc::close(master_fd);
        libc::close(vsock_fd);
    }
}

#[test]
fn bridge_loop_shuts_down_vsock_before_returning() {
    use std::os::unix::io::IntoRawFd;
    use std::os::unix::net::UnixStream;

    let (master_host, master_guest) = UnixStream::pair().unwrap();
    let (mut vsock_host, vsock_guest) = UnixStream::pair().unwrap();
    vsock_host
        .set_read_timeout(Some(std::time::Duration::from_millis(250)))
        .unwrap();

    let master_fd = master_guest.into_raw_fd();
    let vsock_fd = vsock_guest.into_raw_fd();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let bridge = std::thread::spawn(move || {
        let shutdown = HostShutdown::default();
        shutdown.request();
        shutdown.mark_reported();
        bridge_loop(master_fd, vsock_fd, &shutdown, &LIVE_SHELL);
        done_tx.send(()).unwrap();
    });

    drop(master_host);
    done_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("bridge loop did not return after the PTY disconnected");

    let mut byte = [0u8; 1];
    let peer_read = std::io::Read::read(&mut vsock_host, &mut byte);

    unsafe {
        libc::shutdown(vsock_fd, libc::SHUT_RDWR);
        libc::close(master_fd);
        libc::close(vsock_fd);
    }
    bridge.join().unwrap();

    assert_eq!(
        peer_read.unwrap(),
        0,
        "bridge_loop returned while its vsock reader was still alive"
    );
}

/// The terminal hangs up only when its last user is gone, so a job left in
/// the background used to hide the shell's exit for as long as it ran.
#[test]
fn a_shell_exit_is_seen_while_a_background_job_holds_the_terminal() {
    use std::os::unix::io::IntoRawFd;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt;

    let pty = openpty(None, None).unwrap();
    let stdio = || std::process::Stdio::from(pty.slave.try_clone().unwrap());
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", "trap '' HUP; sleep 8 & exit 0"])
        .stdin(stdio())
        .stdout(stdio())
        .stderr(stdio());
    // SAFETY: setsid is async-signal-safe and touches no memory.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let child = nix::unistd::Pid::from_raw(command.spawn().unwrap().id() as i32);
    drop((command, pty.slave));
    let master_fd = pty.master.into_raw_fd();
    let (_vsock_host, vsock_guest) = UnixStream::pair().unwrap();
    let vsock_fd = vsock_guest.into_raw_fd();
    let shutdown = std::sync::Arc::new(HostShutdown::default());
    let (ended_tx, ended_rx) = std::sync::mpsc::channel();
    let bridge = {
        let shutdown = std::sync::Arc::clone(&shutdown);
        std::thread::spawn(move || {
            let shell = terminal_bridge::Shell {
                has_exited: &|| shutdown::has_exited(child),
                ended: &|| ended_tx.send(()).unwrap(),
            };
            bridge_loop(master_fd, vsock_fd, &shutdown, &shell);
        })
    };
    let seen = ended_rx.recv_timeout(std::time::Duration::from_secs(5));
    shutdown.request();
    shutdown.mark_reported();
    bridge.join().unwrap();
    unsafe {
        libc::close(master_fd);
        libc::close(vsock_fd);
    }
    assert!(seen.is_ok(), "the exit was hidden by the background job");
}
