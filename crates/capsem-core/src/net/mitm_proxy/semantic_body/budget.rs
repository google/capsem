//! Memory admission for bodies the proxy holds complete for policy.
//!
//! One budget is shared by every request of a VM. It counts bytes, not
//! requests: a model turn that streams a few hundred kilobytes over several
//! minutes costs what it buffers, so slow turns run side by side.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;

use super::DECOMPRESSED_BODY_LIMIT;

/// Copies of a body alive while policy judges it: the body, its text in the
/// HTTP and model facts, and the rewritten or encoded result.
const JUDGED_COPIES: usize = 4;
/// Copies kept after the decision: the body to forward and its ledger capture.
const KEPT_COPIES: usize = 2;

/// Bytes shared by all requests, enough to judge one body of the largest size.
const SHARED_BYTES: usize = JUDGED_COPIES * DECOMPRESSED_BODY_LIMIT;

/// How long a body waits for memory held by other requests.
const ADMISSION_DEADLINE: Duration = Duration::from_secs(60);

/// Permits count KiB, so that every charge fits the semaphore's `u32`.
const UNIT: usize = 1024;

/// The bodies one VM may hold in memory at once.
///
/// Requests grow their charge while they already hold part of it, so shared
/// bytes alone could run out with every holder waiting for another. The single
/// `overflow` slot breaks that: its owner grows without asking, finishes and
/// frees its bytes. Total memory is therefore bounded by `SHARED_BYTES` plus
/// one request, whose own bodies are bounded by the per-body limits.
pub struct SemanticBodyBudget {
    shared: Semaphore,
    overflow: Semaphore,
}

impl SemanticBodyBudget {
    pub(in crate::net::mitm_proxy) fn new() -> Self {
        Self {
            shared: Semaphore::new(SHARED_BYTES / UNIT),
            overflow: Semaphore::new(1),
        }
    }

    /// An empty charge for one request. Dropping it returns its bytes.
    pub(in crate::net::mitm_proxy) fn reservation(self: &Arc<Self>) -> Reservation {
        Reservation {
            budget: Arc::clone(self),
            shared: 0,
            overflow: false,
            kept: 0,
        }
    }

    /// Take the whole budget, as other requests with large bodies would.
    #[doc(hidden)]
    pub async fn exhaust(self: &Arc<Self>) -> impl Send {
        let mut all_shared = self.reservation();
        all_shared.hold(SHARED_BYTES).await.expect("an idle budget");
        let mut overflow = self.reservation();
        overflow.hold(1).await.expect("an idle budget");
        [all_shared, overflow]
    }
}

/// The bytes one request is charged for.
pub struct Reservation {
    budget: Arc<SemanticBodyBudget>,
    /// Units taken from the shared bytes.
    shared: usize,
    /// Whether this request owns the overflow slot.
    overflow: bool,
    /// Bytes of settled bodies, charged until the request ends.
    kept: usize,
}

impl Reservation {
    /// Charge exactly `bytes` on top of the settled bodies. Shrinking never
    /// waits; growing waits a bounded time for other requests to finish.
    pub(super) async fn hold(&mut self, bytes: usize) -> anyhow::Result<()> {
        let target = self.kept.saturating_add(bytes).div_ceil(UNIT);
        if target <= self.shared {
            self.shrink_to(target);
            return Ok(());
        }
        let missing = u32::try_from(target - self.shared)?;
        // Granted units are forgotten by the semaphore and returned by `Drop`.
        let mut shared = self
            .budget
            .shared
            .try_acquire_many(missing)
            .map(|permit| permit.forget())
            .is_ok();
        if !shared {
            if self.overflow {
                return Ok(());
            }
            shared = tokio::time::timeout(ADMISSION_DEADLINE, async {
                tokio::select! {
                    biased;
                    slot = self.budget.overflow.acquire() => slot.map(|slot| {
                        slot.forget();
                        false
                    }),
                    permit = self.budget.shared.acquire_many(missing) => permit.map(|permit| {
                        permit.forget();
                        true
                    }),
                }
            })
            .await
            .map_err(|_| anyhow::anyhow!("content inspection admission timed out"))??;
        }
        if shared {
            self.release_overflow();
            self.shared = target;
        } else {
            self.overflow = true;
        }
        Ok(())
    }

    /// Charge a complete body of `bytes` for the decision about to be made.
    pub(super) async fn judge(&mut self, bytes: usize) -> anyhow::Result<()> {
        self.hold(bytes.saturating_mul(JUDGED_COPIES)).await
    }

    /// Charge a judged body of `bytes` until the request ends, and return what
    /// only the decision needed.
    pub(in crate::net::mitm_proxy) fn keep(&mut self, bytes: usize) {
        self.kept = self.kept.saturating_add(bytes.saturating_mul(KEPT_COPIES));
        self.shrink_to(self.kept.div_ceil(UNIT));
    }

    fn shrink_to(&mut self, target: usize) {
        if let Some(excess) = self.shared.checked_sub(target) {
            self.budget.shared.add_permits(excess);
            self.shared = target;
            self.release_overflow();
        }
    }

    fn release_overflow(&mut self) {
        if std::mem::take(&mut self.overflow) {
            self.budget.overflow.add_permits(1);
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.shrink_to(0);
    }
}

#[cfg(test)]
mod tests;
