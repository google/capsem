use super::*;
use crate::tests::{insert_fake_instance_with_session_dir, make_test_state};

fn fixture() -> (Arc<ServiceState>, OwnerConnection) {
    let state = make_test_state();
    let session = state.run_dir.join("sessions/owner");
    std::fs::create_dir_all(&session).unwrap();
    insert_fake_instance_with_session_dir(&state, "owner", std::process::id(), session);
    let grant = OwnerConnection::capture(&state.instances.lock().unwrap()["owner"]).unwrap();
    (state, grant)
}

#[tokio::test]
async fn replaced_generation_is_rejected_before_connect() {
    let (state, grant) = fixture();
    let listener = tokio::net::UnixListener::bind(&grant.uds_path).unwrap();
    state.instances.lock().unwrap().get_mut("owner").unwrap().generation = capsem_crypto::uuid_v4();
    assert!(grant.open(&state, "capsem-service", false).await.is_err());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn generation_changed_during_hello_cannot_receive_a_request() {
    use std::os::fd::AsFd;
    let (state, grant) = fixture();
    let listener = tokio::net::UnixListener::bind(&grant.uds_path).unwrap();
    let peer_state = Arc::clone(&state);
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = socket.into_std().unwrap();
        tokio::task::spawn_blocking(move || {
            assert!(
                capsem_foundation::unix::fd::wait_readable(socket.as_fd(), std::time::Duration::from_secs(5)).unwrap()
            );
            peer_state
                .instances
                .lock()
                .unwrap()
                .get_mut("owner")
                .unwrap()
                .generation = capsem_crypto::uuid_v4();
            // The initiator may observe the replaced generation and close
            // before completing the hello. Either outcome must leave the
            // rejected connection with no request authority.
            let _ = capsem_foundation::ipc_handshake::negotiate_responder(&mut socket, "capsem-process", "");
            socket
        })
        .await
        .unwrap()
    });
    assert!(grant.open(&state, "capsem-service", false).await.is_err());
    let mut socket = server.await.unwrap();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        assert!(capsem_foundation::unix::fd::wait_readable(socket.as_fd(), std::time::Duration::from_secs(5)).unwrap());
        assert_eq!(socket.read(&mut [0; 1]).unwrap(), 0);
    })
    .await
    .unwrap();
}

