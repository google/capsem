use super::*;

#[cfg(feature = "native-acceptance")]
mod native_file_content;

#[test]
fn private_run_dir_restricts_existing_runtime_before_sockets() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let root = tempfile::tempdir().unwrap();
    let run = root.path().join("run");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(run.join("existing-session"), b"keep").unwrap();

    assert_eq!(private_run_dir(&run).unwrap(), run.canonicalize().unwrap());
    assert_eq!(std::fs::metadata(&run).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::read(run.join("existing-session")).unwrap(), b"keep");

    let link = root.path().join("link");
    symlink(&run, &link).unwrap();
    assert!(private_run_dir(&link).is_err());
}

#[test]
fn gateway_readiness_requires_complete_stamped_runtime_files() {
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("gateway.token");
    let port = dir.path().join("gateway.port");
    let preview = dir.path().join("preview.port");
    for path in [&token, &port, &preview] {
        std::fs::write(path, "").unwrap();
    }
    assert!(!gateway_runtime_ready(&token, &port, &preview));

    std::fs::write(&token, "a".repeat(64)).unwrap();
    std::fs::write(&port, "19222").unwrap();
    std::fs::write(&preview, "19223").unwrap();
    assert!(gateway_runtime_ready(&token, &port, &preview));

    std::fs::write(&token, "short").unwrap();
    assert!(!gateway_runtime_ready(&token, &port, &preview));
    std::fs::write(&token, "a".repeat(64)).unwrap();
    std::fs::write(&preview, "0").unwrap();
    assert!(!gateway_runtime_ready(&token, &port, &preview));
}

#[test]
fn companion_logs_stay_under_an_isolated_run_dir() {
    let run = std::path::Path::new("/tmp/capsem-test-run");
    assert_eq!(companion_log_dir(run, true), run.join("logs"));
}

// ~/Library/Logs is a macOS convention. Every other host keeps companion
// logs beside the rest of Capsem's per-user state.
#[cfg(not(target_os = "macos"))]
#[test]
fn companion_logs_use_the_capsem_log_dir_off_macos() {
    let run = std::path::Path::new("/tmp/capsem-test-run");
    let dir = companion_log_dir(run, false);
    assert_eq!(dir, capsem_foundation::paths::capsem_logs_dir());
    assert!(
        !dir.components().any(|c| c.as_os_str() == "Library"),
        "{}",
        dir.display()
    );
}

#[test]
fn each_service_numbers_guest_requests_from_its_own_block() {
    let starts: std::collections::HashSet<u64> = (0..8).map(|_| super::first_job_id().unwrap()).collect();
    assert!(
        starts.len() > 1,
        "a new service would reuse ids a suspended guest has served"
    );
    for start in starts {
        assert_ne!(start, 0);
        assert!(start + (1 << 20) <= 1 << 53, "ids must stay exact in JSON clients");
    }
}
