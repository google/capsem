//! Which environment variables a sandbox takes at boot.

use crate::{BLOCKED_ENV_VARS, MAX_ENV_KEY_LEN, MAX_ENV_VALUE_LEN, MAX_REQUEST_ENV_VARS};
use anyhow::{bail, Result};

/// Check if an env var name is blocked (exact match or `LD_` prefix).
pub fn is_blocked_env_var(key: &str) -> bool {
    if BLOCKED_ENV_VARS.contains(&key) {
        return true;
    }
    // Block any LD_ prefixed var not in the explicit list (catch-all for
    // future linker variables like LD_TRACE_LOADED_OBJECTS).
    if key.starts_with("LD_") {
        return true;
    }
    // Block bash function exports (BASH_FUNC_name%%)
    if key.starts_with("BASH_FUNC_") {
        return true;
    }
    false
}

/// Validate an env var key for boot injection.
///
/// Rejects: empty keys, keys containing `=` or NUL bytes, keys exceeding
/// `MAX_ENV_KEY_LEN`, and keys matching the blocklist.
pub fn validate_env_key(key: &str) -> Result<()> {
    if key.is_empty() {
        bail!("env var key is empty");
    }
    if key.contains('=') {
        bail!("env var key contains '=': {key:?}");
    }
    if key.contains('\0') {
        bail!("env var key contains NUL byte: {key:?}");
    }
    if key.len() > MAX_ENV_KEY_LEN {
        bail!(
            "env var key exceeds max length ({} > {MAX_ENV_KEY_LEN}): {key:?}",
            key.len()
        );
    }
    if is_blocked_env_var(key) {
        bail!("env var key is blocked: {key:?}");
    }
    Ok(())
}

/// Validate the variables of a create or run request, which the guest would
/// otherwise drop with only a line in its own log. The error names the variable
/// and never quotes its value.
pub fn validate_request_env(env: &std::collections::HashMap<String, String>) -> Result<()> {
    if env.len() > MAX_REQUEST_ENV_VARS {
        bail!(
            "{} environment variables were given; the limit is {MAX_REQUEST_ENV_VARS}",
            env.len()
        );
    }
    for (key, value) in env {
        validate_env_key(key)?;
        if let Err(error) = validate_env_value(value) {
            bail!("{key}: {error}");
        }
    }
    Ok(())
}

/// Validate an env var value for boot injection.
///
/// Rejects: values containing NUL bytes, values exceeding `MAX_ENV_VALUE_LEN`.
pub fn validate_env_value(value: &str) -> Result<()> {
    if value.contains('\0') {
        bail!("env var value contains NUL byte");
    }
    if value.len() > MAX_ENV_VALUE_LEN {
        bail!(
            "env var value exceeds max length ({} > {MAX_ENV_VALUE_LEN})",
            value.len()
        );
    }
    Ok(())
}
