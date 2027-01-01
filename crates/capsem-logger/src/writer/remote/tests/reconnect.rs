//! A ledger owner that dies is replaced without losing track of what it held.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Owner {
    path: std::path::PathBuf,
    grants: u8,
    task: Option<tokio::task::JoinHandle<Result<crate::ledger_server::LedgerClientExit, String>>>,
    runtime: tokio::runtime::Handle,
}

impl Owner {
    /// A fresh generation over the same database, as the coordinator spawns it.
    fn replace(&mut self) -> Result<(UnixStream, LedgerChannelGrant), String> {
        let server = Arc::new(LedgerServer::open(&self.path).map_err(|error| error.to_string())?);
        self.grants += 1;
        let grant = LedgerChannelGrant::new(LedgerGeneration::new([self.grants; 16]), 1, LedgerClientRole::VmOwner)
            .map_err(|error| error.to_string())?;
        let (client, worker) = UnixStream::pair().unwrap();
        self.task = Some(
            self.runtime
                .spawn(async move { server.serve_client(worker, grant).await }),
        );
        Ok((client, grant))
    }
}

struct Fixture {
    _directory: tempfile::TempDir,
    owner: Arc<std::sync::Mutex<Owner>>,
    available: Arc<std::sync::atomic::AtomicBool>,
    attempts: Arc<AtomicUsize>,
    writer: Arc<crate::DbWriter>,
}

impl Fixture {
    async fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.db");
        let owner = Arc::new(std::sync::Mutex::new(Owner {
            path: path.clone(),
            grants: 0,
            task: None,
            runtime: tokio::runtime::Handle::current(),
        }));
        let available = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let attempts = Arc::new(AtomicUsize::new(0));
        let writer = tokio::task::spawn_blocking({
            let (owner, available, attempts) = (owner.clone(), available.clone(), attempts.clone());
            move || {
                let (stream, grant) = owner.lock().unwrap().replace().unwrap();
                let reconnect: crate::LedgerReconnect = Box::new(move || {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    if !available.load(Ordering::SeqCst) {
                        return Err("no owner".into());
                    }
                    owner.lock().unwrap().replace()
                });
                crate::DbWriter::from_replaceable_ledger_channel(stream, grant, &path, 8, Some(reconnect))
            }
        })
        .await
        .unwrap()
        .unwrap();
        Self {
            _directory: directory,
            owner,
            available,
            attempts,
            writer: Arc::new(writer),
        }
    }

    async fn kill_owner(&self) {
        let task = self.owner.lock().unwrap().task.take().unwrap();
        task.abort();
        let _ = task.await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_event_after_the_owner_died_reaches_its_replacement() {
    let fixture = Fixture::start().await;
    fixture.writer.write_checked(event("before.example")).await.unwrap();
    fixture.writer.flush_checked().await.unwrap();
    fixture.kill_owner().await;

    fixture.writer.write_checked(event("after.example")).await.unwrap();
    fixture.writer.flush_checked().await.unwrap();

    assert_eq!(fixture.attempts.load(Ordering::SeqCst), 1);
}

/// Pacing is for an owner that cannot be replaced. One that worked and died
/// again is replaced at once, or events already passed on go unrecorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replacement_that_worked_is_itself_replaced_at_once() {
    let fixture = Fixture::start().await;
    for round in 1..=20 {
        fixture.kill_owner().await;
        fixture.writer.write_checked(event("recorded.example")).await.unwrap();
        fixture.writer.flush_checked().await.unwrap();
        assert_eq!(fixture.attempts.load(Ordering::SeqCst), round);
    }
}

/// A replacement can vouch only for what it received itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flush_does_not_vouch_for_events_the_dead_owner_held() {
    let fixture = Fixture::start().await;
    fixture.writer.write_checked(event("accepted.example")).await.unwrap();
    fixture.kill_owner().await;

    let error = fixture.writer.flush_checked().await.unwrap_err();
    assert!(error.contains("may be missing"), "{error}");

    fixture.writer.write_checked(event("later.example")).await.unwrap();
    fixture.writer.flush_checked().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_are_refused_until_there_is_an_owner_and_attempts_are_paced() {
    let fixture = Fixture::start().await;
    fixture.available.store(false, Ordering::SeqCst);
    fixture.kill_owner().await;

    let started = std::time::Instant::now();
    let mut refused = 0;
    while started.elapsed() < super::super::RECONNECT_INTERVAL * 3 {
        let error = fixture
            .writer
            .write_checked(event("refused.example"))
            .await
            .unwrap_err();
        assert!(error.contains("no owner"), "{error}");
        refused += 1;
    }
    let attempts = fixture.attempts.load(Ordering::SeqCst);
    assert!(attempts < refused, "{attempts} attempts for {refused} events");

    fixture.available.store(true, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while let Err(error) = fixture.writer.write_checked(event("recovered.example")).await {
        assert!(std::time::Instant::now() < deadline, "{error}");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_without_an_owner_ends() {
    let fixture = Fixture::start().await;
    fixture.available.store(false, Ordering::SeqCst);
    fixture.kill_owner().await;
    fixture
        .writer
        .write_checked(event("refused.example"))
        .await
        .unwrap_err();
    let writer = fixture.writer.clone();
    tokio::task::spawn_blocking(move || writer.shutdown_blocking())
        .await
        .unwrap();
}
