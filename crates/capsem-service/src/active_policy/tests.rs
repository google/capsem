use super::*;
use crate::tests::{
    insert_fake_instance_with_session_dir, install_empty_settings_env, make_asset_state, SETTINGS_ENV_LOCK,
};

#[tokio::test]
async fn a_prepared_reload_cannot_be_delivered_to_a_replacement_generation() {
    let _env = SETTINGS_ENV_LOCK.lock().await;
    let directory = tempfile::tempdir().unwrap();
    let (_settings, _, _) = install_empty_settings_env(&directory);
    let state = make_asset_state(directory.path().join("assets"));
    let session = directory.path().join("session");
    let id = "policy-replacement";
    insert_fake_instance_with_session_dir(&state, id, std::process::id(), session.clone());
    let mutation = state.policy_mutation.begin().await;
    let published = state.off_worker(|state| state.refresh_active_policies()).await.unwrap();
    let original = published[0].1.as_ref().unwrap().0.generation();
    insert_fake_instance_with_session_dir(&state, id, std::process::id(), session);
    let replacement = state.instances.lock().unwrap()[id].generation;
    assert_ne!(original, replacement);

    assert_eq!(
        reload_refreshed_owners(&state, &mutation, published).await,
        ["policy-replacement: VM owner changed during IPC admission"]
    );
}
