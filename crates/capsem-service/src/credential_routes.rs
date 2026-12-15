//! Explicit credentials enter the broker; HTTP responses contain references only.
use super::*;
use capsem_credentials::{CredentialPersistence, CredentialStore, HttpCredentialBinding, HttpCredentialMetadata};
pub(crate) mod login;
pub(crate) mod reservations;
pub(crate) mod startup;

pub(crate) async fn list(
    actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
) -> Result<Json<api::CredentialInventoryResponse>, AppError> {
    actor.require_operator()?;
    inventory(&state, None).await.map(Json)
}

pub(crate) async fn inventory(
    state: &Arc<ServiceState>,
    approved: Option<Vec<uuid::Uuid>>,
) -> Result<api::CredentialInventoryResponse, AppError> {
    let entries = state
        .off_worker(move |_| CredentialStore::global().http_inventory(approved.as_deref()))
        .await?
        .map_err(|_| {
            AppError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "credential inventory unavailable".into(),
            )
        })?;
    Ok(api::CredentialInventoryResponse {
        bindings: entries.into_iter().map(binding_metadata).collect(),
    })
}

fn binding_metadata(entry: HttpCredentialMetadata) -> api::CredentialBindingMetadata {
    api::CredentialBindingMetadata {
        binding_id: entry.id.to_string(),
        binding: api::CredentialHttpBinding {
            origin: entry.origin,
            placement: entry.placement,
        },
    }
}

pub(crate) async fn inject(
    actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    payload: Result<Json<api::CredentialInjectRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<api::CredentialInjectResponse>, AppError> {
    actor.require_operator()?;
    let Json(request) =
        payload.map_err(|_| AppError::new(StatusCode::BAD_REQUEST, "invalid credential injection request".into()))?;
    let registration = Registration::operator(&state, request.binding_id.as_deref())?;
    let response = state
        .off_worker(move |_| store_injection(request, registration))
        .await?
        .map_err(|error| AppError::new(StatusCode::BAD_REQUEST, error))?;
    Ok(Json(response))
}

pub(crate) async fn rotate(
    actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(binding_id): Path<String>,
    payload: Result<Json<api::CredentialRotateRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<api::CredentialBindingResponse>, AppError> {
    actor.require_operator()?;
    let id = parse_binding_id(&binding_id)?;
    let Json(request) =
        payload.map_err(|_| AppError::new(StatusCode::BAD_REQUEST, "invalid credential rotation request".into()))?;
    let rotated = state
        .off_worker(move |_| {
            let value = capsem_crypto::secrets::Zeroizing::new(request.value);
            CredentialStore::global().rotate_http(id, &value)
        })
        .await?
        .map_err(|error| AppError::new(StatusCode::BAD_REQUEST, error))?;
    if !rotated {
        return Err(AppError::new(
            StatusCode::NOT_FOUND,
            "credential binding unavailable".into(),
        ));
    }
    Ok(Json(api::CredentialBindingResponse { binding_id }))
}

pub(crate) async fn revoke(
    actor: crate::caller_auth::AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(binding_id): Path<String>,
) -> Result<Json<api::CredentialBindingResponse>, AppError> {
    actor.require_operator()?;
    let id = parse_binding_id(&binding_id)?;
    state
        .off_worker(move |_| CredentialStore::global().revoke_http(id))
        .await?
        .map_err(|_| AppError::new(StatusCode::SERVICE_UNAVAILABLE, "credential store unavailable".into()))?;
    Ok(Json(api::CredentialBindingResponse { binding_id }))
}

pub(crate) fn parse_binding_id(id: &str) -> Result<uuid::Uuid, AppError> {
    uuid::Uuid::parse_str(id)
        .ok()
        .filter(|parsed| !parsed.is_nil() && parsed.to_string() == id)
        .ok_or_else(|| {
            AppError::new(
                StatusCode::BAD_REQUEST,
                "canonical credential binding UUID required".into(),
            )
        })
}

enum Registration {
    New,
    Startup,
    Requested(Arc<reservations::PendingCredential>),
}

impl Registration {
    fn operator(state: &ServiceState, binding_id: Option<&str>) -> Result<Self, AppError> {
        match binding_id {
            Some(id) => reservations::find(state, id).map(Self::Requested),
            None => Ok(Self::New),
        }
    }
}

fn store_injection(
    request: api::CredentialInjectRequest,
    registration: Registration,
) -> Result<api::CredentialInjectResponse, String> {
    if matches!(registration, Registration::Startup) && request.binding_id.is_some() {
        return Err("startup inputs cannot complete a sandbox credential request".into());
    }
    let value = capsem_crypto::secrets::Zeroizing::new(request.value);
    let binding = HttpCredentialBinding::new(&request.binding.origin, request.binding.placement)?;
    save_injection(binding, &value, request.storage, registration)
}

fn save_injection(
    binding: HttpCredentialBinding,
    value: &str,
    storage: api::CredentialStorage,
    registration: Registration,
) -> Result<api::CredentialInjectResponse, String> {
    let persistence = match storage {
        api::CredentialStorage::File => CredentialPersistence::File,
        api::CredentialStorage::Memory => CredentialPersistence::Memory,
    };
    let store = CredentialStore::global();
    let record = match registration {
        Registration::New => store.register_http(binding, value, persistence)?,
        Registration::Startup => store.import_http(binding, value, persistence)?,
        Registration::Requested(pending) => pending.save(binding, value, persistence)?,
    };
    let credential_ref = store
        .http_reference(record.id, &[record.id])?
        .ok_or("registered credential unavailable")?;
    Ok(api::CredentialInjectResponse {
        credential_ref,
        storage,
        binding_id: record.id.to_string(),
    })
}

#[cfg(test)]
mod tests;
