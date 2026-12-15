//! Host startup inputs never enter a VM owner's launch environment.
use capsem_crypto::secrets::Zeroizing;
use capsem_foundation::unix::contained::ContainedDir;
use std::io::Read;

use super::*;

const INPUT_FILE_ENV: &str = "CAPSEM_CREDENTIAL_INJECTION_FILE";
const MAX_INPUT_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    credentials: Vec<api::CredentialInjectRequest>,
}

pub(crate) fn import_host_inputs() -> Result<usize, String> {
    let Some(path) = std::env::var_os(INPUT_FILE_ENV).filter(|path| !path.is_empty()) else {
        return Ok(0);
    };
    let path = std::path::absolute(PathBuf::from(path)).map_err(|_| "invalid credential input path")?;
    let parent = ContainedDir::open_root(path.parent().ok_or("invalid credential input path")?)
        .map_err(|_| "credential input directory unavailable")?;
    let file = parent
        .open_existing_private_append(path.file_name().ok_or("invalid credential input path")?)
        .map_err(|_| "credential input must be an owner-only regular file")?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "credential input read failed")?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err("credential input exceeds its byte budget".into());
    }
    let Input { credentials } = serde_json::from_slice(&bytes).map_err(|_| "invalid credential input file")?;
    let count = credentials.len();
    for request in credentials {
        let stored = store_injection(request, Registration::Startup)?;
        info!(binding_id = %stored.binding_id, "host credential registered");
    }
    Ok(count)
}

#[cfg(test)]
mod tests;
