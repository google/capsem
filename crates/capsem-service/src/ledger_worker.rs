//! Trusted lifecycle and channel-grant coordinator for one session ledger.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "S09-004 wires producer and reader clients to the supervised ledger"
    )
)]

use std::fmt::Write as _;
use std::io;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use capsem_foundation::unix::router_channel::{DescriptorReceiver, DescriptorSender};
use capsem_proto::ledger::{LedgerChannelGrant, LedgerClientRole, LedgerGeneration};
use capsem_proto::ledger_control::{
    decode_ledger_control_event, encode_ledger_control_event, encode_ledger_control_request, LedgerControlEvent,
    LedgerControlRequest, LEDGER_CONTROL_FRAME_SIZE, LEDGER_CONTROL_MAX_FDS,
};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::instance::{WorkerAuthority, WorkerGrant};

mod retention;

#[cfg(any(not(test), feature = "native-acceptance"))]
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(all(test, not(feature = "native-acceptance")))]
const STARTUP_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(any(not(test), feature = "native-acceptance"))]
const OPERATION_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(all(test, not(feature = "native-acceptance")))]
const OPERATION_TIMEOUT: Duration = Duration::from_secs(2);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const COMMAND_QUEUE_CAPACITY: usize = 64;
const DENIAL_QUEUE_CAPACITY: usize = 64;

/// The role of every client that still holds its channel, by client id.
type LiveClients = Arc<std::sync::Mutex<std::collections::HashMap<u64, LedgerClientRole>>>;

type ControlSender = DescriptorSender<LEDGER_CONTROL_FRAME_SIZE, LEDGER_CONTROL_MAX_FDS>;
type ControlReceiver = DescriptorReceiver<LEDGER_CONTROL_FRAME_SIZE, LEDGER_CONTROL_MAX_FDS>;
type ControlFrame = capsem_foundation::unix::router_channel::DescriptorFrame<LEDGER_CONTROL_FRAME_SIZE>;

struct LedgerSlot {
    database: PathBuf,
    worker: LedgerWorker,
}

#[derive(Clone)]
pub(crate) struct LedgerDenial {
    pub(crate) session_id: Arc<str>,
    database: Arc<Path>,
    authority: WorkerGrant,
}

impl LedgerDenial {
    pub(crate) fn owns_session_directory(&self, directory: &Path) -> bool {
        !self.authority.is_revoked() && self.database.parent() == Some(directory)
    }
}

struct DenialTarget {
    session_id: Arc<str>,
    sender: broadcast::Sender<LedgerDenial>,
}

type DenialRelay = (broadcast::Sender<LedgerDenial>, LedgerDenial);

/// Whether the session directory that held `database` is gone. A directory
/// that cannot be read counts as still there: its worker keeps its slot.
async fn session_moved_from(database: &Path) -> bool {
    match database.parent() {
        Some(session) => matches!(tokio::fs::try_exists(session).await, Ok(false)),
        None => false,
    }
}

/// Service-owned table that serializes each session's ledger lifetime.
pub(crate) struct LedgerWorkers {
    binary: PathBuf,
    retention_policy: Option<fn() -> u64>,
    slots: tokio::sync::Mutex<std::collections::HashMap<String, LedgerSlot>>,
    denials: broadcast::Sender<LedgerDenial>,
}

impl LedgerWorkers {
    pub(crate) fn new(binary: PathBuf, retention_policy: Option<fn() -> u64>) -> Self {
        Self {
            binary,
            retention_policy,
            slots: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            denials: broadcast::channel(DENIAL_QUEUE_CAPACITY).0,
        }
    }

    pub(crate) fn subscribe_denials(&self) -> broadcast::Receiver<LedgerDenial> {
        self.denials.subscribe()
    }

