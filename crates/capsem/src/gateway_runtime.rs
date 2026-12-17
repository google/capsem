//! Local gateway discovery shared by CLI SDK requests and the terminal UI.

use anyhow::{anyhow, Context, Result};
use std::{fmt, io, path::Path, time::Duration};

#[derive(PartialEq, Eq)]
pub(crate) enum LocalGatewayCredentials {
    Missing,
    Invalid(String),
    Ready { port: u16, token: String },
}

impl fmt::Debug for LocalGatewayCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("Missing"),
            Self::Invalid(reason) => f.debug_tuple("Invalid").field(reason).finish(),
            Self::Ready { port, .. } => f
                .debug_struct("Ready")
                .field("port", port)
                .field("token", &"[REDACTED]")
                .finish(),
        }
    }
}

pub(crate) async fn read_runtime_file_no_follow(path: &Path) -> io::Result<String> {
    let path = path.to_path_buf();
    let bytes = tokio::task::spawn_blocking(move || capsem_foundation::unix::fs::read_regular_file_no_follow(&path))
        .await
        .map_err(io::Error::other)??;
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub(crate) async fn read_local_gateway_credentials(port_path: &Path, token_path: &Path) -> LocalGatewayCredentials {
    let (port_raw, token_raw) = match (
        read_runtime_file_no_follow(port_path).await,
        read_runtime_file_no_follow(token_path).await,
    ) {
        (Ok(port), Ok(token)) => (port, token),
        (Err(error), _) if error.kind() != io::ErrorKind::NotFound => {
            return LocalGatewayCredentials::Invalid(format!("unreadable gateway port file: {error}"));
        }
        (_, Err(error)) if error.kind() != io::ErrorKind::NotFound => {
            return LocalGatewayCredentials::Invalid(format!("unreadable gateway token file: {error}"));
        }
        _ => return LocalGatewayCredentials::Missing,
    };
    let port = match port_raw.trim().parse::<u16>() {
        Ok(0) | Err(_) => return LocalGatewayCredentials::Invalid("invalid gateway port".into()),
        Ok(port) => port,
    };
    LocalGatewayCredentials::Ready {
        port,
        token: token_raw.trim().to_string(),
    }
}

pub(crate) fn loopback_http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("build loopback HTTP client")
}

pub(crate) async fn gateway_url_from_runtime(run_dir: &Path) -> Option<Result<String>> {
    let port_path = run_dir.join("gateway.port");
    let raw = match read_runtime_file_no_follow(&port_path).await {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => return Some(Err(error).with_context(|| format!("read {}", port_path.display()))),
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let port = match raw.parse::<u16>() {
        Ok(0) => return Some(Err(anyhow!("{} contains port 0", port_path.display()))),
        Ok(port) => port,
        Err(error) => {
            return Some(Err(error).with_context(|| format!("parse gateway port from {}", port_path.display())))
        }
    };
    Some(Ok(format!("http://127.0.0.1:{port}")))
}

pub(crate) async fn wait_for_gateway_url(run_dir: &Path) -> Result<String> {
    match std::env::var("CAPSEM_GATEWAY_URL") {
        Ok(url) => {
            let url = url.trim_end_matches('/');
            anyhow::ensure!(!url.is_empty(), "CAPSEM_GATEWAY_URL must not be empty");
            return Ok(url.to_string());
        }
        Err(std::env::VarError::NotPresent) => {}
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(anyhow!("CAPSEM_GATEWAY_URL must be UTF-8"));
        }
    }

    let run_dir = run_dir.to_path_buf();
    match capsem_foundation::poll::poll_until(
        capsem_foundation::poll::PollOpts::new("gateway-runtime-ready", Duration::from_secs(5)),
        || {
            let run_dir = run_dir.clone();
            async move { gateway_url_from_runtime(&run_dir).await }
        },
    )
    .await
    {
        Ok(result) => result,
        Err(timeout) => Err(anyhow!(
            "Capsem gateway did not publish {} within {:?}",
            run_dir.join("gateway.port").display(),
            timeout.timeout
        )),
    }
}

#[cfg(test)]
mod tests;
