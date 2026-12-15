use anyhow::{Context, Result};
use capsem_core::environment::SandboxMcp;
use capsem_core::net::policy::NetworkMechanics;
use capsem_core::net::policy_config::{ActivePolicyFile, ModelEndpointRegistry, SecurityRuleSet};
use capsem_core::security_engine::SecurityPluginPolicy;
use capsem_proto::mcp_contracts::McpServerDef;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// The session's active policy file, read at boot. Reloads carry the service's
/// exact newly published bytes over authenticated IPC.
#[derive(Debug, Clone)]
pub(crate) struct RuntimePolicySource {
    active_policy_path: PathBuf,
    current: Arc<RwLock<Option<RuntimePolicyConfig>>>,
    sandbox_mcps: tokio::sync::watch::Sender<Arc<Vec<SandboxMcp>>>,
}

#[derive(Debug, Clone)]
pub(crate) struct RuntimePolicyConfig {
    pub(crate) active_policy_path: PathBuf,
    /// Digest of the exact bytes this config was loaded from.
    pub(crate) active_policy_digest: String,
    pub(crate) network: NetworkMechanics,
    pub(crate) dns_upstreams: Vec<SocketAddr>,
    pub(crate) security_rules: SecurityRuleSet,
    pub(crate) plugins: SecurityPluginPolicy,
    pub(crate) model_endpoints: ModelEndpointRegistry,
    pub(crate) mcp: capsem_core::mcp::policy::McpConfig,
    pub(crate) sandbox_mcps: Arc<Vec<SandboxMcp>>,
}

impl RuntimePolicySource {
    pub(crate) fn new(active_policy_path: impl Into<PathBuf>) -> Self {
        Self {
            active_policy_path: active_policy_path.into(),
            current: Arc::new(RwLock::new(None)),
            sandbox_mcps: tokio::sync::watch::channel(Arc::new(Vec::new())).0,
        }
    }

    pub(crate) fn active_policy_path(&self) -> &Path {
        &self.active_policy_path
    }

    pub(crate) fn load(&self) -> Result<RuntimePolicyConfig> {
        let content = std::fs::read(&self.active_policy_path)
            .with_context(|| format!("read {}", self.active_policy_path.display()))?;
        self.load_bytes(&content)
    }

    pub(crate) fn load_bytes(&self, content: &[u8]) -> Result<RuntimePolicyConfig> {
        let content_text =
            std::str::from_utf8(content).with_context(|| format!("decode {}", self.active_policy_path.display()))?;
        let active: ActivePolicyFile =
            toml::from_str(content_text).with_context(|| format!("parse {}", self.active_policy_path.display()))?;
        let digest = capsem_core::net::policy_config::active_policy_digest(content);
        let config = RuntimePolicyConfig::from_active(active, self.active_policy_path.clone(), digest)?;
        let mut current = self.current.write().unwrap();
        if let Some(previous) = current.as_ref() {
            let (before, after) = (&previous.sandbox_mcps, &config.sandbox_mcps);
            anyhow::ensure!(
                before.len() == after.len() && before.iter().zip(after.iter()).all(|(old, new)| old.same_launch(new)),
                "sandbox MCP slot definitions can change only at the next boot"
            );
        }
        *current = Some(config.clone());
        // Publish under the same write guard so competing loads notify in snapshot order.
        self.sandbox_mcps.send_replace(config.sandbox_mcps.clone());
        drop(current);
        Ok(config)
    }

    /// Return the last authenticated policy snapshot loaded at boot or over
    /// service IPC. The confined owner cannot reopen the coordinator-owned
    /// policy path after startup.
    #[cfg(test)]
    pub(crate) fn current(&self) -> Result<RuntimePolicyConfig> {
        self.current
            .read()
            .unwrap()
            .clone()
            .context("runtime policy has not been loaded")
    }
    pub(crate) fn sandbox_mcps(&self) -> tokio::sync::watch::Receiver<Arc<Vec<SandboxMcp>>> {
        self.sandbox_mcps.subscribe()
    }
}

impl RuntimePolicyConfig {
    fn from_active(
        active: ActivePolicyFile,
        active_policy_path: PathBuf,
        active_policy_digest: String,
    ) -> Result<Self> {
        let path = active_policy_path.display().to_string();
        let compiled = active
            .compile_runtime()
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("compile active policy {path}"))?;

        Ok(Self {
            active_policy_path,
            active_policy_digest,
            network: compiled.network,
            dns_upstreams: compiled.dns_upstreams,
            security_rules: compiled.security_rules,
            plugins: compiled.plugins,
            model_endpoints: compiled.model_endpoints,
            mcp: compiled.mcp,
            sandbox_mcps: Arc::new(compiled.sandbox_mcps),
        })
    }

    /// Put this policy in force for traffic, MCP and model routing.
    pub(crate) fn apply(
        self,
        net_state: &capsem_core::SandboxNetworkState,
        mcp_runtime: &crate::mcp_runtime::McpRuntime,
    ) {
        let security_rule_ids = self
            .security_rules
            .rules()
            .iter()
            .map(|rule| rule.rule_id.clone())
            .collect::<Vec<_>>();
        mcp_runtime.proxy_policy.replace(self.proxy_policy_snapshot());
        *net_state.policy.write().unwrap() = std::sync::Arc::new(self.network);
        *mcp_runtime.security_rules.write().unwrap() = std::sync::Arc::new(self.security_rules);
        *mcp_runtime.plugin_policy.write().unwrap() = self.plugins;
        tracing::info!(
            active_policy_digest = %self.active_policy_digest,
            security_rule_count = security_rule_ids.len(),
            security_rule_ids = ?security_rule_ids,
            "Reloaded runtime policy"
        );
    }

    pub(crate) fn proxy_policy_snapshot(&self) -> capsem_core::net::proxy_engine::ProxyPolicySnapshot {
        capsem_core::net::proxy_engine::ProxyPolicySnapshot::new(
            self.active_policy_digest.clone(),
            self.network.clone(),
            self.security_rules.clone(),
            self.plugins.clone(),
            self.model_endpoints.clone(),
        )
    }

    pub(crate) fn mcp_servers(
        &self,
        builtin_binary: Option<&Path>,
        builtin_env: HashMap<String, String>,
    ) -> Vec<McpServerDef> {
        let mut definitions =
            capsem_core::mcp::build_server_list_from_admitted_binary(&self.mcp, builtin_binary, builtin_env);
        for definition in &mut definitions {
            // Current settings, secret headers and credential resolution stay
            // in the service HTTP broker, including on settings refresh.
            definition.headers.clear();
            definition.auth = None;
            definition.env.clear();
            definition.args.clear();
            if definition.command.is_some() {
                definition.command = Some("capsem-mcp-builtin".into());
                definition.pool_size = Some(
                    definition
                        .pool_size
                        .unwrap_or(1)
                        .min(capsem_proto::MCP_BUILTIN_PEERS_PER_SESSION as u32),
                );
            }
        }
        definitions.extend(self.sandbox_mcps.iter().enumerate().map(|(slot, server)| McpServerDef {
            name: server.name.clone(),
            enabled: server.enabled,
            source: "sandbox".into(),
            sandbox_slot: Some(slot as u32),
            url: String::new(),
            command: None,
            args: Vec::new(),
            env: HashMap::new(),
            headers: HashMap::new(),
            auth: None,
            pool_size: None,
            pool_safe_tools: Vec::new(),
        }));
        definitions
    }
}

#[cfg(test)]
mod tests;
