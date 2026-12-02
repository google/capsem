use super::*;
use serde_json::json;
use utoipa::OpenApi;

fn id(value: u8) -> String {
    format!("00000000-0000-4000-8000-{value:012x}")
}
fn submission() -> serde_json::Value {
    json!({
        "request_id": id(1), "reason":"Set up development",
        "specification": {"name":"development", "image":{"reference":"development:stable"},
            "startup":{"script":"printf '%s\\n' 'exact bytes'\n", "timeout_seconds":30},
            "variables":{"WORKFLOW":"private-variable-canary"}}
    })
}

#[test]
fn environment_submissions_roundtrip_selector_intent_without_sensitive_debug() {
    let create: EnvironmentCreateRequest = serde_json::from_value(submission()).unwrap();
    create.validate().unwrap();
    let encoded = serde_json::to_value(&create).unwrap();
    assert_eq!(
        encoded["specification"]["startup"]["script"],
        submission()["specification"]["startup"]["script"]
    );
    assert!(!format!("{create:?}").contains("private-variable-canary"));
    let mut invalid = create;
    invalid.request_id = "private-mistyped-id-canary".into();
    assert!(!format!("{invalid:?}").contains("private-mistyped-id-canary"));
    let mut change = submission();
    change["base_revision_id"] = json!(id(2));
    change["requesting_sandbox"] = json!({"session_id":id(3),"generation":id(4)});
    let change: EnvironmentChangeRequest = serde_json::from_value(change).unwrap();
    change.validate().unwrap();
    assert_eq!(change.requesting_sandbox.unwrap().generation, id(4));
}

#[test]
fn environment_submissions_refuse_forged_authority_resolution_and_invalid_intent() {
    for (path, key, value) in [
        ("", "actor", json!("operator")),
        ("", "environment_id", json!(id(10))),
        ("", "revision_id", json!(id(11))),
        ("specification", "identity", json!({"id":id(12)})),
        (
            "specification.image",
            "resolved_digest",
            json!(format!("sha256:{}", "a".repeat(64))),
        ),
    ] {
        let mut input = submission();
        let node = match path {
            "" => &mut input,
            "specification" => &mut input["specification"],
            _ => &mut input["specification"]["image"],
        };
        node[key] = value;
        assert!(
            serde_json::from_value::<EnvironmentCreateRequest>(input).is_err(),
            "{key}"
        );
    }
    for (field, value) in [
        ("request_id", json!("not-an-id")),
        ("reason", json!(" ")),
        ("reason", json!("x".repeat(capsem_proto::APPROVAL_CONTEXT_BYTES + 1))),
    ] {
        let mut input = submission();
        input[field] = value;
        assert!(serde_json::from_value::<EnvironmentCreateRequest>(input)
            .unwrap()
            .validate()
            .is_err());
    }
    let mut input = submission();
    input["specification"]["plugins"] = json!({"credential_broker":{"mode":"disable"}});
    assert!(serde_json::from_value::<EnvironmentCreateRequest>(input)
        .unwrap()
        .validate()
        .is_err());
    let target = EnvironmentSandboxTarget {
        session_id: id(3),
        generation: "stale-name".into(),
    };
    assert!(target.validate().is_err());
}

#[derive(OpenApi)]
#[openapi(components(schemas(
    EnvironmentCreateRequest,
    EnvironmentChangeRequest,
    EnvironmentMutationResponse,
    EnvironmentRevisionReference,
    capsem_config::environment::EnvironmentDocument,
    crate::requests::RequestResolveRequest
)))]
struct Contract;

fn check_refs(value: &serde_json::Value, schemas: &serde_json::Value) {
    match value {
        serde_json::Value::Object(values) => {
            if let Some(reference) = values.get("$ref").and_then(serde_json::Value::as_str) {
                let name = reference.strip_prefix("#/components/schemas/").unwrap();
                assert!(schemas.get(name).is_some(), "missing DTO schema {name}");
            }
            for value in values.values() {
                check_refs(value, schemas);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                check_refs(value, schemas);
            }
        }
        _ => {}
    }
}
#[test]
fn environment_dto_schemas_collect_complete_selector_and_canonical_graphs() {
    let document = serde_json::to_value(Contract::openapi()).unwrap();
    let schemas = &document["components"]["schemas"];
    check_refs(schemas, schemas);
    assert_eq!(schemas["EnvironmentCreateRequest"]["additionalProperties"], false);
    assert!(schemas
        .as_object()
        .unwrap()
        .keys()
        .any(|name| name.starts_with("EnvironmentSpecification_EnvironmentImageSelection")));
    assert!(schemas
        .as_object()
        .unwrap()
        .keys()
        .any(|name| name.starts_with("EnvironmentSpecification_EnvironmentImage_")));
}

