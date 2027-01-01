//! Who may get a channel to the session's ledger, and when again.

use super::*;
use capsem_proto::ledger::LedgerClientRole;

/// Below the worker's own wait for a grant, so a slow ledger refuses one
/// request instead of ending the worker's whole capability channel.
const REPLACE_TIMEOUT: Duration = Duration::from_secs(8);

pub(super) enum LedgerSource {
    #[cfg(test)]
    Ready(Option<LedgerClient>),
    Session {
        workers: Arc<LedgerWorkers>,
        session_id: String,
        database: PathBuf,
        log_path: PathBuf,
        role: LedgerClientRole,
        /// The worker got its first channel.
        granted: bool,
    },
}

impl LedgerSource {
    pub(super) fn vm_owner(workers: Arc<LedgerWorkers>, session_id: &str, session_dir: &Path) -> Self {
        Self::session(workers, session_id, session_dir, LedgerClientRole::VmOwner, false)
    }

    pub(super) fn proxy(workers: Arc<LedgerWorkers>, session_id: &str, session_dir: &Path) -> Self {
        Self::session(workers, session_id, session_dir, LedgerClientRole::Proxy, true)
    }

    #[cfg(test)]
    pub(super) fn ready(client: LedgerClient) -> Self {
        Self::Ready(Some(client))
    }

    fn session(
        workers: Arc<LedgerWorkers>,
        session_id: &str,
        session_dir: &Path,
        role: LedgerClientRole,
        granted: bool,
    ) -> Self {
        Self::Session {
            workers,
            session_id: session_id.to_string(),
            database: session_dir.join("session.db"),
            log_path: session_dir.join("ledger.log"),
            role,
            granted,
        }
    }

    /// One channel at a time: another only once the previous one is closed or
    /// its ledger worker is gone. Without a first channel there is no session,
    /// so that failure ends the broker; a later one only refuses the request.
    pub(super) async fn acquire(
        &mut self,
        authority: &WorkerGrant,
    ) -> Result<Result<LedgerClient, UpstreamGrantDenial>, String> {
        match self {
            #[cfg(test)]
            Self::Ready(client) => Ok(client.take().ok_or(UpstreamGrantDenial::InvalidResource)),
            Self::Session {
                workers,
                session_id,
                database,
                log_path,
                role,
                granted,
            } => {
                if !*granted {
                    let client = workers
                        .acquire(session_id, database, log_path, *role)
                        .await
                        .map_err(|error| format!("acquire VM ledger channel: {error:#}"))?;
                    *granted = true;
                    return Ok(Ok(client));
                }
                // A retired session must not get a new ledger worker.
                if authority.is_revoked() {
                    return Ok(Err(UpstreamGrantDenial::Revoked));
                }
                if workers.has_client(session_id, *role).await {
                    return Ok(Err(UpstreamGrantDenial::InvalidResource));
                }
                let replacement = tokio::time::timeout(REPLACE_TIMEOUT, async {
                    // The first attempt may be what finds the worker dead.
                    match workers.acquire(session_id, database, log_path, *role).await {
                        Ok(client) => Ok(client),
                        Err(_) => workers.acquire(session_id, database, log_path, *role).await,
                    }
                })
                .await;
                match replacement {
                    Ok(Ok(client)) => {
                        warn!(session_id, ?role, "replaced a lost ledger channel");
                        Ok(Ok(client))
                    }
                    Ok(Err(error)) => {
                        warn!(
                            session_id,
                            ?role,
                            error = format!("{error:#}"),
                            "could not replace a lost ledger channel"
                        );
                        Ok(Err(UpstreamGrantDenial::ConnectFailed))
                    }
                    Err(_) => {
                        warn!(session_id, ?role, "replacing a lost ledger channel timed out");
                        Ok(Err(UpstreamGrantDenial::ConnectFailed))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
