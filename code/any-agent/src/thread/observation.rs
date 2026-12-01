//! A coalescing view and a replayable stream from the original commit window.

use super::loop_events::LoopEventBus;
use super::{EffectWindow, LoopEventSubscription, ThreadEffectBatch, ThreadSnapshot, WindowPage};
use crate::model::ModelError;
use pl_model::{completion::InferenceBillingRecord, runtime::model_sub_attempt_receipt};
use std::{num::NonZeroUsize, sync::Arc};
use tokio::sync::broadcast::error::RecvError;

/// A view and its starting cursor acquired at the same publication boundary.
#[derive(Debug, Clone)]
pub struct AgentSnapshot {
    pub view: Arc<ThreadSnapshot>,
    pub cursor: u64,
}

/// A committed record with its original identity and typed execution facts.
#[derive(Debug, Clone)]
pub struct AgentCommittedEvent {
    pub effect: Arc<ThreadEffectBatch>,
}

impl AgentCommittedEvent {
    pub fn sequence(&self) -> u64 {
        self.effect.sequence
    }

    /// Returns the original settlement records in this commit.
    /// A generation can carry unknown usage, including when its response was rejected.
    pub fn billing(&self) -> Result<Vec<InferenceBillingRecord>, ModelError> {
        self.selected_billing(None)
    }

    pub(crate) fn billing_for_turn(
        &self,
        turn_id: &str,
    ) -> Result<Vec<InferenceBillingRecord>, ModelError> {
        self.selected_billing(Some(turn_id))
    }

    fn selected_billing(
        &self,
        turn_id: Option<&str>,
    ) -> Result<Vec<InferenceBillingRecord>, ModelError> {
        let matches = |candidate: Option<&str>| turn_id.is_none() || turn_id == candidate;
        let mut records = self
            .effect
            .auxiliary_settlements
            .iter()
            .filter(|event| matches(event.turn_id.as_deref()))
            .map(|event| model_sub_attempt_receipt(event).map(|receipt| receipt.billing))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(attempt) = self
            .effect
            .attempt
            .as_ref()
            .filter(|attempt| matches(Some(&attempt.turn_id)))
        {
            records.extend(super::accounting::model_attempt_billing(attempt)?);
        }
        Ok(records)
    }
}

/// The retained commit window cannot serve this requested cursor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EventReadError {
    #[error("commit cursor {after} is newer than the published watermark {published}")]
    FutureCursor { after: u64, published: u64 },
    #[error("commits after {after} were released, next available sequence is {next_available}")]
    EventGap { after: u64, next_available: u64 },
}

/// Reads commits in ascending order. The coalescing wakeup is never the source of commit bodies.
#[derive(Debug)]
pub struct CommittedEvents {
    bus: Arc<LoopEventBus>,
    window: Arc<EffectWindow>,
    wakeups: LoopEventSubscription,
    after: u64,
}

impl CommittedEvents {
    pub(super) fn new(
        bus: Arc<LoopEventBus>,
        window: Arc<EffectWindow>,
        wakeups: LoopEventSubscription,
        after: u64,
    ) -> Self {
        Self {
            bus,
            window,
            wakeups,
            after,
        }
    }

    /// Resumes from a cursor whose earlier records the caller has already processed.
    pub fn seek(&mut self, after: u64) {
        self.after = after;
    }

    /// Yields a commit, an explicit gap, or `None` after the owner is closed and caught up.
    ///
    /// Cancelling a read leaves the cursor unchanged. An error leaves the cursor unchanged
    /// so that a history consumer can recover the original commits and then seek.
    pub async fn next(&mut self) -> Result<Option<AgentCommittedEvent>, EventReadError> {
        let one = NonZeroUsize::MIN;
        loop {
            let published = self.wakeups.view.commit_sequence;
            if self.after > published {
                self.wakeups = self.bus.subscribe();
            }
            let mut page = page(
                &self.window,
                self.after,
                self.wakeups.view.commit_sequence,
                one,
            )?;
            if let Some(event) = page.pop() {
                self.after = event.sequence();
                return Ok(Some(event));
            }
            match self.wakeups.receiver.recv().await {
                Ok(batch) => self.wakeups.view = Arc::clone(&batch.view),
                Err(RecvError::Lagged(_)) => self.wakeups = self.bus.subscribe(),
                Err(RecvError::Closed) => return Ok(None),
            }
        }
    }
}

pub(super) fn page(
    window: &EffectWindow,
    after: u64,
    published: u64,
    limit: NonZeroUsize,
) -> Result<Vec<AgentCommittedEvent>, EventReadError> {
    if after > published {
        return Err(EventReadError::FutureCursor { after, published });
    }
    if after == published {
        return Ok(Vec::new());
    }
    match window.page_through(after, published, limit.get()) {
        WindowPage::Page(effects) => Ok(effects
            .into_iter()
            .map(|effect| AgentCommittedEvent { effect })
            .collect()),
        WindowPage::Gap { next_available } => Err(EventReadError::EventGap {
            after,
            next_available,
        }),
    }
}
