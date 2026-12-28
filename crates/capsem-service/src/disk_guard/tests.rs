use super::*;
use crate::tests::{make_test_state_owned, test_instance, test_persistent_entry, test_provision_options};
use std::sync::atomic::AtomicU64;

const GIB: u64 = 1 << 30;
const MIB: usize = 1 << 20;

/// A state whose 1 TiB host volume has `free` bytes left: the reserve is 5 GiB.
fn state_with_free(free: &Arc<AtomicU64>) -> Arc<ServiceState> {
    let mut state = make_test_state_owned();
    let free = Arc::clone(free);
    state.disk_watch = DiskWatch::with_probe(move |_| {
        let available_bytes = free.load(Ordering::SeqCst);
        Ok(FilesystemSpace {
            total_bytes: 1 << 40,
            free_bytes: available_bytes,
            available_bytes,
        })
    });
    Arc::new(state)
}

struct RunningVm {
    session: PathBuf,
    generation: uuid::Uuid,
    reaper: tokio::task::JoinHandle<()>,
}

fn run_vm(state: &Arc<ServiceState>, id: &str, persistent: bool) -> RunningVm {
    let session = state
        .run_dir
        .join(if persistent { "persistent" } else { "sessions" })
        .join(id);
    std::fs::create_dir_all(session.join("workspace")).unwrap();
    let mut instance = test_instance();
    instance.id = id.into();
    instance.name = id.into();
    instance.session_dir = session.clone();
    instance.persistent = persistent;
    instance.uds_path = state.instance_socket_path(id).unwrap();
    let generation = instance.generation;
    state.instances.lock().unwrap().insert(id.into(), instance);
    if persistent {
        let mut entry = test_persistent_entry(id, session.clone());
        entry.id = id.into();
        state
            .persistent_registry
            .lock()
            .unwrap()
            .data
            .vms
            .insert(id.into(), entry);
    }
    let child = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let registration = state.retirements.register(id, generation).unwrap();
    let reaper = crate::instance_reaper::spawn_exit_reaper(
        child,
        id.into(),
        id.into(),
        Arc::clone(state),
        state.instance_socket_path(id).unwrap(),
        session.clone(),
        registration,
    );
    RunningVm {
        session,
        generation,
        reaper,
    }
}

fn running(state: &ServiceState, id: &str) -> bool {
    state.instances.lock().unwrap().contains_key(id)
}

fn write(vm: &RunningVm, name: &str, mib: usize) {
    std::fs::write(vm.session.join(name), vec![7u8; mib * MIB]).unwrap();
}

async fn recorded_stop_reason(state: &ServiceState, id: &str) -> Option<String> {
    state
        .host_ledger
        .host_events()
        .await
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == capsem_logger::HostEventKind::SessionStopped)
        .find(|event| event.session_id.as_deref() == Some(id))
        .and_then(|event| {
            capsem_proto::host_session::HostSessionDetail::decode(&event.detail)
                .unwrap()
                .reason
        })
}

#[tokio::test]
async fn only_the_growing_vm_is_stopped_and_it_says_why() {
    let free = Arc::new(AtomicU64::new(6 * GIB));
    let state = state_with_free(&free);
    let idle = run_vm(&state, "idle", true);
    let growing = run_vm(&state, "growing", true);
    write(&idle, "workspace/large", 64);
    write(&growing, "workspace/keep", 1);
    check_host_disk(&state).await;

    free.store(GIB, Ordering::SeqCst);
    write(&growing, "workspace/flood", 24);
    let next = check_host_disk(&state).await;

    assert!(next <= Duration::from_secs(5), "checks stay frequent below the reserve");
    assert!(running(&state, "idle"), "the larger, idle VM keeps running");
    assert!(!running(&state, "growing"));
    assert!(state.retirements.wait("growing", growing.generation).await.unwrap());
    growing.reaper.await.unwrap();
    assert_eq!(
        std::fs::metadata(growing.session.join("workspace/keep")).unwrap().len(),
        MIB as u64,
        "a persistent VM keeps its files"
    );

    let ledger = recorded_stop_reason(&state, "growing").await.expect("ledger reason");
    assert!(ledger.contains("grew by 24 MiB"), "{ledger}");
    assert!(ledger.contains("1.0 GiB was free"), "{ledger}");
    let entry = find_persistent_entry_by_route_id(&state, "growing").unwrap();
    assert!(!entry.defunct);
    let info = sandbox_info::inactive_sandbox_info("growing".into(), &entry, VmLifecycleState::Stopped, true, None);
    assert_eq!(info.last_error.as_deref(), Some(ledger.as_str()));
    let stats: serde_json::Value = serde_json::from_slice(&state.stats_response().await).unwrap();
    assert_eq!(stats["sessions"][0]["stop_reason"], ledger);
    idle.reaper.abort();
}

