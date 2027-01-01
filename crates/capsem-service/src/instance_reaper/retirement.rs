//! Generation-specific completion survives removal from the instance map.

use anyhow::{ensure, Result};
use capsem_foundation::unix::process::{self, ProcessId, Signal, SignalOutcome};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum Outcome {
    Pending,
    Complete,
    Interrupted,
}

#[derive(Default)]
struct RetirementState {
    entries: HashMap<(String, Uuid), Entry>,
    /// Generations whose native child has not yet positively confirmed exit.
    /// Includes `Pending` and `Interrupted` observations until confirmed via
    /// the original child wait or a durable `RetirementStore` receipt.
    unconfirmed_exits: HashSet<(String, Uuid)>,
    /// Generations currently `Pending` whose exit has already been proven by a
    /// durable `RetirementStore` receipt. Never frees a `Pending` slot early;
    /// releases atomically when the observation transitions to `Interrupted`.
    durable_exit_receipts: HashSet<(String, Uuid)>,
}

#[derive(Default)]
pub(crate) struct Retirements {
    state: Arc<Mutex<RetirementState>>,
    /// Runs once right after a receipt is retained, so a test can take the
    /// store lock at that exact point.
    #[cfg(test)]
    after_retain: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[derive(Clone)]
struct Entry {
    retired: watch::Receiver<Outcome>,
    exited: watch::Receiver<Outcome>,
    signals: mpsc::Sender<SignalRequest>,
}

struct SignalRequest {
    signal: Signal,
    reply: oneshot::Sender<std::io::Result<SignalOutcome>>,
}

impl Entry {
    fn exited(&self) -> Result<Option<SignalOutcome>> {
        match *self.exited.borrow() {
            Outcome::Pending => Ok(None),
            Outcome::Complete => Ok(Some(SignalOutcome::Gone)),
            Outcome::Interrupted => anyhow::bail!("original child wait did not complete"),
        }
    }
}

pub(crate) struct Registration {
    id: String,
    generation: Uuid,
    state: Arc<Mutex<RetirementState>>,
    result: watch::Sender<Outcome>,
    exited: watch::Sender<Outcome>,
    signals: mpsc::Receiver<SignalRequest>,
    completed: bool,
    brokers: Vec<tokio::task::JoinHandle<crate::upstream_broker::BrokerCompletion>>,
}

impl Retirements {
    /// All fallible command preparation precedes this call. Register directly
    /// before spawn so a native spawn error is positive evidence of no child.
    pub(crate) fn spawn(
        &self,
        id: &str,
        generation: Uuid,
        command: &mut tokio::process::Command,
    ) -> Result<(tokio::process::Child, Registration)> {
        let registration = self.register(id, generation)?;
        match command.spawn() {
            Ok(child) => Ok((child, registration)),
            Err(error) => {
                registration.publish_exit(Outcome::Complete);
                registration.complete();
                Err(error.into())
            }
        }
    }

    pub(crate) fn register(&self, id: &str, generation: Uuid) -> Result<Registration> {
        ensure!(!generation.is_nil(), "retirement generation is nil");
        let mut state = self.state.lock().unwrap();
        let key = (id.to_owned(), generation);
        ensure!(
            !state.entries.contains_key(&key),
            "generation retirement already registered"
        );
        let (result, receiver) = watch::channel(Outcome::Pending);
        let (exited, exit_receiver) = watch::channel(Outcome::Pending);
        let (signals, signal_receiver) = mpsc::channel(8);
        state.entries.insert(
            key.clone(),
            Entry {
                retired: receiver,
                exited: exit_receiver,
                signals,
            },
        );
        state.unconfirmed_exits.insert(key);
        drop(state);
        Ok(Registration {
            id: id.to_owned(),
            generation,
            state: Arc::clone(&self.state),
            result,
            exited,
            signals: signal_receiver,
            completed: false,
            brokers: Vec::new(),
        })
    }

    /// Absence is not proof of completed cleanup. Completion remains
    /// idempotently observable for subsequent generation-bound reconciliation.
    pub(crate) async fn wait(&self, id: &str, generation: Uuid) -> Result<bool> {
        let key = (id.to_owned(), generation);
        let Some(entry) = self.state.lock().unwrap().entries.get(&key).cloned() else {
            return Ok(false);
        };
        wait(entry.retired).await
    }

    /// True while a reaper still owns what is left of this generation. One
    /// that gave up owns nothing any more.
    pub(crate) fn is_retiring(&self, id: &str, generation: Uuid) -> bool {
        self.entry(id, generation)
            .is_ok_and(|entry| matches!(*entry.retired.borrow(), Outcome::Pending))
    }

    pub(crate) async fn wait_exit(&self, id: &str, generation: Uuid) -> Result<bool> {
        let entry = self.entry(id, generation)?;
        wait(entry.exited).await
    }

    pub(crate) fn is_live(&self, id: &str, generation: Uuid) -> Result<bool> {
        Ok(self.entry(id, generation)?.exited()?.is_none())
    }

