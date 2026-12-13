use capsem_crypto::secrets::Zeroizing;
use capsem_proto::credential_reference::{is_http_credential_reference, HTTP_CREDENTIAL_REF_PREFIX};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use super::{CredentialPersistence, CredentialStore};
use crate::{durable, HttpCredentialBinding, HttpCredentialPlacement};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpCredentialMetadata {
    pub id: Uuid,
    pub origin: String,
    pub placement: HttpCredentialPlacement,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct StoredHttpCredential {
    pub(crate) metadata: HttpCredentialMetadata,
    reference: String,
    pub(crate) value: String,
}

impl StoredHttpCredential {
    pub(crate) fn matches_input(&self, other: &Self) -> bool {
        self.metadata.origin == other.metadata.origin
            && self.metadata.placement == other.metadata.placement
            && self.value == other.value
    }
}

impl CredentialStore {
    pub fn register_http(
        &self,
        binding: HttpCredentialBinding,
        value: &str,
        persistence: CredentialPersistence,
    ) -> Result<HttpCredentialMetadata, String> {
        self.save_http(binding, value, persistence, None, false)
    }

    /// Complete an operator-approved registration under its reserved ID.
    pub fn register_http_for(
        &self,
        id: Uuid,
        binding: HttpCredentialBinding,
        value: &str,
        persistence: CredentialPersistence,
    ) -> Result<HttpCredentialMetadata, String> {
        self.save_http(binding, value, persistence, Some(id), false)
    }

    /// Reload an explicit startup entry without replacing its existing reference.
    pub fn import_http(
        &self,
        binding: HttpCredentialBinding,
        value: &str,
        persistence: CredentialPersistence,
    ) -> Result<HttpCredentialMetadata, String> {
        self.save_http(binding, value, persistence, None, true)
    }

    fn save_http(
        &self,
        binding: HttpCredentialBinding,
        value: &str,
        persistence: CredentialPersistence,
        reserved: Option<Uuid>,
        reuse: bool,
    ) -> Result<HttpCredentialMetadata, String> {
        let _guard = self.durable_lock.lock().map_err(|_| "credential store unavailable")?;
        validate_value(value)?;
        let token = capsem_crypto::random::hex_token().map_err(|_| "credential entropy unavailable")?;
        let id = match reserved {
            Some(id) if self.http_record(id)?.is_some() => return Err("HTTP credential is already registered".into()),
            Some(id) => id,
            None => capsem_crypto::uuid_v4(),
        };
        let metadata = HttpCredentialMetadata {
            id,
            origin: binding.origin(),
            placement: binding.placement().clone(),
        };
        let record = StoredHttpCredential {
            metadata: metadata.clone(),
            reference: format!("{HTTP_CREDENTIAL_REF_PREFIX}{token}"),
            value: value.to_owned(),
        };
        match persistence {
            CredentialPersistence::File => durable::write_http(record, reuse),
            CredentialPersistence::Memory => {
                let mut memory = self.http_memory.lock().map_err(|_| "credential store unavailable")?;
                if reuse {
                    if let Some(existing) = memory
                        .values()
                        .filter(|existing| existing.matches_input(&record))
                        .min_by_key(|existing| existing.metadata.id)
                    {
                        return Ok(existing.metadata.clone());
                    }
                }
                if memory.len() >= durable::MAX_CAPTURED_CREDENTIALS {
                    return Err("HTTP credential store is full".into());
                }
                memory.insert(id, record);
                drop(memory);
                Ok(metadata)
            }
        }
    }

    pub fn http_metadata(&self, id: Uuid) -> Result<Option<HttpCredentialMetadata>, String> {
        Ok(self.http_record(id)?.map(|record| record.metadata))
    }

    pub fn http_inventory(&self, approved: Option<&[Uuid]>) -> Result<Vec<HttpCredentialMetadata>, String> {
        if approved.is_some_and(|approved| approved.is_empty()) {
            return Ok(Vec::new());
        }
        let mut entries = {
            let _guard = self.durable_lock.lock().map_err(|_| "credential store unavailable")?;
            let mut entries = durable::list_http_metadata(approved)?;
            entries.extend(
                self.http_memory
                    .lock()
                    .map_err(|_| "credential store unavailable")?
                    .iter()
                    .filter(|(id, _)| approved.is_none_or(|approved| approved.contains(id)))
                    .map(|(_, record)| record.metadata.clone()),
            );
            entries
        };
        entries.sort_unstable_by_key(|entry| entry.id);
        Ok(entries)
    }

    /// Replace the material without changing the origin, placement, or reference.
    pub fn rotate_http(&self, id: Uuid, value: &str) -> Result<bool, String> {
        validate_value(value)?;
        let _guard = self.durable_lock.lock().map_err(|_| "credential store unavailable")?;
        let mut memory = self.http_memory.lock().map_err(|_| "credential store unavailable")?;
        if let Some(record) = memory.get_mut(&id) {
            drop(Zeroizing::new(std::mem::replace(&mut record.value, value.to_owned())));
            return Ok(true);
        }
        drop(memory);
        durable::update_http(id, Some(value))
    }

    /// Remove material for every sandbox bound to this record.
    pub fn revoke_http(&self, id: Uuid) -> Result<bool, String> {
        let _guard = self.durable_lock.lock().map_err(|_| "credential store unavailable")?;
        if let Some(record) = self
            .http_memory
            .lock()
            .map_err(|_| "credential store unavailable")?
            .remove(&id)
        {
            drop(Zeroizing::new(record.value));
            return Ok(true);
        }
        durable::update_http(id, None)
    }

    /// Callers supply only the credential IDs admitted for the active sandbox.
    pub fn http_reference(&self, id: Uuid, approved: &[Uuid]) -> Result<Option<String>, String> {
        if !approved.contains(&id) {
            return Ok(None);
        }
        Ok(self.http_record(id)?.map(|record| record.reference))
    }

    pub fn resolve_http(
        &self,
        approved: &[Uuid],
        reference: &str,
        destination: &Url,
        placement: &HttpCredentialPlacement,
    ) -> Result<Option<Zeroizing<String>>, String> {
        if !is_http_credential_reference(reference) {
            return Ok(None);
        }
        for id in approved {
            let Some(record) = self.http_record(*id)? else {
                continue;
            };
            if record.reference == reference {
                let binding = HttpCredentialBinding::new(&record.metadata.origin, record.metadata.placement)?;
                return Ok(binding
                    .permits(destination, placement)
                    .then(|| Zeroizing::new(record.value)));
            }
        }
        Ok(None)
    }

    fn http_record(&self, id: Uuid) -> Result<Option<StoredHttpCredential>, String> {
        if let Some(record) = self
            .http_memory
            .lock()
            .map_err(|_| "credential store unavailable")?
            .get(&id)
            .cloned()
        {
            return Ok(Some(record));
        }
        durable::read_http(id)
    }
}

fn validate_value(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > durable::MAX_CREDENTIAL_BYTES || value.chars().any(char::is_control) {
        return Err("invalid HTTP credential material".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
