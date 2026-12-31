use super::*;

/// Wait for the job's own terminal transition without taking its handle, so
/// the test also sees whether the job gave its slot back.
async fn terminal(broker: &ConnectionBroker, id: &str) -> api::AuthorizationTransaction {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let transaction = broker.authorization(id).await.unwrap();
            if transaction.state != api::TransactionState::Pending {
                return transaction;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

fn reconnect(id: &str) -> api::AuthorizeGoogleRequest {
    let mut value = consent();
    value.reconnect_connection_id = Some(id.to_owned());
    value
}

async fn enroll(broker: &ConnectionBroker, provider: &Provider, connection: GoogleConnection) -> String {
    let sender = provider.queue();
    let started = broker.authorize(consent()).await.unwrap();
    sender.send(connection).unwrap();
    terminal(broker, &started.transaction.id).await.connection_id.unwrap()
}

#[tokio::test]
async fn reconnecting_with_another_account_keeps_the_original_and_frees_its_slot() {
    let (_original_fixture, original) = verified().await;
    let (_other_fixture, other) = verified().await;
    let provider = Arc::new(Provider::default());
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("private/broker.json");
    let broker = ConnectionBroker::open(
        BrokerStorage::File {
            path: path.clone(),
            max_bytes: 65536,
        },
        vec![profile(Arc::clone(&provider))],
        authority(),
        limits(),
    )
    .await
    .unwrap();
    let id = enroll(&broker, &provider, original.clone()).await;
    let session = binding();
    let grant = broker
        .create_grant(session, grant_request(session, id.clone()), |_, _| true)
        .await
        .unwrap();

    let sender = provider.queue();
    let started = broker.authorize(reconnect(&id)).await.unwrap();
    assert_eq!(
        broker.authorize(reconnect(&id)).await.unwrap_err(),
        api::CredentialErrorCode::RequestConflict,
        "one reconnect of a connection at a time"
    );
    sender.send(other.clone()).unwrap();
    let rejected = terminal(&broker, &started.transaction.id).await;
    assert_eq!(rejected.state, api::TransactionState::Failed);
    assert_eq!(rejected.error_code, Some(api::CredentialErrorCode::RequestConflict));
    assert_eq!(rejected.connection_id, None);

    // The account that was approved keeps working; the other gets no authority.
    assert_eq!(original.status().state, crate::GoogleConnectionState::Connected);
    assert_eq!(
        broker.connection(&id).await.unwrap().state,
        api::ConnectionState::Connected
    );
    let kept = broker.grants(session, |_, _| true).await.unwrap();
    assert_eq!(kept.grants.len(), 1);
    assert_eq!(kept.grants[0].id, grant.id);
    assert_eq!(kept.grants[0].state, api::GrantState::Active);
    tokio::time::timeout(Duration::from_secs(10), async {
        while other.status().state == crate::GoogleConnectionState::Connected {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the rejected account is disconnected");

    // The outcome survives a restart as what it was, and retention reclaims it.
    let saved: Snapshot = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let saved = saved
        .transactions
        .iter()
        .find(|record| record.transaction.id == started.transaction.id)
        .unwrap();
    assert_eq!(saved.transaction, rejected);
    let future = SystemTime::now() + limits().retention_lifetime + Duration::from_secs(1);
    assert_eq!(broker.prune_at(future).await.unwrap().transactions, 2);
    assert_eq!(
        broker.authorization(&started.transaction.id).await.unwrap_err(),
        api::CredentialErrorCode::TransactionExpired
    );
}

#[tokio::test]
async fn an_account_whose_enrollment_cannot_be_saved_is_retired_not_connected() {
    let (_fixture, connection) = verified().await;
    let provider = Arc::new(Provider::default());
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("private/broker.json");
    let broker = ConnectionBroker::open(
        BrokerStorage::File {
            path: path.clone(),
            max_bytes: 65536,
        },
        vec![profile(Arc::clone(&provider))],
        authority(),
        limits(),
    )
    .await
    .unwrap();
    let sender = provider.queue();
    let started = broker.authorize(consent()).await.unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    sender.send(connection.clone()).unwrap();
    let failed = terminal(&broker, &started.transaction.id).await;
    assert_eq!(failed.state, api::TransactionState::Failed);
    assert_eq!(failed.error_code, Some(api::CredentialErrorCode::StorageCommitFailed));
    tokio::time::timeout(Duration::from_secs(10), async {
        while connection.status().state == crate::GoogleConnectionState::Connected {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("an unsaved account is disconnected");
    let listed = broker.list().await.unwrap().connections;
    assert_eq!(listed.len(), 1);
    assert_ne!(listed[0].state, api::ConnectionState::Connected);
    let session = binding();
    broker
        .create_grant(session, grant_request(session, listed[0].id.clone()), |_, _| true)
        .await
        .expect_err("no session may use an account that was never saved");
    assert_eq!(
        broker.authorize(reconnect(&listed[0].id)).await.unwrap_err(),
        api::CredentialErrorCode::RequestConflict
    );
}

#[tokio::test]
async fn pending_enrollments_count_against_the_connection_limit() {
    let (_fixture, connection) = verified().await;
    let provider = Arc::new(Provider::default());
    let mut bounds = limits();
    bounds.max_connections = 2;
    let broker = ConnectionBroker::open(
        BrokerStorage::Memory,
        vec![profile(Arc::clone(&provider))],
        authority(),
        bounds,
    )
    .await
    .unwrap();
    let id = enroll(&broker, &provider, connection).await;
    let _pending = provider.queue();
    let pending = broker.authorize(consent()).await.unwrap();
    assert_eq!(
        broker.authorize(consent()).await.unwrap_err(),
        api::CredentialErrorCode::StorageUnavailable,
        "a pending sign-in already holds the last connection"
    );
    // Reconnecting adds no connection, so the limit does not block it.
    let _reconnecting = provider.queue();
    broker.authorize(reconnect(&id)).await.unwrap();
    broker.cancel_authorization(&pending.transaction.id).await.unwrap();
    let _next = provider.queue();
    broker.authorize(consent()).await.unwrap();
}
