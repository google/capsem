use super::*;
use tempfile::TempDir;

fn make_entry(name: &str, session_dir: PathBuf) -> PersistentVmEntry {
    PersistentVmEntry {
        environment: None,
        id: new_persistent_vm_id(),
        name: name.into(),
        legacy_profile_id: None,
        asset_pins: test_asset_pins(),
        ram_mb: 2048,
        cpus: 2,
        base_version: "0.1.0".into(),
        created_at: "12345".into(),
        session_dir,
        forked_from: None,
        description: None,
        suspended: false,
        defunct: false,
        last_error: None,
        checkpoint_path: None,
        env: None,
        labels: None,
    }
}

fn test_asset_pins() -> BootAssetPins {
    BootAssetPins {
        kernel: BootAssetPin {
            name: "vmlinuz".into(),
            hash: "blake3:aa933a569fe27ed014ae76b58eb278d72fbde8a3cbd4c06a23da2987e70d0bd1".into(),
        },
        initrd: BootAssetPin {
            name: "initrd.img".into(),
            hash: "blake3:ad31b76e82d487b207302109396b6dfa9bca97cb624c576dd3ccb6f59946cc96".into(),
        },
        rootfs: BootAssetPin {
            name: "rootfs.erofs".into(),
            hash: "blake3:dd32949abf690412c611f1a558d1bb6462089f98e585009d70fb70e8ad6a6620".into(),
        },
    }
}

#[test]
fn persistent_registry_roundtrip() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_registry.json");

    let mut registry = PersistentRegistry::load(path.clone()).expect("registry loads");
    assert_eq!(registry.data.vms.len(), 0);

    let mut entry = make_entry("mydev", dir.path().join("mydev"));
    entry.ram_mb = 4096;
    entry.cpus = 4;
    registry.register(entry).unwrap();

    assert!(registry.contains("mydev"));
    assert_eq!(registry.get("mydev").unwrap().ram_mb, 4096);

    // Reload from disk
    let registry2 = PersistentRegistry::load(path).expect("registry loads");
    assert!(registry2.contains("mydev"));
    assert_eq!(registry2.get("mydev").unwrap().cpus, 4);
}

#[test]
fn persistent_registry_backfills_missing_ids() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_registry.json");
    std::fs::write(
        &path,
        r#"{
  "vms": {
    "legacy": {
      "name": "legacy",
      "asset_pins": {
        "kernel": {"name": "vmlinuz", "hash": "blake3:aa933a569fe27ed014ae76b58eb278d72fbde8a3cbd4c06a23da2987e70d0bd1"},
        "initrd": {"name": "initrd.img", "hash": "blake3:ad31b76e82d487b207302109396b6dfa9bca97cb624c576dd3ccb6f59946cc96"},
        "rootfs": {"name": "rootfs.erofs", "hash": "blake3:dd32949abf690412c611f1a558d1bb6462089f98e585009d70fb70e8ad6a6620"}
      },
      "ram_mb": 2048,
      "cpus": 2,
      "base_version": "0.1.0",
      "created_at": "12345",
      "session_dir": "/tmp/legacy"
    }
  }
}"#,
    )
    .unwrap();

    let registry = PersistentRegistry::load(path.clone()).expect("registry loads");
    let id = &registry.get("legacy").unwrap().id;
    assert!(!id.is_empty(), "legacy registry entries must get durable ids");

    let reloaded = PersistentRegistry::load(path).expect("registry loads");
    assert_eq!(
        reloaded.get("legacy").unwrap().id,
        *id,
        "backfilled ids must be saved instead of regenerated on each load"
    );
}

// Registries written while every VM held a lifetime private address carry a
// `private_address` key per entry. Refusing the file would strand every
// persistent VM; the key is ignored on load and gone after the next save.
#[test]
fn persistent_registry_loads_entries_with_the_retired_private_address() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_registry.json");
    let mut entry = serde_json::to_value(make_entry("addressed", dir.path().join("addressed"))).unwrap();
    entry["private_address"] = serde_json::json!("10.128.0.9");
    std::fs::write(
        &path,
        serde_json::to_string(&serde_json::json!({ "vms": { "addressed": entry } })).unwrap(),
    )
    .unwrap();

    let registry = PersistentRegistry::load(path.clone()).expect("a retired key must not refuse the registry");
    assert!(registry.contains("addressed"));
    registry.save().unwrap();
    assert!(
        !std::fs::read_to_string(&path).unwrap().contains("private_address"),
        "the retired key is not written back"
    );
}

#[test]
fn persistent_registry_rejects_duplicate() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_registry.json");

    let mut registry = PersistentRegistry::load(path).expect("registry loads");
    let entry = make_entry("dup", dir.path().join("dup"));
    registry.register(entry.clone()).unwrap();
    let err = registry.register(entry).unwrap_err();
    assert!(err.to_string().contains("already exists"));
}

#[test]
fn persistent_registry_unregister() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_registry.json");

    let mut registry = PersistentRegistry::load(path).expect("registry loads");
    registry.register(make_entry("tmp", dir.path().join("tmp"))).unwrap();
    assert!(registry.contains("tmp"));
    registry.unregister("tmp").unwrap();
    assert!(!registry.contains("tmp"));
}

