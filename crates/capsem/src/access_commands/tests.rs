use super::*;
use crate::client::tests::fake_service::FakeService;
use crate::{Cli, Commands};
use clap::Parser;
use serde_json::json;

const ENVIRONMENT: &str = "00000000-0000-4000-8000-000000000001";
const OTHER: &str = "00000000-0000-4000-8000-000000000002";
const SESSION: &str = "00000000-0000-4000-8000-0000000000a1";
const GENERATION: &str = "00000000-0000-4000-8000-0000000000a2";

fn parse(argv: &[&str]) -> Result<GrantArgs, clap::Error> {
    let argv = ["capsem", "access", "grant"].iter().chain(argv).copied();
    match Cli::try_parse_from(argv)?.command.unwrap() {
        Commands::Access(AccessCommands::Grant(args)) => Ok(args),
        _ => panic!("expected access grant"),
    }
}

fn environment(id: &str, name: &str, archived: bool) -> serde_json::Value {
    json!({
        "environment": {"environment_id": id, "revision_id": "00000000-0000-4000-8000-00000000000f"},
        "archived": archived, "instance_count": 0,
        "summary": {"name": name, "description": "", "image": null, "timestamp_unix_ms": 1},
    })
}

fn listed(items: Vec<serde_json::Value>) -> Vec<EnvironmentListItem> {
    serde_json::from_value(items.into()).unwrap()
}

#[test]
fn a_grant_names_its_scope_and_a_bounded_lifetime() {
    assert_eq!(parse(&["dev"]).unwrap().expires_in, 8 * 3600);
    for (value, seconds) in [("90s", 90), ("30m", 1800), ("24h", 86_400)] {
        assert_eq!(parse(&["dev", "--expires-in", value]).unwrap().expires_in, seconds);
    }
    for value in ["0h", "25h", "8", "h", "-1h", "1d", "99999999999h", "1h30m"] {
        assert!(parse(&["dev", &format!("--expires-in={value}")]).is_err(), "{value}");
    }
    assert!(parse(&[]).is_err(), "access without a target");
    assert!(parse(&["--session", "work"]).unwrap().environments.is_empty());
    assert!(parse(&["dev", "--allow", "approve"]).is_err());
    assert_eq!(
        parse(&["dev", "--allow", "inspect,launch"]).unwrap().allow,
        [Operation::Inspect, Operation::Launch]
    );
    for argv in [["access", "revoke", "not-an-id"], ["access", "list", "extra"]] {
        assert!(Cli::try_parse_from(["capsem"].iter().chain(&argv)).is_err(), "{argv:?}");
    }
}

#[test]
fn an_environment_is_selected_by_exact_id_or_one_live_name() {
    let list = listed(vec![
        environment(ENVIRONMENT, "Development", false),
        environment(OTHER, "retired", true),
    ]);
    for typed in ["development", ENVIRONMENT] {
        assert_eq!(select_environment(typed, &list).unwrap(), ENVIRONMENT);
    }
    for typed in ["dev", "retired", OTHER, ""] {
        assert!(select_environment(typed, &list).is_err(), "{typed}");
    }
    let twice = listed(vec![
        environment(ENVIRONMENT, "dev", false),
        environment(OTHER, "dev", false),
    ]);
    assert!(select_environment("dev", &twice)
        .unwrap_err()
        .to_string()
        .contains("use its ID"));
}

#[test]
fn default_operations_match_what_the_scope_can_reach() {
    let all = scope(&[], vec![ENVIRONMENT.into()], vec![]).unwrap();
    assert_eq!(all.operations().len(), 7);
    let session = AgentSessionScope::new(SESSION.into(), GENERATION.into()).unwrap();
    let bound = scope(&[], vec![], vec![session]).unwrap();
    assert!(!bound.permits(AgentOperation::Launch) && !bound.permits(AgentOperation::ManageOwnedSessions));
    assert!(bound.permits(AgentOperation::Execute));
}

#[test]
fn both_configurations_carry_the_capability_only_in_the_environment() {
    let capability = ManagedOwnershipToken::new("5f".repeat(32)).unwrap();
    let access = AgentAccessSummary {
        id: SESSION.into(),
        scope: scope(&[], vec![ENVIRONMENT.into()], vec![]).unwrap(),
        expires_at: "2030-01-01T00:00:00Z".into(),
    };
    let text = configuration("http://127.0.0.1:19222", &access, &capability).unwrap();
    let start = text.find("\n{").unwrap();
    let claude: serde_json::Value = serde_json::Deserializer::from_str(&text[start..])
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    let codex: serde_json::Value = toml::from_str(&text[text.find("[mcp_servers").unwrap()..]).unwrap();
    for server in [&claude["mcpServers"]["capsem"], &codex["mcp_servers"]["capsem"]] {
        assert_eq!(server["command"], "capsem-mcp");
        assert_eq!(
            server["args"],
            json!(["--gateway-url", "http://127.0.0.1:19222", "--access-id", SESSION])
        );
        assert_eq!(server["env"], json!({"CAPSEM_AGENT_CAPABILITY": capability.as_str()}));
    }
    assert!(
        !text.contains("claude mcp add"),
        "a shell command would put the capability in argv"
    );
}

#[tokio::test]
async fn a_session_is_bound_to_the_generation_the_service_reports() {
    let service = FakeService::start();
    let readiness = |running: bool| {
        json!({"startup_timeout_seconds": 0, "selection": {
            "id": SESSION, "generation": running.then_some(GENERATION), "running": running,
        }})
    };
    let sandbox = json!({"id": SESSION, "name": "work", "pid": 1, "status": "Running", "available_actions": []});
    let route = format!("/vms/{SESSION}/readiness");
    service
        .route(
            "GET",
            "/environments/list",
            200,
            json!({"environments": [], "next_cursor": null}),
        )
        .route("GET", "/vms/list", 200, json!({"sandboxes": [sandbox]}))
        .once("GET", &route, 200, readiness(true))
        .route("POST", "/agent-access", 500, json!({"error": "stop here"}));
    let args = parse(&["--session", "work", "--expires-in", "1m"]).unwrap();
    let mut output = Vec::new();
    let error = grant(&service.client, &args, &mut output).await.unwrap_err();
    let sent = service.find("POST", "/agent-access")[0].json();
    assert_eq!(
        sent["scope"]["sessions"],
        json!([{"session_id": SESSION, "owner_generation": GENERATION}])
    );
    assert_eq!(sent["lease_seconds"], 60);
    let capability = sent["ownership_token"].as_str().unwrap();
    assert!(output.is_empty() && !format!("{error:#}").contains(capability));

    service.route("GET", &route, 200, readiness(false));
    let error = grant(&service.client, &args, &mut output).await.unwrap_err();
    assert!(error.to_string().contains("not running"), "{error:#}");
}