#[test]
fn mutation_response_separates_approved_decision_from_unapplied_effect() {
    let wire = json!({"request_id":id(1), "environment_id":id(2),
        "decision":"approved", "application":"pending", "result":null,
        "application_error":"private-application-diagnostic"});
    let response: EnvironmentMutationResponse = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(response.decision, crate::requests::RequestState::Approved);
    assert_eq!(response.application, crate::requests::RequestApplicationState::Pending);
    assert!(response.result.is_none());
    assert_eq!(serde_json::to_value(&response).unwrap(), wire);
    assert!(!format!("{response:?}").contains("private-application-diagnostic"));
    for (key, value) in [("decision", "applied"), ("application", "approved")] {
        let mut invalid = wire.clone();
        invalid[key] = json!(value);
        assert!(serde_json::from_value::<EnvironmentMutationResponse>(invalid).is_err());
    }
    let mut applied = response;
    applied.application = crate::requests::RequestApplicationState::Applied;
    applied.result = Some(EnvironmentRevisionReference {
        environment_id: id(2),
        revision_id: id(3),
    });
    applied.application_error = None;
    assert_eq!(
        serde_json::from_value::<EnvironmentMutationResponse>(serde_json::to_value(&applied).unwrap()).unwrap(),
        applied
    );
}

#[test]
fn environment_pagination_checks_cursor_and_page_bounds() {
    EnvironmentListQuery::default().validate().unwrap();
    EnvironmentListQuery {
        search: Some("development".into()),
        after: Some(id(1)),
        limit: Some(64),
    }
    .validate()
    .unwrap();
    for input in [
        json!({"limit":0}),
        json!({"limit":65}),
        json!({"after":"wrong cursor"}),
        json!({"search":"invalid\nline"}),
        json!({"search":"a".repeat(capsem_proto::ENVIRONMENT_MAX_NAME_BYTES + 1)}),
    ] {
        assert!(serde_json::from_value::<EnvironmentListQuery>(input)
            .unwrap()
            .validate()
            .is_err());
    }
    assert_eq!(
        EnvironmentRevisionListQuery {
            before: None,
            limit: None
        }
        .validated_limit(),
        Ok(24)
    );
    assert_eq!(
        EnvironmentRevisionListQuery {
            before: Some(1),
            limit: Some(64)
        }
        .validated_limit(),
        Ok(64)
    );
    for input in [json!({"before":0}), json!({"limit":0}), json!({"limit":65})] {
        assert!(serde_json::from_value::<EnvironmentRevisionListQuery>(input)
            .unwrap()
            .validated_limit()
            .is_err());
    }
}

#[test]
fn image_and_archive_mutations_require_the_observed_revision() {
    let mut update = EnvironmentImageUpdateRequest {
        action: EnvironmentImageUpdateAction::UpdateImage,
        request_id: id(1),
        base_revision_id: id(2),
        expected_digest: format!("sha256:{}", "a".repeat(64)),
        expected_version: None,
        reason: "Use the reviewed image".into(),
    };
    update.validate().unwrap();
    update.expected_version = Some("1.2.3".into());
    update.validate().unwrap();
    assert_eq!(EnvironmentChangeIntent::ImageUpdate(update.clone()).request_id(), id(1));
    update.expected_version = Some("latest".into());
    assert!(update.validate().unwrap_err().contains("semantic version"));
    update.expected_version = None;
    update.expected_digest = "latest".into();
    assert!(update.validate().unwrap_err().contains("SHA-256"));
    let mut archive = EnvironmentArchiveRequest {
        action: EnvironmentArchiveAction::Archive,
        request_id: id(1),
        base_revision_id: id(2),
        reason: "Retire the saved environment".into(),
    };
    archive.validate().unwrap();
    archive.base_revision_id = "current".into();
    assert!(archive.validate().unwrap_err().contains("canonical base revision"));
}

#[test]
fn standard_plugin_descriptors_preserve_controls_and_reject_unsupported_field_types() {
    use capsem_config::plugins::{plugin_descriptor, PluginId};
    use capsem_config::SettingValue;

    let descriptor = plugin_descriptor(PluginId::PiiFilter);
    let projected = EnvironmentPluginDescriptor::try_from(descriptor).unwrap();
    assert_eq!(projected.id, descriptor.id);
    assert_eq!(projected.version, descriptor.version);
    assert_eq!(projected.groups, descriptor.groups);
    assert_eq!(projected.directions, descriptor.directions);
    assert_eq!(projected.fields.len(), descriptor.fields.len());
    assert!(projected.fields.iter().any(|field| !field.dependencies.is_empty()));
    for (source, field) in descriptor.fields.iter().zip(&projected.fields) {
        assert_eq!(field.id, source.setting.id);
        assert_eq!(field.widget, source.setting.metadata.widget);
        assert_eq!(field.choices, source.setting.metadata.choices);
        assert_eq!(field.dependencies.len(), source.dependencies.len());
        for (source, dependency) in source.dependencies.iter().zip(&field.dependencies) {
            assert_eq!(dependency.field, source.field);
            assert_eq!(
                dependency.not_equals,
                EnvironmentPluginFieldValue::try_from(&source.not_equals).unwrap()
            );
        }
    }
    assert_eq!(
        EnvironmentPluginFieldValue::try_from(&SettingValue::Bool(true)).unwrap(),
        EnvironmentPluginFieldValue::Toggle(true)
    );
    assert_eq!(
        EnvironmentPluginFieldValue::try_from(&SettingValue::Text("block".into())).unwrap(),
        EnvironmentPluginFieldValue::Text("block".into())
    );
    assert!(EnvironmentPluginFieldValue::try_from(&SettingValue::Number(42)).is_err());
    assert_eq!(
        serde_json::from_value::<EnvironmentPluginDescriptor>(serde_json::to_value(&projected).unwrap()).unwrap(),
        projected
    );
}

