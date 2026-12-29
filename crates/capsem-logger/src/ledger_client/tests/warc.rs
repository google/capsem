use super::*;
use crate::ledger_protocol::LedgerResponse;

/// A loaded machine can leave the worker silent for longer than an abandoned
/// export may hold the channel. The two waits are different: only the second
/// is a caller's fault.
#[tokio::test]
async fn a_slow_worker_is_not_mistaken_for_an_unread_export() {
    let authority = LedgerChannelGrant::new(GENERATION, 2, LedgerClientRole::Reader).unwrap();
    let (client, worker) = std::os::unix::net::UnixStream::pair().unwrap();
    let worker = tokio::spawn(async move {
        let (sender, receiver) =
            ipc_channel::channel_from_std::<LedgerServerMessage, LedgerClientMessage>(worker).unwrap();
        let LedgerClientMessage::Hello { hello } = receiver.recv().await.unwrap() else {
            panic!("hello")
        };
        authority.validate_hello(&hello).unwrap();
        sender
            .send(LedgerServerMessage::Welcome {
                welcome: capsem_proto::ledger::LedgerWelcome::for_grant(&authority),
            })
            .await
            .unwrap();
        let LedgerClientMessage::Request { request } = receiver.recv().await.unwrap() else {
            panic!("export")
        };
        assert!(matches!(request.operation(), LedgerCommand::ExportWarc));
        tokio::time::sleep(CONSUMER_TIMEOUT * 3).await;
        for reply in [
            LedgerReply::WarcChunk {
                offset: 0,
                bytes: b"warc".to_vec(),
            },
            LedgerReply::WarcComplete {
                summary: LedgerExportSummary {
                    records: 1,
                    bytes_written: 4,
                    skipped_count: 0,
                    skipped_by_reason: BTreeMap::new(),
                },
            },
        ] {
            let response = LedgerResponse::success(request.request_id(), reply).unwrap();
            sender.send(LedgerServerMessage::Response { response }).await.unwrap();
        }
    });
    let client = LedgerClient::connect(client, authority, PathBuf::from("/unused/session.db"))
        .await
        .unwrap();

    let mut export = client.export_warc().await.unwrap();
    assert_eq!(export.next_chunk().await.unwrap().unwrap(), b"warc");
    assert_eq!(export.finish().await.unwrap().bytes_written, 4);
    drop(client);
    worker.await.unwrap();
}
