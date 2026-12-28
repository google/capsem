//! Generation-bound connected-socket grants for one VM owner.
//!
//! The coordinator selects and opens upstream sockets from its trusted active
//! policy snapshot, then passes the connected descriptor over the inherited
//! socketpair. Payload bytes never transit the coordinator. The worker cannot
//! name a DNS server or connect an address directly; TCP resolution yields an
//! opaque selection that must be connected on this same generation channel.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd as _, AsRawFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use capsem_core::net::mitm_proxy::protocol::Protocol;
use capsem_core::net::mitm_proxy::UpstreamTarget;
use capsem_core::net::policy_config::CompiledActivePolicy;
use capsem_core::net::upstream_address::UpstreamResolver;
use capsem_foundation::unix::fd::{self, SocketShutdown};
use capsem_foundation::unix::router_channel::{DescriptorReceiver, DescriptorSender};
use capsem_proto::ledger::LedgerChannelGrant;
use capsem_proto::upstream_grant::{
    decode_upstream_grant_request, encode_upstream_grant_response, ProxyTrafficService, UpstreamDescriptorKind,
    UpstreamGrantDenial, UpstreamGrantRequest, UpstreamGrantResponse, UpstreamProtocol, UPSTREAM_GRANT_CAPACITY,
    UPSTREAM_GRANT_FRAME_SIZE, UPSTREAM_GRANT_MAX_FDS,
};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, warn};

use crate::instance::WorkerGrant;
use crate::ledger_worker::{LedgerClient, LedgerWorkers};

mod adoption;
mod approval;
use adoption::AwaitingAdoption;
mod guest_metadata;
mod mcp_http;
mod mcp_native;
mod mcp_spawn;
mod responses;
use guest_metadata::{set_guest_mode, set_guest_times};
use responses::{send_denied, send_response, send_response_descriptors};

#[derive(Debug)]
pub(crate) struct BrokerCompletion {
    pub(crate) cleanup_confirmed: bool,
    pub(crate) protocol_result: Result<(), String>,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(1);
const ADOPTION_TIMEOUT: Duration = Duration::from_secs(5);

type WireSender = DescriptorSender<UPSTREAM_GRANT_FRAME_SIZE, UPSTREAM_GRANT_MAX_FDS>;
type WireReceiver = DescriptorReceiver<UPSTREAM_GRANT_FRAME_SIZE, UPSTREAM_GRANT_MAX_FDS>;

pub(crate) struct BrokerPolicy {
    digest: String,
    runtime: Arc<CompiledActivePolicy>,
}

#[derive(Clone)]
pub(crate) struct PolicyPublisher {
    updates: Vec<mpsc::Sender<PolicyUpdate>>,
}
pub(crate) struct PendingBroker {
    coordinator: UnixStream,
    worker: UnixStream,
    initial_policy: Arc<BrokerPolicy>,
    updates: mpsc::Receiver<PolicyUpdate>,
    session_dir: Option<PathBuf>,
    ledger: Option<LedgerSource>,
    proxy: Option<crate::proxy_worker::ProxyWorker>,
    approval: Option<approval::Source>,
}

struct PolicyUpdate {
    policy: Arc<BrokerPolicy>,
    applied: oneshot::Sender<Result<(), String>>,
}

struct Selection {
    policy_digest: String,
    target: UpstreamTarget,
}

struct ActiveGrant {
    descriptor: OwnedFd,
    kind: UpstreamDescriptorKind,
    adopted: bool,
}

struct ActiveListenerGrant {
    descriptor: Option<OwnedFd>,
    adopted: bool,
}

enum LedgerSource {
    #[cfg(test)]
    Ready(LedgerClient),
    VmOwner {
        workers: Arc<LedgerWorkers>,
        session_id: String,
        database: PathBuf,
        log_path: PathBuf,
    },
}

impl LedgerSource {
    async fn acquire(self) -> Result<LedgerClient, String> {
        match self {
            #[cfg(test)]
            Self::Ready(client) => Ok(client),
            Self::VmOwner {
                workers,
                session_id,
                database,
                log_path,
            } => workers
                .acquire(
                    &session_id,
                    &database,
                    &log_path,
                    capsem_proto::ledger::LedgerClientRole::VmOwner,
                )
                .await
                .map_err(|error| format!("acquire VM ledger channel: {error:#}")),
        }
    }
}

impl BrokerPolicy {
    pub(crate) fn new(digest: String, runtime: Arc<CompiledActivePolicy>) -> Arc<Self> {
        Arc::new(Self { digest, runtime })
    }
}

impl PolicyPublisher {
    pub(crate) async fn publish(&self, policy: Arc<BrokerPolicy>) -> Result<(), String> {
        let mut confirmations = Vec::with_capacity(self.updates.len());
        for updates in &self.updates {
            let (applied, confirmation) = oneshot::channel();
            updates
                .send(PolicyUpdate {
                    policy: Arc::clone(&policy),
                    applied,
                })
                .await
                .map_err(|_| "upstream policy broker stopped".to_string())?;
            confirmations.push(confirmation);
        }
        for confirmation in confirmations {
            confirmation
                .await
                .map_err(|_| "upstream policy broker stopped before applying the policy".to_string())??;
        }
        Ok(())
    }

