//! What the tray asks of the gateway, through the SDK every client uses.

use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use capsem_sdk::models::HypervisorInfo;
use capsem_sdk::{Hypervisor, VmSelector, VM};

/// How long the menu may show an old state while the gateway is silent.
const STATUS_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct StatusResponse {
    pub info: HypervisorInfo,
    pub latency_ms: u32,
    /// Client-owned action feedback, never service or ledger state.
    pub action_error: Option<String>,
}

pub struct GatewayClient(Hypervisor);

impl GatewayClient {
    #[cfg(test)]
    pub fn new(port: u16) -> Self {
        Self(Hypervisor::new(&format!("http://127.0.0.1:{port}"), "fixture-token").unwrap())
    }

    /// The installed gateway, from the files it writes when it starts.
    pub fn discover() -> Result<Self> {
        Ok(Self(Hypervisor::local()?))
    }

    pub async fn status(&self) -> Result<StatusResponse> {
        let start = Instant::now();
        let info = readable(self.0.clone().with_timeout(STATUS_DEADLINE)?.info().await)?;
        Ok(StatusResponse {
            info,
            latency_ms: start.elapsed().as_millis() as u32,
            action_error: None,
        })
    }

    fn vm(&self, id: &str) -> Result<VM> {
        Ok(self.0.vm(VmSelector::Id(id.into()))?)
    }

    pub async fn stop_vm(&self, id: &str) -> Result<()> {
        readable(self.vm(id)?.stop().await).map(drop)
    }

    pub async fn delete_vm(&self, id: &str) -> Result<()> {
        readable(self.vm(id)?.delete().await).map(drop)
    }

    pub async fn suspend_vm(&self, id: &str) -> Result<()> {
        readable(self.vm(id)?.pause().await).map(drop)
    }

    pub async fn resume_vm(&self, id: &str) -> Result<()> {
        readable(self.vm(id)?.resume().await).map(drop)
    }

    pub async fn start_vm(&self, id: &str) -> Result<()> {
        readable(self.vm(id)?.start().await).map(drop)
    }
}

/// A refusal carries the gateway's own reason, short enough for a menu.
fn readable<T>(result: capsem_sdk::Result<T>) -> Result<T> {
    let error = match result {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    match error.gateway_message() {
        Some(message) => bail!("{error}: {message}"),
        None => Err(error.into()),
    }
}

#[cfg(test)]
pub(crate) mod tests;