#[test]
fn shutdown_grant_accepts_only_the_claimed_generation_or_an_empty_slot() {
    let (state, grant) = fixture();
    let mut instance = state.instances.lock().unwrap().remove("owner").unwrap();
    assert!(grant.validate(&state, false).is_err());
    assert!(grant.validate(&state, true).is_ok());
    instance.generation = capsem_crypto::uuid_v4();
    state.instances.lock().unwrap().insert("owner".into(), instance);
    assert!(grant.validate(&state, true).is_err());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn suspending_owner_child() {
    let Some(path) = std::env::var_os("CAPSEM_SUSPENDING_OWNER") else {
        return;
    };
    use std::io::Write;
    use std::os::fd::AsFd;
    let listener = tokio::net::UnixListener::bind(path).unwrap();
    let mut control =
        std::os::unix::net::UnixStream::from(capsem_foundation::unix::fd::duplicate(std::io::stdin().as_fd()).unwrap());
    control.write_all(b"ready").unwrap();
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = socket.into_std().unwrap();
    let socket = tokio::task::spawn_blocking(move || {
        capsem_foundation::ipc_handshake::negotiate_responder(&mut socket, "capsem-process-test", "").unwrap();
        socket
    })
    .await
    .unwrap();
    let (tx, rx) = channel_from_std::<ProcessToService, ServiceToProcess>(socket).unwrap();
    let ServiceToProcess::Suspend = rx.recv().await.unwrap() else {
        panic!("expected suspend")
    };
    tx.send(ProcessToService::StateChanged {
        id: "owner".into(),
        state: "Suspended".into(),
        trigger: "test".into(),
    })
    .await
    .unwrap();
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn authenticated_suspend_accepts_its_original_childs_confirmation_and_exit() {
    use tokio::io::AsyncReadExt;
    let (state, owner) = fixture();
    let (control, child_control) = std::os::unix::net::UnixStream::pair().unwrap();
    control.set_nonblocking(true).unwrap();
    let mut control = tokio::net::UnixStream::from_std(control).unwrap();
    let child = crate::tests::isolated_test_command(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "owner_connection::tests::suspending_owner_child",
            "--nocapture",
        ])
        .env("CAPSEM_SUSPENDING_OWNER", &owner.uds_path)
        .stdin(std::process::Stdio::from(std::os::fd::OwnedFd::from(child_control)))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut ready = [0; 5];
    tokio::time::timeout(std::time::Duration::from_secs(5), control.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"ready");
    let (generation, session_dir) = {
        let mut instances = state.instances.lock().unwrap();
        let instance = instances.get_mut("owner").unwrap();
        instance.pid = child.id().unwrap();
        instance.persistent = true;
        let captured = (instance.generation, instance.session_dir.clone());
        drop(instances);
        captured
    };
    let retirement = state.retirements.register("owner", generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        "owner".into(),
        "owner".into(),
        Arc::clone(&state),
        owner.uds_path,
        session_dir,
        retirement,
    );
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        handle_suspend(
            crate::tests::operator_actor(),
            State(Arc::clone(&state)),
            Path("owner".into()),
        ),
    )
    .await
    .unwrap();
    reaper.await.unwrap();
    assert!(result.unwrap().0.success);
    assert!(!state.instances.lock().unwrap().contains_key("owner"));
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn guest_suspending_owner_child() {
    let Some(path) = std::env::var_os("CAPSEM_GUEST_SUSPENDING_OWNER") else {
        return;
    };
    use std::io::Write;
    use std::os::fd::AsFd;
    let listener = tokio::net::UnixListener::bind(path).unwrap();
    let mut control =
        std::os::unix::net::UnixStream::from(capsem_foundation::unix::fd::duplicate(std::io::stdin().as_fd()).unwrap());
    control.write_all(b"ready").unwrap();

    let (watch_socket, _) = listener.accept().await.unwrap();
    let mut watch_socket = watch_socket.into_std().unwrap();
    let watch_socket = tokio::task::spawn_blocking(move || {
        capsem_foundation::ipc_handshake::negotiate_responder(&mut watch_socket, "capsem-process-test", "").unwrap();
        watch_socket
    })
    .await
    .unwrap();
    let (watch_tx, _watch_rx) = channel_from_std::<ProcessToService, ServiceToProcess>(watch_socket).unwrap();
    watch_tx
        .send(ProcessToService::SuspendRequested { id: "owner".into() })
        .await
        .unwrap();
    control.write_all(b"requested").unwrap();

    let (action_socket, _) = listener.accept().await.unwrap();
    let mut action_socket = action_socket.into_std().unwrap();
    let action_socket = tokio::task::spawn_blocking(move || {
        capsem_foundation::ipc_handshake::negotiate_responder(&mut action_socket, "capsem-process-test", "").unwrap();
        action_socket
    })
    .await
    .unwrap();
    let (action_tx, action_rx) = channel_from_std::<ProcessToService, ServiceToProcess>(action_socket).unwrap();
    assert!(matches!(action_rx.recv().await.unwrap(), ServiceToProcess::Suspend));
    control.write_all(b"admitted").unwrap();
    action_tx
        .send(ProcessToService::StateChanged {
            id: "owner".into(),
            state: "Suspended".into(),
            trigger: "guest".into(),
        })
        .await
        .unwrap();
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn guest_suspend_waits_for_service_lifecycle_lock() {
    use tokio::io::AsyncReadExt;
    let (state, owner) = fixture();
    let (control, child_control) = std::os::unix::net::UnixStream::pair().unwrap();
    control.set_nonblocking(true).unwrap();
    let mut control = tokio::net::UnixStream::from_std(control).unwrap();
    let child = crate::tests::isolated_test_command(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "owner_connection::tests::guest_suspending_owner_child",
            "--nocapture",
        ])
        .env("CAPSEM_GUEST_SUSPENDING_OWNER", &owner.uds_path)
        .stdin(std::process::Stdio::from(std::os::fd::OwnedFd::from(child_control)))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut ready = [0; 5];
    tokio::time::timeout(std::time::Duration::from_secs(5), control.read_exact(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&ready, b"ready");
    let (generation, session_dir) = {
        let mut instances = state.instances.lock().unwrap();
        let instance = instances.get_mut("owner").unwrap();
        instance.pid = child.id().unwrap();
        instance.persistent = true;
        let details = (instance.generation, instance.session_dir.clone());
        drop(instances);
        details
    };
    let retirement = state.retirements.register("owner", generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        "owner".into(),
        "owner".into(),
        Arc::clone(&state),
        owner.uds_path,
        session_dir,
        retirement,
    );
    let lock = state.lifecycle.vz.write().await;
    crate::guest_lifecycle::spawn_suspend_listener(Arc::clone(&state), "owner".into(), generation);
    let mut requested = [0; 9];
    tokio::time::timeout(std::time::Duration::from_secs(5), control.read_exact(&mut requested))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&requested, b"requested");
    let mut admitted = [0; 8];
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), control.read_exact(&mut admitted))
            .await
            .is_err(),
        "guest suspend bypassed the service lifecycle lock"
    );
    drop(lock);
    tokio::time::timeout(std::time::Duration::from_secs(10), control.read_exact(&mut admitted))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&admitted, b"admitted");
    tokio::time::timeout(std::time::Duration::from_secs(10), reaper)
        .await
        .unwrap()
        .unwrap();
    assert!(!state.instances.lock().unwrap().contains_key("owner"));
}

#[test]
fn kernel_peer_resolves_only_one_current_nonrevoked_owner() {
    let (state, granted) = fixture();
    let owner = OwnerConnection::from_peer(&state, Some(granted.identity)).unwrap();
    assert_eq!(owner.id(), "owner");
    assert_eq!(owner.generation(), granted.generation());
    assert!(OwnerConnection::from_peer(&state, None).is_err());
    let foreign_uid = peer::PeerIdentity {
        uid: granted.identity.uid.wrapping_add(1),
        ..granted.identity
    };
    assert!(OwnerConnection::from_peer(&state, Some(foreign_uid)).is_err());
    insert_fake_instance_with_session_dir(
        &state,
        "sibling",
        std::process::id(),
        state.run_dir.join("sessions/sibling"),
    );
    assert!(OwnerConnection::from_peer(&state, Some(granted.identity)).is_err());
    state.instances.lock().unwrap().remove("sibling");
    state.instances.lock().unwrap().get("owner").unwrap().authority.revoke();
    assert!(OwnerConnection::from_peer(&state, Some(granted.identity)).is_err());
    assert!(owner.authenticate_identity(&state, granted.identity).is_err());
}