    pub(crate) fn merge(mut self, mut other: Self) -> Self {
        self.updates.append(&mut other.updates);
        self
    }
}

impl PendingBroker {
    pub(crate) fn pair(initial_policy: Arc<BrokerPolicy>) -> io::Result<(Self, PolicyPublisher)> {
        let (coordinator, worker) = UnixStream::pair()?;
        let (updates_tx, updates) = mpsc::channel(1);
        Ok((
            Self {
                coordinator,
                worker,
                initial_policy,
                updates,
                session_dir: None,
                ledger: None,
                proxy: None,
                approval: None,
            },
            PolicyPublisher {
                updates: vec![updates_tx],
            },
        ))
    }

    pub(crate) fn with_vm_ledger(mut self, workers: Arc<LedgerWorkers>, session_id: &str, session_dir: &Path) -> Self {
        self.ledger = Some(LedgerSource::VmOwner {
            workers,
            session_id: session_id.to_string(),
            database: session_dir.join("session.db"),
            log_path: session_dir.join("ledger.log"),
        });
        self
    }

    pub(crate) fn with_proxy(mut self, proxy: crate::proxy_worker::ProxyWorker) -> Self {
        self.proxy = Some(proxy);
        self
    }

    #[cfg(test)]
    fn with_ledger(mut self, ledger: LedgerClient) -> Self {
        self.ledger = Some(LedgerSource::Ready(ledger));
        self
    }

    pub(crate) fn pair_for_session(
        initial_policy: Arc<BrokerPolicy>,
        session_dir: PathBuf,
    ) -> io::Result<(Self, PolicyPublisher)> {
        let (mut pending, publisher) = Self::pair(initial_policy)?;
        pending.session_dir = Some(session_dir);
        Ok((pending, publisher))
    }

    pub(crate) fn worker_stdio(&self) -> io::Result<std::process::Stdio> {
        let descriptor: OwnedFd = self.worker.try_clone()?.into();
        Ok(std::process::Stdio::from(descriptor))
    }

    pub(crate) fn worker_stream(&self) -> io::Result<UnixStream> {
        self.worker.try_clone()
    }

