use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tracing::warn;

use crate::provider::credential_provider_from_str;
use crate::store::{HttpCredentialMetadata, StoredHttpCredential};
use crate::{credential_store_account, CredentialProvider};

pub const STORE_PATH_ENV: &str = "CAPSEM_CREDENTIAL_STORE_PATH";
pub(crate) const MAX_CAPTURED_CREDENTIALS: usize = 1024;
pub(crate) const MAX_CREDENTIAL_BYTES: usize = 4096;
const MAX_STORE_BYTES: u64 = 16 * 1024 * 1024;

#[cfg(test)]
mod tests;

pub(crate) fn backend_name() -> &'static str {
    if store_path_override().is_some() {
        return "disk_override";
    }
    "disk"
}

pub(crate) fn write(provider: CredentialProvider, credential_ref: &str, raw_value: &str) -> Result<(), String> {
    disk_store_write(
        store_path_override().unwrap_or_else(default_store_path).as_path(),
        provider,
        credential_ref,
        raw_value,
    )
}

pub(crate) fn read(provider: CredentialProvider, credential_ref: &str) -> Result<String, String> {
    disk_store_read(
        store_path_override().unwrap_or_else(default_store_path).as_path(),
        provider,
        credential_ref,
    )
}

pub(crate) fn hydrate() -> Result<Vec<(CredentialProvider, String, String)>, String> {
    disk_store_hydrate(store_path_override().unwrap_or_else(default_store_path).as_path())
}

pub(crate) fn write_http(credential: StoredHttpCredential, reuse: bool) -> Result<HttpCredentialMetadata, String> {
    let path = http_store_path();
    let _guard = StoreLock::exclusive(&path)?;
    let mut records = read_http_store(&path)?;
    if reuse {
        if let Some((id, existing)) = records
            .iter()
            .filter(|(_, existing)| existing.matches_input(&credential))
            .min_by_key(|(id, _)| *id)
        {
            if existing.metadata.id != *id {
                return Err("HTTP credential identity mismatch".into());
            }
            return Ok(existing.metadata.clone());
        }
    }
    let metadata = credential.metadata.clone();
    let id = metadata.id;
    if records.len() >= MAX_CAPTURED_CREDENTIALS || records.contains_key(&id) {
        return Err("HTTP credential store cannot add another record".into());
    }
    records.insert(id, credential);
    write_http_store(&path, &records)?;
    Ok(metadata)
}

pub(crate) fn update_http(id: uuid::Uuid, value: Option<&str>) -> Result<bool, String> {
    let path = http_store_path();
    if !path.exists() {
        return Ok(false);
    }
    let _guard = StoreLock::exclusive(&path)?;
    let mut records = read_http_store(&path)?;
    let Some(mut record) = records.remove(&id) else {
        return Ok(false);
    };
    if record.metadata.id != id {
        return Err("HTTP credential identity mismatch".into());
    }
    let displaced = capsem_crypto::secrets::Zeroizing::new(std::mem::take(&mut record.value));
    if let Some(value) = value {
        record.value = value.to_owned();
        records.insert(id, record);
    }
    write_http_store(&path, &records)?;
    drop(displaced);
    Ok(true)
}

fn write_http_store(path: &Path, records: &HashMap<uuid::Uuid, StoredHttpCredential>) -> Result<(), String> {
    let data = capsem_crypto::secrets::Zeroizing::new(
        serde_json::to_vec(records).map_err(|_| "serialize HTTP credential store")?,
    );
    if data.len() as u64 > MAX_STORE_BYTES {
        return Err("HTTP credential store exceeds its size limit".into());
    }
    write_secret_file(path, &data)
}

pub(crate) fn read_http(id: uuid::Uuid) -> Result<Option<StoredHttpCredential>, String> {
    let path = http_store_path();
    if !path.exists() {
        return Ok(None);
    }
    let _guard = StoreLock::shared(&path)?;
    let record = read_http_store(&path)?.remove(&id);
    if record.as_ref().is_some_and(|record| record.metadata.id != id) {
        return Err("HTTP credential identity mismatch".into());
    }
    Ok(record)
}

pub(crate) fn list_http_metadata(approved: Option<&[uuid::Uuid]>) -> Result<Vec<HttpCredentialMetadata>, String> {
    let path = http_store_path();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let _guard = StoreLock::shared(&path)?;
    read_http_store(&path)?
        .into_iter()
        .filter(|(id, _)| approved.is_none_or(|approved| approved.contains(id)))
        .map(|(id, record)| {
            if record.metadata.id != id {
                return Err("HTTP credential identity mismatch".into());
            }
            Ok(record.metadata)
        })
        .collect()
}

fn http_store_path() -> PathBuf {
    store_path_override()
        .unwrap_or_else(default_store_path)
        .with_extension("http.json")
}

fn read_http_store(path: &Path) -> Result<HashMap<uuid::Uuid, StoredHttpCredential>, String> {
    match read_secret_file(path, "HTTP credential store")? {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| "parse HTTP credential store".into()),
        None => Ok(HashMap::new()),
    }
}

