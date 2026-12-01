//! Reliable retention budget owned by the execution and history paths.
use std::sync::Arc;

use super::presentation::{PresentationPart, presentation_item_id};
use super::{ModelOutputBudget, ModelOutputError, member};
use crate::thread::cold::StorageHandle;

#[derive(Debug)]
pub(crate) struct ModelOutputPort {
    budget: Arc<OutputBudget>,
    observed_items: Option<StorageHandle>,
}

impl ModelOutputPort {
    pub(crate) fn new(budget: Arc<OutputBudget>, observed_items: Option<StorageHandle>) -> Self {
        Self {
            budget,
            observed_items,
        }
    }
}

impl ModelOutputBudget for ModelOutputPort {
    fn limit(&self) -> u64 {
        self.budget.limit()
    }

    fn charged(&self) -> u64 {
        self.budget
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .producer
    }

    fn charge(&self, accepted_bytes: u64) -> Result<(), ModelOutputError> {
        self.budget.charge(accepted_bytes).map_err(Into::into)
    }

    fn reserve_item(
        &self,
        generation: u32,
        provider_item_id: &str,
        part: Option<PresentationPart>,
    ) -> Result<(), ModelOutputError> {
        let budget = &self.budget;
        if let Some(store) = &self.observed_items {
            let item_id =
                presentation_item_id(&budget.operation_id, generation, provider_item_id, part);
            store.reserve_observed_item(&budget.thread_id, &budget.operation_id, &item_id)?;
        }
        Ok(())
    }
}

/// Reliable retention quota shared by one in-flight model call and its producer.
///
/// The quota is granted by the attached cold store out of the same budget the reliable save path
/// uses, so a call only starts when its streamed result could really be kept. The producer charges
/// what it has *already accepted*; a charge the quota cannot hold is refused before the increment is
/// applied, which is what lets the adapter cancel the call with the bytes it already has instead of
/// accumulating output this process could not retain. It is deliberately not the provider's own
/// output limit: the provider may report far more than the process can keep.
///
/// The accepted bytes are the real resident content of the live observation, which is also what the
/// terminal failure receipt materializes, so the receipt that reports a cancelled call is itself
/// covered by the reservation instead of being dropped by the same full budget.
#[derive(Debug)]
pub(crate) struct OutputBudget {
    store: Option<StorageHandle>,
    thread_id: String,
    operation_id: String,
    limit: u64,
    charged: std::sync::Mutex<OutputCharges>,
    refused: std::sync::Mutex<Option<(u64, u64)>>,
    /// Owner-owned wakeup the first refusal is reported through.
    ///
    /// The producer charges its output on the streaming task, not on the owner's stack, so the
    /// refusal cannot latch the typed fault directly. Reporting it here lets the owner observe the
    /// truncation the moment it happens through a channel it already owns, instead of only when the
    /// call returns — a tool that keeps running after its preview was refused would otherwise leave
    /// the fault and the admission block invisible for as long as it takes to wrap up. The owner is
    /// the single reader and publisher of the fault, so this is not a second source of truth.
    refusal: Option<OutputRefusalNotice>,
}

#[derive(Debug, Default)]
struct OutputCharges {
    producer: u64,
    members: u64,
    /// Complete encoding of every claim published for a member-capable operation, including
    /// claims created before its first member. None leaves non-member producer accounting alone.
    claims: Option<u64>,
    high_water: u64,
}

/// Timely, owner-owned notification that one in-flight operation exceeded its reliable output quota.
///
/// The value carries exactly the identity and the accepted/limit pair the owner latches, so the
/// owner never reconstructs the refusal from error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutputRefusal {
    pub(crate) operation_id: String,
    pub(crate) accepted: u64,
    pub(crate) limit: u64,
}

/// Cloneable sender half of the owner's output-refusal wakeup.
///
/// The owner keeps the receiver and latches the typed fault from it; one clone rides every in-flight
/// operation's budget. A send with no receiver left is a no-op: the owner that would have acted on
/// it is gone, and the budget's own `refusal()` state is what the release path still reads.
#[derive(Debug, Clone)]
pub(crate) struct OutputRefusalNotice {
    sender: tokio::sync::watch::Sender<Option<OutputRefusal>>,
}

impl OutputRefusalNotice {
    pub(crate) fn new(sender: tokio::sync::watch::Sender<Option<OutputRefusal>>) -> Self {
        Self { sender }
    }

    fn report(&self, operation_id: &str, accepted: u64, limit: u64) {
        let _ = self.sender.send(Some(OutputRefusal {
            operation_id: operation_id.to_owned(),
            accepted,
            limit,
        }));
    }
}

impl OutputBudget {
    #[cfg(test)]
    pub(super) fn member_bytes(&self) -> u64 {
        self.charged.lock().unwrap().members
    }

    /// Reserves one operation's live-output quota from the backend's reliable budget.
    ///
    /// The granted ceiling bounds cumulative output. Each accepted increment is charged before
    /// retention; an unused ceiling consumes no resident bytes. A backend without a reliable
    /// budget grants the request unchanged, while core still enforces the operation limit.
    pub(crate) fn reserve(
        store: Option<StorageHandle>,
        thread_id: &str,
        operation_id: &str,
        max_bytes: u64,
        refusal: Option<OutputRefusalNotice>,
    ) -> Result<Self, crate::thread::cold::ColdStoreError> {
        let limit = match &store {
            Some(store) => store.reserve_operation_output(thread_id, operation_id, max_bytes)?,
            None => max_bytes,
        };
        Ok(Self {
            store,
            thread_id: thread_id.to_owned(),
            operation_id: operation_id.to_owned(),
            limit: limit.min(max_bytes),
            charged: std::sync::Mutex::new(OutputCharges::default()),
            refused: std::sync::Mutex::new(None),
            refusal,
        })
    }

