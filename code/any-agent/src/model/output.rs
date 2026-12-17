//! Local in-memory output ceiling owned by each model or tool invocation.
//!
//! Bounds a single runaway model stream or tool preview entirely in memory without touching
//! persistence locks or cross-thread storage budgets.

use std::sync::Arc;

use super::{ModelOutputBudget, ModelOutputError, member};

#[derive(Debug)]
pub(crate) struct ModelOutputPort {
    budget: Arc<OutputBudget>,
}

impl ModelOutputPort {
    pub(crate) fn new(budget: Arc<OutputBudget>) -> Self {
        Self { budget }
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
}

/// Pure in-memory output ceiling shared by one in-flight model call or tool call and its producer.
#[derive(Debug)]
pub(crate) struct OutputBudget {
    operation_id: String,
    limit: u64,
    charged: std::sync::Mutex<OutputCharges>,
    refused: std::sync::Mutex<Option<(u64, u64)>>,
}

#[derive(Debug, Default)]
struct OutputCharges {
    running_bytes: u64,
    producer: u64,
    members: u64,
    pending: u64,
    transferred: u64,
    local_failure: Option<super::ModelFailureKind>,
    high_water: u64,
}

impl OutputBudget {
    #[cfg(test)]
    pub(super) fn member_bytes(&self) -> u64 {
        self.charged.lock().unwrap().members
    }

    pub(crate) fn new(operation_id: &str, max_bytes: u64) -> Self {
        Self {
            operation_id: operation_id.to_owned(),
            limit: max_bytes,
            charged: std::sync::Mutex::new(OutputCharges::default()),
            refused: std::sync::Mutex::new(None),
        }
    }

    pub(crate) fn for_model(operation: &str, limit: u64) -> Self {
        Self::new(operation, limit)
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

    /// Grants the producer's view of this ceiling.
    pub(crate) fn limit(&self) -> u64 {
        self.limit
    }

    /// Charges the total bytes the producer has accepted so far against the local ceiling.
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
                tracing::warn!(
                    operation = %self.operation_id,
                    ?kind,
                    stage,
                    producer,
                    members,
                    pending,
                    running_bytes = charged.running_bytes,
                    claimed = charged.transferred.saturating_add(charged.pending),
                    transferred = charged.transferred,
                    high_water = charged.high_water,
                    limit = self.limit,
                    "local output admission refused"
                );
                charged.local_failure = Some(kind);
            }
            self.note_refusal(charged.producer);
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
    #[cfg(test)]
    pub(crate) fn refusal(&self) -> Option<(u64, u64)> {
        *self
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn note_refusal(&self, accepted: u64) {
        let mut refused = self
            .refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if refused.is_none() {
            *refused = Some((accepted, self.limit));
        }
    }

    fn budget_error(&self, retained: u64, rejected: u64) -> crate::thread::cold::ColdStoreError {
        crate::thread::cold::ColdStoreError {
            source: Box::new(std::io::Error::other(format!(
                "model output exceeded the local output limit: retained {retained} bytes of {}; the next {rejected} bytes were not retained",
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
        let budget = Arc::new(OutputBudget::for_model("a", 4096));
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
        assert_eq!(budget.refusal(), Some((4096, 4096)));
        assert_eq!(budget.charged.lock().unwrap().producer, 4096);
        drop(registry);
        assert_eq!(budget.member_bytes(), 0);
    }

    #[test]
    fn delayed_handoff_is_bounded_and_distinct_from_generation_limit() {
        let budget = Arc::new(OutputBudget::for_model("a", 4096));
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
