//! The default Python venv on the path of every shell and command.
//!
//! The runtime image carries the venv ready-made and capsem-init links
//! `/root/.venv` to it, so nothing is built, or waited for, at boot.

const VENV_DIR: &str = "/root/.venv";
const USER_BIN: &str = "/root/.local/bin";

/// Put the venv first on `PATH`: the one the user gave this sandbox, or else
/// `inherited`, the agent's own. A host that sends no `PATH` once left
/// commands with `VIRTUAL_ENV` set and no `pip`.
pub fn activate(boot_env: &mut Vec<(String, String)>, inherited: &str) {
    boot_env.push(("VIRTUAL_ENV".into(), VENV_DIR.into()));
    match boot_env.iter_mut().find(|(k, _)| k == "PATH") {
        Some((_, path)) => *path = format!("{VENV_DIR}/bin:{path}"),
        None => boot_env.push(("PATH".into(), format!("{VENV_DIR}/bin:{USER_BIN}:{inherited}"))),
    }
}

#[cfg(test)]
mod tests;