    /// Acquire a role-bound channel from the one worker for `session_id`.
    /// The slot lock deliberately spans readiness: no replacement generation
    /// can start before a stopped generation has been fully reaped.
    pub(crate) async fn acquire(
        self: &Arc<Self>,
        session_id: &str,
        database: &Path,
        log_path: &Path,
        role: LedgerClientRole,
    ) -> Result<LedgerClient> {
        let worker = {
            let mut slots = self.slots.lock().await;
            let mut watcher = None;
            if slots
                .get(session_id)
                .is_some_and(|slot| slot.worker.stop_receiver().borrow().is_some() && slot.database == database)
            {
                slots.remove(session_id);
            }
            if let Some(slot) = slots.get(session_id).filter(|slot| slot.database != database) {
                if session_moved_from(&slot.database).await {
                    let worker = slot.worker.clone();
                    slots.remove(session_id);
                    if let Err(error) = worker.shutdown().await {
                        tracing::warn!(session_id, %error, "ledger worker of a moved session did not stop cleanly");
                    }
                }
            }
            let selected = if let Some(slot) = slots.get(session_id) {
                if slot.database != database {
                    bail!(
                        "ledger worker slot for {session_id} owns {}, not {}",
                        slot.database.display(),
                        database.display()
                    );
                }
                slot.worker.clone()
            } else {
                let worker = self.spawn(session_id, database, log_path).await.with_context(|| {
                    format!(
                        "open the session's event record {} (details in {})",
                        database.display(),
                        log_path.display()
                    )
                })?;
                slots.insert(
                    session_id.to_string(),
                    LedgerSlot {
                        database: database.to_path_buf(),
                        worker: worker.clone(),
                    },
                );
                watcher = Some((worker.generation(), worker.stop_receiver()));
                worker
            };
            drop(slots);
            if let Some((generation, mut stopped)) = watcher {
                let registry = Arc::clone(self);
                let watched_session_id = session_id.to_string();
                tokio::spawn(async move {
                    if stopped.borrow().is_none() {
                        let _ = stopped.changed().await;
                    }
                    let mut slots = registry.slots.lock().await;
                    if slots
                        .get(&watched_session_id)
                        .is_some_and(|slot| slot.worker.generation() == generation)
                    {
                        slots.remove(&watched_session_id);
                    }
                });
            }
            selected
        };
        worker.connect(role).await
    }

    /// Whether a client of this role still holds its channel.
    pub(crate) async fn has_client(&self, session_id: &str, role: LedgerClientRole) -> bool {
        self.slots.lock().await.get(session_id).is_some_and(|slot| {
            slot.worker.stopped.borrow().is_none()
                && slot.worker.clients.lock().unwrap().values().any(|held| *held == role)
        })
    }

    /// Stop and reap the current generation before vacating its slot.
    pub(crate) async fn shutdown(&self, session_id: &str) -> Result<()> {
        let Some((worker, database)) = self
            .slots
            .lock()
            .await
            .get(session_id)
            .map(|slot| (slot.worker.clone(), slot.database.clone()))
        else {
            return Ok(());
        };
        let generation = worker.generation();
        if let Some(policy) = self.retention_policy {
            // Settings resolution may read files; it belongs off the runtime,
            // and is resolved now so a live configuration change is honored.
            let retained = match tokio::task::spawn_blocking(policy).await {
                Ok(days) => retention::apply(&worker, &database, days).await,
                Err(error) => Err(anyhow!(error)),
            };
            if let Err(error) = retained {
                // A failed trim keeps too much data; still stop and reap the
                // worker rather than abandoning its generation on an error.
                tracing::warn!(session_id, %error, "session archive retention failed");
            }
        }
        let result = worker.shutdown().await;
        let mut slots = self.slots.lock().await;
        if slots
            .get(session_id)
            .is_some_and(|slot| slot.worker.generation() == generation)
        {
            slots.remove(session_id);
        }
        result
    }

    /// Stop every remaining worker before the service exits. Continue after one failed shutdown so no sibling
    /// generation is left running merely because an earlier child was sick.
    pub(crate) async fn shutdown_all(&self) {
        let session_ids = self.slots.lock().await.keys().cloned().collect::<Vec<_>>();
        for session_id in session_ids {
            if let Err(error) = self.shutdown(&session_id).await {
                tracing::warn!(session_id, %error, "failed to stop ledger worker during service shutdown");
            }
        }
    }