    pub(crate) fn start(self, authority: WorkerGrant) -> tokio::task::JoinHandle<BrokerCompletion> {
        tokio::spawn(async move {
            match run(self, authority).await {
                Ok(completion) => {
                    if let Err(error) = &completion.protocol_result {
                        debug!(%error, "upstream broker stopped");
                    }
                    completion
                }
                Err(error) => {
                    // Setup failed before any child or resource was granted.
                    debug!(%error, "upstream broker setup stopped");
                    BrokerCompletion {
                        cleanup_confirmed: true,
                        protocol_result: Err(error),
                    }
                }
            }
        })
    }
}

async fn run(pending: PendingBroker, authority: WorkerGrant) -> Result<BrokerCompletion, String> {
    let PendingBroker {
        coordinator: socket,
        worker,
        initial_policy: mut policy,
        mut updates,
        session_dir,
        mut ledger,
        proxy,
        mut approval,
    } = pending;
    drop(worker);
    let requests =
        WireReceiver::new(socket.try_clone().map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
    let responses = WireSender::new(socket).map_err(|error| error.to_string())?;
    let (mcp_policy_updates, mcp_policy) = tokio::sync::watch::channel(Arc::clone(&policy));
    let mut mcp_workers = tokio::task::JoinSet::new();
    let mcp_capacity = Arc::new(tokio::sync::Semaphore::new(capsem_proto::MCP_BUILTIN_PEERS_PER_SESSION));
    let mut mcp_cleanup_confirmed = true;
    let mut mcp_aggregator_started = false;
    let (request_tx, mut request_rx) = mpsc::channel(1);
    let request_pump = tokio::spawn(async move {
        loop {
            let frame = requests.recv().await;
            let complete = frame.is_err();
            if request_tx.send(frame).await.is_err() || complete {
                return;
            }
        }
    });
    let mut selections = HashMap::new();
    let mut active = HashMap::new();
    let mut listeners = HashMap::new();
    let mut next_resource_id = 1_u64;
    let mut awaiting_adoption = None;
    let ledger_configured = ledger.is_some();
    let mut pending_ledger: Option<(LedgerChannelGrant, Vec<OwnedFd>)> = None;
    let mut pending_aggregator: Option<OwnedFd> = None;
    let mut adoption_deadline = None;
    let result: Result<(), String> = async {
        'requests: loop {
            if awaiting_adoption.is_none() {
                adoption_deadline = None;
            } else if adoption_deadline.is_none() {
                adoption_deadline = Some(tokio::time::Instant::now() + ADOPTION_TIMEOUT);
            }
            while let Some(result) = mcp_workers.try_join_next() {
                mcp_cleanup_confirmed &= matches!(result, Ok(Ok(())));
            }
            let frame = tokio::select! {
                biased;
                () = authority.revoked() => break Err("worker authority revoked".to_string()),
                () = tokio::time::sleep_until(adoption_deadline.unwrap_or_else(tokio::time::Instant::now)),
                    if adoption_deadline.is_some() => break Err("descriptor adoption timed out".to_string()),
                update = updates.recv() => {
                    apply_policy_update(
                        update.ok_or_else(|| "upstream policy publisher closed".to_string())?,
                        &mut policy,
                        &mut selections,
                        &mut active,
                        &mut awaiting_adoption,
                                &mcp_policy_updates,
                    )?;
                    continue;
                }
                frame = request_rx.recv() => frame
                    .ok_or_else(|| "upstream grant request pump stopped".to_string())?
                    .map_err(|error| format!("receive upstream grant request: {error}"))?,
            };
            let request = decode_upstream_grant_request(&frame.bytes)
                .map_err(|error| format!("decode upstream grant request: {error:#}"))?;
            if frame.fds.len() != request.expected_descriptor_count() {
                break Err(format!(
                    "worker upstream request carried {} descriptors, expected {}",
                    frame.fds.len(),
                    request.expected_descriptor_count()
                ));
            }
            if let Some(expected) = awaiting_adoption {
                if request
                    != (UpstreamGrantRequest::Adopted {
                        grant_id: expected.grant_id(),
                    })
                {
                    break Err(format!(
                        "descriptor grant {} was not adopted before the next request",
                        expected.grant_id()
                    ));
                }
            }
            match request {
                UpstreamGrantRequest::OpenApproval { request_id } => {
                    approval::open(
                        &mut approval,
                        authority.clone(),
                        mcp_policy.clone(),
                        &responses,
                        request_id,
                        &mut mcp_workers,
                    )
                    .await?;
                }
                UpstreamGrantRequest::OpenMcpAggregator { request_id }
                | UpstreamGrantRequest::OpenMcpAggregatorWithSandbox { request_id } => {
                    let Some(session) = session_dir.clone() else {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        continue;
                    };
                    if mcp_aggregator_started {
                        send_denied(&responses, request_id, UpstreamGrantDenial::InvalidResource).await?;
                        continue;
                    }
                    let sandbox = frame.fds.into_iter().next().map(UnixStream::from);
                    let capacity = mcp_capacity.clone();
                    let prepared =
                        tokio::task::spawn_blocking(move || mcp_native::Prepared::prepare(&session, capacity))
                            .await
                            .map_err(|error| error.to_string())?
                            .map_err(|error| format!("{error:#}"))?;
                    mcp_aggregator_started = true;
                    let (channel, supervisor) = prepared.open(mcp_policy.clone(), authority.clone(), sandbox).await;
                    if let Some(supervisor) = supervisor {
                        mcp_workers.spawn(supervisor.run(channel.is_err()));
                    }
                    match channel {
                        Ok(channel) => {
                            let descriptor = OwnedFd::from(channel);
                            send_response(
                                &responses,
                                &UpstreamGrantResponse::McpAggregatorGranted { request_id },
                                Some(&descriptor),
                            )
                            .await?;
                            pending_aggregator = Some(descriptor);
                            awaiting_adoption = Some(AwaitingAdoption::Aggregator(request_id));
                        }
                        Err(error) => {
                            warn!(%error, "native MCP aggregator startup failed");
                            send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        }
                    }
                }
                UpstreamGrantRequest::AttachMcpHttp { request_id, role } => {
                    if session_dir.is_none() {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        continue;
                    }
                    if mcp_workers.len() >= capsem_proto::MCP_WORKER_QUEUE_CAPACITY {
                        send_denied(&responses, request_id, UpstreamGrantDenial::Capacity).await?;
                        continue;
                    }
                    let descriptor = frame.fds.into_iter().next().expect("validated MCP HTTP descriptor");
                    fd::validate_connected_stream(descriptor.as_fd())
                        .map_err(|error| format!("MCP HTTP channel: {error}"))?;
                    let policy = mcp_policy.clone();
                    let authority = authority.clone();
                    mcp_workers.spawn(async move {
                        mcp_http::serve(UnixStream::from(descriptor), role, policy, authority).await;
                        Ok(())
                    });
                    send_response(&responses, &UpstreamGrantResponse::McpHttpAdopted { request_id }, None).await?;
                }
                UpstreamGrantRequest::ResolveTcp {
                    request_id,
                    protocol,
                    host,
                    port,
                } => {
                    let current = Arc::clone(&policy);
                    selections.retain(|_, selection: &mut Selection| selection.policy_digest == current.digest);
                    if selections.len() >= UPSTREAM_GRANT_CAPACITY {
                        send_denied(&responses, request_id, UpstreamGrantDenial::Capacity).await?;
                        continue;
                    }
                    if protocol == UpstreamProtocol::Http
                        && !current.runtime.network.http_upstream_ports.is_empty()
                        && !current.runtime.network.http_upstream_ports.contains(&port)
                    {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotAllowed).await?;
                        continue;
                    }
                    let guest_protocol = core_protocol(protocol);
                    let resolver = UpstreamResolver::system();
                    let target = tokio::select! {
                        biased;
                        () = authority.revoked() => break Err("worker authority revoked".to_string()),
                        update = updates.recv() => {
                            apply_policy_update(
                                update.ok_or_else(|| "upstream policy publisher closed".to_string())?,
                                &mut policy,
                                &mut selections,
                                &mut active,
                                &mut awaiting_adoption,
                                &mcp_policy_updates,
                            )?;
                            continue 'requests;
                        }
                        target = UpstreamTarget::resolve(
                            &resolver,
                            &current.runtime.network,
                            &current.runtime.security_rules,
                            &host,
                            port,
                        ) => target,
                    };
                    if matches!(target, UpstreamTarget::Unresolved(_)) {
                        send_denied(&responses, request_id, UpstreamGrantDenial::ResolveFailed).await?;
                        continue;
                    }
                    let selection_id = allocate_id(&mut next_resource_id)?;
                    let judged_ip = target.judged_ip(&host);
                    let effective_protocol = wire_protocol(target.protocol(guest_protocol))?;
                    selections.insert(
                        selection_id,
                        Selection {
                            policy_digest: current.digest.clone(),
                            target,
                        },
                    );
                    send_response(
                        &responses,
                        &UpstreamGrantResponse::TcpResolved {
                            request_id,
                            selection_id,
                            protocol: effective_protocol,
                            judged_ip,
                            policy_digest: current.digest.clone(),
                        },
                        None,
                    )
                    .await?;
                }
                UpstreamGrantRequest::ConnectTcp {
                    request_id,
                    selection_id,
                } => {
                    if active.len() + listeners.len() >= UPSTREAM_GRANT_CAPACITY {
                        send_denied(&responses, request_id, UpstreamGrantDenial::Capacity).await?;
                        continue;
                    }
                    let current_digest = policy.digest.clone();
                    let Some(selection) = selections.remove(&selection_id) else {
                        send_denied(&responses, request_id, UpstreamGrantDenial::InvalidResource).await?;
                        continue;
                    };
                    if selection.policy_digest != current_digest {
                        send_denied(&responses, request_id, UpstreamGrantDenial::InvalidResource).await?;
                        continue;
                    }
                    let connected = tokio::select! {
                        biased;
                        () = authority.revoked() => break Err("worker authority revoked".to_string()),
                        update = updates.recv() => {
                            apply_policy_update(
                                update.ok_or_else(|| "upstream policy publisher closed".to_string())?,
                                &mut policy,
                                &mut selections,
                                &mut active,
                                &mut awaiting_adoption,
                                &mcp_policy_updates,
                            )?;
                            continue 'requests;
                        }
                        result = tokio::time::timeout(CONNECT_TIMEOUT, selection.target.connect()) => result,
                    };
                    let stream = match connected {
                        Ok(Ok((stream, _pinned))) => stream,
                        Ok(Err(error)) => {
                            warn!(selection_id, %error, "upstream broker TCP connect failed");
                            send_denied(&responses, request_id, UpstreamGrantDenial::ConnectFailed).await?;
                            continue;
                        }
                        Err(_) => {
                            warn!(selection_id, "upstream broker TCP connect timed out");
                            send_denied(&responses, request_id, UpstreamGrantDenial::ConnectFailed).await?;
                            continue;
                        }
                    };
                    let descriptor: OwnedFd = stream
                        .into_std()
                        .map_err(|error| format!("adopt connected TCP stream: {error}"))?
                        .into();
                    let grant_id = allocate_id(&mut next_resource_id)?;
                    active.insert(
                        grant_id,
                        ActiveGrant {
                            descriptor,
                            kind: UpstreamDescriptorKind::Tcp,
                            adopted: false,
                        },
                    );
                    send_active_grant(
                        &responses,
                        &active,
                        request_id,
                        grant_id,
                        UpstreamDescriptorKind::Tcp,
                        &current_digest,
                    )
                    .await?;
                    awaiting_adoption = Some(AwaitingAdoption::Upstream(grant_id));
                }
                UpstreamGrantRequest::OpenDns {
                    request_id,
                    upstream_index,
                } => {
                    if active.len() + listeners.len() >= UPSTREAM_GRANT_CAPACITY {
                        send_denied(&responses, request_id, UpstreamGrantDenial::Capacity).await?;
                        continue;
                    }
                    let current = Arc::clone(&policy);
                    let Some(upstream) = current.runtime.dns_upstreams.get(usize::from(upstream_index)).copied() else {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        continue;
                    };
                    let bind = if upstream.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
                    let socket = tokio::select! {
                        biased;
                        () = authority.revoked() => break Err("worker authority revoked".to_string()),
                        update = updates.recv() => {
                            apply_policy_update(
                                update.ok_or_else(|| "upstream policy publisher closed".to_string())?,
                                &mut policy,
                                &mut selections,
                                &mut active,
                                &mut awaiting_adoption,
                                &mcp_policy_updates,
                            )?;
                            continue 'requests;
                        }
                        result = tokio::net::UdpSocket::bind(bind) => result,
                    }
                    .map_err(|error| format!("bind broker DNS socket: {error}"))?;
                    let connected = tokio::select! {
                        biased;
                        () = authority.revoked() => break Err("worker authority revoked".to_string()),
                        update = updates.recv() => {
                            apply_policy_update(
                                update.ok_or_else(|| "upstream policy publisher closed".to_string())?,
                                &mut policy,
                                &mut selections,
                                &mut active,
                                &mut awaiting_adoption,
                                &mcp_policy_updates,
                            )?;
                            continue 'requests;
                        }
                        result = socket.connect(upstream) => result,
                    };
                    if let Err(error) = connected {
                        warn!(%upstream, %error, "upstream broker DNS connect failed");
                        send_denied(&responses, request_id, UpstreamGrantDenial::ConnectFailed).await?;
                        continue;
                    }
                    let descriptor: OwnedFd = socket
                        .into_std()
                        .map_err(|error| format!("adopt connected DNS socket: {error}"))?
                        .into();
                    let grant_id = allocate_id(&mut next_resource_id)?;
                    active.insert(
                        grant_id,
                        ActiveGrant {
                            descriptor,
                            kind: UpstreamDescriptorKind::DnsUdp,
                            adopted: false,
                        },
                    );
                    send_active_grant(
                        &responses,
                        &active,
                        request_id,
                        grant_id,
                        UpstreamDescriptorKind::DnsUdp,
                        &current.digest,
                    )
                    .await?;
                    awaiting_adoption = Some(AwaitingAdoption::Upstream(grant_id));
                }
                UpstreamGrantRequest::OpenLoopbackListener { request_id, port } => {
                    if active.len() + listeners.len() >= UPSTREAM_GRANT_CAPACITY {
                        send_denied(&responses, request_id, UpstreamGrantDenial::Capacity).await?;
                        continue;
                    }
                    let listener = match std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)) {
                        Ok(listener) => listener,
                        Err(error) => {
                            warn!(port, %error, "loopback listener grant bind failed");
                            send_denied(&responses, request_id, UpstreamGrantDenial::BindFailed).await?;
                            continue;
                        }
                    };
                    let bound_port = listener
                        .local_addr()
                        .map_err(|error| format!("read granted loopback listener address: {error}"))?
                        .port();
                    let descriptor: OwnedFd = listener.into();
                    let grant_id = allocate_id(&mut next_resource_id)?;
                    listeners.insert(
                        grant_id,
                        ActiveListenerGrant {
                            descriptor: Some(descriptor),
                            adopted: false,
                        },
                    );
                    let descriptor = &listeners
                        .get(&grant_id)
                        .ok_or("new listener grant disappeared")?
                        .descriptor
                        .as_ref()
                        .ok_or("new listener grant lost its descriptor")?;
                    send_response(
                        &responses,
                        &UpstreamGrantResponse::LoopbackListenerGranted {
                            request_id,
                            grant_id,
                            port: bound_port,
                        },
                        Some(descriptor),
                    )
                    .await?;
                    awaiting_adoption = Some(AwaitingAdoption::Listener(grant_id));
                }
                UpstreamGrantRequest::Adopted { grant_id } => {
                    if awaiting_adoption == Some(AwaitingAdoption::Aggregator(grant_id)) {
                        drop(
                            pending_aggregator
                                .take()
                                .ok_or("aggregator grant disappeared before adoption")?,
                        );
                        awaiting_adoption = None;
                        continue;
                    }
                    if awaiting_adoption == Some(AwaitingAdoption::Ledger(grant_id)) {
                        let Some((grant, descriptors)) = pending_ledger.take() else {
                            break Err(format!("ledger grant {grant_id} disappeared before adoption"));
                        };
                        if grant.client_id() != grant_id {
                            break Err(format!("ledger grant {grant_id} changed before adoption"));
                        }
                        drop(descriptors);
                        awaiting_adoption = None;
                        continue;
                    }
                    if awaiting_adoption == Some(AwaitingAdoption::Listener(grant_id)) {
                        let Some(grant) = listeners.get_mut(&grant_id) else {
                            break Err(format!("listener grant {grant_id} disappeared before adoption"));
                        };
                        if grant.adopted {
                            break Err(format!("listener grant {grant_id} was already adopted"));
                        }
                        grant.adopted = true;
                        drop(grant.descriptor.take());
                        awaiting_adoption = None;
                        continue;
                    }
                    let Some(grant) = active.get_mut(&grant_id) else {
                        break Err(format!("adopted unknown descriptor grant {grant_id}"));
                    };
                    if grant.adopted || awaiting_adoption != Some(AwaitingAdoption::Upstream(grant_id)) {
                        break Err(format!("invalid descriptor adoption {grant_id}"));
                    }
                    grant.adopted = true;
                    awaiting_adoption = None;
                }
                UpstreamGrantRequest::Release { resource_id } => {
                    if selections.remove(&resource_id).is_none() {
                        if let Some(grant) = active.remove(&resource_id) {
                            if !grant.adopted {
                                break Err(format!("released unadopted descriptor grant {resource_id}"));
                            }
                            revoke_grant(resource_id, grant)?;
                        } else if let Some(grant) = listeners.remove(&resource_id) {
                            if !grant.adopted {
                                break Err(format!("released unadopted listener grant {resource_id}"));
                            }
                        } else {
                            break Err(format!("released unknown upstream resource {resource_id}"));
                        }
                    }
                }
                UpstreamGrantRequest::SetGuestMode {
                    request_id,
                    relative_path,
                    mode,
                } => {
                    let Some(session_dir) = session_dir.as_deref() else {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        continue;
                    };
                    match set_guest_mode(session_dir, &relative_path, mode) {
                        Ok(()) => {
                            send_response(&responses, &UpstreamGrantResponse::GuestModeSet { request_id }, None)
                                .await?;
                        }
                        Err(error) => {
                            warn!(%error, "guest mode broker refused metadata change");
                            send_denied(&responses, request_id, UpstreamGrantDenial::NotAllowed).await?;
                        }
                    }
                }
                UpstreamGrantRequest::SetGuestTimes {
                    request_id,
                    relative_path,
                    atime,
                    mtime,
                } => {
                    let Some(session_dir) = session_dir.as_deref() else {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        continue;
                    };
                    match set_guest_times(session_dir, &relative_path, atime, mtime) {
                        Ok(()) => {
                            send_response(&responses, &UpstreamGrantResponse::GuestTimesSet { request_id }, None)
                                .await?;
                        }
                        Err(error) => {
                            warn!(%error, "guest timestamp broker refused metadata change");
                            send_denied(&responses, request_id, UpstreamGrantDenial::NotAllowed).await?;
                        }
                    }
                }
                UpstreamGrantRequest::OpenLedger { request_id } => {
                    let Some(source) = ledger.take() else {
                        let reason = if ledger_configured {
                            UpstreamGrantDenial::InvalidResource
                        } else {
                            UpstreamGrantDenial::NotConfigured
                        };
                        send_denied(&responses, request_id, reason).await?;
                        continue;
                    };
                    let client = source.acquire().await?;
                    let (stream, grant) = client.into_parts();
                    let descriptors = vec![OwnedFd::from(stream)];
                    let descriptor_refs = descriptors.iter().collect::<Vec<_>>();
                    send_response_descriptors(
                        &responses,
                        &UpstreamGrantResponse::LedgerGranted { request_id, grant },
                        &descriptor_refs,
                    )
                    .await?;
                    pending_ledger = Some((grant, descriptors));
                    awaiting_adoption = Some(AwaitingAdoption::Ledger(grant.client_id()));
                }
                UpstreamGrantRequest::AttachProxyTraffic { request_id, service } => {
                    let Some(proxy) = proxy.as_ref() else {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        continue;
                    };
                    let descriptor = frame.fds.into_iter().next().expect("one validated traffic descriptor");
                    let capability = match service {
                        ProxyTrafficService::Http => capsem_proto::proxy_control::ProxyCapability::HttpTraffic,
                        ProxyTrafficService::Dns => capsem_proto::proxy_control::ProxyCapability::DnsTraffic,
                    };
                    match proxy.grant(capability, descriptor).await {
                        Ok(()) => {
                            send_response(
                                &responses,
                                &UpstreamGrantResponse::ProxyTrafficAdopted { request_id },
                                None,
                            )
                            .await?;
                        }
                        Err(error) => {
                            warn!(%error, ?service, "proxy worker refused traffic descriptor");
                            send_denied(&responses, request_id, UpstreamGrantDenial::Revoked).await?;
                        }
                    }
                }
                UpstreamGrantRequest::AttachProxyMcp { request_id } => {
                    let Some(proxy) = proxy.as_ref() else {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        continue;
                    };
                    let descriptor = frame.fds.into_iter().next().expect("one validated MCP descriptor");
                    match proxy
                        .grant(capsem_proto::proxy_control::ProxyCapability::Mcp, descriptor)
                        .await
                    {
                        Ok(()) => {
                            send_response(&responses, &UpstreamGrantResponse::ProxyMcpAdopted { request_id }, None)
                                .await?;
                        }
                        Err(error) => {
                            warn!(%error, "proxy worker refused MCP descriptor");
                            send_denied(&responses, request_id, UpstreamGrantDenial::Revoked).await?;
                        }
                    }
                }
                UpstreamGrantRequest::AttachProxyTraceHints { request_id } => {
                    let Some(proxy) = proxy.as_ref() else {
                        send_denied(&responses, request_id, UpstreamGrantDenial::NotConfigured).await?;
                        continue;
                    };
                    let descriptor = frame
                        .fds
                        .into_iter()
                        .next()
                        .expect("one validated trace-hint descriptor");
                    match proxy
                        .grant(capsem_proto::proxy_control::ProxyCapability::TraceHints, descriptor)
                        .await
                    {
                        Ok(()) => {
                            send_response(
                                &responses,
                                &UpstreamGrantResponse::ProxyTraceHintsAdopted { request_id },
                                None,
                            )
                            .await?;
                        }
                        Err(error) => {
                            warn!(%error, "proxy worker refused trace-hint descriptor");
                            send_denied(&responses, request_id, UpstreamGrantDenial::Revoked).await?;
                        }
                    }
                }
            }
        }
    }
    .await;
    drop(pending_aggregator);
    drop(mcp_policy_updates);
    while let Some(result) = mcp_workers.join_next().await {
        mcp_cleanup_confirmed &= matches!(result, Ok(Ok(())));
    }
    request_pump.abort();
    let _ = request_pump.await;
    let cleanup = revoke_active(active);
    if let Err(error) = &cleanup {
        warn!(%error, "upstream resource cleanup unconfirmed");
    }
    let cleanup_confirmed = mcp_cleanup_confirmed && cleanup.is_ok();
    let protocol_result = match (result, cleanup) {
        (Ok(()), cleanup) => cleanup,
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup)) => Err(format!("{error}; {cleanup}")),
    };
    Ok(BrokerCompletion {
        cleanup_confirmed,
        protocol_result,
    })
}

