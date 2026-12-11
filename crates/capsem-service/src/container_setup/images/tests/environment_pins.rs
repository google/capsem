//! Environment pinning consumes the same admitted result as image prefetch.
use super::*;

fn saved_image(reference: &str, selected: char) -> capsem_config::environment::EnvironmentImage {
    capsem_config::environment::EnvironmentImage {
        reference: reference.into(),
        resolved_digest: digest(selected),
        resolved_version: None,
        update_policy: Default::default(),
        auto_update: None,
    }
}

#[tokio::test]
async fn saved_image_selection_retains_catalog_history_and_never_resolves_a_moving_tag() {
    let fx = Fixture::default_policy();
    let mut decision = Decision::new(&fx.state).await.unwrap();
    let selected = decision.resolve_saved(&saved_image("codex-cli", 'a')).await.unwrap();
    assert_eq!(
        selected.pull,
        format!("ghcr.io/google/capsem/codex-cli@{}", digest('a'))
    );
    assert_eq!(
        decision.admit_saved(&selected).await.unwrap().digest().to_string(),
        digest('a')
    );
    assert!(
        fx.pulls().is_empty(),
        "selecting an immutable pin does not pull an image"
    );

    let fx = Fixture::new(grants(&["registry.example"], &["registry.example"]));
    let mut decision = Decision::new(&fx.state).await.unwrap();
    let selected = decision
        .resolve_saved(&saved_image("registry.example/app:moving", 'a'))
        .await
        .unwrap();
    assert_eq!(selected.pull, format!("registry.example/app@{}", digest('a')));
    decision.admit_saved(&selected).await.unwrap();
    assert!(fx.pulls().is_empty());
    assert!(decision
        .resolve_saved(&saved_image(&format!("registry.example/app@{}", digest('b')), 'a'))
        .await
        .is_err());
}

#[tokio::test]
async fn saved_image_selection_refuses_unlisted_incompatible_and_wrong_platform_pins() {
    for (reference, selected) in [
        ("codex-cli", '0'),
        ("codex-cli", 'c'),
        ("elsewhere", 'e'),
        ("unknown", 'a'),
    ] {
        let fx = Fixture::default_policy();
        let mut decision = Decision::new(&fx.state).await.unwrap();
        assert!(
            decision.resolve_saved(&saved_image(reference, selected)).await.is_err(),
            "{reference}:{selected}"
        );
        assert!(fx.pulls().is_empty());
    }
    let fx = Fixture::default_policy();
    let mut decision = Decision::new(&fx.state).await.unwrap();
    let selected = decision
        .resolve_saved(&saved_image("registry.example/app:moving", 'a'))
        .await
        .unwrap();
    assert!(
        decision.admit_saved(&selected).await.is_err(),
        "saved pins do not grant source access"
    );
    assert!(fx.pulls().is_empty());
}

fn request(image: &str) -> ImagePullRequest {
    ImagePullRequest {
        image: image.into(),
        registry: None,
    }
}

