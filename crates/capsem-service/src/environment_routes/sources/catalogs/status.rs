//! Operator-only catalog observations, separate from runtime admission.
use capsem_api::environments::{CatalogAvailability, CatalogKind, CatalogRefreshError, CatalogStatus};
use capsem_assets::catalogs::ValidatedCatalogSource;
use std::sync::Mutex;

pub(crate) struct Cache(Mutex<State>);

struct State {
    sequence: u64,
    last_policy_check: u64,
    entries: [Observation; CatalogKind::ALL.len()],
}

struct Observation {
    status: CatalogStatus,
    last_refresh: u64,
}

impl Default for Cache {
    fn default() -> Self {
        Self(Mutex::new(State {
            sequence: 0,
            last_policy_check: 0,
            entries: CatalogKind::ALL.map(|kind| Observation {
                status: unavailable(kind, CatalogRefreshError::PolicyUnavailable),
                last_refresh: 0,
            }),
        }))
    }
}

pub(super) fn unavailable(kind: CatalogKind, error: CatalogRefreshError) -> CatalogStatus {
    CatalogStatus {
        kind,
        availability: CatalogAvailability::Unavailable,
        reference: None,
        origin: None,
        digest: None,
        last_successful_refresh: None,
        error: Some(error),
    }
}

impl Cache {
    pub(crate) fn read(&self) -> Vec<CatalogStatus> {
        self.0
            .lock()
            .unwrap()
            .entries
            .iter()
            .map(|entry| entry.status.clone())
            .collect()
    }

    pub(super) fn begin(&self) -> u64 {
        let mut state = self.0.lock().unwrap();
        state.sequence += 1;
        state.sequence
    }

    pub(super) fn observe_policy(&self, observed: u64, statuses: [CatalogStatus; CatalogKind::ALL.len()]) {
        let mut state = self.0.lock().unwrap();
        if observed <= state.last_policy_check {
            return;
        }
        state.last_policy_check = observed;
        for (entry, status) in state.entries.iter_mut().zip(statuses) {
            let current = &entry.status;
            // A successful or failed probe updates availability independently.
            // Keep that observation while policy still selects the same source.
            if status.availability == CatalogAvailability::Unverified
                && status.reference == current.reference
                && status.origin == current.origin
            {
                continue;
            }
            *entry = Observation {
                status,
                last_refresh: observed,
            };
        }
    }

    pub(super) fn observe_refresh(
        &self,
        observed: u64,
        source: &ValidatedCatalogSource,
        outcome: Result<(&str, i64), CatalogRefreshError>,
    ) {
        let reference = source.reference().to_string();
        let mut state = self.0.lock().unwrap();
        let entry = state
            .entries
            .iter_mut()
            .find(|entry| entry.status.kind == source.kind())
            .unwrap();
        if observed <= entry.last_refresh
            || entry.status.reference.as_deref() != Some(reference.as_str())
            || entry.status.origin != Some(source.origin())
        {
            return;
        }
        entry.last_refresh = observed;
        match outcome {
            Ok((digest, refreshed)) => {
                entry.status.availability = CatalogAvailability::Available;
                entry.status.digest = Some(digest.to_owned());
                entry.status.last_successful_refresh = Some(refreshed);
                entry.status.error = None;
            }
            Err(error) => {
                entry.status.availability = if entry.status.digest.is_some() {
                    CatalogAvailability::Stale
                } else {
                    CatalogAvailability::Unavailable
                };
                entry.status.error = Some(error);
            }
        }
        drop(state);
    }
}

#[cfg(test)]
mod tests;