async fn send_active_grant(
    sender: &WireSender,
    active: &HashMap<u64, ActiveGrant>,
    request_id: u64,
    grant_id: u64,
    kind: UpstreamDescriptorKind,
    policy_digest: &str,
) -> Result<(), String> {
    let grant = active.get(&grant_id).ok_or("new descriptor grant disappeared")?;
    send_response(
        sender,
        &UpstreamGrantResponse::DescriptorGranted {
            request_id,
            grant_id,
            kind,
            policy_digest: policy_digest.to_owned(),
        },
        Some(&grant.descriptor),
    )
    .await
}

fn allocate_id(next: &mut u64) -> Result<u64, String> {
    let id = *next;
    if id == 0 {
        return Err("upstream broker exhausted resource ids".into());
    }
    *next = next.checked_add(1).unwrap_or(0);
    Ok(id)
}

fn apply_policy_update(
    update: PolicyUpdate,
    current: &mut Arc<BrokerPolicy>,
    selections: &mut HashMap<u64, Selection>,
    active: &mut HashMap<u64, ActiveGrant>,
    awaiting_adoption: &mut Option<AwaitingAdoption>,
    mcp_policy_updates: &tokio::sync::watch::Sender<Arc<BrokerPolicy>>,
) -> Result<(), String> {
    *current = update.policy;
    mcp_policy_updates.send_replace(Arc::clone(current));
    selections.clear();
    let result = revoke_active(std::mem::take(active));
    if matches!(awaiting_adoption, Some(AwaitingAdoption::Upstream(_))) {
        *awaiting_adoption = None;
    }
    let _ = update.applied.send(result.clone());
    result
}

