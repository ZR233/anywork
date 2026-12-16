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
    running_bytes: u64,
    producer: u64,
    members: u64,
    // Only member effects still waiting for acceptance by the history queue.
    pending: u64,
    transferred: u64,
    local_failure: Option<super::ModelFailureKind>,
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

    pub(crate) fn for_model(
        store: Option<StorageHandle>,
        thread: &str,
        operation: &str,
        limit: u64,
    ) -> Result<Self, crate::thread::cold::ColdStoreError> {
        // Do not reserve the sum of the component ceilings. A fixed-capacity store
        // must still be able to admit receipts and tools alongside this operation.
        Self::reserve(store, thread, operation, limit, None)
    }

    pub(crate) fn observe_input(&self, bytes: u64) {
        self.charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running_bytes = bytes;
    }

    pub(crate) fn local_failure(&self) -> Option<super::ModelFailureKind> {
        self.charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .local_failure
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
        let members = charged.members;
        let pending = charged.pending;
        self.reserve_resident(&mut charged, accepted_bytes, members, pending)?;
        charged.producer = accepted_bytes;
        Ok(())
    }

    fn reserve_resident(
        &self,
        charged: &mut OutputCharges,
        producer: u64,
        members: u64,
        pending: u64,
    ) -> Result<(), crate::thread::cold::ColdStoreError> {
        let total = producer
            .saturating_add(members)
            .saturating_add(pending)
            .saturating_add(charged.transferred);
        let failure = if producer > self.limit {
            Some((
                super::ModelFailureKind::LocalOutputLimit,
                self.budget_error(charged.producer, producer - charged.producer),
            ))
        } else if members > self.limit || pending > self.limit {
            Some((
                super::ModelFailureKind::LocalCapacity,
                crate::thread::cold::ColdStoreError {
                    source: Box::new(std::io::Error::other(
                        "local model member or pending history capacity exceeded",
                    )),
                },
            ))
        } else if total > charged.high_water
            && let Some(store) = &self.store
        {
            store
                .charge_operation_output(&self.thread_id, &self.operation_id, total)
                .err()
                .map(|error| (super::ModelFailureKind::LocalCapacity, error))
        } else {
            None
        };
        if let Some((kind, error)) = failure {
            if charged.local_failure.is_none() {
                let stage = if producer != charged.producer {
                    "stream"
                } else if members != charged.members {
                    "registry"
                } else {
                    "history"
                };
                tracing::warn!(operation = %self.operation_id, ?kind, stage, producer, members, pending,
                    running_bytes = charged.running_bytes, claimed = charged.transferred.saturating_add(charged.pending),
                    transferred = charged.transferred, high_water = charged.high_water, limit = self.limit,
                    "local output admission refused");
                charged.local_failure = Some(kind);
            }
            if self.refusal.is_some() {
                self.note_refusal(charged.producer);
            }
            return Err(error);
        }
        charged.high_water = charged.high_water.max(total);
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
        let members = charged.members.saturating_add(bytes);
        let producer = charged.producer;
        let pending = charged.pending;
        self.reserve_resident(&mut charged, producer, members, pending)?;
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
        let pending = charged.pending.saturating_add(encoded);
        let producer = charged.producer;
        let members = charged.members;
        self.reserve_resident(&mut charged, producer, members, pending)?;
        charged.pending = pending;
        Ok(())
    }

    pub(crate) fn handoff_member(&self, bytes: u64) {
        let mut charged = self
            .charged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let released = charged.pending.min(bytes);
        charged.pending -= released;
        charged.transferred += released;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModelFailureKind;

    #[test]
    fn handoff_releases_only_pending_effects_and_never_charges_input() {
        let budget = Arc::new(OutputBudget::for_model(None, "t", "a", 4096).unwrap());
        budget.observe_input(16 * 1024 * 1024);
        let mut registry = Vec::new();
        for i in 1..=128 {
            budget.charge(i * 32).unwrap();
            registry.push(budget.retain_member(32).unwrap());
            budget.fund_member_effect(1024).unwrap();
            budget.handoff_member(1024);
        }
        assert_eq!(budget.member_bytes(), 4096);
        assert!(budget.charge(4097).is_err());
        assert_eq!(
            budget.local_failure(),
            Some(ModelFailureKind::LocalOutputLimit)
        );
        assert_eq!(budget.charged.lock().unwrap().producer, 4096);
        drop(registry);
        assert_eq!(budget.member_bytes(), 0);
    }

    #[test]
    fn delayed_handoff_is_bounded_and_distinct_from_generation_limit() {
        let budget = OutputBudget::for_model(None, "t", "a", 4096).unwrap();
        budget.charge(1).unwrap();
        budget.fund_member_effect(4096).unwrap();
        assert!(budget.fund_member_effect(1).is_err());
        assert_eq!(
            budget.local_failure(),
            Some(ModelFailureKind::LocalCapacity)
        );
        assert_eq!(budget.charged.lock().unwrap().pending, 4096);
        budget.handoff_member(1024);
        budget.fund_member_effect(1024).unwrap();
        assert_eq!(budget.charged.lock().unwrap().pending, 4096);
    }
}