/// Read a secret file only if it is ours alone: a plain file this user owns,
/// closed to everyone else, with one name and a sane size. `None` when there
/// is no file; a link is refused even when it points nowhere.
fn read_secret_file(path: &Path, what: &str) -> Result<Option<capsem_crypto::secrets::Zeroizing<Vec<u8>>>, String> {
    use std::io::{ErrorKind, Read as _};
    use std::os::unix::fs::MetadataExt as _;

    let file = match capsem_foundation::unix::fs::open_regular_file_no_follow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(format!("open {what}")),
    };
    let metadata = file.metadata().map_err(|_| format!("inspect {what}"))?;
    if metadata.uid() != capsem_foundation::unix::process::current_uid()
        || metadata.mode() & 0o077 != 0
        || metadata.nlink() != 1
    {
        return Err(format!("{what} must be owner-only"));
    }
    let mut bytes = capsem_crypto::secrets::Zeroizing::new(Vec::new());
    file.take(MAX_STORE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("read {what}"))?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(format!("{what} exceeds its size limit"));
    }
    Ok(Some(bytes))
}

fn store_path_override() -> Option<PathBuf> {
    std::env::var_os(STORE_PATH_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn default_store_path() -> PathBuf {
    capsem_foundation::paths::capsem_home()
        .join("credentials")
        .join("credential-store.json")
}

fn disk_store_write(
    path: &Path,
    provider: CredentialProvider,
    credential_ref: &str,
    raw_value: &str,
) -> Result<(), String> {
    if raw_value.len() > MAX_CREDENTIAL_BYTES {
        return Err("credential exceeds durable size limit".to_string());
    }
    let _guard = StoreLock::exclusive(path)?;
    let mut map = disk_store_load(path)?;
    let account = credential_store_account(provider, credential_ref);
    if !map.contains_key(&account) && map.len() >= MAX_CAPTURED_CREDENTIALS {
        return Err("credential durable store is full".to_string());
    }
    map.insert(account, raw_value.to_string());
    let json =
        serde_json::to_string_pretty(&map).map_err(|error| format!("serialize credential disk store: {error}"))?;
    write_secret_file(path, json.as_bytes())
}

fn disk_store_read(path: &Path, provider: CredentialProvider, credential_ref: &str) -> Result<String, String> {
    let _guard = StoreLock::shared(path)?;
    let map = disk_store_load(path)?;
    let account = credential_store_account(provider, credential_ref);
    map.get(&account)
        .cloned()
        .ok_or_else(|| format!("credential reference not found in disk store: {account}"))
}

fn disk_store_hydrate(path: &Path) -> Result<Vec<(CredentialProvider, String, String)>, String> {
    let _guard = StoreLock::shared(path)?;
    let map = disk_store_load(path)?;
    let mut entries = Vec::new();
    for (account, raw_value) in map {
        let Some((provider, credential_ref)) = parse_store_account(&account) else {
            warn!(account, "credential store: ignoring malformed disk account");
            continue;
        };
        entries.push((provider, credential_ref.to_string(), raw_value));
    }
    Ok(entries)
}

/// Cross-process lock on the store, held for one read-modify-write.
///
/// Every `capsem-process` on the host captures into the same file, and a
/// capture is load -> insert -> write-temp -> rename. A process-local mutex
/// orders that inside one process only; two processes interleave and the
/// later rename drops everything the earlier one added. The lock is an
/// `flock(2)` on a sibling file (never the store itself: the store is renamed
/// into place, so a lock on its inode would not survive the swap) and is
/// taken before the load, so the map written is the map that was read.
struct StoreLock {
    _lock: capsem_foundation::unix::lock::FileLock,
}

impl StoreLock {
    fn exclusive(store: &Path) -> Result<Self, String> {
        Self::acquire(store, capsem_foundation::unix::lock::LockMode::Exclusive)
    }

    fn shared(store: &Path) -> Result<Self, String> {
        Self::acquire(store, capsem_foundation::unix::lock::LockMode::Shared)
    }

    fn acquire(store: &Path, mode: capsem_foundation::unix::lock::LockMode) -> Result<Self, String> {
        let parent = store
            .parent()
            .ok_or_else(|| "credential store path has no parent directory".to_string())?;
        let file_name = store
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("credential-store.json");
        let lock_path = parent.join(format!(".{file_name}.lock"));
        capsem_foundation::unix::lock::acquire_until(
            &lock_path,
            mode,
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .map(|lock| Self { _lock: lock })
        .map_err(|error| format!("lock credential store {}: {error}", lock_path.display()))
    }
}

fn disk_store_load(path: &Path) -> Result<HashMap<String, String>, String> {
    match read_secret_file(path, "credential disk store")? {
        Some(bytes) if !bytes.trim_ascii().is_empty() => {
            serde_json::from_slice(&bytes).map_err(|error| format!("parse credential disk store: {error}"))
        }
        _ => Ok(HashMap::new()),
    }
}

fn parse_store_account(account: &str) -> Option<(CredentialProvider, &str)> {
    let (provider, credential_ref) = account.split_once(':')?;
    Some((credential_provider_from_str(provider)?, credential_ref))
}

/// Write the plaintext credential store owner-only and atomically.
///
/// The store holds every provider's raw secret, so it must never exist even
/// briefly as a world-readable file. The previous `fs::write` + `chmod` left a
/// 0644 window under the default umask. Here the bytes go into a sibling temp
/// created 0600, then a rename swings it into place -- the target is never
/// observable at looser permissions or as a partial file.
fn write_secret_file(path: &Path, data: &[u8]) -> Result<(), String> {
    capsem_foundation::unix::fs::atomic_write_private(path, data)
        .map_err(|error| format!("write credential disk store: {error}"))
}
