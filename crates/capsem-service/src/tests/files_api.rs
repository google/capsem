use super::*;
use crate::tests::OperatorRequestExt;
use capsem_foundation::unix::contained::ContainedOpenOptions;
use capsem_service::fs_utils::{sanitize_file_path, FileContentQuery, FileListQuery};
use std::io::{Read as _, Write as _};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopped_workspace_uses_canonical_id_without_bypassing_file_security() {
    let (state, dir) = make_test_state_with_tempdir();
    let session = dir.path().join("stopped-session");
    let workspace = session.join("guest/workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("existing.txt"), b"retained").unwrap();
    let entry = test_persistent_entry("display-name", session);
    let id = entry.id.clone();
    state.persistent_registry.lock().unwrap().register(entry).unwrap();
    let app = build_service_router(state);
    let request = |method, path: String, body| {
        axum::http::Request::builder()
            .method(method)
            .uri(path)
            .body(body)
            .unwrap()
    };
    let listed = app
        .clone()
        .operator_request(request(
            axum::http::Method::GET,
            format!("/vms/{id}/files/list"),
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let body = to_bytes(listed.into_body(), usize::MAX).await.unwrap();
    let files: api::FileListResponse = serde_json::from_slice(&body).unwrap();
    assert_eq!(files.entries[0].name, "existing.txt");
    for (method, path) in [
        (axum::http::Method::POST, "new.txt"),
        (axum::http::Method::GET, "existing.txt"),
    ] {
        let response = app
            .clone()
            .operator_request(request(
                method,
                format!("/vms/{id}/files/content?path={path}"),
                Body::from("new bytes"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("running sandbox security ledger"));
    }
    assert!(!workspace.join("new.txt").exists());
    let missing = app
        .operator_request(request(
            axum::http::Method::GET,
            "/vms/unknown-id/files/list".into(),
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

// -----------------------------------------------------------------------
// Download / Upload via resolve_workspace_path
// -----------------------------------------------------------------------

pub(super) fn setup_vm_with_workspace(state: &ServiceState, dir: &std::path::Path, vm_id: &str) {
    setup_vm_with_workspace_and_uds(state, dir, vm_id, dir.join("process.sock"));
}

pub(super) fn setup_vm_with_workspace_and_uds(
    state: &ServiceState,
    dir: &std::path::Path,
    vm_id: &str,
    uds_path: PathBuf,
) {
    let session_dir = dir.join("session");
    let workspace = session_dir.join("guest/workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    state.instances.lock().unwrap().insert(
        vm_id.into(),
        InstanceInfo {
            environment: None,
            terminal: None,
            browser_request: None,
            browser_revision: 0,
            credential_login: None,
            pending_credentials: Vec::new(),
            generation: capsem_crypto::uuid_v4(),
            authority: Default::default(),
            upstream_policy: upstream_broker::test_policy_publisher(),
            id: vm_id.into(),
            name: vm_id.into(),
            asset_pins: test_asset_pins(),
            pid: std::process::id(),
            uds_path,
            session_dir,
            ram_mb: 2048,
            cpus: 2,
            start_time: std::time::Instant::now(),
            base_version: "0.0.0".into(),
            persistent: false,
            env: None,
            labels: None,
            forked_from: None,
        },
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_response_preserves_non_utf8_output() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _state_dir) = make_test_state_with_tempdir();
    let uds_path = dir.path().join("exec.sock");
    let owner = spawn_fake_process(&uds_path, 1, |message| {
        let ServiceToProcess::Exec { id, .. } = message else {
            panic!("expected exec request, got {message:?}");
        };
        let id = *id;
        Box::pin(async move {
            Some(ProcessToService::ExecResult {
                id,
                stdout: vec![0, 0xff, b'\n'],
                stderr: vec![0xfe],
                exit_code: 0,
                truncated: false,
            })
        })
    });
    setup_vm_with_workspace_and_uds(&state, dir.path(), "binary-exec-vm", uds_path);

    let response = handle_exec(
        crate::tests::operator_actor(),
        State(state),
        Path("binary-exec-vm".to_string()),
        Json(ExecRequest {
            command: "binary-output".to_string(),
            timeout_secs: Some(5),
            target: None,
        }),
    )
    .await
    .expect("exec response should encode arbitrary bytes")
    .0;

    assert_eq!(response.stdout.encoding, ExecOutputEncoding::Base64);
    assert_eq!(response.stdout.decode().unwrap(), vec![0, 0xff, b'\n']);
    assert_eq!(response.stderr.decode().unwrap(), vec![0xfe]);
    owner.await.unwrap();
}

pub(super) async fn spawn_file_boundary_ipc(
    expected_messages: usize,
) -> (
    tempfile::TempDir,
    PathBuf,
    tokio::task::JoinHandle<Vec<ServiceToProcess>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let uds_path = dir.path().join("process.sock");
    let handle = spawn_fake_process(&uds_path, expected_messages, move |message| {
        let reply = match message {
            ServiceToProcess::LogFileBoundary { id, .. } => Some(ProcessToService::LogFileBoundaryResult {
                id: *id,
                success: true,
                data: None,
                error: None,
            }),
            other => panic!("unexpected IPC message in file boundary test: {other:?}"),
        };
        Box::pin(async move { reply })
    });
    (dir, uds_path, handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_logs_file_import_before_writing_workspace_file() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (_ipc_dir, uds_path, ipc) = spawn_file_boundary_ipc(1).await;
    setup_vm_with_workspace_and_uds(&state, dir.path(), "up-ledger-vm", uds_path);

    let result = handle_upload_file(
        crate::tests::operator_actor(),
        State(state),
        Path("up-ledger-vm".to_string()),
        Query(FileContentQuery {
            path: "new.txt".to_string(),
            exact: false,
        }),
        axum::body::Bytes::from_static(b"uploaded through ledger"),
    )
    .await
    .expect("upload should succeed after boundary log");

    assert_eq!(result.size, b"uploaded through ledger".len() as u64);
    let messages = ipc.await.unwrap();
    assert_eq!(messages.len(), 1);
    match &messages[0] {
        ServiceToProcess::LogFileBoundary {
            action,
            path,
            data,
            size,
            ..
        } => {
            assert_eq!(*action, FileBoundaryAction::Import);
            assert_eq!(path, "new.txt");
            assert_eq!(data, b"uploaded through ledger");
            assert_eq!(*size, b"uploaded through ledger".len() as u64);
        }
        other => panic!("upload must log file import before write, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("session/guest/workspace/new.txt")).unwrap(),
        "uploaded through ledger"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_logs_file_export_before_returning_response() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (_ipc_dir, uds_path, ipc) = spawn_file_boundary_ipc(1).await;
    setup_vm_with_workspace_and_uds(&state, dir.path(), "dl-ledger-vm", uds_path);
    let workspace_file = dir.path().join("session/guest/workspace/report.txt");
    std::fs::write(&workspace_file, b"export through ledger").unwrap();

    let response = handle_download_file(
        State(state),
        Path("dl-ledger-vm".to_string()),
        Query(FileContentQuery {
            path: "report.txt".to_string(),
            exact: false,
        }),
    )
    .await
    .expect("download should succeed after boundary log");

    assert_eq!(response.status(), StatusCode::OK);
    let messages = ipc.await.unwrap();
    assert_eq!(messages.len(), 1);
    match &messages[0] {
        ServiceToProcess::LogFileBoundary {
            action,
            path,
            data,
            size,
            ..
        } => {
            assert_eq!(*action, FileBoundaryAction::Export);
            assert_eq!(path, "report.txt");
            assert_eq!(data, b"export through ledger");
            assert_eq!(*size, b"export through ledger".len() as u64);
        }
        other => panic!("download must log file export before response, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_file_content_does_not_wait_on_stats_rebuild() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (_ipc_dir, uds_path, ipc) = spawn_file_boundary_ipc(1).await;
    setup_vm_with_workspace_and_uds(&state, dir.path(), "fast-file-vm", uds_path);
    std::fs::write(
        dir.path().join("session/guest/workspace/latency.txt"),
        b"file content must not wait on ledger rebuild",
    )
    .unwrap();

    // Liveness, not performance: this guards the route blocking on the logger
    // DB, a wait measured in seconds or never. At 250ms it measured the runner
    // instead and failed a release.
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        handle_download_file(
            State(state),
            Path("fast-file-vm".to_string()),
            Query(FileContentQuery {
                path: "latency.txt".to_string(),
                exact: false,
            }),
        ),
    )
    .await
    .expect("file content route waited for stats rebuild")
    .expect("download should succeed after boundary log");

    assert_eq!(response.status(), StatusCode::OK);
    let messages = ipc.await.unwrap();
    assert_eq!(messages.len(), 1);
    assert!(matches!(
        &messages[0],
        ServiceToProcess::LogFileBoundary {
            action: FileBoundaryAction::Export,
            path,
            ..
        } if path == "latency.txt"
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_file_import_export_routes_log_boundary_events() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (_ipc_dir, uds_path, ipc) = spawn_file_boundary_ipc(2).await;
    setup_vm_with_workspace_and_uds(&state, dir.path(), "file-route-vm", uds_path);
    let app = build_service_router(state);

    let upload_response = app
        .clone()
        .operator_request(
            axum::http::Request::builder()
                .method(axum::http::Method::POST)
                .uri("/vms/file-route-vm/files/content?path=new.txt")
                .body(Body::from("uploaded over mounted route"))
                .unwrap(),
        )
        .await
        .expect("upload route should respond");
    assert_eq!(upload_response.status(), StatusCode::OK);
    let upload_body = to_bytes(upload_response.into_body(), usize::MAX).await.unwrap();
    let upload_json: serde_json::Value = serde_json::from_slice(&upload_body).unwrap();
    assert_eq!(upload_json["success"], true);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("session/guest/workspace/new.txt")).unwrap(),
        "uploaded over mounted route"
    );

    let response = app
        .operator_request(
            axum::http::Request::builder()
                .method(axum::http::Method::GET)
                .uri("/vms/file-route-vm/files/content?path=new.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("download route should respond");
    assert_eq!(response.status(), StatusCode::OK);
    let downloaded = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&downloaded[..], b"uploaded over mounted route");

    let messages = ipc.await.unwrap();
    assert_eq!(messages.len(), 2);
    match &messages[0] {
        ServiceToProcess::LogFileBoundary {
            action,
            path,
            data,
            size,
            ..
        } => {
            assert_eq!(*action, FileBoundaryAction::Import);
            assert_eq!(path, "new.txt");
            assert_eq!(data, b"uploaded over mounted route");
            assert_eq!(*size, b"uploaded over mounted route".len() as u64);
        }
        other => panic!("upload route must log import first, got {other:?}"),
    }
    match &messages[1] {
        ServiceToProcess::LogFileBoundary {
            action,
            path,
            data,
            size,
            ..
        } => {
            assert_eq!(*action, FileBoundaryAction::Export);
            assert_eq!(path, "new.txt");
            assert_eq!(data, b"uploaded over mounted route");
            assert_eq!(*size, b"uploaded over mounted route".len() as u64);
        }
        other => panic!("download route must log export first, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_does_not_write_workspace_file_when_import_ledger_fails() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _state_dir) = make_test_state_with_tempdir();
    let ipc_dir = tempfile::tempdir().unwrap();
    let uds_path = ipc_dir.path().join("process.sock");
    let listener = tokio::net::UnixListener::bind(&uds_path).unwrap();
    std::fs::write(uds_path.with_extension("ready"), b"ready").unwrap();
    let ipc = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let std_stream = stream.into_std().unwrap();
        let std_stream = tokio::task::spawn_blocking(move || {
            let mut std_stream = std_stream;
            capsem_foundation::ipc_handshake::negotiate_responder(&mut std_stream, "capsem-process-test", "")?;
            Ok::<_, capsem_proto::handshake::HandshakeError>(std_stream)
        })
        .await
        .unwrap()
        .unwrap();
        let (tx, rx): (
            capsem_foundation::ipc_channel::Sender<ProcessToService>,
            capsem_foundation::ipc_channel::Receiver<ServiceToProcess>,
        ) = capsem_foundation::ipc_channel::channel_from_std(std_stream).unwrap();
        let msg = rx.recv().await.unwrap();
        match &msg {
            ServiceToProcess::LogFileBoundary { id, .. } => {
                tx.send(ProcessToService::LogFileBoundaryResult {
                    id: *id,
                    success: false,
                    data: None,
                    error: Some("security ledger rejected import".to_string()),
                })
                .await
                .unwrap();
            }
            other => panic!("unexpected IPC message in import denial test: {other:?}"),
        }
        msg
    });
    setup_vm_with_workspace_and_uds(&state, dir.path(), "deny-ledger-vm", uds_path);

    let err = handle_upload_file(
        crate::tests::operator_actor(),
        State(state),
        Path("deny-ledger-vm".to_string()),
        Query(FileContentQuery {
            path: "blocked.txt".to_string(),
            exact: false,
        }),
        axum::body::Bytes::from_static(b"must not land"),
    )
    .await
    .expect_err("failed import ledger write must fail closed");

    assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(err.body.error.contains("security ledger rejected import"));
    let msg = ipc.await.unwrap();
    assert!(matches!(msg, ServiceToProcess::LogFileBoundary { .. }));
    assert!(
        !dir.path().join("session/guest/workspace/blocked.txt").exists(),
        "upload must not write bytes when import ledger fails"
    );
}

/// The guest can rewrite its share: replacing `workspace` with a link to a host
/// directory must not point the files API at that directory.
#[test]
fn a_guest_linked_workspace_is_refused_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _dir2) = make_test_state_with_tempdir();
    setup_vm_with_workspace(&state, dir.path(), "linked-vm");
    let host = dir.path().join("host-home");
    std::fs::create_dir(&host).unwrap();
    std::fs::write(host.join("id_ed25519"), b"host secret").unwrap();
    let ws = dir.path().join("session/guest/workspace");
    std::fs::remove_dir_all(&ws).unwrap();
    std::os::unix::fs::symlink(&host, &ws).unwrap();

    assert!(resolve_workspace_target(&state, "linked-vm", "id_ed25519", false).is_err());
    assert!(resolve_workspace_target(&state, "linked-vm", "planted.txt", false).is_err());
    assert_eq!(std::fs::read(host.join("id_ed25519")).unwrap(), b"host secret");
}

#[test]
fn download_reads_correct_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _dir2) = make_test_state_with_tempdir();
    setup_vm_with_workspace(&state, dir.path(), "dl-vm");

    let ws = dir.path().join("session/guest/workspace");
    let content = b"hello world\nline 2\n";
    std::fs::write(ws.join("test.txt"), content).unwrap();

    let (parent, name) = resolve_workspace_target(&state, "dl-vm", "test.txt", false).unwrap();
    let mut data = Vec::new();
    parent
        .open_file(&name, ContainedOpenOptions::read_only())
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, content);
}

#[test]
fn download_binary_preserves_content() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _dir2) = make_test_state_with_tempdir();
    setup_vm_with_workspace(&state, dir.path(), "bin-vm");

    let ws = dir.path().join("session/guest/workspace");
    let binary: Vec<u8> = (0..256).map(|i| i as u8).collect();
    std::fs::write(ws.join("data.bin"), &binary).unwrap();

    let (parent, name) = resolve_workspace_target(&state, "bin-vm", "data.bin", false).unwrap();
    let mut data = Vec::new();
    parent
        .open_file(&name, ContainedOpenOptions::read_only())
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, binary);
}

#[test]
fn upload_creates_file_with_content() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _dir2) = make_test_state_with_tempdir();
    setup_vm_with_workspace(&state, dir.path(), "up-vm");

    let ws = dir.path().join("session/guest/workspace");
    let (parent, name) = resolve_workspace_target(&state, "up-vm", "new.txt", true).unwrap();
    parent
        .open_file(&name, ContainedOpenOptions::write_create(0o644))
        .unwrap()
        .write_all(b"uploaded")
        .unwrap();

    assert_eq!(std::fs::read_to_string(ws.join("new.txt")).unwrap(), "uploaded");
}

#[test]
fn upload_creates_parent_directories() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _dir2) = make_test_state_with_tempdir();
    setup_vm_with_workspace(&state, dir.path(), "mkdir-vm");

    let ws = dir.path().join("session/guest/workspace");
    // Resolving for upload creates the missing parents inside the workspace
    let (parent, name) = resolve_workspace_target(&state, "mkdir-vm", "deep/nested/file.txt", true).unwrap();
    parent
        .open_file(&name, ContainedOpenOptions::write_create(0o644))
        .unwrap()
        .write_all(b"deep content")
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(ws.join("deep/nested/file.txt")).unwrap(),
        "deep content"
    );
}

