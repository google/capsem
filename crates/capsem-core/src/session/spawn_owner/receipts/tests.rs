use super::*;
use crate::session::spawn_owner::{enter, fence, prepare};
use capsem_foundation::unix::lock::LockAttempt;
use capsem_foundation::unix::process::parent_process_id;

fn binding() -> VmBinding {
    VmBinding::new("receipt-vm".into(), capsem_crypto::uuid_v4()).unwrap()
}

#[test]
fn retained_exit_survives_real_session_deletion_and_store_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let session = directory.path().join("session");
    std::fs::create_dir(&session).unwrap();
    let original = binding();
    prepare(&session, &original, std::process::id()).unwrap();
    let mut retired = fence(&session, &original).unwrap();
    let path = directory.path().join("retired");
    let receipts = RetirementStore::open(&path).unwrap();
    assert!(!receipts.contains(&original).unwrap());
    assert!(receipts.retain(&retired).is_err(), "a fence alone is not exit proof");
    retired.confirm_exit().unwrap();
    receipts.retain(&retired).unwrap();
    receipts.retain(&retired).unwrap();
    drop(retired);
    drop(receipts);
    std::fs::remove_dir_all(&session).unwrap();
    let receipts = RetirementStore::open(&path).unwrap();
    assert!(receipts.contains(&original).unwrap());
    assert!(!receipts.contains(&binding()).unwrap());
    let other_id = VmBinding::new("foreign-vm".into(), original.generation()).unwrap();
    assert!(receipts.contains(&other_id).is_err());
}

#[test]
fn retained_exit_refuses_live_native_owner_and_incomplete_proof() {
    let directory = tempfile::tempdir().unwrap();
    let session = directory.path().join("session");
    std::fs::create_dir(&session).unwrap();
    let original = binding();
    let parent = parent_process_id().unwrap().get();
    prepare(&session, &original, parent).unwrap();
    let owner = enter(&session, &original, parent).unwrap();
    assert!(fence(&session, &original).is_err());
    drop(owner);
    let mut unconfirmed = fence(&session, &original).unwrap();
    assert!(!unconfirmed.confirm_exit().unwrap());
    let receipts = RetirementStore::open(&directory.path().join("retired")).unwrap();
    assert!(receipts.retain(&unconfirmed).is_err());
    assert!(!receipts.contains(&original).unwrap());
}

#[test]
fn retained_exit_refuses_linked_corrupt_or_forged_incomplete_inventory_before_pruning() {
    let directory = tempfile::tempdir().unwrap();
    let original = binding();
    prepare(directory.path(), &original, std::process::id()).unwrap();
    let mut retired = fence(directory.path(), &original).unwrap();
    retired.confirm_exit().unwrap();
    let path = directory.path().join("retired");
    let receipts = RetirementStore::open(&path).unwrap();
    receipts.retain(&retired).unwrap();
    let file = path.join(format!("{}.json", original.generation()));
    let bytes = std::fs::read(&file).unwrap();
    let held = directory.path().join("held");
    std::fs::hard_link(&file, &held).unwrap();
    assert!(receipts.contains(&original).is_err());
    assert!(receipts.prune_unreferenced(&[]).is_err());
    std::fs::remove_file(&held).unwrap();
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&held, &file).unwrap();
    assert!(receipts.contains(&original).is_err());
    assert!(receipts.prune_unreferenced(&[]).is_err());
    std::fs::remove_file(&file).unwrap();
    drop(
        receipts
            .root
            .create_new_private_file(file.file_name().unwrap())
            .unwrap(),
    );
    let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for field in ["fenced", "retired"] {
        let mut incomplete = record.clone();
        incomplete[field] = false.into();
        std::fs::write(&file, serde_json::to_vec(&incomplete).unwrap()).unwrap();
        assert!(receipts.contains(&original).is_err());
        assert!(receipts.prune_unreferenced(&[]).is_err());
    }
    std::fs::write(&file, b"corrupt").unwrap();
    assert!(receipts.retain(&retired).is_err());
    assert!(receipts.prune_unreferenced(&[]).is_err());
    assert_eq!(std::fs::read(file).unwrap(), b"corrupt");
}

#[test]
fn retained_exit_pruning_keeps_exact_references_and_validates_all_entries_first() {
    let directory = tempfile::tempdir().unwrap();
    let receipts = RetirementStore::open(&directory.path().join("retired")).unwrap();
    let mut references = Vec::new();
    for _ in 0..2 {
        let original = binding();
        let session = tempfile::tempdir().unwrap();
        prepare(session.path(), &original, std::process::id()).unwrap();
        let mut retired = fence(session.path(), &original).unwrap();
        retired.confirm_exit().unwrap();
        receipts.retain(&retired).unwrap();
        references.push(original);
    }
    assert_eq!(receipts.prune_unreferenced(&references).unwrap(), 0);
    assert_eq!(receipts.prune_unreferenced(&references[..1]).unwrap(), 1);
    assert!(receipts.contains(&references[0]).unwrap());
    assert!(!receipts.contains(&references[1]).unwrap());
    let corrupt = receipts.root.path().join("bad.json");
    std::fs::write(&corrupt, b"corrupt").unwrap();
    assert!(receipts.prune_unreferenced(&[]).is_err());
    assert!(receipts.contains(&references[0]).unwrap());
    std::fs::remove_file(corrupt).unwrap();
    assert_eq!(receipts.prune_unreferenced(&[]).unwrap(), 1);
}