#[tokio::test]
async fn environment_image_check_reports_a_verified_candidate_without_advancing_the_revision() {
    use axum::http::Method;

    let fx = Fixture::default_policy();
    let initial_catalog = {
        let mut catalog = fx.catalog.lock().unwrap();
        let full = catalog.clone().unwrap();
        catalog.as_mut().unwrap()["entries"]["codex-cli"]["versions"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        full
    };
    let (status, body) = fx
        .call(
            axum::http::Method::POST,
            "/environments/create",
            Some(json!({
                "request_id": "00000000-0000-4000-8000-000000000100",
                "specification": {"name": "development", "image": {"reference": "codex-cli"}},
                "reason": "verify update under a changed catalog"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result: capsem_api::EnvironmentMutationResponse = serde_json::from_value(body).unwrap();
    let before = result.result.unwrap();
    let pull = || Some(json!({"image": "codex-cli"}));
    let (status, original) = fx.call(Method::POST, "/images/pull?refresh=true", pull()).await;
    assert_eq!(status, StatusCode::OK, "{original}");
    assert_eq!(
        original["resolved"],
        format!("ghcr.io/google/capsem/codex-cli@{}", digest('a'))
    );

    *fx.catalog.lock().unwrap() = Some(initial_catalog);
    let (status, offer) = fx.call(Method::POST, "/images/pull?refresh=true", pull()).await;
    assert_eq!(status, StatusCode::OK, "{offer}");
    assert_eq!(offer["image"], "codex-cli");
    assert_eq!(
        offer["resolved"],
        format!("ghcr.io/google/capsem/codex-cli@{}", digest('b'))
    );
    *fx.catalog.lock().unwrap() = None;
    let pull_count = fx.pulls().len();
    let (status, unavailable) = fx.call(Method::POST, "/images/pull?refresh=true", pull()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{unavailable}");
    assert_eq!(fx.pulls().len(), pull_count);

    let current = fx
        .state
        .environments
        .load_current(&before.environment_id)
        .await
        .unwrap();
    assert_eq!(current.document.identity.revision_id, before.revision_id);
    assert_eq!(
        current.document.specification.image.unwrap().resolved_digest,
        digest('a')
    );
}

#[tokio::test]
async fn pinned_environment_images_skip_update_resolution() {
    use capsem_config::environment::EnvironmentImageUpdatePolicy;
    let fx = Fixture::default_policy();
    let mut catalog_image = saved_image("codex-cli", 'a');
    catalog_image.update_policy = EnvironmentImageUpdatePolicy::Pinned;
    let digest_ref = format!("ghcr.io/google/capsem/codex-cli@{}", digest('a'));
    for image in [catalog_image, saved_image(&digest_ref, 'a')] {
        assert!(available_update(&fx.state, &image).await.unwrap().is_none());
    }
    assert!(fx.pulls().is_empty());
    assert!(fx.catalog_reads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn automatic_update_fetches_only_a_newer_version_from_the_approved_repository_within_the_ceiling() {
    use capsem_config::environment::{EnvironmentImageUpdateConstraint, EnvironmentImageUpdatePolicy};
    let fx = Fixture::default_policy();
    let mut image = saved_image("codex-cli", 'b');
    image.update_policy = EnvironmentImageUpdatePolicy::Auto;
    image.resolved_version = Some("1.4.2".into());
    assert!(automatic_update(&fx.state, &image).await.unwrap().is_none());
    assert!(fx.catalog_reads.lock().unwrap().is_empty());

    let repository = "ghcr.io/google/capsem/codex-cli";
    image.auto_update = Some(EnvironmentImageUpdateConstraint {
        repository: repository.into(),
        max_version: "1.5.0".into(),
    });
    {
        let mut catalog = fx.catalog.lock().unwrap();
        let versions = catalog.as_mut().unwrap()["entries"]["codex-cli"]["versions"]
            .as_array_mut()
            .unwrap();
        let template = versions[1].clone();
        for (selected, version, source) in [
            ('1', "1.3.0", repository),
            ('2', "1.5.0", repository),
            ('3', "1.5.1", repository),
            ('4', "1.5.0", "ghcr.io/google/capsem/another"),
            ('5', "1.4.2+rebuilt", repository),
        ] {
            let mut candidate = template.clone();
            candidate["image"] = json!(format!("{source}@{}", digest(selected)));
            candidate["version"] = json!(version);
            versions.push(candidate);
        }
        drop(catalog);
    }
    let admitted = automatic_update(&fx.state, &image).await.unwrap().unwrap();
    assert_eq!(admitted.resolved_digest, digest('2'));
    assert_eq!(admitted.resolved_version.as_deref(), Some("1.5.0"));
    assert_eq!(admitted.auto_update, image.auto_update);
    assert_eq!(fx.pulls(), [format!("{repository}@{}", digest('2'))]);
    assert!(automatic_update(&fx.state, &admitted).await.unwrap().is_none());
    assert_eq!(fx.pulls().len(), 1);
}

#[tokio::test]
async fn operator_image_update_commits_only_the_reviewed_image_identity_and_replays_the_receipt() {
    use axum::http::Method;
    let fx = Fixture::default_policy();
    fx.catalog.lock().unwrap().as_mut().unwrap()["entries"]["codex-cli"]["versions"][1]["version"] = json!("1.4.2");
    let (status, body) = fx
        .call(
            Method::POST,
            "/environments/create",
            Some(json!({
                "request_id": "00000000-0000-4000-8000-000000000100",
                "specification": {"name": "development", "image": {"reference": "codex-cli"}},
                "reason": "create a pinned workload"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result: capsem_api::EnvironmentMutationResponse = serde_json::from_value(body).unwrap();
    let original = result.result.unwrap();
    let (status, ordinary) = fx
        .call(Method::POST, "/images/pull", Some(json!({"image": "codex-cli"})))
        .await;
    assert_eq!(status, StatusCode::OK, "{ordinary}");
    assert_eq!(
        ordinary["resolved"],
        format!("ghcr.io/google/capsem/codex-cli@{}", digest('b'))
    );
    assert!(ordinary.get("resolved_version").is_none());
    {
        let mut catalog = fx.catalog.lock().unwrap();
        let versions = catalog.as_mut().unwrap()["entries"]["codex-cli"]["versions"]
            .as_array_mut()
            .unwrap();
        let mut version = versions[1].clone();
        version["image"] = json!(format!("ghcr.io/google/capsem/codex-cli@{}", digest('8')));
        version["version"] = json!("1.5.0");
        versions.push(version);
        drop(catalog);
    }
    let changes = format!("/environments/{}/changes", original.environment_id);
    let (status, review) = fx
        .call(
            Method::POST,
            "/images/pull?refresh=true",
            Some(json!({"image": "codex-cli"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{review}");
    assert_eq!(
        review["resolved"],
        format!("ghcr.io/google/capsem/codex-cli@{}", digest('8'))
    );
    assert_eq!(review["resolved_version"], "1.5.0");
    let update_request = |suffix, selected, version| {
        json!({
            "action": "update_image",
            "request_id": format!("00000000-0000-4000-8000-000000000{suffix}"),
            "base_revision_id": original.revision_id,
            "expected_digest": digest(selected),
            "expected_version": version,
            "reason": "approve the reviewed workload update"
        })
    };
    let (status, stale) = fx
        .call(Method::POST, &changes, Some(update_request("101", '7', "1.5.0")))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    let (status, stale) = fx
        .call(Method::POST, &changes, Some(update_request("102", '8', "1.5.1")))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    let before = fx
        .state
        .environments
        .load_current(&original.environment_id)
        .await
        .unwrap();
    assert_eq!(before.document.identity.revision_id, original.revision_id);
    let mut expected = before.document.specification;
    assert_eq!(expected.image.as_ref().unwrap().resolved_digest, digest('b'));
    assert_eq!(
        expected.image.as_ref().unwrap().resolved_version.as_deref(),
        Some("1.4.2")
    );
    expected.image.as_mut().unwrap().resolved_digest = digest('8');
    expected.image.as_mut().unwrap().resolved_version = Some("1.5.0".into());

    let intent = update_request("103", '8', "1.5.0");
    let (status, body) = fx.call(Method::POST, &changes, Some(intent.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["decision"], "approved");
    assert_eq!(body["application"], "applied");
    assert_ne!(body["result"]["revision_id"], original.revision_id);
    let current = fx
        .state
        .environments
        .load_current(&original.environment_id)
        .await
        .unwrap();
    assert_eq!(current.document.identity.revision_id, body["result"]["revision_id"]);
    assert!(current.document.specification == expected);

    *fx.catalog.lock().unwrap() = None;
    let pull_count = fx.pulls().len();
    assert_eq!(fx.call(Method::POST, &changes, Some(intent)).await, (status, body));
    assert_eq!(fx.pulls().len(), pull_count);
    let (status, stale) = fx
        .call(Method::POST, &changes, Some(update_request("103", '8', "1.5.1")))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    assert_eq!(fx.pulls().len(), pull_count);
}

#[tokio::test]
async fn native_pin_preserves_image_index_identity_separately_from_platform_manifest() {
    let fx = Fixture::default_policy();
    let admitted = pull_image(&fx.state, request("codex-cli")).await.unwrap();
    assert_eq!(admitted.resolved.digest().to_string(), digest('b'));
    assert_eq!(admitted.platform_digest, digest('7'));
    assert_eq!(
        fx.pulls(),
        vec![format!("ghcr.io/google/capsem/codex-cli@{}", digest('b'))]
    );
    assert_eq!(*fx.fetches.lock().unwrap(), vec![ImageFetch::Fresh]);

    let fx = Fixture::new(grants(&["registry.example"], &["registry.example"]));
    let admitted = pull_image(&fx.state, request("registry.example/app:moving"))
        .await
        .unwrap();
    assert_eq!(admitted.resolved.digest().to_string(), digest('f'));
    assert_eq!(admitted.platform_digest, digest('7'));
    assert!(admitted.resolved_version.is_none());
}

#[tokio::test]
async fn native_pin_refuses_source_before_pull_and_unlisted_digest_before_filesystem() {
    let fx = Fixture::default_policy();
    let error = pull_image(&fx.state, request("registry.example/app:moving"))
        .await
        .err()
        .unwrap();
    assert_eq!(error.status, StatusCode::FORBIDDEN);
    assert!(fx.pulls().is_empty());
    let error = pull_image(
        &fx.state,
        request(&format!("ghcr.io/google/capsem/codex-cli@{}", digest('0'))),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.status, StatusCode::FORBIDDEN);
    assert_eq!(fx.pulls().len(), 1);
    assert!(fx.roots.lock().unwrap().is_empty());
}

#[tokio::test]
async fn native_pin_cannot_skip_a_required_published_filesystem() {
    let fx = Fixture::default_policy();
    fx.catalog.lock().unwrap().as_mut().unwrap()["entries"]["codex-cli"]["versions"][1]["erofs"] =
        json!({host(): digest('8')});
    let error = pull_image(&fx.state, request("codex-cli")).await.err().unwrap();
    assert_eq!(error.status, StatusCode::BAD_GATEWAY);
    assert_eq!(fx.roots.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn native_pin_keeps_the_shared_operation_deadline() {
    let fx = Fixture::default_policy();
    *fx.pull_delay.lock().unwrap() = std::time::Duration::from_secs(capsem_api::IMAGE_PULL_TIMEOUT_SECS + 1);
    let started = fx.pull_started.clone();
    let state = fx.state.clone();
    let task = tokio::spawn(async move { pull_image(&state, request("codex-cli")).await });
    started.notified().await;
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(capsem_api::IMAGE_PULL_TIMEOUT_SECS)).await;
    tokio::time::resume();
    let error = task.await.unwrap().err().unwrap();
    assert_eq!(error.status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(error.body.timeout_secs, Some(capsem_api::IMAGE_PULL_TIMEOUT_SECS));
    assert!(fx.roots.lock().unwrap().is_empty());
}

#[tokio::test]
async fn operator_creation_freezes_the_native_image_pin_and_never_refreshes_on_retry() {
    let fx = Fixture::default_policy();
    let intent = json!({"request_id":"00000000-0000-4000-8000-000000000100", "specification":{"name":"development","image":{"reference":"codex-cli"}}, "reason":"create with a verified image"});
    let (status, body) = fx
        .call(axum::http::Method::POST, "/environments/create", Some(intent.clone()))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result: capsem_api::EnvironmentMutationResponse = serde_json::from_value(body.clone()).unwrap();
    let current = fx
        .state
        .environments
        .load_current(&result.environment_id)
        .await
        .unwrap();
    assert_eq!(
        current.document.specification.image.unwrap().resolved_digest,
        digest('b')
    );
    assert_eq!(fx.pulls().len(), 1);
    // Neither a newer tag nor loss of source access can change a committed retry.
    *fx.catalog.lock().unwrap() = None;
    let (status, repeat) = fx
        .call(axum::http::Method::POST, "/environments/create", Some(intent))
        .await;
    assert_eq!(status, StatusCode::OK, "{repeat}");
    assert_eq!(repeat, body);
    assert_eq!(fx.pulls().len(), 1);
}

#[tokio::test]
async fn operator_creation_preserves_native_source_policy_refusal() {
    let fx = Fixture::default_policy();
    let intent = json!({"request_id":"00000000-0000-4000-8000-000000000100", "specification":{"name":"development","image":{"reference":"registry.example/app:stable"}}, "reason":"test source policy"});
    let (status, _) = fx
        .call(axum::http::Method::POST, "/environments/create", Some(intent))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(fx.pulls().is_empty());
    assert!(fx
        .state
        .host_ledger
        .environment_request_snapshot("00000000-0000-4000-8000-000000000100")
        .await
        .unwrap()
        .is_none());
}