#[test]
fn upload_path_traversal_blocked() {
    let r = sanitize_file_path("../../etc/passwd");
    assert!(r.is_err());
}

#[test]
fn download_nonexistent_file_resolves_but_does_not_open() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _dir2) = make_test_state_with_tempdir();
    setup_vm_with_workspace(&state, dir.path(), "404-vm");

    // Resolving a non-existent file path still works (for upload target)
    let (parent, name) = resolve_workspace_target(&state, "404-vm", "nonexistent.txt", false).unwrap();
    assert_eq!(parent.entry_kind(&name).unwrap(), None);
    let err = parent.open_file(&name, ContainedOpenOptions::read_only()).unwrap_err();
    assert_eq!(workspace_io_error(err).status, StatusCode::NOT_FOUND);
}

// is_launchd_cleanup_transient identifies the misleading "missing
// entitlement" NSError that VZ emits when launchd's PETRIFIED-cleanup
// queue is saturated under rapid VM churn. The error string is
// stable across VZ releases (Apple's localizedDescription); pattern-
// match conservatively so a real codesign regression doesn't get
// silently retried.

// -----------------------------------------------------------------------
// Files API must not follow guest-planted symlinks
// -----------------------------------------------------------------------
//
// The workspace is a VirtioFS share the guest writes at will, so every
// symlink in it is guest-controlled. The old resolver canonicalized only when
// the target existed, returned the raw path for a dangling link or a missing
// parent, and every handler then opened by path -- which follows symlinks.
// A guest could therefore have the host write its uploads anywhere, read any
// host file back, or list any host directory.

