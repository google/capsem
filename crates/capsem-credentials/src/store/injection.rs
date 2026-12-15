//! Explicit injection uses the same canonical references as captured credentials.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialPersistence {
    File,
    Memory,
}

impl CredentialStore {
    /// Persist before publishing when file storage is requested. Memory injection
    /// performs no file access and does not remove any previously persisted copy.
    pub fn inject(
        &self,
        provider: CredentialProvider,
        value: &str,
        persistence: CredentialPersistence,
    ) -> Result<String, String> {
        validate_value(value)?;
        let reference = capsem_proto::credential_reference::credential_reference(provider.as_str(), value);
        let _guard = self.durable_lock.lock().map_err(|_| "credential store unavailable")?;
        if persistence == CredentialPersistence::File {
            durable::write(provider, &reference, value).map_err(|_| "credential file persistence failed")?;
        }
        let key = credential_store_key(provider, &reference);
        let mut cache = self.cache.lock().map_err(|_| "credential store unavailable")?;
        let mut memory = self.memory_refs.lock().map_err(|_| "credential store unavailable")?;
        cache.insert(key.clone(), value.to_owned());
        if persistence == CredentialPersistence::Memory {
            memory.insert(key);
        } else {
            memory.remove(&key);
        }
        drop(memory);
        drop(cache);
        Ok(reference)
    }
}

fn validate_value(value: &str) -> Result<(), String> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err("invalid credential material".into());
    }
    Ok(())
}