fn core_protocol(protocol: UpstreamProtocol) -> Protocol {
    match protocol {
        UpstreamProtocol::Http => Protocol::Http,
        UpstreamProtocol::Tls => Protocol::Tls,
    }
}

fn wire_protocol(protocol: Protocol) -> Result<UpstreamProtocol, String> {
    match protocol {
        Protocol::Http => Ok(UpstreamProtocol::Http),
        Protocol::Tls => Ok(UpstreamProtocol::Tls),
        Protocol::McpFrame | Protocol::Unknown => Err("invalid upstream broker protocol".into()),
    }
}

fn revoke_active(active: HashMap<u64, ActiveGrant>) -> Result<(), String> {
    let mut failures = Vec::new();
    for (grant_id, grant) in active {
        if let Err(error) = revoke_grant(grant_id, grant) {
            failures.push(error);
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

fn revoke_grant(grant_id: u64, grant: ActiveGrant) -> Result<(), String> {
    let result = match grant.kind {
        UpstreamDescriptorKind::Tcp => fd::reset_tcp(grant.descriptor.as_fd()).map(|_| ()),
        UpstreamDescriptorKind::DnsUdp => fd::shutdown(grant.descriptor.as_fd(), SocketShutdown::Both),
    };
    result.map_err(|error| format!("revoke upstream descriptor {grant_id}: {error}"))
}

#[cfg(test)]
pub(crate) fn test_policy_publisher() -> PolicyPublisher {
    PolicyPublisher { updates: Vec::new() }
}

#[cfg(test)]
mod tests;