#[test]
fn history_and_selected_skill_debug_keep_private_content_out_of_logs() {
    use crate::requests::{RequestDecisionDetails, RequestSummary};

    let private = "private-content-canary";
    let reference = json!({"environment_id":id(2), "revision_id":id(3)});
    let summary = json!({"environment":reference, "timestamp_unix_ms":10, "actor":private, "reason":private,
                         "previous_revision_id":null, "fork_parent":null, "request_id":null, "replayable":true});
    let current: EnvironmentCurrentResponse = serde_json::from_value(json!({
        "document":{
            "identity":{"schema_version":1,"id":id(2),"revision_id":id(3)},
            "specification":{"name":"development","variables":{"WORKFLOW":private}}
        }, "archived":false,"timestamp_unix_ms":10,"actor":private,"reason":private,"request_id":null
    }))
    .unwrap();
    let listing = EnvironmentListSummary {
        name: private.into(),
        description: private.into(),
        image: None,
        timestamp_unix_ms: 10,
    };
    let review: RequestSummary = serde_json::from_value(json!({
        "request_id":id(1), "kind":"environment_change", "environment_id":id(2), "base":reference,
        "source":null,"requester":null,"actor":private,"reason":private,"timestamp_unix_ms":10,
        "expires_at_unix_ms":20,"decision":"pending","application":"pending","result":null
    }))
    .unwrap();
    let detail: EnvironmentRevisionDetailResponse = serde_json::from_value(json!({
        "summary":summary, "availability":"complete", "canonical_toml":private,
        "partial_specification":null, "purged_variables":[]
    }))
    .unwrap();
    let validation = EnvironmentTomlValidationRequest { toml: private.into() };
    let decision = RequestDecisionDetails {
        actor: private.into(),
        reason: private.into(),
        timestamp_unix_ms: 10,
    };
    let selection = json!({"id":"review", "version":"1.0.0", "catalog_reference":"registry.example/skills:stable",
        "resolved_digest":format!("sha256:{}", "0".repeat(64))});
    let metadata = json!({"id":"review", "version":"1.0.0", "name":"Review", "status":"active", "publisher":private,
        "provenance":"fixture", "license":"Apache-2.0", "compatibility":{"min_runtime_contract":1}});
    let files = json!({"SKILL.md":private});
    let skills = json!([{"selection":selection,"metadata":metadata,"availability":"available"}]);
    let list: EnvironmentSkillListResponse = serde_json::from_value(json!({
        "revision":reference,"skills":skills,"discovery_fresh":false,"next_cursor":null
    }))
    .unwrap();
    let vm_list: VmSkillListResponse = serde_json::from_value(json!({
        "vm_id":"vm-1","owner_generation":id(1),"revision":reference,"skills":skills,
        "discovery_fresh":false,"next_cursor":null
    }))
    .unwrap();
    let skill: EnvironmentSkillDetailResponse = serde_json::from_value(json!({
        "revision":reference,"selection":selection,"metadata":metadata,"files":files,"discovery_fresh":false
    }))
    .unwrap();
    let catalog: SkillCatalogDetailResponse = serde_json::from_value(json!({
        "selection":selection,"metadata":metadata,"files":files
    }))
    .unwrap();
    assert_eq!(detail.canonical_toml.as_deref(), Some(private));
    assert_eq!(skill.files["SKILL.md"], private);
    assert_eq!(catalog.files["SKILL.md"], private);
    for (debug, public_field) in [
        (format!("{current:?}"), "revision_id:"),
        (format!("{listing:?}"), "timestamp_unix_ms: 10"),
        (format!("{review:?}"), "decision: Pending"),
        (format!("{detail:?}"), "availability: Complete"),
        (format!("{validation:?}"), "bytes:"),
        (format!("{decision:?}"), "timestamp_unix_ms: 10"),
        (format!("{list:?}"), "skill_count: 1"),
        (format!("{vm_list:?}"), "skill_count: 1"),
        (format!("{skill:?}"), "file_count: 1"),
        (format!("{catalog:?}"), "file_count: 1"),
    ] {
        assert!(debug.contains(public_field));
        assert!(!debug.contains(private));
    }
}
