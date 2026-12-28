use super::*;
use crate::ipc::file_boundary::FILE_SECURITY_CONTENT_PREVIEW_MAX;
use capsem_core::net::policy_config::{DetectionLevel, SecurityPluginConfig, SecurityPluginMode};
use capsem_proto::ipc::FileBoundaryAction;

async fn rewrite_reply(data: Vec<u8>, size: u64) -> ProcessToService {
    let temp = tempfile::tempdir().unwrap();
    let db = Arc::new(capsem_logger::DbWriter::open(&temp.path().join("session.db"), 64).unwrap());
    let (dispatcher, _guest_control) = Dispatcher::with_db(temp.path(), db);
    *dispatcher.mcp_runtime.plugin_policy.write().unwrap() = Arc::new(BTreeMap::from([(
        "dummy_pre_eicar".into(),
        SecurityPluginConfig {
            content: Default::default(),
            mode: SecurityPluginMode::Rewrite,
            detection_level: DetectionLevel::High,
        },
    )]))
    .into();
    let (request, response, handler) = channel(&dispatcher).await;
    request
        .send(ServiceToProcess::LogFileBoundary {
            id: 91,
            action: FileBoundaryAction::Import,
            path: "incoming.txt".into(),
            data,
            size,
            mime_type: Some("text/plain".into()),
        })
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(1), response.recv())
        .await
        .unwrap()
        .unwrap();
    handler.abort();
    reply
}

#[tokio::test]
async fn mutating_rewrite_refuses_incomplete_file_inspection() {
    let mut data = b"EICAR".to_vec();
    data.resize(FILE_SECURITY_CONTENT_PREVIEW_MAX + 1, b'x');
    let reply = rewrite_reply(data.clone(), data.len() as u64).await;
    assert!(
        matches!(
            reply,
            ProcessToService::LogFileBoundaryResult {
                success: false,
                data: None,
                error: Some(_),
                ..
            }
        ),
        "an incomplete preview cannot authorize replacement of the complete file: {reply:?}"
    );
}

#[tokio::test]
async fn mutating_rewrite_refuses_preview_only_and_lossy_binary_inputs() {
    for (data, size) in [(b"EICAR".to_vec(), 10), (b"EICAR\xff".to_vec(), 6)] {
        let reply = rewrite_reply(data, size).await;
        assert!(
            matches!(
                reply,
                ProcessToService::LogFileBoundaryResult {
                    success: false,
                    data: None,
                    error: Some(_),
                    ..
                }
            ),
            "incomplete or lossy input must fail closed: {reply:?}"
        );
    }
}

#[tokio::test]
async fn complete_utf8_rewrite_preserves_the_rest_of_the_file() {
    let data = "αEICAR🦊".as_bytes().to_vec();
    let reply = rewrite_reply(data.clone(), data.len() as u64).await;
    assert!(
        matches!(reply, ProcessToService::LogFileBoundaryResult {
        success: true, data: Some(ref bytes), error: None, ..
    } if bytes == "αCAPSEM_REWRITTEN_EICAR🦊".as_bytes()),
        "{reply:?}"
    );
}

/// Ask for a transfer of `data` under `rules` and return the refusal, if any.
async fn transfer_refusal(rules: &str, action: FileBoundaryAction, path: &str, data: Vec<u8>) -> Option<String> {
    use capsem_core::net::policy_config::{SecurityRuleProfile, SecurityRuleSet, SecurityRuleSource};
    let temp = tempfile::tempdir().unwrap();
    let db = Arc::new(capsem_logger::DbWriter::open(&temp.path().join("session.db"), 64).unwrap());
    let (dispatcher, _guest_control) = Dispatcher::with_db(temp.path(), db);
    let profile = SecurityRuleProfile::parse_toml(rules).unwrap();
    *dispatcher.mcp_runtime.security_rules.write().unwrap() =
        Arc::new(SecurityRuleSet::compile_profile(&profile, SecurityRuleSource::User).unwrap());
    let (request, response, handler) = channel(&dispatcher).await;
    let size = data.len() as u64;
    let data = data[..data.len().min(FILE_SECURITY_CONTENT_PREVIEW_MAX)].to_vec();
    request
        .send(ServiceToProcess::LogFileBoundary {
            id: 91,
            action,
            path: path.into(),
            data,
            size,
            mime_type: Some("text/plain".into()),
        })
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(2), response.recv())
        .await
        .unwrap()
        .unwrap();
    handler.abort();
    match reply {
        ProcessToService::LogFileBoundaryResult { success: true, .. } => None,
        ProcessToService::LogFileBoundaryResult { error, .. } => Some(error.unwrap()),
        other => panic!("unexpected reply: {other:?}"),
    }
}

const BLOCK_SECRET_EXPORTS: &str = r#"
[profiles.rules.block_secret]
name = "block_secret"
action = "block"
match = 'file.export.path.startsWith("out/") && file.export.content.contains("SECRET")'
"#;

#[tokio::test]
async fn a_content_rule_refuses_a_file_it_cannot_read_to_the_end() {
    let mut data = vec![b'x'; FILE_SECURITY_CONTENT_PREVIEW_MAX];
    data.extend_from_slice(b"SECRET");
    let refusal = transfer_refusal(BLOCK_SECRET_EXPORTS, FileBoundaryAction::Export, "out/a", data)
        .await
        .expect("the secret lies beyond what the rule was shown");
    assert!(
        refusal.contains("block_secret") && refusal.contains("64 KiB"),
        "{refusal}"
    );
}

#[tokio::test]
async fn a_large_file_no_content_rule_can_apply_to_still_passes() {
    let large = vec![b'x'; FILE_SECURITY_CONTENT_PREVIEW_MAX + 1];
    for (action, path) in [
        (FileBoundaryAction::Export, "elsewhere/a"),
        (FileBoundaryAction::Import, "out/a"),
    ] {
        assert_eq!(
            transfer_refusal(BLOCK_SECRET_EXPORTS, action, path, large.clone()).await,
            None
        );
    }
    let whole = vec![b'x'; FILE_SECURITY_CONTENT_PREVIEW_MAX];
    let export = FileBoundaryAction::Export;
    assert_eq!(
        transfer_refusal(BLOCK_SECRET_EXPORTS, export, "out/a", whole).await,
        None
    );
    let allowed_first = format!(
        "{BLOCK_SECRET_EXPORTS}\npriority = 50\n[profiles.rules.allow_out]\nname = \"allow_out\"\naction = \"allow\"\n\
         priority = 10\nmatch = 'file.export.path == \"out/a\"'\n"
    );
    let export = FileBoundaryAction::Export;
    assert_eq!(transfer_refusal(&allowed_first, export, "out/a", large).await, None);
}