#[tokio::test]
async fn a_vm_too_deep_to_measure_is_stopped_before_its_growing_neighbour() {
    let free = Arc::new(AtomicU64::new(6 * GIB));
    let state = state_with_free(&free);
    let deep = run_vm(&state, "deep", true);
    let neighbour = run_vm(&state, "neighbour", true);
    // Joined from pieces short enough for the macOS path limit.
    let top = |piece: usize| deep.session.join(format!("workspace/p{piece}"));
    let bottom = |piece: usize| top(piece).join(["d"; 300].join("/"));
    for piece in 0..8 {
        std::fs::create_dir_all(bottom(piece)).unwrap();
    }
    for piece in 1..8 {
        std::fs::rename(top(piece - 1), bottom(piece).join("next")).unwrap();
    }

    check_host_disk(&state).await;
    assert!(running(&state, "deep"), "there is room: nesting alone stops nothing");
    free.store(GIB, Ordering::SeqCst);
    write(&neighbour, "workspace/build", 24);
    check_host_disk(&state).await;

    assert!(!running(&state, "deep"));
    assert!(running(&state, "neighbour"));
    assert!(state.retirements.wait("deep", deep.generation).await.unwrap());
    deep.reaper.await.unwrap();
    let ledger = recorded_stop_reason(&state, "deep").await.expect("ledger reason");
    assert!(ledger.contains("nested too deeply"), "{ledger}");
    // Take it apart again so the temporary directory can be removed.
    for piece in (1..8).rev() {
        std::fs::rename(bottom(piece).join("next"), top(piece - 1)).unwrap();
    }
    neighbour.reaper.abort();
}

/// Answer the disk guard `answers` times as `vm`'s owner would, from `held`.
/// The owner is gone before its last answer, so a stop signals the process
/// instead of waiting for an owner that took the request and never exits.
fn answer_as_owner(
    state: &ServiceState,
    id: &str,
    held: &Arc<AtomicU64>,
    answers: usize,
) -> tokio::task::JoinHandle<()> {
    let socket = state.instance_socket_path(id).unwrap();
    let mut listener = Some(tokio::net::UnixListener::bind(&socket).unwrap());
    let held = Arc::clone(held);
    tokio::spawn(async move {
        for left in (0..answers).rev() {
            let (stream, _) = listener.as_ref().unwrap().accept().await.unwrap();
            let mut stream = stream.into_std().unwrap();
            let stream = tokio::task::spawn_blocking(move || {
                capsem_foundation::ipc_handshake::negotiate_responder(&mut stream, "capsem-process", "").unwrap();
                stream
            })
            .await
            .unwrap();
            let (tx, rx): (Sender<ProcessToService>, Receiver<ServiceToProcess>) = channel_from_std(stream).unwrap();
            let Ok(ServiceToProcess::MeasureUnlinkedFiles { id }) = rx.recv().await else {
                panic!("unexpected request");
            };
            if left == 0 {
                drop(listener.take());
                std::fs::remove_file(&socket).unwrap();
            }
            let bytes = held.load(Ordering::SeqCst);
            // The largest value stands for an owner that cannot tell.
            let bytes = (bytes != u64::MAX).then_some(bytes);
            tx.send(ProcessToService::UnlinkedFiles { id, bytes }).await.unwrap();
            // Closing first could drop the answer.
            let _ = rx.recv().await;
        }
    })
}

