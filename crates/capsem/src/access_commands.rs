//! Finite, scoped access for a coding agent, and the MCP configuration that uses it.
use crate::{client::GatewayClient, route_ids::resolve_session_route_id};
use anyhow::{bail, ensure, Context, Result};
use capsem_api::{
    environments::EnvironmentListItem, AgentAccessScope, AgentAccessSummary, AgentOperation, AgentSessionScope,
    CreateAgentAccessRequest, ManagedOwnershipToken,
};
use clap::{Args, Subcommand, ValueEnum};
use std::io::Write;

#[derive(Subcommand)]
pub(crate) enum AccessCommands {
    /// Give an agent access to named environments and print its MCP configuration
    Grant(GrantArgs),
    /// List live access as JSON; capabilities are never shown again
    List,
    /// End access now; VMs it launched keep running for you
    Revoke {
        /// Access ID from grant or list
        #[arg(value_parser = access_id)]
        id: String,
    },
}

#[derive(Args)]
pub(crate) struct GrantArgs {
    /// Environment names or IDs the agent may launch
    #[arg(required_unless_present = "sessions")]
    environments: Vec<String>,
    /// Running session (name or ID) the agent may also use until it restarts
    #[arg(long = "session")]
    sessions: Vec<String>,
    /// How long access lasts, such as 30m or 8h; at most 24h
    #[arg(long, default_value = "8h", value_parser = parse_lifetime)]
    expires_in: u32,
    /// Allow only these operations
    #[arg(long = "allow", value_delimiter = ',', value_enum)]
    allow: Vec<Operation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Operation {
    /// Browse published skills, rules and MCP templates
    Discover,
    /// Read the environments and sessions in scope
    Inspect,
    /// Propose changes that you approve
    Propose,
    /// Withdraw its own proposals
    CancelOwn,
    /// Run commands and MCP tools in sessions in scope
    Execute,
    /// Launch sessions from the named environments
    Launch,
    /// List, stop, delete and transfer files with sessions it launched
    ManageOwnedSessions,
}

impl From<Operation> for AgentOperation {
    fn from(operation: Operation) -> Self {
        match operation {
            Operation::Discover => Self::Discover,
            Operation::Inspect => Self::Inspect,
            Operation::Propose => Self::Propose,
            Operation::CancelOwn => Self::CancelOwn,
            Operation::Execute => Self::Execute,
            Operation::Launch => Self::Launch,
            Operation::ManageOwnedSessions => Self::ManageOwnedSessions,
        }
    }
}

fn access_id(value: &str) -> Result<String, String> {
    capsem_api::validate_managed_request_id(value)?;
    Ok(value.into())
}

fn parse_lifetime(value: &str) -> Result<u32, String> {
    let limit = capsem_proto::AGENT_ACCESS_MAX_LEASE_SECONDS as u32;
    let split = value.find(|c: char| !c.is_ascii_digit()).unwrap_or(value.len());
    let (count, unit) = value.split_at(split);
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return Err("use a number and a unit, such as 30m or 8h".into()),
    };
    count
        .parse::<u32>()
        .ok()
        .and_then(|count| count.checked_mul(unit))
        .filter(|seconds| (1..=limit).contains(seconds))
        .ok_or_else(|| format!("access can last from 1s to {}h", limit / 3600))
}

/// A name must match exactly one live environment; an ID must exist.
fn select_environment(typed: &str, listed: &[EnvironmentListItem]) -> Result<String> {
    let mut live = listed.iter().filter(|item| !item.archived);
    if let Some(item) = live.clone().find(|item| item.environment.environment_id == typed) {
        return Ok(item.environment.environment_id.clone());
    }
    let mut named = live.by_ref().filter(|item| {
        item.summary
            .as_ref()
            .is_some_and(|summary| summary.name.eq_ignore_ascii_case(typed))
    });
    let found = named
        .next()
        .with_context(|| format!("no saved environment is named {typed:?} or has that ID"))?;
    ensure!(
        named.next().is_none(),
        "more than one environment is named {typed:?}; use its ID"
    );
    Ok(found.environment.environment_id.clone())
}

