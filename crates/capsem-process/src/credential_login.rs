//! Deliver one exported credential to the authenticated owner connection that armed it.
use capsem_proto::credential_login::{CredentialLoginSubmission, LoginMaterial, LoginTicket};
use std::sync::Mutex;
use tokio::sync::oneshot;

pub(crate) fn allowed(policy: &capsem_core::security_engine::SecurityPluginPolicy) -> bool {
    use capsem_core::environment::{CompiledPluginOptions, PluginDirection};
    use capsem_core::net::policy_config::SecurityPluginMode;

    policy
        .configuration("credential_broker", PluginDirection::Outbound)
        .is_none_or(|config| {
            config.mode != SecurityPluginMode::Disable
                && matches!(
                    config.options,
                    CompiledPluginOptions::CredentialBroker { capture_enabled: true }
                )
        })
}

#[derive(Default)]
pub(crate) struct LoginInbox(Mutex<Option<Pending>>);

struct Pending {
    ticket: LoginTicket,
    sender: Option<oneshot::Sender<LoginMaterial>>,
}

pub(crate) struct ArmedLogin<'a> {
    inbox: &'a LoginInbox,
    ticket: LoginTicket,
    receiver: oneshot::Receiver<LoginMaterial>,
}

impl LoginInbox {
    pub(crate) fn arm(&self, ticket: LoginTicket) -> Option<ArmedLogin<'_>> {
        ticket.validate().ok()?;
        let mut pending = self.0.lock().unwrap();
        if pending.is_some() {
            return None;
        }
        let (sender, receiver) = oneshot::channel();
        *pending = Some(Pending {
            ticket: ticket.clone(),
            sender: Some(sender),
        });
        drop(pending);
        Some(ArmedLogin {
            inbox: self,
            ticket,
            receiver,
        })
    }

    pub(crate) fn deliver(&self, submission: CredentialLoginSubmission) -> bool {
        let sender = self
            .0
            .lock()
            .unwrap()
            .as_mut()
            .filter(|pending| pending.ticket == submission.ticket)
            .and_then(|pending| pending.sender.take());
        sender.is_some_and(|sender| sender.send(submission.value).is_ok())
    }

    pub(crate) fn cancel(&self) {
        self.0.lock().unwrap().take();
    }
}

impl ArmedLogin<'_> {
    pub(crate) async fn receive(&mut self) -> Option<LoginMaterial> {
        (&mut self.receiver).await.ok()
    }
}

impl Drop for ArmedLogin<'_> {
    fn drop(&mut self) {
        let mut pending = self.inbox.0.lock().unwrap();
        if pending.as_ref().is_some_and(|pending| pending.ticket == self.ticket) {
            pending.take();
        }
    }
}

#[cfg(test)]
mod tests;