#[tokio::test]
async fn a_vm_growing_in_deleted_files_is_the_one_stopped() {
    let free = Arc::new(AtomicU64::new(6 * GIB));
    let state = state_with_free(&free);
    let hiding = run_vm(&state, "hiding", true);
    let neighbour = run_vm(&state, "neighbour", true);
    let held = Arc::new(AtomicU64::new(0));
    let owner = answer_as_owner(&state, "hiding", &held, 2);
    check_host_disk(&state).await;

    free.store(GIB, Ordering::SeqCst);
    held.store(200 * MIB as u64, Ordering::SeqCst);
    write(&neighbour, "workspace/build", 24);
    check_host_disk(&state).await;

    assert!(running(&state, "neighbour"), "the VM that grew less keeps running");
    assert!(!running(&state, "hiding"));
    assert!(state.retirements.wait("hiding", hiding.generation).await.unwrap());
    hiding.reaper.await.unwrap();
    let ledger = recorded_stop_reason(&state, "hiding").await.expect("ledger reason");
    assert!(ledger.contains("grew by 200 MiB"), "{ledger}");
    owner.await.unwrap();
    neighbour.reaper.abort();
}

#[tokio::test]
async fn an_owner_that_stops_answering_neither_hides_nor_invents_growth() {
    let free = Arc::new(AtomicU64::new(GIB));
    let state = state_with_free(&free);
    let vm = run_vm(&state, "quiet", true);
    let held = Arc::new(AtomicU64::new(200 * MIB as u64));
    let owner = answer_as_owner(&state, "quiet", &held, 3);
    check_host_disk(&state).await;
    held.store(u64::MAX, Ordering::SeqCst);
    check_host_disk(&state).await;
    held.store(201 * MIB as u64, Ordering::SeqCst);
    check_host_disk(&state).await;
    assert!(running(&state, "quiet"), "a missed answer is not growth");
    owner.await.unwrap();
    vm.reaper.abort();
}

#[tokio::test]
async fn no_vm_is_stopped_when_something_else_fills_the_disk() {
    let free = Arc::new(AtomicU64::new(GIB));
    let state = state_with_free(&free);
    let vm = run_vm(&state, "bystander", false);
    write(&vm, "session.db", 32);
    for _ in 0..3 {
        check_host_disk(&state).await;
    }
    assert!(running(&state, "bystander"));
    vm.reaper.abort();
}

#[tokio::test]
async fn overlay_and_ledger_growth_count_and_an_ephemeral_vm_is_cleaned_up() {
    let free = Arc::new(AtomicU64::new(GIB));
    let state = state_with_free(&free);
    let vm = run_vm(&state, "short-lived", false);
    check_host_disk(&state).await;
    std::fs::create_dir_all(vm.session.join("system")).unwrap();
    write(&vm, "system/rootfs.img", 10);
    write(&vm, "session.db", 10);
    check_host_disk(&state).await;
    assert!(!running(&state, "short-lived"));
    assert!(!vm.session.exists());
    assert!(recorded_stop_reason(&state, "short-lived").await.is_some());
}

#[tokio::test]
async fn launches_are_refused_below_the_reserve() {
    let free = Arc::new(AtomicU64::new(GIB));
    let state = state_with_free(&free);
    let mut entry = test_persistent_entry("asleep", state.run_dir.join("persistent/asleep"));
    entry.id = "asleep".into();
    state
        .persistent_registry
        .lock()
        .unwrap()
        .data
        .vms
        .insert("asleep".into(), entry);
    let (created, resumed) = state
        .off_worker(|state| {
            (
                state.provision_sandbox(test_provision_options("new", "new")),
                state.resume_sandbox("asleep", None, None, None),
            )
        })
        .await
        .unwrap();
    for refused in [created.unwrap_err(), resumed.unwrap_err()] {
        let refusal = crate::vm_files::provision_failure(&refused);
        assert_eq!(refusal.status, StatusCode::INSUFFICIENT_STORAGE);
        assert!(refusal.body.error.contains("1.0 GiB free"), "{}", refusal.body.error);
    }
    free.store(100 * GIB, Ordering::SeqCst);
    assert!(state.ensure_disk_for_launch().is_ok());
}