fn scope(allow: &[Operation], environments: Vec<String>, sessions: Vec<AgentSessionScope>) -> Result<AgentAccessScope> {
    let operations = if allow.is_empty() {
        // Launching needs an environment to launch.
        Operation::value_variants()
            .iter()
            .filter(|operation| {
                !environments.is_empty() || !matches!(operation, Operation::Launch | Operation::ManageOwnedSessions)
            })
            .copied()
            .map(AgentOperation::from)
            .collect()
    } else {
        allow.iter().copied().map(AgentOperation::from).collect()
    };
    AgentAccessScope::new(operations, environments, sessions).map_err(anyhow::Error::msg)
}

/// Both clients read the capability from the server's own environment block,
/// so it never becomes a command argument.
fn configuration(gateway_url: &str, access: &AgentAccessSummary, capability: &ManagedOwnershipToken) -> Result<String> {
    let args = ["--gateway-url", gateway_url, "--access-id", &access.id];
    let env = serde_json::json!({"CAPSEM_AGENT_CAPABILITY": capability.as_str()});
    let claude = serde_json::json!({"mcpServers": {"capsem": {"command": "capsem-mcp", "args": args, "env": env}}});
    let codex = serde_json::json!({"mcp_servers": {"capsem": {"command": "capsem-mcp", "args": args, "env": env}}});
    Ok(format!(
        "Access {id} lasts until {expires}.\n\
         The capability below is a secret and is shown only now. Keep it out of shared or committed files.\n\n\
         # Claude Code: save as a private file and start with `claude --mcp-config FILE`,\n\
         # or merge into mcpServers in ~/.claude.json\n{claude}\n\n\
         # Codex: add to ~/.codex/config.toml\n{codex}\n\
         # Install the server once with `npm install --global @capsem/mcp`.\n\
         # End this access with `capsem access revoke {id}`.\n",
        id = access.id,
        expires = access.expires_at,
        claude = serde_json::to_string_pretty(&claude)?,
        codex = toml::to_string_pretty(&codex)?,
    ))
}

async fn grant(client: &GatewayClient, args: &GrantArgs, output: &mut impl Write) -> Result<()> {
    let listed = client.list_environments().await?;
    let mut environments = Vec::with_capacity(args.environments.len());
    for typed in &args.environments {
        let id = select_environment(typed, &listed)?;
        if !environments.contains(&id) {
            environments.push(id);
        }
    }
    let mut sessions = Vec::with_capacity(args.sessions.len());
    for typed in &args.sessions {
        let id = resolve_session_route_id(client, typed).await?;
        let generation = client
            .live_generation(&id)
            .await?
            .with_context(|| format!("session {typed:?} is not running"))?;
        sessions.push(AgentSessionScope::new(id, generation).map_err(anyhow::Error::msg)?);
    }
    let scope = scope(&args.allow, environments, sessions)?;
    let capability = ManagedOwnershipToken::new(capsem_crypto::random::hex_token()?).map_err(anyhow::Error::msg)?;
    let request = CreateAgentAccessRequest {
        request_id: capsem_crypto::uuid_v4().to_string(),
        ownership_token: capability.clone(),
        scope,
        lease_seconds: args.expires_in,
    };
    let access = client.create_agent_access(request).await?;
    let shown = client
        .gateway_url()
        .await
        .and_then(|url| configuration(&url, &access, &capability))
        .and_then(|text| Ok(output.write_all(text.as_bytes()).and_then(|()| output.flush())?));
    if let Err(error) = shown {
        // Nobody holds the capability, so the access must not stay live.
        if let Err(revoke) = client.revoke_agent_access(&access.id).await {
            bail!("{error:#}; access {} is still live: {revoke:#}", access.id);
        }
        return Err(error.context("access was revoked because its configuration could not be shown"));
    }
    Ok(())
}

pub(crate) async fn run(client: &GatewayClient, command: &AccessCommands) -> Result<()> {
    match command {
        AccessCommands::Grant(args) => grant(client, args, &mut std::io::stdout()).await?,
        AccessCommands::List => println!("{}", serde_json::to_string_pretty(&client.list_agent_access().await?)?),
        AccessCommands::Revoke { id } => {
            client.revoke_agent_access(id).await?;
            println!("Access {id} ended.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