    async fn spawn(&self, session_id: &str, database: &Path, log_path: &Path) -> Result<LedgerWorker> {
        let log = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .await
            .with_context(|| format!("open {}", log_path.display()))?
            .into_std()
            .await;
        LedgerWorker::spawn(
            &self.binary,
            database,
            Stdio::from(log.try_clone()?),
            Stdio::from(log),
            DenialTarget {
                session_id: Arc::from(session_id),
                sender: self.denials.clone(),
            },
        )
        .await
    }

    #[cfg(test)]
    async fn generation(&self, session_id: &str) -> Option<LedgerGeneration> {
        self.slots
            .lock()
            .await
            .get(session_id)
            .map(|slot| slot.worker.generation())
    }
}

#[derive(Debug)]
pub(crate) struct LedgerClient {
    stream: UnixStream,
    grant: LedgerChannelGrant,
}

impl LedgerClient {
    pub(crate) const fn grant(&self) -> LedgerChannelGrant {
        self.grant
    }

    pub(crate) fn into_parts(self) -> (UnixStream, LedgerChannelGrant) {
        (self.stream, self.grant)
    }

    #[cfg(test)]
    pub(crate) fn test_pair(grant: LedgerChannelGrant) -> io::Result<(Self, UnixStream)> {
        let (stream, worker) = UnixStream::pair()?;
        Ok((Self { stream, grant }, worker))
    }
}

#[derive(Clone)]
pub(crate) struct LedgerWorker {
    generation: LedgerGeneration,
    commands: mpsc::Sender<CommandRequest>,
    stopped: watch::Receiver<Option<String>>,
    clients: LiveClients,
}

impl LedgerWorker {
    async fn spawn(
        binary: &Path,
        database: &Path,
        stdout: Stdio,
        stderr: Stdio,
        denials: DenialTarget,
    ) -> Result<Self> {
        let generation = fresh_generation();
        let mut command = Command::new(binary);
        command.env_clear().stdout(stdout).stderr(stderr).kill_on_drop(true);
        #[cfg(test)]
        crate::tests::retain_coverage_profile(&mut command);
        launch(
            command,
            database,
            generation,
            SHUTDOWN_TIMEOUT,
            Some(denials),
            |command, generation, database| {
                command
                    .arg("--parent-pid")
                    .arg(std::process::id().to_string())
                    .arg("--database")
                    .arg(database)
                    .arg("--generation")
                    .arg(generation_hex(generation));
            },
        )
        .await
    }

    pub(crate) const fn generation(&self) -> LedgerGeneration {
        self.generation
    }

    pub(crate) async fn connect(&self, role: LedgerClientRole) -> Result<LedgerClient> {
        let (completed, result) = oneshot::channel();
        self.commands
            .send(CommandRequest::Connect { role, completed })
            .await
            .map_err(|_| anyhow!(self.stop_reason("ledger worker supervisor stopped before accepting a client")))?;
        result
            .await
            .map_err(|_| anyhow!(self.stop_reason("ledger worker supervisor stopped with a client pending")))?
    }

    pub(crate) async fn shutdown(self) -> Result<()> {
        let (completed, result) = oneshot::channel();
        self.commands
            .send(CommandRequest::Shutdown { completed })
            .await
            .map_err(|_| anyhow!(self.stop_reason("ledger worker supervisor already stopped")))?;
        result
            .await
            .map_err(|_| anyhow!(self.stop_reason("ledger worker supervisor stopped during shutdown")))?
    }

    pub(crate) fn stop_receiver(&self) -> watch::Receiver<Option<String>> {
        self.stopped.clone()
    }

    fn stop_reason(&self, fallback: &str) -> String {
        self.stopped.borrow().clone().unwrap_or_else(|| fallback.to_string())
    }
}

enum CommandRequest {
    Connect {
        role: LedgerClientRole,
        completed: oneshot::Sender<Result<LedgerClient>>,
    },
    Shutdown {
        completed: oneshot::Sender<Result<()>>,
    },
}

struct WorkerProcess {
    generation: LedgerGeneration,
    child: Child,
    control_tx: ControlSender,
    control_events: mpsc::Receiver<io::Result<ControlFrame>>,
    control_reader: Option<tokio::task::JoinHandle<()>>,
    next_client_id: u64,
    clients: LiveClients,
    shutdown_timeout: Duration,
}

