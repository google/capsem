//! Share a credential review within one VM owner generation.
use super::*;
use crate::instance::WorkerGrant;
use crate::owner_connection::OwnerConnection;
use capsem_credentials::HttpCredentialMetadata;

pub(crate) struct PendingCredential {
    pub(crate) id: uuid::Uuid,
    pub(crate) binding: HttpCredentialBinding,
    owner: WorkerGrant,
    complete: Mutex<bool>,
    pub(crate) review_id: tokio::sync::Mutex<Option<String>>,
}

impl PendingCredential {
    pub(super) fn save(
        &self,
        binding: HttpCredentialBinding,
        value: &str,
        persistence: CredentialPersistence,
    ) -> Result<HttpCredentialMetadata, String> {
        let mut complete = self
            .complete
            .lock()
            .map_err(|_| "credential registration unavailable")?;
        if self.owner.is_revoked() {
            return Err("credential request sandbox is no longer running".into());
        }
        if self.binding != binding {
            return Err("credential registration must use the requested HTTPS origin and placement".into());
        }
        if *complete {
            return Err("credential request already has a registered binding".into());
        }
        let metadata = CredentialStore::global().register_http_for(self.id, binding, value, persistence)?;
        *complete = true;
        drop(complete);
        Ok(metadata)
    }

    pub(crate) fn awaiting_value(&self) -> bool {
        self.complete.lock().is_ok_and(|complete| !*complete)
    }

    pub(crate) fn metadata(&self) -> HttpCredentialMetadata {
        HttpCredentialMetadata {
            id: self.id,
            origin: self.binding.origin(),
            placement: self.binding.placement().clone(),
        }
    }

    pub(crate) fn registration(&self) -> Option<api::CredentialBindingMetadata> {
        self.awaiting_value().then(|| binding_metadata(self.metadata()))
    }
}

pub(crate) fn reserve(
    state: &ServiceState,
    owner: &OwnerConnection,
    binding: HttpCredentialBinding,
    registered_id: Option<uuid::Uuid>,
) -> Result<Arc<PendingCredential>, AppError> {
    track(state, owner, binding.clone(), registered_id, |entry| {
        entry.binding == binding
    })
}

pub(crate) fn track_registered(
    state: &ServiceState,
    owner: &OwnerConnection,
    entry: &HttpCredentialMetadata,
) -> Result<Arc<PendingCredential>, AppError> {
    let binding = HttpCredentialBinding::new(&entry.origin, entry.placement.clone()).map_err(|_| {
        AppError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "registered credential scope unavailable".into(),
        )
    })?;
    track(state, owner, binding, Some(entry.id), |pending| pending.id == entry.id)
}

fn track(
    state: &ServiceState,
    owner: &OwnerConnection,
    binding: HttpCredentialBinding,
    registered_id: Option<uuid::Uuid>,
    matches: impl Fn(&PendingCredential) -> bool,
) -> Result<Arc<PendingCredential>, AppError> {
    let mut instances = state.instances.lock().unwrap();
    let instance = instances
        .get_mut(owner.id())
        .filter(|instance| instance.generation == owner.generation())
        .ok_or_else(crate::caller_auth::session::denied)?;
    let mut matching = instance.pending_credentials.iter().filter(|entry| matches(entry));
    if let Some(existing) = matching.next() {
        if matching.next().is_some() {
            return Err(AppError::new(
                StatusCode::CONFLICT,
                "several credential reviews match; select a binding ID".into(),
            ));
        }
        return Ok(Arc::clone(existing));
    }
    if instance.pending_credentials.len() >= capsem_proto::ENVIRONMENT_MAX_VARIABLES {
        return Err(AppError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "sandbox credential request limit reached".into(),
        ));
    }
    let reservation = Arc::new(PendingCredential {
        id: registered_id.unwrap_or_else(capsem_crypto::uuid_v4),
        binding,
        owner: instance.authority.grant(),
        complete: Mutex::new(registered_id.is_some()),
        review_id: tokio::sync::Mutex::new(None),
    });
    instance.pending_credentials.push(Arc::clone(&reservation));
    drop(instances);
    Ok(reservation)
}

pub(crate) fn for_owner(
    state: &ServiceState,
    owner: &OwnerConnection,
    id: uuid::Uuid,
) -> Option<Arc<PendingCredential>> {
    state
        .instances
        .lock()
        .unwrap()
        .get(owner.id())
        .filter(|instance| instance.generation == owner.generation())?
        .pending_credentials
        .iter()
        .find(|entry| entry.id == id)
        .cloned()
}

pub(super) fn find(state: &ServiceState, binding_id: &str) -> Result<Arc<PendingCredential>, AppError> {
    let id = parse_binding_id(binding_id)?;
    state
        .instances
        .lock()
        .unwrap()
        .values()
        .flat_map(|instance| &instance.pending_credentials)
        .find(|entry| entry.id == id)
        .cloned()
        .ok_or_else(|| {
            AppError::new(
                StatusCode::NOT_FOUND,
                "credential registration request unavailable".into(),
            )
        })
}
