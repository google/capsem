//! Operator-authorized handoff from a login application in one live VM.
use super::*;
use crate::caller_auth::AuthenticatedActor;
use crate::owner_connection::OwnerConnection;
use capsem_api::{CredentialLoginRequest, CredentialLoginStarted, CredentialLoginStatus};
use capsem_foundation::ipc_channel::Receiver;
use capsem_proto::credential_login::{LoginTicket, LOGIN_TIMEOUT_SECONDS};

pub(crate) async fn begin(
    actor: AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(request): Json<CredentialLoginRequest>,
) -> Result<Json<CredentialLoginStarted>, AppError> {
    actor.require_operator()?;
    let binding = HttpCredentialBinding::new(&request.binding.origin, request.binding.placement)
        .map_err(|error| AppError::new(StatusCode::BAD_REQUEST, error.into()))?;
    let registration = Registration::operator(&state, request.binding_id.as_deref())?;
    if let Registration::Requested(pending) = &registration {
        if pending.binding != binding {
            return Err(AppError::new(
                StatusCode::BAD_REQUEST,
                "credential login must use the requested HTTPS origin and placement".into(),
            ));
        }
    }
    let token = capsem_crypto::random::hex_token().map_err(|_| unavailable())?;
    let ticket = LoginTicket::new(token).map_err(|_| unavailable())?;
    let login_id = capsem_crypto::uuid_v4().to_string();
    let owner = {
        let mut instances = state.instances.lock().unwrap();
        let instance = instances.get_mut(&id).ok_or_else(|| AppError::vm_not_found(&id))?;
        if matches!(instance.credential_login, Some(CredentialLoginStatus::Pending { .. })) {
            return Err(AppError::new(
                StatusCode::CONFLICT,
                "a credential login is already pending".into(),
            ));
        }
        let owner = OwnerConnection::capture(instance).map_err(|_| unavailable())?;
        instance.credential_login = Some(CredentialLoginStatus::Pending {
            login_id: login_id.clone(),
        });
        drop(instances);
        owner
    };
    let (armed_tx, armed_rx) = tokio::sync::oneshot::channel();
    let work = Login {
        login_id: login_id.clone(),
        ticket: ticket.clone(),
        binding,
        storage: request.storage,
        registration,
    };
    tokio::spawn(run(state, owner, work, armed_tx));
    match armed_rx.await {
        Ok(true) => Ok(Json(CredentialLoginStarted {
            login_id,
            ticket,
            expires_in_seconds: LOGIN_TIMEOUT_SECONDS,
        })),
        _ => Err(unavailable()),
    }
}

pub(crate) async fn status(
    actor: AuthenticatedActor,
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Result<Json<CredentialLoginStatus>, AppError> {
    actor.require_operator()?;
    let instances = state.instances.lock().unwrap();
    let instance = instances.get(&id).ok_or_else(|| AppError::vm_not_found(&id))?;
    let status = instance.credential_login.clone();
    drop(instances);
    status
        .map(Json)
        .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "no credential login for this VM".into()))
}

struct Login {
    login_id: String,
    ticket: LoginTicket,
    binding: HttpCredentialBinding,
    storage: api::CredentialStorage,
    registration: Registration,
}

async fn run(state: Arc<ServiceState>, owner: OwnerConnection, work: Login, armed: tokio::sync::oneshot::Sender<bool>) {
    let Login {
        login_id,
        ticket,
        binding,
        storage,
        registration,
    } = work;
    let id = state.next_job_id();
    let accepted = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let (tx, rx) = owner.open(&state, "capsem-credential-login", false).await.ok()?;
        tx.send(ServiceToProcess::AwaitCredentialLogin { id, ticket })
            .await
            .ok()?;
        let reply = owner_reply(&owner, &rx, id).await?;
        matches!(reply, ProcessToService::CredentialLoginArmed { armed: true, .. }).then_some((tx, rx))
    })
    .await
    .ok()
    .flatten();
    let Some((_tx, rx)) = accepted else {
        finish(&state, &owner, CredentialLoginStatus::Failed { login_id });
        let _ = armed.send(false);
        return;
    };
    if armed.send(true).is_err() {
        finish(&state, &owner, CredentialLoginStatus::Failed { login_id });
        return;
    }
    let received = tokio::time::timeout(
        std::time::Duration::from_secs(LOGIN_TIMEOUT_SECONDS),
        owner_reply(&owner, &rx, id),
    )
    .await
    .ok()
    .flatten();
    let registered = if let Some(ProcessToService::CredentialLoginFinished { value: Some(value), .. }) = received {
        let session = owner.id().to_owned();
        let generation = owner.generation();
        state
            .off_worker(move |state| {
                let current = state.instances.lock().unwrap().get(&session).is_some_and(|instance| {
                    instance.generation == generation && !instance.authority.grant().is_revoked()
                });
                if !current {
                    return None;
                }
                save_injection(binding, value.as_str(), storage, registration).ok()
            })
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let status = match registered {
        Some(credential) => CredentialLoginStatus::Registered { login_id, credential },
        None => CredentialLoginStatus::Failed { login_id },
    };
    finish(&state, &owner, status);
}

async fn owner_reply(owner: &OwnerConnection, rx: &Receiver<ProcessToService>, id: u64) -> Option<ProcessToService> {
    loop {
        let message = tokio::select! {
            biased;
            () = owner.revoked() => return None,
            message = rx.recv() => message.ok()?,
        };
        if message.reply_id() == Some(id) {
            return Some(message);
        }
    }
}

fn finish(state: &ServiceState, owner: &OwnerConnection, status: CredentialLoginStatus) {
    let mut instances = state.instances.lock().unwrap();
    if let Some(instance) = instances
        .get_mut(owner.id())
        .filter(|instance| instance.generation == owner.generation())
    {
        if instance
            .credential_login
            .as_ref()
            .is_some_and(|current| current.login_id() == status.login_id())
        {
            instance.credential_login = Some(status);
        }
    }
}

fn unavailable() -> AppError {
    AppError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "credential login unavailable for this VM".into(),
    )
}

#[cfg(test)]
mod tests;