async fn launch(
    mut command: Command,
    database: &Path,
    generation: LedgerGeneration,
    shutdown_timeout: Duration,
    denials: Option<DenialTarget>,
    configure: impl FnOnce(&mut Command, LedgerGeneration, &Path),
) -> Result<LedgerWorker> {
    if !database.is_absolute() || database.file_name().and_then(|name| name.to_str()) != Some("session.db") {
        bail!("ledger database must be an absolute session.db path");
    }
    let (coordinator, child_control) = UnixStream::pair().context("create ledger control channel")?;
    configure(&mut command, generation, database);
    command.stdin(Stdio::from(OwnedFd::from(child_control)));
    let child = command.spawn().context("spawn capsem-ledger")?;
    let control_tx = ControlSender::new(coordinator.try_clone()?).context("open ledger control sender")?;
    let control_rx = ControlReceiver::new(coordinator).context("open ledger control receiver")?;
    let denial_authority = WorkerAuthority::default();
    let denials = denials.map(|target| {
        (
            target.sender,
            LedgerDenial {
                session_id: target.session_id,
                database: Arc::from(database),
                authority: denial_authority.grant(),
            },
        )
    });
    let process = WorkerProcess::start(child, control_tx, control_rx, generation, shutdown_timeout, denials).await?;
    let clients = Arc::clone(&process.clients);
    let (commands, requests) = mpsc::channel(COMMAND_QUEUE_CAPACITY);
    let (stopped_tx, stopped) = watch::channel(None);
    tokio::spawn(supervise(process, requests, stopped_tx, denial_authority));
    Ok(LedgerWorker {
        generation,
        commands,
        stopped,
        clients,
    })
}

impl WorkerProcess {
    async fn start(
        child: Child,
        control_tx: ControlSender,
        control_rx: ControlReceiver,
        generation: LedgerGeneration,
        shutdown_timeout: Duration,
        denials: Option<DenialRelay>,
    ) -> Result<Self> {
        let mut pending = PendingWorker {
            child,
            control_tx,
            control_rx,
        };
        let ready = tokio::time::timeout(STARTUP_TIMEOUT, pending.recv_event()).await;
        match ready {
            Ok(Ok(LedgerControlEvent::Ready { generation: announced })) if announced == generation => {}
            Ok(Ok(LedgerControlEvent::Ready { .. })) => {
                pending.kill_reap().await;
                bail!("ledger worker announced a stale generation before readiness");
            }
            Ok(Ok(event)) => {
                pending.kill_reap().await;
                bail!("ledger worker sent {event:?} before readiness");
            }
            Ok(Err(error)) => {
                pending.kill_reap().await;
                return Err(error);
            }
            Err(_) => {
                pending.kill_reap().await;
                bail!("ledger worker readiness timed out");
            }
        }
        let PendingWorker {
            child,
            control_tx,
            control_rx,
        } = pending;
        let (events_tx, control_events) = mpsc::channel(COMMAND_QUEUE_CAPACITY);
        let control_reader = tokio::spawn(read_control(control_rx, events_tx, generation, denials));
        Ok(Self {
            generation,
            child,
            control_tx,
            control_events,
            control_reader: Some(control_reader),
            next_client_id: 1,
            clients: LiveClients::default(),
            shutdown_timeout,
        })
    }

    async fn connect(&mut self, role: LedgerClientRole) -> Result<LedgerClient> {
        let client_id = self.next_client_id;
        self.next_client_id = client_id.checked_add(1).context("ledger client id exhausted")?;
        let grant = LedgerChannelGrant::new(self.generation, client_id, role)?;
        let (client, worker) = UnixStream::pair().context("create ledger client channel")?;
        self.control_tx
            .send(
                &encode_ledger_control_request(LedgerControlRequest::Attach(grant)),
                &[worker.as_raw_fd()],
            )
            .await
            .context("send ledger descriptor grant")?;
        loop {
            match self.recv_event().await? {
                LedgerControlEvent::Adopted {
                    generation,
                    client_id: adopted,
                } if generation == self.generation && adopted == client_id => {
                    // A queued SCM_RIGHTS reference alone is insufficient on Darwin.
                    drop(worker);
                    self.clients.lock().unwrap().insert(client_id, role);
                    return Ok(LedgerClient { stream: client, grant });
                }
                LedgerControlEvent::Rejected {
                    generation,
                    client_id: rejected,
                    reason,
                } if generation == self.generation && rejected == client_id => {
                    bail!("ledger worker rejected {role:?} client {client_id}: {reason:?}");
                }
                LedgerControlEvent::Closed {
                    generation, client_id, ..
                } if generation == self.generation => {
                    self.clients.lock().unwrap().remove(&client_id);
                }
                event => bail!("ledger worker sent {event:?} while adopting client {client_id}"),
            }
        }
    }