    /// Grants the producer's view of this quota.
    pub(crate) fn limit(&self) -> u64 {
        self.limit
    }

    /// Charges the total bytes the producer has accepted so far.
    ///
    /// Monotonic: a repeated or smaller report is a no-op, so a coalescing producer can report its
    /// current total without double charging. A refusal is remembered so the owner can report the
    /// exact accepted/limit pair that truncated the call, and it is returned to the producer as the
    /// typed reason to stop.
    pub(crate) fn charge(
        &self,
        accepted_bytes: u64,
    ) -> Result<(), crate::thread::cold::ColdStoreError> {
        let mut charged = self
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if accepted_bytes <= charged.producer {
            return Ok(());
        }
        let claims = if charged.members > 0 {
            charged.claims.unwrap_or_default()
        } else {
            0
        };
        let total = accepted_bytes
            .saturating_add(charged.members)
            .saturating_add(claims);
        self.charge_total(&mut charged, total)?;
        charged.producer = accepted_bytes;
        Ok(())
    }

    fn charge_total(
        &self,
        charged: &mut OutputCharges,
        total: u64,
    ) -> Result<(), crate::thread::cold::ColdStoreError> {
        if total <= charged.high_water {
            return Ok(());
        }
        if total > self.limit {
            self.note_refusal(charged.high_water);
            return Err(self.budget_error(charged.high_water, total - charged.high_water));
        }
        if let Some(store) = &self.store
            && let Err(error) =
                store.charge_operation_output(&self.thread_id, &self.operation_id, total)
        {
            self.note_refusal(charged.high_water);
            return Err(error);
        }
        charged.high_water = total;
        Ok(())
    }

    pub(crate) fn retain_member(
        self: &Arc<Self>,
        bytes: u64,
    ) -> Result<member::MemberCharge, crate::thread::cold::ColdStoreError> {
        let mut charged = self
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let claims = charged.claims.unwrap_or_default();
        if charged.members == 0 && bytes > 0 {
            // Settle all earlier claims before admitting the first resident member. A refused
            // Running write may still be pending and can draw from this operation on its retry.
            let preceding = charged.producer.saturating_add(claims);
            self.charge_total(&mut charged, preceding)?;
        }
        let members = charged.members.saturating_add(bytes);
        let total = charged
            .producer
            .saturating_add(members)
            .saturating_add(claims);
        self.charge_total(&mut charged, total)?;
        charged.members = members;
        Ok(member::MemberCharge {
            budget: self.clone(),
            bytes,
        })
    }

    pub(crate) fn fund_member_effect(
        &self,
        encoded: u64,
    ) -> Result<(), crate::thread::cold::ColdStoreError> {
        let mut charged = self
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Reserve the next member claim before publishing it. The owner records that claim exactly
        // once when it creates the actual ThreadWrite; retrying admission never records it again.
        let claims = charged.claims.unwrap_or_default().saturating_add(encoded);
        let total = charged
            .producer
            .saturating_add(charged.members)
            .saturating_add(claims);
        self.charge_total(&mut charged, total)?;
        Ok(())
    }

    pub(crate) fn track_member_claims(&self) {
        self.charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .claims
            .get_or_insert(0);
    }

    pub(crate) fn tracks_member_claims(&self) -> bool {
        self.charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .claims
            .is_some()
    }

    pub(crate) fn register_output_claim(
        &self,
        encoded: u64,
    ) -> Result<(), crate::thread::cold::ColdStoreError> {
        let mut charged = self
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(previous) = charged.claims else {
            return Ok(());
        };
        let claims = previous.saturating_add(encoded);
        if charged.members > 0 {
            let total = charged
                .producer
                .saturating_add(charged.members)
                .saturating_add(claims);
            self.charge_total(&mut charged, total)?;
        }
        charged.claims = Some(claims);
        Ok(())
    }

    pub(crate) fn release_member(&self, bytes: u64) {
        let mut charged = self
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        charged.members -= bytes;
    }

    /// Reports the accepted/limit pair of a refused charge, if the operation was truncated.
    pub(crate) fn refusal(&self) -> Option<(u64, u64)> {
        *self
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Gives the remaining quota back once the call ended and its result was handed over.
    pub(crate) fn release(&self) {
        if let Some(store) = &self.store {
            store.release_operation_output(&self.thread_id, &self.operation_id);
        }
    }

    /// Remembers the first refusal so the owner reports the exact pair that truncated the call.
    fn note_refusal(&self, accepted: u64) {
        let mut refused = self
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if refused.is_some() {
            return;
        }
        *refused = Some((accepted, self.limit));
        drop(refused);
        if let Some(refusal) = &self.refusal {
            refusal.report(&self.operation_id, accepted, self.limit);
        }
    }

    /// Typed refusal naming what was retained and what was rejected instead of retained.
    fn budget_error(&self, retained: u64, rejected: u64) -> crate::thread::cold::ColdStoreError {
        crate::thread::cold::ColdStoreError {
            source: Box::new(std::io::Error::other(format!(
                "model output exceeded the reliable budget: retained {retained} bytes of {}; the next {rejected} bytes were not retained",
                self.limit,
            ))),
        }
    }
}