#[test]
fn brief_lock_contention_waits_for_store_lease_across_operations() {
    let directory = tempfile::tempdir().unwrap();
    let session = directory.path().join("session");
    std::fs::create_dir(&session).unwrap();
    let original = binding();
    prepare(&session, &original, std::process::id()).unwrap();
    let mut retired = fence(&session, &original).unwrap();
    retired.confirm_exit().unwrap();

    let store_path = directory.path().join("retired");
    let receipts = RetirementStore::open(&store_path).unwrap();
    let lock_path = store_path.join(STORE_LOCK);

    let with_brief_contention = |operation: &mut dyn FnMut() -> Result<()>| {
        let held = match lock::try_acquire(&lock_path, LockMode::Exclusive).unwrap() {
            LockAttempt::Acquired(lock) => lock,
            LockAttempt::Contended => panic!("retirements.lock unexpectedly contended"),
        };
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let releaser = std::thread::spawn(move || {
            started_rx.recv().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(30));
            drop(held);
        });
        started_tx.send(()).unwrap();
        let result = operation();
        releaser.join().unwrap();
        result
    };

    with_brief_contention(&mut || receipts.retain(&retired)).expect("retain must wait out brief lock contention");
    with_brief_contention(&mut || {
        assert!(receipts.contains(&original)?);
        Ok(())
    })
    .expect("contains must wait out brief lock contention");
    with_brief_contention(&mut || {
        assert_eq!(receipts.prune_unreferenced(std::slice::from_ref(&original))?, 0);
        Ok(())
    })
    .expect("prune_unreferenced must wait out brief lock contention");
}

#[test]
fn sustained_lock_contention_times_out_with_busy_error() {
    let directory = tempfile::tempdir().unwrap();
    let store_path = directory.path().join("retired");
    let receipts = RetirementStore::open(&store_path).unwrap();
    let lock_path = store_path.join(STORE_LOCK);
    let _held = match lock::try_acquire(&lock_path, LockMode::Exclusive).unwrap() {
        LockAttempt::Acquired(lock) => lock,
        LockAttempt::Contended => panic!("retirements.lock unexpectedly contended"),
    };

    let started = Instant::now();
    let error = receipts.contains(&binding()).unwrap_err();
    let elapsed = started.elapsed();
    assert!(error.to_string().contains("native retirement store is busy"), "{error}");
    assert!(elapsed >= LEASE_WAIT, "returned before LEASE_WAIT: {elapsed:?}");
    assert!(
        elapsed < LEASE_WAIT + Duration::from_secs(1),
        "waited far beyond LEASE_WAIT: {elapsed:?}"
    );
}

#[test]
fn non_contention_lock_error_fails_immediately_without_waiting() {
    let directory = tempfile::tempdir().unwrap();
    let store_path = directory.path().join("retired");
    let receipts = RetirementStore::open(&store_path).unwrap();
    let target = directory.path().join("elsewhere");
    std::fs::write(&target, b"").unwrap();
    std::os::unix::fs::symlink(&target, store_path.join(STORE_LOCK)).unwrap();

    let started = Instant::now();
    let error = receipts.contains(&binding()).unwrap_err();
    let elapsed = started.elapsed();
    let os_error = error
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::raw_os_error);
    assert_eq!(
        os_error,
        Some(libc::ELOOP),
        "expected ELOOP on symlink lock, got: {error}"
    );
    assert!(
        elapsed < LEASE_WAIT,
        "non-contention error should not sleep until LEASE_WAIT: {elapsed:?}"
    );
}

#[test]
fn concurrent_threads_sharing_retirement_store_complete_without_busy_errors() {
    let directory = tempfile::tempdir().unwrap();
    let store_path = directory.path().join("retired");
    let _ = RetirementStore::open(&store_path).unwrap();

    let threads = 4usize;
    let per_thread = 6usize;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(threads));
    let mut handles = Vec::with_capacity(threads);

    for worker in 0..threads {
        let store_path = store_path.clone();
        let worker_dir = directory.path().join(format!("worker-{worker}"));
        std::fs::create_dir(&worker_dir).unwrap();
        let barrier = std::sync::Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let receipts = RetirementStore::open(&store_path).unwrap();
            let mut prepared = Vec::with_capacity(per_thread);
            for index in 0..per_thread {
                let session = worker_dir.join(format!("s-{index}"));
                std::fs::create_dir(&session).unwrap();
                let item = VmBinding::new(format!("vm-{worker}-{index}"), capsem_crypto::uuid_v4()).unwrap();
                prepare(&session, &item, std::process::id()).unwrap();
                prepared.push((session, item));
            }
            barrier.wait();
            let mut bindings = Vec::with_capacity(per_thread);
            for (session, item) in prepared {
                let mut retired = fence(&session, &item).unwrap();
                retired.confirm_exit().unwrap();
                receipts.retain(&retired).unwrap();
                drop(retired);
                assert!(receipts.contains(&item).unwrap());
                bindings.push(item);
            }
            bindings
        }));
    }

    let mut all_bindings = Vec::with_capacity(threads * per_thread);
    for handle in handles {
        all_bindings.extend(handle.join().unwrap());
    }
    let receipts = RetirementStore::open(&store_path).unwrap();
    assert_eq!(receipts.prune_unreferenced(&all_bindings).unwrap(), 0);
    assert_eq!(receipts.prune_unreferenced(&[]).unwrap(), all_bindings.len());
}