    async fn shutdown(&mut self) -> Result<()> {
        self.control_tx
            .send(
                &encode_ledger_control_request(LedgerControlRequest::Shutdown {
                    generation: self.generation,
                }),
                &[],
            )
            .await
            .context("send ledger shutdown")?;
        let stopped = tokio::time::timeout(self.shutdown_timeout, async {
            loop {
                match self.recv_event().await? {
                    LedgerControlEvent::Stopped { generation } if generation == self.generation => break,
                    LedgerControlEvent::Closed { generation, .. } if generation == self.generation => {}
                    event => bail!("ledger worker sent {event:?} during shutdown"),
                }
            }
            let status = self.child.wait().await.context("reap ledger worker")?;
            if !status.success() {
                bail!("ledger worker exited unsuccessfully during shutdown: {status}");
            }
            Ok(())
        })
        .await;
        match stopped {
            Ok(result) => result,
            Err(_) => {
                let _ = self.child.start_kill();
                let _ = self.child.wait().await;
                bail!("ledger worker bounded shutdown timed out")
            }
        }
    }

    async fn recv_event(&mut self) -> Result<LedgerControlEvent> {
        tokio::time::timeout(OPERATION_TIMEOUT, async {
            tokio::select! {
                frame = self.control_events.recv() => {
                    decode_control_event(frame)
                }
                status = self.child.wait() => {
                    let status = status.context("reap ledger worker")?;
                    // A worker can write its terminal protocol event and exit
                    // before the control-reader task gets scheduled. Drain
                    // that queued event before classifying the clean exit as
                    // an unexpected failure.
                    match self.control_events.recv().await {
                        Some(frame) => decode_control_event(Some(frame)),
                        None => bail!("ledger worker exited: {status}"),
                    }
                }
            }
        })
        .await
        .map_err(|_| anyhow!("ledger worker control operation timed out"))?
    }

    async fn kill_reap(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        if let Some(mut control_reader) = self.control_reader.take() {
            control_reader.abort();
            let _ = (&mut control_reader).await;
        }
    }
}

fn decode_control_event(frame: Option<io::Result<ControlFrame>>) -> Result<LedgerControlEvent> {
    let frame = frame
        .context("ledger control event pump stopped")?
        .context("ledger worker control channel failed")?;
    if !frame.fds.is_empty() {
        bail!("ledger worker returned a descriptor on its control channel");
    }
    decode_ledger_control_event(&frame.bytes).map_err(anyhow::Error::from)
}

struct PendingWorker {
    child: Child,
    control_tx: ControlSender,
    control_rx: ControlReceiver,
}

impl PendingWorker {
    async fn recv_event(&mut self) -> Result<LedgerControlEvent> {
        tokio::select! {
            status = self.child.wait() => {
                let status = status.context("reap ledger worker during startup")?;
                bail!("ledger worker exited before readiness: {status}")
            }
            frame = self.control_rx.recv() => {
                let frame = frame.context("receive ledger startup event")?;
                if !frame.fds.is_empty() {
                    bail!("ledger worker returned a descriptor during startup");
                }
                decode_ledger_control_event(&frame.bytes).map_err(anyhow::Error::from)
            }
        }
    }

    async fn kill_reap(&mut self) {
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }
}

