use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use capsem_crypto::secrets::Zeroizing;
use tracing::warn;

use crate::oauth::Secret;
use crate::provider::credential_provider_from_str;
use crate::{credential_store_account, CredentialProvider};

pub const STORE_PATH_ENV: &str = "CAPSEM_CREDENTIAL_STORE_PATH";
pub(crate) const MAX_CAPTURED_CREDENTIALS: usize = 1024;
pub(crate) const MAX_CREDENTIAL_BYTES: usize = 4096;
/// Ceiling on the serialized durable store file (1024 x 4 KiB plus JSON escaping/formatting headroom).
pub(crate) const MAX_STORE_BYTES: usize = 8 * 1024 * 1024;
const STORE_SIZE_LIMIT_ERROR: &str = "credential disk store exceeds size limit";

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

pub(crate) fn read(provider: CredentialProvider, credential_ref: &str) -> Result<Secret, String> {
    disk_store_read(
        store_path_override().unwrap_or_else(default_store_path).as_path(),
        provider,
        credential_ref,
    )
}

pub(crate) fn hydrate() -> Result<Vec<(CredentialProvider, String, Secret)>, String> {
    disk_store_hydrate(store_path_override().unwrap_or_else(default_store_path).as_path())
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
    map.insert(account, Secret::new(raw_value.to_string()));
    let view: HashMap<&str, &str> = map
        .iter()
        .map(|(key, secret)| (key.as_str(), secret.expose()))
        .collect();
    let mut writer = BoundedZeroizingWriter::new(MAX_STORE_BYTES);
    serde_json::to_writer_pretty(&mut writer, &view).map_err(|error| {
        if error.io_error_kind() == Some(std::io::ErrorKind::InvalidData) {
            STORE_SIZE_LIMIT_ERROR.to_string()
        } else {
            format!("serialize credential disk store: {error}")
        }
    })?;
    write_secret_file(path, &writer.buf)
}

fn disk_store_read(path: &Path, provider: CredentialProvider, credential_ref: &str) -> Result<Secret, String> {
    let _guard = StoreLock::shared(path)?;
    let mut map = disk_store_load(path)?;
    let account = credential_store_account(provider, credential_ref);
    map.remove(&account)
        .ok_or_else(|| format!("credential reference not found in disk store: {account}"))
}

fn disk_store_hydrate(path: &Path) -> Result<Vec<(CredentialProvider, String, Secret)>, String> {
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

fn disk_store_load(path: &Path) -> Result<HashMap<String, Secret>, String> {
    let file = match capsem_foundation::unix::fs::open_single_link_file_no_follow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(format!("open credential disk store: {error}")),
    };
    capsem_foundation::unix::fs::validate_owner_no_external_write(
        &file,
        capsem_foundation::unix::process::current_uid(),
    )
    .map_err(|error| format!("validate credential disk store: {error}"))?;
    let mut reader = file.take(MAX_STORE_BYTES.saturating_add(1) as u64);
    let mut writer = BoundedZeroizingWriter::new(MAX_STORE_BYTES);
    let mut scratch = Zeroizing::new([0u8; 8192]);
    loop {
        match reader.read(&mut *scratch) {
            Ok(0) => break,
            Ok(count) => writer
                .write_all(&scratch[..count])
                .map_err(|_| STORE_SIZE_LIMIT_ERROR.to_string())?,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("read credential disk store: {error}")),
        }
    }
    let bytes = writer.buf;
    if std::str::from_utf8(&bytes).is_ok_and(|text| text.trim().is_empty()) {
        return Ok(HashMap::new());
    }
    serde_json::from_slice(&bytes).map_err(|error| format!("parse credential disk store: {error}"))
}

fn parse_store_account(account: &str) -> Option<(CredentialProvider, &str)> {
    let (provider, credential_ref) = account.split_once(':')?;
    Some((credential_provider_from_str(provider)?, credential_ref))
}

struct BoundedZeroizingWriter {
    buf: Zeroizing<Vec<u8>>,
    limit: usize,
}

impl BoundedZeroizingWriter {
    fn new(limit: usize) -> Self {
        Self {
            buf: Zeroizing::new(Vec::new()),
            limit,
        }
    }

    fn grow_to(&mut self, needed: usize) {
        if needed <= self.buf.capacity() {
            return;
        }
        let next_cap = self
            .buf
            .capacity()
            .saturating_mul(2)
            .max(needed)
            .max(256)
            .min(self.limit);
        let mut next = Zeroizing::new(Vec::with_capacity(next_cap));
        next.extend_from_slice(&self.buf);
        // Dropping the previous Zeroizing<Vec<u8>> wipes its heap buffer before freeing.
        drop(std::mem::replace(&mut self.buf, next));
    }
}

impl Write for BoundedZeroizingWriter {
    fn write(&mut self, chunk: &[u8]) -> std::io::Result<usize> {
        let Some(needed) = self.buf.len().checked_add(chunk.len()).filter(|&n| n <= self.limit) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                STORE_SIZE_LIMIT_ERROR,
            ));
        };
        self.grow_to(needed);
        self.buf.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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