struct EscapeTree {
    dir: tempfile::TempDir,
    outside: PathBuf,
}

impl EscapeTree {
    fn workspace(&self) -> PathBuf {
        self.dir.path().join("session/guest/workspace")
    }
}

fn escape_tree(state: &ServiceState, vm_id: &str, uds_path: PathBuf) -> EscapeTree {
    let dir = tempfile::tempdir().unwrap();
    setup_vm_with_workspace_and_uds(state, dir.path(), vm_id, uds_path);
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), b"host secret").unwrap();
    EscapeTree { dir, outside }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_refuses_a_dangling_symlink_target() {
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (_ipc_dir, uds_path, _ipc) = spawn_file_boundary_ipc(0).await;
    let tree = escape_tree(&state, "up-dangling-vm", uds_path);
    let planted = tree.outside.join("authorized_keys");
    std::os::unix::fs::symlink(&planted, tree.workspace().join("notes.txt")).unwrap();

    let err = handle_upload_file(
        crate::tests::operator_actor(),
        State(state),
        Path("up-dangling-vm".to_string()),
        Query(FileContentQuery {
            path: "notes.txt".to_string(),
            exact: false,
        }),
        axum::body::Bytes::from_static(b"ssh-ed25519 AAAA attacker"),
    )
    .await
    .expect_err("an upload through a guest symlink must be refused");

    assert_eq!(err.status, StatusCode::FORBIDDEN, "{}", err.body.error);
    assert!(!planted.exists(), "the symlink target must not be created on the host");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_refuses_a_symlinked_parent_even_when_the_leaf_directory_is_missing() {
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (_ipc_dir, uds_path, _ipc) = spawn_file_boundary_ipc(0).await;
    let tree = escape_tree(&state, "up-parent-vm", uds_path);
    std::os::unix::fs::symlink(&tree.outside, tree.workspace().join("link")).unwrap();

    let err = handle_upload_file(
        crate::tests::operator_actor(),
        State(state),
        Path("up-parent-vm".to_string()),
        Query(FileContentQuery {
            path: "link/sub/new.txt".to_string(),
            exact: false,
        }),
        axum::body::Bytes::from_static(b"payload"),
    )
    .await
    .expect_err("an upload below a guest symlink must be refused");

    assert_eq!(err.status, StatusCode::FORBIDDEN, "{}", err.body.error);
    assert!(
        !tree.outside.join("sub").exists(),
        "no directory may be created outside the workspace"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_refuses_a_symlink_to_a_host_file() {
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (_ipc_dir, uds_path, _ipc) = spawn_file_boundary_ipc(0).await;
    let tree = escape_tree(&state, "dl-symlink-vm", uds_path);
    std::os::unix::fs::symlink(tree.outside.join("secret.txt"), tree.workspace().join("leak.txt")).unwrap();

    let err = handle_download_file(
        State(state),
        Path("dl-symlink-vm".to_string()),
        Query(FileContentQuery {
            path: "leak.txt".to_string(),
            exact: false,
        }),
    )
    .await
    .expect_err("a download through a guest symlink must be refused");

    assert_eq!(err.status, StatusCode::FORBIDDEN, "{}", err.body.error);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listing_neither_follows_nor_shows_a_symlinked_directory() {
    let (state, _state_dir) = make_test_state_with_tempdir();
    let tree = escape_tree(&state, "ls-symlink-vm", PathBuf::from("/tmp/test.sock"));
    std::os::unix::fs::symlink(&tree.outside, tree.workspace().join("peek")).unwrap();
    std::fs::write(tree.workspace().join("mine.txt"), b"mine").unwrap();

    let err = handle_list_files(
        State(Arc::clone(&state)),
        Path("ls-symlink-vm".to_string()),
        Query(FileListQuery {
            path: Some("peek".to_string()),
            depth: 3,
            exact: false,
        }),
    )
    .await
    .expect_err("listing through a guest symlink must be refused");
    assert_eq!(err.status, StatusCode::FORBIDDEN, "{}", err.body.error);

    let root = handle_list_files(
        State(state),
        Path("ls-symlink-vm".to_string()),
        Query(FileListQuery {
            path: None,
            depth: 3,
            exact: false,
        }),
    )
    .await
    .expect("listing the workspace root");
    let names: Vec<&str> = root.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["mine.txt"], "a symlink is neither followed nor advertised");
}

/// The gateway forwards bodies up to 10 MiB and the service accepts files of
/// the same size, but the mounted router never set a body limit, so axum's
/// 2 MiB default refused anything larger with 413 before the handler ran.
#[tokio::test]
async fn upload_above_axum_default_body_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (_ipc_dir, uds_path, ipc) = spawn_file_boundary_ipc(1).await;
    setup_vm_with_workspace_and_uds(&state, dir.path(), "large-upload-vm", uds_path);
    let app = build_service_router(state);
    let payload = vec![b'z'; 3 * 1024 * 1024];

    let response = app
        .operator_request(
            axum::http::Request::builder()
                .method(axum::http::Method::POST)
                .uri("/vms/large-upload-vm/files/content?path=large.bin")
                .body(Body::from(payload.clone()))
                .unwrap(),
        )
        .await
        .expect("upload route should respond");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a 3 MiB file is within the 10 MiB file limit"
    );
    ipc.await.unwrap();
    assert_eq!(
        std::fs::metadata(dir.path().join("session/guest/workspace/large.bin"))
            .unwrap()
            .len(),
        payload.len() as u64
    );
}

#[tokio::test]
async fn upload_above_the_api_body_limit_is_refused() {
    let (state, _state_dir) = make_test_state_with_tempdir();
    let app = build_service_router(state);
    let response = app
        .operator_request(
            axum::http::Request::builder()
                .method(axum::http::Method::POST)
                .uri("/vms/any-vm/files/content?path=huge.bin")
                .body(Body::from(vec![0u8; capsem_api::MAX_REQUEST_BODY_BYTES + 1]))
                .unwrap(),
        )
        .await
        .expect("upload route should respond");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn exec_timeout_above_the_ceiling_is_refused_before_touching_the_vm() {
    let (state, _state_dir) = make_test_state_with_tempdir();
    let (status, body) = route_request(
        build_service_router(state),
        axum::http::Method::POST,
        "/vms/missing-vm/exec",
        Some(json!({"command": "true", "timeout_secs": capsem_api::MAX_EXEC_TIMEOUT_SECS + 1})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn handle_provision_attaches_labels_and_list_fingerprint_tracks_label_changes() {
    let _env_lock = SETTINGS_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let settings_dir = tempfile::tempdir().unwrap();
    let (_settings_guard, _, _) = install_empty_settings_env(&settings_dir);
    let script = dir.path().join("fake-capsem-process");
    std::fs::write(
        &script,
        "#!/bin/sh\nwhile [ \"$#\" -gt 0 ]; do\n  if [ \"$1\" = \"--uds-path\" ]; then printf launched > \"${2%.sock}.launched\"; shift 2; else shift; fi\ndone\nexec sleep 30\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut owned = test_state(dir.path().join("run"), dir.path().join("assets"), None);
    owned.process_binary = script;
    install_test_ledger_worker(&mut owned, dir.path());
    let state = Arc::new(owned);
    install_test_runtime_assets(&state);

    let labels = HashMap::from([
        ("suite".to_string(), "eval".to_string()),
        ("inspect-capsem-prefix".to_string(), "pass-1".to_string()),
    ]);
    let created: ProvisionResponse = decode_response_json(
        handle_provision(
            crate::tests::operator_actor(),
            State(Arc::clone(&state)),
            Ok(Json(ProvisionRequest {
                name: Some("labeled-vm".into()),
                persistent: true,
                labels: Some(labels.clone()),
                ..Default::default()
            })),
        )
        .await,
    )
    .await;

    let list: ListResponse = decode_response_json(handle_list(State(Arc::clone(&state))).await).await;
    let listed = list.sandboxes.iter().find(|s| s.id == created.id).unwrap();
    assert_eq!(listed.labels.as_ref(), Some(&labels));

    let Json(info) = handle_info(State(Arc::clone(&state)), Path(created.id.clone()))
        .await
        .unwrap();
    assert_eq!(info.labels.as_ref(), Some(&labels));
    assert_eq!(
        state
            .persistent_registry
            .lock()
            .unwrap()
            .get("labeled-vm")
            .and_then(|e| e.labels.clone()),
        Some(labels.clone())
    );

    let fp_before = list_response_fingerprint(&state);
    state.instances.lock().unwrap().get_mut(&created.id).unwrap().labels =
        Some(HashMap::from([("suite".to_string(), "other".to_string())]));
    let fp_after = list_response_fingerprint(&state);
    assert_ne!(
        fp_before, fp_after,
        "changing labels must change list_response_fingerprint"
    );

    let _ = shutdown_vm_process(&state, &created.id, ShutdownMode::Discard, None).await;
    if let Some(entry) = state.persistent_registry.lock().unwrap().get_mut("labeled-vm") {
        entry.defunct = false;
        entry.last_error = None;
    }

    let stopped_list: ListResponse = decode_response_json(handle_list(State(Arc::clone(&state))).await).await;
    let stopped_listed = stopped_list.sandboxes.iter().find(|s| s.id == created.id).unwrap();
    assert_eq!(
        stopped_listed.labels.as_ref(),
        Some(&labels),
        "stopped persistent VM in /vms/list must preserve labels"
    );
    let Json(stopped_info) = handle_info(State(Arc::clone(&state)), Path(created.id.clone()))
        .await
        .unwrap();
    assert_eq!(
        stopped_info.labels.as_ref(),
        Some(&labels),
        "stopped persistent VM in /vms/{{id}}/info must preserve labels"
    );

    let fp_stopped_before = list_response_fingerprint(&state);
    state
        .persistent_registry
        .lock()
        .unwrap()
        .get_mut("labeled-vm")
        .unwrap()
        .labels = Some(HashMap::from([("suite".to_string(), "stopped-other".to_string())]));
    let fp_stopped_after = list_response_fingerprint(&state);
    assert_ne!(
        fp_stopped_before, fp_stopped_after,
        "changing stopped persistent entry labels must change list_response_fingerprint"
    );

    if let Some(entry) = state.persistent_registry.lock().unwrap().get_mut("labeled-vm") {
        let rootfs = capsem_core::session::system_overlay_image_path(&entry.session_dir);
        std::fs::create_dir_all(rootfs.parent().unwrap()).unwrap();
        std::fs::File::create(rootfs)
            .unwrap()
            .set_len(64 * 1024 * 1024 * 1024)
            .unwrap();
        entry.labels = Some(labels.clone());
        entry.defunct = false;
        entry.last_error = None;
    }
    let resumed_id = created.id.clone();
    let resumed = state
        .off_worker(move |state| state.resume_sandbox(&resumed_id, None, None, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resumed, created.id);
    assert_eq!(
        state
            .instances
            .lock()
            .unwrap()
            .get(&created.id)
            .and_then(|i| i.labels.clone()),
        Some(labels),
        "resumed InstanceInfo must preserve persistent entry labels"
    );
    let _ = shutdown_vm_process(&state, &created.id, ShutdownMode::Discard, None).await;

    let empty_created: ProvisionResponse = decode_response_json(
        handle_provision(
            crate::tests::operator_actor(),
            State(Arc::clone(&state)),
            Ok(Json(ProvisionRequest {
                name: Some("empty-labels-vm".into()),
                persistent: true,
                labels: Some(HashMap::new()),
                ..Default::default()
            })),
        )
        .await,
    )
    .await;
    let Json(empty_info) = handle_info(State(Arc::clone(&state)), Path(empty_created.id.clone()))
        .await
        .unwrap();
    assert_eq!(empty_info.labels, None, "empty labels map must normalize to None");
    assert_eq!(
        state
            .persistent_registry
            .lock()
            .unwrap()
            .get("empty-labels-vm")
            .and_then(|e| e.labels.clone()),
        None
    );
    let _ = shutdown_vm_process(&state, &empty_created.id, ShutdownMode::Discard, None).await;
}

#[tokio::test]
async fn handle_provision_rejects_invalid_labels_with_bad_request() {
    let (state, _dir) = make_test_state_with_tempdir();
    let mut too_many = HashMap::new();
    for i in 0..65 {
        too_many.insert(format!("k{i}"), "v".to_string());
    }
    let invalid_cases = [
        too_many,
        HashMap::from([(String::new(), "v".to_string())]),
        HashMap::from([("k".repeat(65), "v".to_string())]),
        HashMap::from([("-leading".to_string(), "v".to_string())]),
        HashMap::from([("dot.key".to_string(), "v".to_string())]),
        HashMap::from([("bad key".to_string(), "v".to_string())]),
        HashMap::from([("k".to_string(), "v".repeat(256))]),
        HashMap::from([("k".to_string(), "bad\nval".to_string())]),
    ];
    for bad_labels in invalid_cases {
        let resp = handle_provision(
            crate::tests::operator_actor(),
            State(Arc::clone(&state)),
            Ok(Json(ProvisionRequest {
                labels: Some(bad_labels.clone()),
                ..Default::default()
            })),
        )
        .await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad_labels:?}"
        );
    }
}