async fn supervise(
    mut process: WorkerProcess,
    mut requests: mpsc::Receiver<CommandRequest>,
    stopped: watch::Sender<Option<String>>,
    denial_authority: WorkerAuthority,
) {
    let reason = loop {
        tokio::select! {
            status = process.child.wait() => {
                break match status {
                    Ok(status) => format!("ledger worker exited unexpectedly: {status}"),
                    Err(error) => format!("ledger worker exit wait failed: {error}"),
                };
            }
            event = process.control_events.recv() => {
                match event {
                    Some(Ok(frame)) if frame.fds.is_empty() => match decode_ledger_control_event(&frame.bytes) {
                        Ok(LedgerControlEvent::Closed { generation, client_id, reason })
                            if generation == process.generation => {
                                process.clients.lock().unwrap().remove(&client_id);
                                tracing::debug!(client_id, ?reason, "ledger client channel closed");
                            }
                        Ok(event) => break format!("ledger worker sent unsolicited control event {event:?}"),
                        Err(error) => break format!("ledger worker sent invalid control event: {error}"),
                    },
                    Some(Ok(_)) => break "ledger worker sent an unsolicited descriptor".to_string(),
                    Some(Err(error)) => break format!("ledger worker control channel failed: {error}"),
                    None => break "ledger worker control event pump stopped".to_string(),
                }
            }
            request = requests.recv() => {
                let Some(request) = request else {
                    denial_authority.revoke();
                    break match process.shutdown().await {
                        Ok(()) => "ledger worker stopped after its owner released it".to_string(),
                        Err(error) => format!("ledger worker release failed: {error:#}"),
                    };
                };
                match request {
                    CommandRequest::Connect { role, completed } => {
                        let result = process.connect(role).await;
                        let failed = result.is_err();
                        let diagnostic = result.as_ref().err().map(|error| format!("{error:#}"));
                        let _ = completed.send(result);
                        if failed {
                            break diagnostic.expect("failed result has diagnostic");
                        }
                    }
                    CommandRequest::Shutdown { completed } => {
                        denial_authority.revoke();
                        let result = process.shutdown().await;
                        // Completion is the replacement barrier: even a send
                        // or protocol failure is reaped before the coordinator
                        // is allowed to vacate this generation's slot.
                        process.kill_reap().await;
                        let reason = result
                            .as_ref()
                            .err()
                            .map_or_else(|| "ledger worker stopped by coordinator".to_string(), |error| format!("{error:#}"));
                        let _ = completed.send(result);
                        break reason;
                    }
                }
            }
        }
    };
    denial_authority.revoke();
    process.kill_reap().await;
    fail_pending(&mut requests, &reason);
    let _ = stopped.send(Some(reason));
}

async fn read_control(
    receiver: ControlReceiver,
    events: mpsc::Sender<io::Result<ControlFrame>>,
    generation: LedgerGeneration,
    denials: Option<DenialRelay>,
) {
    let denial = encode_ledger_control_event(LedgerControlEvent::DenialObserved { generation });
    loop {
        let event = receiver.recv().await;
        // Invalidation frames are never responses to adoption or shutdown.
        // Match the complete canonical frame, so a stale generation or any
        // spare bytes/descriptors still take the normal rejection path.
        if event
            .as_ref()
            .is_ok_and(|frame| frame.fds.is_empty() && frame.bytes == denial)
        {
            if let Some((sender, notice)) = &denials {
                let _ = sender.send(notice.clone());
            }
            continue;
        }
        let complete = event.is_err();
        if events.send(event).await.is_err() || complete {
            return;
        }
    }
}

fn fail_pending(requests: &mut mpsc::Receiver<CommandRequest>, reason: &str) {
    while let Ok(request) = requests.try_recv() {
        match request {
            CommandRequest::Connect { completed, .. } => {
                let _ = completed.send(Err(anyhow!(reason.to_string())));
            }
            CommandRequest::Shutdown { completed } => {
                let _ = completed.send(Err(anyhow!(reason.to_string())));
            }
        }
    }
}

fn fresh_generation() -> LedgerGeneration {
    LedgerGeneration::new(*capsem_crypto::uuid_v4().as_bytes())
}

fn generation_hex(generation: LedgerGeneration) -> String {
    let mut encoded = String::with_capacity(32);
    for byte in generation.as_bytes() {
        write!(&mut encoded, "{byte:02x}").expect("write ledger generation to string");
    }
    encoded
}

#[cfg(test)]
pub(crate) mod tests;
