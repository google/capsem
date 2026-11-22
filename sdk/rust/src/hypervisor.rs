use std::time::Duration;

use crate::client::Client;
use crate::{
    models, operations as api,
    resources::{Debug, Mcp, Networks},
    CreateOptions, Error, Images, LogOptions, Result, RunOptions, VmSelector, VM,
};

/// A gateway connection. Clones and VM handles share the HTTP connection pool.
#[derive(Debug, Clone)]
pub struct Hypervisor {
    client: Client,
}

impl Hypervisor {
    /// Connect to the installed local gateway without copying its URL or token.
    /// Reconstruct after a service restart to read the new credentials.
    pub fn local() -> Result<Self> {
        Self::local_in(&capsem_foundation::paths::capsem_run_dir())
    }

    /// Connect through metadata in a custom runtime directory, always on loopback.
    pub fn local_in(run_dir: &std::path::Path) -> Result<Self> {
        let (url, token) = crate::local::connection(run_dir)?;
        Self::new(&url, &token)
    }

    fn memory_mb(memory: Option<u64>) -> Result<Option<u64>> {
        memory
            .map(|gib| {
                gib.checked_mul(1024)
                    .filter(|value| *value > 0)
                    .ok_or(Error::InvalidInput(
                        "memory must be a positive GiB count without overflow",
                    ))
            })
            .transpose()
    }

    pub fn new(url: &str, token: &str) -> Result<Self> {
        Ok(Self {
            client: Client::new(url, token)?,
        })
    }

    /// Set this handle's HTTP deadline, including response body reads.
    pub fn with_timeout(mut self, timeout: Duration) -> Result<Self> {
        self.client.set_timeout(timeout)?;
        Ok(self)
    }

    pub async fn info(&self) -> Result<models::HypervisorInfo> {
        api::get_hypervisor_info(&self.client.transport, self.client.options).await
    }

    /// Restart an idle managed service. Reconnect with a fresh gateway token.
    pub async fn restart(&self) -> Result<models::RestartResponse> {
        api::restart_hypervisor(&self.client.transport, self.client.options).await
    }

    pub async fn list(&self) -> Result<models::ListResponse> {
        api::list_vms(&self.client.transport, self.client.options).await
    }

    pub fn vm(&self, selector: VmSelector) -> Result<VM> {
        VM::bind(self.client.clone(), selector)
    }