    /// Every `(id, generation)` whose native child has not yet confirmed exit,
    /// including generations whose waiter was interrupted before exit confirmation.
    /// Reads only the unconfirmed set, never the completed retirement history.
    pub(crate) fn live_generations(&self) -> Vec<(String, Uuid)> {
        self.state
            .lock()
            .unwrap()
            .unconfirmed_exits
            .iter()
            .map(|(id, generation)| (id.clone(), *generation))
            .collect()
    }

    /// True while any registered generation still lacks positive exit confirmation.
    pub(crate) fn has_live(&self) -> bool {
        !self.state.lock().unwrap().unconfirmed_exits.is_empty()
    }

    /// True while any generation whose exit wait was interrupted still lacks
    /// durable exit confirmation.
    pub(crate) fn has_interrupted(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.unconfirmed_exits.iter().any(|key| {
            state
                .entries
                .get(key)
                .is_some_and(|entry| matches!(*entry.exited.borrow(), Outcome::Interrupted))
        })
    }

    /// True while this exact generation still counts against capacity.
    pub(crate) fn is_unconfirmed(&self, binding: &capsem_core::managed_sessions::VmBinding) -> bool {
        self.state
            .lock()
            .unwrap()
            .unconfirmed_exits
            .contains(&(binding.id().to_owned(), binding.generation()))
    }

    /// Generations whose exit wait was interrupted and still lack durable exit
    /// confirmation. Releases the mutex before callers perform any disk I/O.
    pub(crate) fn interrupted_unconfirmed_generations(&self) -> Vec<(String, Uuid)> {
        let state = self.state.lock().unwrap();
        state
            .unconfirmed_exits
            .iter()
            .filter(|key| {
                state
                    .entries
                    .get(*key)
                    .is_some_and(|entry| matches!(*entry.exited.borrow(), Outcome::Interrupted))
            })
            .map(|(id, generation)| (id.clone(), *generation))
            .collect()
    }

    /// Record verified durable exit proof in memory without touching disk.
    /// Never frees a `Pending` slot early; instead remembers the proof so a
    /// subsequent `Pending -> Interrupted` transition releases it atomically.
    fn record_durable_exit_confirmed(&self, binding: &capsem_core::managed_sessions::VmBinding) -> bool {
        let key = (binding.id().to_owned(), binding.generation());
        let mut state = self.state.lock().unwrap();
        let Some(outcome) = state.entries.get(&key).map(|entry| *entry.exited.borrow()) else {
            state.durable_exit_receipts.remove(&key);
            return false;
        };
        match outcome {
            Outcome::Complete => {
                state.durable_exit_receipts.remove(&key);
                false
            }
            Outcome::Interrupted => {
                state.durable_exit_receipts.remove(&key);
                state.unconfirmed_exits.remove(&key)
            }
            Outcome::Pending => {
                state.durable_exit_receipts.insert(key);
                false
            }
        }
    }

    /// Read `RetirementStore` once and apply positive proof in memory without
    /// re-acquiring the store lock.
    pub(crate) fn check_and_confirm_receipt(
        &self,
        binding: &capsem_core::managed_sessions::VmBinding,
        receipts: &capsem_core::session::spawn_owner::RetirementStore,
    ) -> Result<bool> {
        if !receipts.contains(binding)? {
            return Ok(false);
        }
        self.record_durable_exit_confirmed(binding);
        Ok(true)
    }

    /// Confirm `fence`, retain its durable receipt once, and immediately apply
    /// the positive proof in memory without a second `RetirementStore` lock read.
    /// The caller must have opened `fence` for this same `binding`.
    pub(crate) fn confirm_fenced_exit(
        &self,
        binding: &capsem_core::managed_sessions::VmBinding,
        fence: &mut capsem_core::session::spawn_owner::SpawnFence,
        receipts: &capsem_core::session::spawn_owner::RetirementStore,
    ) -> Result<bool> {
        ensure!(fence.confirm_exit()?, "original native VM exit is unconfirmed");
        receipts.retain(fence)?;
        #[cfg(test)]
        {
            let hook = self.after_retain.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        Ok(self.record_durable_exit_confirmed(binding))
    }

    /// Reclaim a slot once a durable receipt from `RetirementStore` proves that
    /// exact generation has exited. Never clears a `Pending` observation (it
    /// remembers the proof for a later `Pending -> Interrupted` transition) and
    /// never affects a different generation. Keeps the interrupted `wait_exit()`
    /// and `wait()` error contract unchanged.
    #[cfg(test)]
    pub(crate) fn confirm_exit_with_receipt(
        &self,
        binding: &capsem_core::managed_sessions::VmBinding,
        receipts: &capsem_core::session::spawn_owner::RetirementStore,
    ) -> Result<bool> {
        let key = (binding.id().to_owned(), binding.generation());
        {
            let state = self.state.lock().unwrap();
            let Some(entry) = state.entries.get(&key) else {
                return Ok(false);
            };
            match *entry.exited.borrow() {
                Outcome::Complete => return Ok(false),
                Outcome::Interrupted if !state.unconfirmed_exits.contains(&key) => return Ok(false),
                Outcome::Pending if state.durable_exit_receipts.contains(&key) => return Ok(false),
                Outcome::Interrupted | Outcome::Pending => {}
            };
        }
        if !receipts.contains(binding)? {
            return Ok(false);
        }
        Ok(self.record_durable_exit_confirmed(binding))
    }

    fn entry(&self, id: &str, generation: Uuid) -> Result<Entry> {
        self.state
            .lock()
            .unwrap()
            .entries
            .get(&(id.to_owned(), generation))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("original child owner is unavailable"))
    }

