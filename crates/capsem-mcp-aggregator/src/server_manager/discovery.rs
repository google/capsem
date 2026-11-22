//! Scoped discovery against the connections owned by this aggregator.

use std::sync::RwLock;

use capsem_mcp_transport::native_worker::STARTUP_TIMEOUT;
use capsem_proto::mcp_aggregator::{McpServerRefreshOutcome, MAX_FRAME_SIZE};
use rmcp::model::{
    ListPromptsRequest, ListResourcesRequest, ListToolsRequest, PaginatedRequestParams, Prompt, Resource, Tool,
};
use serde::Serialize;
use tokio::time::Instant as Deadline;

use super::*;

pub(crate) const REFRESH_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Catalog {
    tools: Vec<Tool>,
    resources: Vec<Resource>,
    prompts: Vec<Prompt>,
}

impl Catalog {
    pub(super) async fn initial(peer: &Peer<RoleClient>, definition: &McpServerDef) -> Result<Self> {
        let discovery = async {
            let tools = peer.list_all_tools().await.unwrap_or_else(|error| {
                warn!(server = %definition.name, %error, "failed to list tools");
                Vec::new()
            });
            let resources = peer.list_all_resources().await.unwrap_or_else(|error| {
                debug!(server = %definition.name, %error, "failed to list resources");
                Vec::new()
            });
            let prompts = peer.list_all_prompts().await.unwrap_or_else(|error| {
                debug!(server = %definition.name, %error, "failed to list prompts");
                Vec::new()
            });
            Self {
                tools,
                resources,
                prompts,
            }
        };
        if definition.sandbox_slot.is_some() {
            return tokio::time::timeout(STARTUP_TIMEOUT, discovery)
                .await
                .context("sandbox MCP catalog deadline");
        }
        Ok(discovery.await)
    }

    pub(super) async fn fresh(peer: &Peer<RoleClient>) -> Result<Self> {
        let deadline = Deadline::now() + REFRESH_TIMEOUT;
        let mut budget = MAX_FRAME_SIZE as usize;
        let caps = &peer
            .peer_info()
            .context("missing MCP server capabilities")?
            .capabilities;
        let tools = if caps.tools.is_some() {
            fresh_pages(
                peer,
                deadline,
                &mut budget,
                |params| {
                    ListToolsRequest {
                        method: Default::default(),
                        params,
                        extensions: Default::default(),
                    }
                    .into()
                },
                |response| match response {
                    ServerResult::ListToolsResult(page) => Ok((page.tools, page.next_cursor)),
                    _ => bail!("unexpected MCP tool discovery reply"),
                },
            )
            .await?
        } else {
            Vec::new()
        };
        let resources = if caps.resources.is_some() {
            fresh_pages(
                peer,
                deadline,
                &mut budget,
                |params| {
                    ListResourcesRequest {
                        method: Default::default(),
                        params,
                        extensions: Default::default(),
                    }
                    .into()
                },
                |response| match response {
                    ServerResult::ListResourcesResult(page) => Ok((page.resources, page.next_cursor)),
                    _ => bail!("unexpected MCP resource discovery reply"),
                },
            )
            .await?
        } else {
            Vec::new()
        };
        let prompts = if caps.prompts.is_some() {
            fresh_pages(
                peer,
                deadline,
                &mut budget,
                |params| {
                    ListPromptsRequest {
                        method: Default::default(),
                        params,
                        extensions: Default::default(),
                    }
                    .into()
                },
                |response| match response {
                    ServerResult::ListPromptsResult(page) => Ok((page.prompts, page.next_cursor)),
                    _ => bail!("unexpected MCP prompt discovery reply"),
                },
            )
            .await?
        } else {
            Vec::new()
        };
        Ok(Self {
            tools,
            resources,
            prompts,
        })
    }
}

async fn fresh_pages<T: Serialize>(
    peer: &Peer<RoleClient>,
    deadline: Deadline,
    budget: &mut usize,
    request: impl Fn(Option<PaginatedRequestParams>) -> ClientRequest,
    extract: impl Fn(ServerResult) -> Result<(Vec<T>, Option<String>)>,
) -> Result<Vec<T>> {
    let mut items = Vec::new();
    let mut visited = HashSet::new();
    let mut cursor = None;
    loop {
        let remaining = deadline.saturating_duration_since(Deadline::now());
        anyhow::ensure!(!remaining.is_zero(), "MCP discovery deadline exceeded");
        // Explicit discovery reaches the peer even if rmcp has a cached list.
        let params = Some(PaginatedRequestParams::default().with_cursor(cursor));
        let mut options = PeerRequestOptions::no_options();
        options.timeout = Some(remaining);
        let response = peer
            .send_cancellable_request(request(params), options)
            .await?
            .await_response()
            .await?;
        let (page, next) = extract(response)?;
        let bytes = serde_json::to_vec(&page)?.len() + next.as_ref().map_or(0, String::len);
        *budget = budget
            .checked_sub(bytes)
            .context("MCP discovery catalog exceeds the worker frame budget")?;
        items.extend(page);
        let Some(next) = next else {
            return Ok(items);
        };
        anyhow::ensure!(visited.insert(next.clone()), "MCP discovery repeated a cursor");
        cursor = Some(next);
    }
}