#[test]
fn persistent_registry_get_mut() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_registry.json");

    let mut registry = PersistentRegistry::load(path).expect("registry loads");
    registry
        .register(make_entry("mutvm", dir.path().join("mutvm")))
        .unwrap();

    if let Some(entry) = registry.get_mut("mutvm") {
        entry.ram_mb = 8192;
    }
    assert_eq!(registry.get("mutvm").unwrap().ram_mb, 8192);
}

#[test]
fn resume_clears_suspended_flag_in_registry() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_registry.json");

    let mut registry = PersistentRegistry::load(path.clone()).expect("registry loads");
    let mut entry = make_entry("resumevm", dir.path().join("resumevm"));
    entry.suspended = true;
    entry.checkpoint_path = Some("checkpoint.vzsave".into());
    registry.register(entry).unwrap();

    // Verify suspended initially
    assert!(registry.get("resumevm").unwrap().suspended);
    assert!(registry.get("resumevm").unwrap().checkpoint_path.is_some());

    // Simulate what resume_sandbox does after spawning the process
    if let Some(entry) = registry.get_mut("resumevm") {
        entry.suspended = false;
        entry.checkpoint_path = None;
    }
    registry.save().unwrap();

    // Verify cleared
    assert!(!registry.get("resumevm").unwrap().suspended);
    assert!(registry.get("resumevm").unwrap().checkpoint_path.is_none());

    // Verify persists to disk
    let registry2 = PersistentRegistry::load(path).expect("registry loads");
    assert!(!registry2.get("resumevm").unwrap().suspended);
}

#[test]
fn suspended_flag_roundtrips_through_json() {
    let mut entry = make_entry("jsonvm", PathBuf::from("/tmp/jsonvm"));
    entry.suspended = true;
    entry.checkpoint_path = Some("checkpoint.vzsave".into());
    let json = serde_json::to_string(&entry).unwrap();
    let parsed: PersistentVmEntry = serde_json::from_str(&json).unwrap();
    assert!(parsed.suspended);
    assert_eq!(parsed.checkpoint_path.as_deref(), Some("checkpoint.vzsave"));
}

#[test]
fn persistent_vm_entry_rejects_missing_asset_pins() {
    let json =
        r#"{"name":"old","ram_mb":2048,"cpus":2,"base_version":"0.1.0","created_at":"0","session_dir":"/tmp/old"}"#;
    let err = serde_json::from_str::<PersistentVmEntry>(json).unwrap_err();
    assert!(
        err.to_string().contains("asset_pins"),
        "registry entries without boot asset pins must fail closed, got: {err}"
    );
}

/// An entry written while VMs had profiles keeps saying so across a save:
/// the service refuses it at resume, and a rewrite of the registry must not
/// launder it into the current shape.
#[test]
fn a_profile_era_entry_keeps_its_profile_through_a_save() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test_registry.json");
    let mut entry = serde_json::to_value(make_entry("old", dir.path().join("old"))).unwrap();
    entry["profile_id"] = serde_json::json!("code");
    entry["profile_revision"] = serde_json::json!("2026.06.08.7");
    std::fs::write(&path, serde_json::json!({ "vms": { "old": entry } }).to_string()).unwrap();

    let mut registry = PersistentRegistry::load(path.clone()).expect("registry loads");
    assert_eq!(registry.get("old").unwrap().legacy_profile_id.as_deref(), Some("code"));
    registry.register(make_entry("new", dir.path().join("new"))).unwrap();

    let reloaded = PersistentRegistry::load(path).expect("registry loads");
    assert_eq!(reloaded.get("old").unwrap().legacy_profile_id.as_deref(), Some("code"));
    assert_eq!(reloaded.get("new").unwrap().legacy_profile_id, None);
    let saved = serde_json::to_value(reloaded.get("new").unwrap()).unwrap();
    assert!(saved.get("profile_id").is_none(), "{saved}");
}

// -----------------------------------------------------------------------
// Coverage additions (sprint plan: >= 90% on registry.rs)
// -----------------------------------------------------------------------

#[test]
fn load_returns_empty_on_missing_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("does-not-exist.json");

    let registry = PersistentRegistry::load(path).expect("registry loads");
    assert_eq!(registry.list().count(), 0);
}

#[test]
fn get_returns_none_for_missing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("reg.json");
    let mut registry = PersistentRegistry::load(path).expect("registry loads");
    registry
        .register(make_entry("present", dir.path().join("present")))
        .unwrap();
    assert!(registry.get("absent").is_none());
}

#[test]
fn get_mut_returns_none_for_missing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("reg.json");
    let mut registry = PersistentRegistry::load(path).expect("registry loads");
    registry
        .register(make_entry("present", dir.path().join("present")))
        .unwrap();
    assert!(registry.get_mut("absent").is_none());
}

#[test]
fn contains_false_for_missing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("reg.json");
    let registry = PersistentRegistry::load(path).expect("registry loads");
    assert!(!registry.contains("never-registered"));
}