    /// Commands go to the sole owner of the unreaped child, never a PID
    /// supplied by an instance-map or process-table observation.
    pub(crate) async fn signal(&self, id: &str, generation: Uuid, signal: Signal) -> Result<SignalOutcome> {
        let entry = self.entry(id, generation)?;
        if let Some(outcome) = entry.exited()? {
            return Ok(outcome);
        }
        let (reply, result) = oneshot::channel();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            if entry.signals.send(SignalRequest { signal, reply }).await.is_err() {
                return entry
                    .exited()?
                    .ok_or_else(|| anyhow::anyhow!("original child signal owner interrupted"));
            }
            match result.await {
                Ok(result) => Ok(result?),
                Err(_) => entry
                    .exited()?
                    .ok_or_else(|| anyhow::anyhow!("original child signal owner interrupted")),
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("original child signal owner timed out"))?
    }
}

async fn wait(mut result: watch::Receiver<Outcome>) -> Result<bool> {
    loop {
        let outcome = *result.borrow_and_update();
        match outcome {
            Outcome::Pending => result.changed().await?,
            Outcome::Complete => return Ok(true),
            Outcome::Interrupted => anyhow::bail!("original child reaper did not complete"),
        }
    }
}

impl Registration {
    pub(crate) fn with_brokers(
        mut self,
        brokers: impl IntoIterator<Item = tokio::task::JoinHandle<crate::upstream_broker::BrokerCompletion>>,
    ) -> Self {
        self.brokers.extend(brokers);
        self
    }
    pub(crate) fn generation(&self) -> Uuid {
        self.generation
    }

    pub(crate) async fn wait_child(
        &mut self,
        child: &mut tokio::process::Child,
    ) -> std::io::Result<std::process::ExitStatus> {
        self.wait_child_before_reap(child, || ())
            .await
            .map(|(status, ())| status)
    }

    pub(crate) async fn wait_child_before_reap<T>(
        &mut self,
        child: &mut tokio::process::Child,
        before_reap: impl FnOnce() -> T,
    ) -> std::io::Result<(std::process::ExitStatus, T)> {
        let pid = child
            .id()
            .ok_or_else(|| std::io::Error::other("original child identity unavailable"))?;
        let pid = ProcessId::try_from(pid)?;
        let mut observed = tokio::task::spawn_blocking(move || process::wait_for_child_exit(pid));
        let observation = loop {
            tokio::select! {
                // Retain the original PID until generation authority is revoked,
                // while continuing to service owned shutdown signals.
                biased;
                result = &mut observed => break result.map_err(std::io::Error::other).and_then(|result| result),
                Some(request) = self.signals.recv() => {
                    let outcome = child.id().ok_or_else(|| std::io::Error::other("original child identity unavailable"))
                        .and_then(ProcessId::try_from)
                        .and_then(|pid| process::send_signal(pid,request.signal));
                    let _ = request.reply.send(outcome);
                }
            }
        };
        observation?;
        let revoked = before_reap();
        let status = child.wait().await;
        self.publish_exit(if status.is_ok() {
            Outcome::Complete
        } else {
            Outcome::Interrupted
        });
        self.signals.close();
        while let Ok(request) = self.signals.try_recv() {
            let outcome = if status.is_ok() {
                Ok(SignalOutcome::Gone)
            } else {
                Err(std::io::Error::other("original child wait failed"))
            };
            let _ = request.reply.send(outcome);
        }
        for broker in self.brokers.drain(..) {
            let completion = broker.await.map_err(std::io::Error::other)?;
            if !completion.cleanup_confirmed {
                return Err(std::io::Error::other("generation broker cleanup is unconfirmed"));
            }
        }
        status.map(|status| (status, revoked))
    }
    fn publish_exit(&self, outcome: Outcome) {
        let mut state = self.state.lock().unwrap();
        let key = (self.id.clone(), self.generation);
        self.exited.send_replace(outcome);
        match outcome {
            Outcome::Complete => {
                state.durable_exit_receipts.remove(&key);
                state.unconfirmed_exits.remove(&key);
            }
            Outcome::Interrupted => {
                if state.durable_exit_receipts.remove(&key) {
                    state.unconfirmed_exits.remove(&key);
                }
            }
            Outcome::Pending => {}
        }
    }

    pub(crate) fn complete(mut self) {
        self.completed = true;
        self.result.send_replace(Outcome::Complete);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if !self.completed {
            self.result.send_replace(Outcome::Interrupted);
        }
        if matches!(*self.exited.borrow(), Outcome::Pending) {
            self.publish_exit(Outcome::Interrupted);
        }
    }
}

#[cfg(test)]
mod tests;