pub(crate) async fn refresh_server(manager: &RwLock<McpServerManager>, server_id: &str) -> McpServerRefreshOutcome {
    use McpServerRefreshOutcome::*;
    let (definition, peer, mut staged) = {
        let manager = manager.read().expect("manager rwlock poisoned");
        let Some(definition) = manager.definitions.iter().find(|def| def.name == server_id) else {
            return NotConfigured;
        };
        if !definition.enabled {
            return Disabled;
        }
        let peer = manager
            .running
            .get(server_id)
            .filter(|pool| !pool.peers[0].client.is_closed())
            .map(|pool| pool.peers[0].client.peer().clone());
        (definition.clone(), peer, manager.replacement(vec![definition.clone()]))
    };

    let result = if let Some(peer) = peer {
        Catalog::fresh(&peer).await.map(|catalog| {
            let mut manager = manager.write().expect("manager rwlock poisoned");
            manager.retain_catalog(|name| name != server_id);
            manager.store_catalog(server_id, catalog);
        })
    } else {
        match tokio::time::timeout(REFRESH_TIMEOUT, staged.connect_with_catalog(&definition, true)).await {
            Ok(Ok(())) => {
                manager
                    .write()
                    .expect("manager rwlock poisoned")
                    .publish_staged_servers(staged);
                Ok(())
            }
            Ok(Err(error)) => Err(error),
            Err(error) => Err(error.into()),
        }
    };
    match result {
        Ok(()) => Refreshed,
        Err(error) => {
            warn!(server = server_id, %error, "scoped MCP discovery failed");
            Failed
        }
    }
}

impl McpServerManager {
    pub(super) fn store_catalog(&mut self, server: &str, catalog: Catalog) {
        for tool in catalog.tools {
            let name = tool.name.as_ref();
            if name.is_empty() {
                continue;
            }
            let namespaced_name = namespace_name(server, name);
            if !self.tool_names.insert(namespaced_name.clone()) {
                warn!(server, tool = name, "duplicate MCP tool definition ignored");
                continue;
            }
            let annotations = tool.annotations.as_ref().map(|a| ToolAnnotations {
                title: a.title.clone(),
                read_only_hint: a.read_only_hint.unwrap_or(false),
                destructive_hint: a.destructive_hint.unwrap_or(true),
                idempotent_hint: a.idempotent_hint.unwrap_or(false),
                open_world_hint: a.open_world_hint.unwrap_or(true),
            });
            self.tool_catalog.push(McpToolDef {
                namespaced_name,
                original_name: name.to_string(),
                description: tool.description.as_ref().map(ToString::to_string),
                input_schema: serde_json::to_value(&*tool.input_schema).unwrap_or_else(|_| serde_json::json!({})),
                server_name: server.to_string(),
                annotations,
                timeout_secs: None,
            });
        }
        for resource in catalog.resources {
            let uri = resource.uri.as_str();
            if uri.is_empty() {
                continue;
            }
            let namespaced_uri = namespace_resource_uri(server, uri);
            self.resource_routing.insert(namespaced_uri.clone(), server.to_string());
            self.resource_catalog.push(McpResourceDef {
                namespaced_uri,
                original_uri: uri.to_string(),
                name: Some(resource.name),
                description: resource.description,
                mime_type: resource.mime_type,
                server_name: server.to_string(),
            });
        }
        for prompt in catalog.prompts {
            let name = prompt.name.as_str();
            if name.is_empty() {
                continue;
            }
            let namespaced_name = namespace_name(server, name);
            let arguments = prompt
                .arguments
                .as_ref()
                .map(|args| args.iter().filter_map(|arg| serde_json::to_value(arg).ok()).collect())
                .unwrap_or_default();
            self.prompt_routing.insert(namespaced_name.clone(), server.to_string());
            self.prompt_catalog.push(McpPromptDef {
                namespaced_name,
                original_name: name.to_string(),
                description: prompt.description,
                arguments,
                server_name: server.to_string(),
            });
        }
    }
}
