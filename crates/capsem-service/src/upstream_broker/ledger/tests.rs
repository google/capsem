use super::*;
use crate::instance::WorkerAuthority;
use crate::ledger_worker::tests::fake_binary;

struct Fixture {
    directory: tempfile::TempDir,
    workers: Arc<LedgerWorkers>,
    authority: WorkerAuthority,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let workers = Arc::new(LedgerWorkers::new(fake_binary(directory.path(), "normal"), None));
        Self {
            directory,
            workers,
            authority: WorkerAuthority::default(),
        }
    }

    async fn acquire(&self, source: &mut LedgerSource) -> Result<LedgerClient, UpstreamGrantDenial> {
        source.acquire(&self.authority.grant()).await.unwrap()
    }
}

#[tokio::test]
async fn a_worker_gets_another_channel_only_when_its_ledger_is_gone() {
    let fixture = Fixture::new();
    let mut source = LedgerSource::vm_owner(Arc::clone(&fixture.workers), "vm", fixture.directory.path());
    let first = fixture.acquire(&mut source).await.unwrap();

    let refused = fixture.acquire(&mut source).await.unwrap_err();
    assert_eq!(refused, UpstreamGrantDenial::InvalidResource);

    fixture.workers.shutdown("vm").await.unwrap();
    let second = fixture.acquire(&mut source).await.unwrap();
    assert_eq!(second.grant().role(), LedgerClientRole::VmOwner);
    assert_ne!(first.grant().generation(), second.grant().generation());
    fixture.workers.shutdown("vm").await.unwrap();
}

#[tokio::test]
async fn the_proxy_and_the_owner_do_not_take_each_others_place() {
    let fixture = Fixture::new();
    let mut owner = LedgerSource::vm_owner(Arc::clone(&fixture.workers), "vm", fixture.directory.path());
    let mut proxy = LedgerSource::proxy(Arc::clone(&fixture.workers), "vm", fixture.directory.path());
    let _owner = fixture.acquire(&mut owner).await.unwrap();

    let held = fixture.acquire(&mut proxy).await.unwrap();
    assert_eq!(held.grant().role(), LedgerClientRole::Proxy);
    let refused = fixture.acquire(&mut proxy).await.unwrap_err();
    assert_eq!(refused, UpstreamGrantDenial::InvalidResource);
    fixture.workers.shutdown("vm").await.unwrap();
}

#[tokio::test]
async fn a_retired_session_gets_no_new_ledger() {
    let fixture = Fixture::new();
    let mut source = LedgerSource::vm_owner(Arc::clone(&fixture.workers), "vm", fixture.directory.path());
    drop(fixture.acquire(&mut source).await.unwrap());
    fixture.workers.shutdown("vm").await.unwrap();
    let grant = fixture.authority.grant();
    fixture.authority.revoke();

    let refused = source.acquire(&grant).await.unwrap().unwrap_err();

    assert_eq!(refused, UpstreamGrantDenial::Revoked);
    assert!(!fixture.workers.has_client("vm", LedgerClientRole::VmOwner).await);
}