#[test]
fn list_iterates_all_registered() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("reg.json");
    let mut registry = PersistentRegistry::load(path).expect("registry loads");
    registry.register(make_entry("a", dir.path().join("a"))).unwrap();
    registry.register(make_entry("b", dir.path().join("b"))).unwrap();

    let names: std::collections::HashSet<&str> = registry.list().map(|e| e.name.as_str()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains("a"));
    assert!(names.contains("b"));
}

#[test]
fn save_writes_atomically_via_temp_rename() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("atomic.json");
    let tmp_path = path.with_extension("json.tmp");

    let mut registry = PersistentRegistry::load(path.clone()).expect("registry loads");
    registry.register(make_entry("one", dir.path().join("one"))).unwrap();

    // Final file present, temp sibling gone (rename completed).
    assert!(path.exists(), "registry json should exist after save");
    assert!(!tmp_path.exists(), "temp file should be renamed, not left behind");
}

// A registry file that exists but cannot be parsed used to load as an empty
// registry; the next register() then saved the empty one over it and every
// persistent VM was forgotten, its directory orphaned under persistent/.
#[test]
fn persistent_registry_refuses_to_load_a_corrupt_file_and_leaves_it_alone() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("persistent_registry.json");
    std::fs::write(&path, b"{ \"vms\": { \"dev\": { \"name\": ").unwrap();

    let error = PersistentRegistry::load(path.clone())
        .err()
        .expect("corrupt registry must not load");
    assert!(error.to_string().contains("refusing to overwrite"), "{error:#}");
    assert_eq!(std::fs::read(&path).unwrap(), b"{ \"vms\": { \"dev\": { \"name\": ");
}

#[test]
fn persistent_registry_missing_file_is_an_empty_registry() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("persistent_registry.json");
    let registry = PersistentRegistry::load(path.clone()).expect("missing file is empty");
    assert!(registry.data.vms.is_empty());
    assert!(!path.exists(), "loading must not create the file");
}

#[test]
fn shared_registry_commit_writes_after_releasing_the_table_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("persistent_registry.json");
    let shared = SharedRegistry::new(PersistentRegistry::load(path.clone()).unwrap());

    shared
        .lock()
        .unwrap()
        .register(make_entry("one", dir.path().join("one")))
        .unwrap();
    // The table lock is free again and the file carries the entry.
    assert!(shared.lock().unwrap().contains("one"));
    let reloaded = PersistentRegistry::load(path.clone()).unwrap();
    assert!(reloaded.contains("one"));

    // In-memory edits through the guard persist on save.
    let saved = {
        let mut guard = shared.lock().unwrap();
        if let Some(entry) = guard.get_mut("one") {
            entry.suspended = true;
        }
        guard.save()
    };
    saved.unwrap();
    assert!(
        PersistentRegistry::load(path.clone())
            .unwrap()
            .get("one")
            .unwrap()
            .suspended
    );

    shared.lock().unwrap().unregister("one").unwrap();
    assert!(!PersistentRegistry::load(path).unwrap().contains("one"));
}

#[cfg(unix)]
#[test]
fn shared_registry_write_failure_leaves_the_table_usable() {
    // The table is updated in memory and the lock released before the write;
    // a failed write reports the error without poisoning or holding anything.
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("persistent_registry.json");
    let shared = SharedRegistry::new(PersistentRegistry::load(path).unwrap());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();

    let result = shared
        .lock()
        .unwrap()
        .register(make_entry("two", dir.path().join("two")));
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err(), "an unwritable directory fails the commit");
    assert!(
        shared.lock().unwrap().contains("two"),
        "the table keeps the entry and the lock is free"
    );
}

#[test]
fn shared_registry_writes_land_in_table_order() {
    // Two guards commit back to back; the later table state is what the
    // file holds, so a slower earlier write cannot overwrite a newer one.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("persistent_registry.json");
    let shared = std::sync::Arc::new(SharedRegistry::new(PersistentRegistry::load(path.clone()).unwrap()));
    let handles: Vec<_> = (0..8)
        .map(|n| {
            let shared = std::sync::Arc::clone(&shared);
            let dir = dir.path().to_path_buf();
            std::thread::spawn(move || {
                shared
                    .lock()
                    .unwrap()
                    .register(make_entry(&format!("vm-{n}"), dir.join(format!("vm-{n}"))))
                    .unwrap();
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let reloaded = PersistentRegistry::load(path).unwrap();
    assert_eq!(reloaded.list().count(), 8, "every committed entry is in the file");
}

#[cfg(unix)]
#[test]
fn write_registry_file_is_owner_only_and_ignores_predictable_tmp_symlink() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("persistent_registry.json");
    let victim = dir.path().join("victim");
    std::fs::write(&victim, b"untouched").unwrap();
    let predictable = path.with_extension("json.tmp");
    std::os::unix::fs::symlink(&victim, &predictable).unwrap();

    write_registry_file(&path, r#"{"vms":{}}"#).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "registry file containing env must be owner-only");
    assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
    assert!(std::fs::symlink_metadata(&predictable)
        .unwrap()
        .file_type()
        .is_symlink());
}