    pub fn networks(&self) -> Networks<'_> {
        Networks(&self.client)
    }

    pub fn environments(&self) -> crate::Environments<'_> {
        crate::Environments(&self.client)
    }

    pub fn skills(&self) -> crate::Skills<'_> {
        crate::Skills(&self.client)
    }

    pub fn rules(&self) -> crate::Rules<'_> {
        crate::Rules(&self.client)
    }

    pub fn mcps(&self) -> crate::Mcps<'_> {
        crate::Mcps(&self.client)
    }

    pub fn requests(&self) -> crate::Requests<'_> {
        crate::Requests(&self.client)
    }

    pub fn images(&self) -> Images<'_> {
        Images(&self.client)
    }

    pub fn credentials(&self) -> crate::Credentials<'_> {
        crate::Credentials(&self.client)
    }

    pub fn connections(&self) -> crate::Connections<'_> {
        crate::Connections(&self.client)
    }

    /// The MCP servers every VM runs, from settings and corp config.
    pub fn mcp(&self) -> Mcp<'_> {
        Mcp(&self.client)
    }

    pub fn debug(&self) -> Debug<'_> {
        Debug(&self.client)
    }

    pub(crate) fn provision_request(options: CreateOptions) -> Result<models::ProvisionRequest> {
        if options.attach && options.environment.is_none() {
            return Err(Error::InvalidInput("attached execution requires a saved environment"));
        }
        if options.cpus == Some(0) {
            return Err(Error::InvalidInput("cpus must be positive"));
        }
        if options.image.is_none() && (!options.command.is_empty() || options.registry.is_some()) {
            return Err(Error::InvalidInput("container command and registry require an image"));
        }
        if let Some(environment) = &options.environment {
            environment.validate().map_err(Error::InvalidInput)?;
            if options.env.is_some() || options.image.is_some() {
                return Err(Error::InvalidInput(
                    "a saved environment cannot include inline variables or image overrides",
                ));
            }
        }
        let name = options.name.filter(|name| !name.is_empty());
        let (env, container) = match options.image {
            Some(image) if !image.is_empty() => (
                None,
                Some(models::ContainerSpec {
                    image,
                    args: options.command,
                    env: options.env.unwrap_or_default().into_iter().collect(),
                    registry: options.registry.map(Into::into),
                    attach: false,
                }),
            ),
            Some(_) => return Err(Error::InvalidInput("image must be a nonempty string")),
            None => (options.env, None),
        };
        // Every local check first: an invalid argument must be refused before
        // the client asks the gateway anything.
        let ram_mb = Self::memory_mb(options.memory)?;
        Ok(models::ProvisionRequest {
            environment: options.environment,
            follow_image_updates: options.follow_image_updates,
            from: options.from,
            attach: options.attach,
            persistent: name.is_some(),
            name,
            cpus: options.cpus,
            ram_mb,
            env,
            labels: options.labels,
            networks: options.networks.into_iter().map(|network| network.name).collect(),
            container,
            ..Default::default()
        })
    }

    pub(crate) fn managed_client(&self) -> Client {
        self.client.clone()
    }

    pub(crate) fn provision_has_container(body: &models::ProvisionRequest) -> Option<bool> {
        // A saved revision may select an image without an inline container.
        if body.attach || body.container.is_some() {
            Some(true)
        } else if body.environment.is_some() || body.from.is_some() {
            None
        } else {
            Some(false)
        }
    }

    pub async fn create(&self, options: CreateOptions) -> Result<VM> {
        let mut body = Self::provision_request(options)?;
        let has_container = Self::provision_has_container(&body);
        let call_options = crate::prepare_create(&self.client.transport, &mut body, self.client.options).await?;
        let result = api::create_vm(&self.client.transport, &api::CreateVmParams { body }, call_options).await?;
        VM::created(self.client.clone(), result.id, result.name, has_container)
    }

    pub async fn log(&self, source: models::HostLogSource, options: LogOptions) -> Result<models::HostLogsResponse> {
        let params = api::GetHypervisorLogsParams {
            name: source,
            grep: options.grep,
            tail: options.tail,
            max_bytes: options.max_bytes,
        };
        api::get_hypervisor_logs(&self.client.transport, &params, self.client.options).await
    }

    pub async fn run(&self, command: &str, options: RunOptions) -> Result<models::ExecResponse> {
        if options.cpus == Some(0) {
            return Err(Error::InvalidInput("cpus must be positive"));
        }
        let call = self.client.command_options(options.timeout_secs);
        let ram_mb = Self::memory_mb(options.memory)?;
        let body = models::RunRequest {
            command: command.into(),
            timeout_secs: options.timeout_secs,
            ram_mb,
            cpus: options.cpus,
            env: options.env,
            environment: options.environment,
        };
        body.validate_environment().map_err(Error::InvalidInput)?;
        api::run_vm(&self.client.transport, &api::RunVmParams { body }, call).await
    }

    pub async fn purge(&self, all: bool) -> Result<models::PurgeResponse> {
        api::purge_vms(
            &self.client.transport,
            &api::PurgeVmsParams {
                body: models::PurgeRequest { all },
            },
            self.client.options,
        )
        .await
    }

    pub async fn update(&self) -> Result<models::UpdateActionResponse> {
        let params = api::UpdateHypervisorParams {
            body: models::UpdateApplyRequest {
                confirmed: true,
                dry_run: false,
            },
        };
        api::update_hypervisor(&self.client.transport, &params, self.client.options).await
    }
}
