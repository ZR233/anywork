//! Lightweight live-event batch payload with conservative variable-length byte accounting,
//! foreground attribution, and unified resync recovery.
//!
//! Full durable `ThreadEffectBatch` records are NEVER held in the lossy `THREAD_LIVE_EVENTS`
//! broadcast ring: commits emit only the watermark (`commit_sequence`), `commit_updated`, and
//! `commit_has_tool_calls`. Consumers that need durable commit bodies read from `CommittedEvents`
//! (`AgentHost::observe()`) or `AgentHost::effects()`.

use super::observation_bus::OwnerObservation;
use super::{CoreLiveEvent, ThreadSnapshot, current::RuntimeEpoch};
use crate::model::ModelRecoveryStatus;
use std::sync::{Arc, Weak};

/// `THREAD_LIVE_EVENTS` ring slot count per active owner incarnation.
///
/// Tightened from 512 to 128 to keep worst-case buffering across 100 active agents bounded
/// without masking slow readers, while absorbing normal streaming bursts.
pub const LOOP_EVENT_RING_CAPACITY: usize = 128;

/// Conservative byte budget for live event payloads, source IDs, and container overhead inside
/// one `LoopEventBatch` frame. This bounds normal ring residency without claiming to be an
/// exact allocator-level heap cap. Oversized batches emit a tiny `resync_required: true` marker
/// while preserving `commit_sequence`, `commit_updated`, and `commit_has_tool_calls`.
pub const MAX_LOOP_EVENT_BATCH_BYTES: usize = 16 * 1024;

fn recovery_status_bytes(status: &ModelRecoveryStatus) -> usize {
    status.message.as_ref().map_or(0, String::capacity)
        + status.transport.as_ref().map_or(0, String::capacity)
        + status
            .fallback_transport
            .as_ref()
            .map_or(0, String::capacity)
}

fn live_event_bytes(event: &CoreLiveEvent) -> usize {
    let variable = match event {
        CoreLiveEvent::TextStreamStarted {
            attempt_id,
            item_id,
            ..
        }
        | CoreLiveEvent::TextStreamEnded {
            attempt_id,
            item_id,
            ..
        } => attempt_id.capacity() + item_id.capacity(),
        CoreLiveEvent::TextStreamDelta {
            attempt_id,
            item_id,
            text,
            ..
        }
        | CoreLiveEvent::ReasoningDelta {
            attempt_id,
            item_id,
            text,
            ..
        } => attempt_id.capacity() + item_id.capacity() + text.capacity(),
        CoreLiveEvent::ToolProgress {
            task_id,
            call_id,
            tool_id,
            progress,
        } => {
            task_id.capacity()
                + call_id.capacity()
                + tool_id.capacity()
                + progress
                    .parts()
                    .iter()
                    .map(|part| {
                        std::mem::size_of::<crate::model::ToolProgressPart>()
                            + part.id().len()
                            + part.len()
                    })
                    .sum::<usize>()
        }
        CoreLiveEvent::CompactionStarted { turn_id, .. } => {
            turn_id.as_ref().map_or(0, String::capacity)
        }
        CoreLiveEvent::ModelRecovery { attempt_id, status } => {
            attempt_id.capacity() + recovery_status_bytes(status)
        }
        CoreLiveEvent::ModelRecoveryCleared { attempt_id } => attempt_id.capacity(),
        CoreLiveEvent::RunActivity { execution } => execution.as_ref().map_or(0, |exec| {
            exec.id.capacity() + exec.turn_id.as_ref().map_or(0, String::capacity)
        }),
        CoreLiveEvent::ExecutionEnded { execution_id } => execution_id.capacity(),
    };
    std::mem::size_of::<CoreLiveEvent>().saturating_add(variable)
}

#[derive(Debug)]
pub struct LoopEventBatch {
    pub thread_id: Arc<str>,
    pub runtime_epoch: RuntimeEpoch,
    pub event_seq: u64,
    pub commit_sequence: u64,
    /// True when one or more durable commits occurred at or before `commit_sequence`.
    /// Full commit records live in `CommittedEvents` / `effects()`, never inside this ring.
    pub commit_updated: bool,
    /// True when a durable commit in this batch recorded an accepted model attempt with tool calls
    /// (allowing preview consumers to clear live text without retaining `ThreadEffectBatch`).
    pub commit_has_tool_calls: bool,
    /// Live events only (durable facts are never retained in the lossy ring).
    pub events: Vec<CoreLiveEvent>,
    /// True when the live payload + source metadata exceeded [`MAX_LOOP_EVENT_BATCH_BYTES`];
    /// consumers must resynchronize from the authoritative Owner cut.
    pub resync_required: bool,
    sources: Vec<AttemptSource>,
}

#[derive(Debug)]
struct AttemptSource {
    attempt_id: String,
    turn_id: String,
    foreground: bool,
}

impl AttemptSource {
    fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            .saturating_add(self.attempt_id.capacity())
            .saturating_add(self.turn_id.capacity())
    }
}

impl CoreLiveEvent {
    fn model_attempt(&self) -> Option<&str> {
        match self {
            Self::TextStreamStarted { attempt_id, .. }
            | Self::TextStreamDelta { attempt_id, .. }
            | Self::TextStreamEnded { attempt_id, .. }
            | Self::ReasoningDelta { attempt_id, .. }
            | Self::ModelRecovery { attempt_id, .. }
            | Self::ModelRecoveryCleared { attempt_id } => Some(attempt_id),
            _ => None,
        }
    }
}

impl LoopEventBatch {
    /// Only the commit summary enters the ring. The effect stays in reliable history.
    pub(crate) fn new(
        thread_id: Arc<str>,
        runtime_epoch: RuntimeEpoch,
        event_seq: u64,
        view: &ThreadSnapshot,
        mut live_events: Vec<CoreLiveEvent>,
        commit: Option<super::events::CommitSummary>,
    ) -> Self {
        let sources = Self::bounded_sources(&thread_id, view, &live_events);
        let resync_required = sources.is_none();
        if resync_required {
            live_events = Vec::new();
        } else {
            live_events.shrink_to_fit();
        }
        Self {
            thread_id,
            runtime_epoch,
            event_seq,
            commit_sequence: view.commit_sequence,
            commit_updated: commit.is_some(),
            commit_has_tool_calls: commit.is_some_and(|summary| summary.has_tool_calls),
            events: live_events,
            resync_required,
            sources: sources.unwrap_or_default(),
        }
    }

    /// Charge each event and each distinct model source once. A partial
    /// prefix cannot substitute for a complete batch, so overflow resets it.
    fn bounded_sources(
        thread_id: &str,
        view: &ThreadSnapshot,
        events: &[CoreLiveEvent],
    ) -> Option<Vec<AttemptSource>> {
        let mut remaining = MAX_LOOP_EVENT_BATCH_BYTES
            .checked_sub(std::mem::size_of::<Self>())?
            .checked_sub(thread_id.len())?;
        let active = view.execution.as_ref().and_then(|run| run.turn_id.as_ref());
        let mut sources: Vec<AttemptSource> = Vec::new();
        for event in events {
            remaining = remaining.checked_sub(live_event_bytes(event))?;
            if let Some(id) = event.model_attempt()
                && !sources.iter().any(|source| source.attempt_id == id)
                && let Some(attempt) = view
                    .attempts
                    .iter()
                    .rev()
                    .find(|attempt| attempt.attempt_id == id)
            {
                let source = AttemptSource {
                    attempt_id: attempt.attempt_id.clone(),
                    turn_id: attempt.turn_id.clone(),
                    foreground: active == Some(&attempt.turn_id),
                };
                remaining = remaining.checked_sub(source.retained_bytes())?;
                sources.push(source);
            }
        }
        sources.shrink_to_fit();
        Some(sources)
    }

    pub fn is_resync_required(&self) -> bool {
        self.resync_required
    }

    pub fn turn_for_attempt(&self, id: &str) -> Option<&str> {
        self.sources
            .iter()
            .find(|source| source.attempt_id == id)
            .map(|source| source.turn_id.as_str())
    }

    /// Queued model deltas belong to the foreground Turn at publication time.
    /// Other live events (including tool progress) are independently scoped.
    pub fn is_current_live_source(&self, event: &CoreLiveEvent) -> bool {
        event.model_attempt().is_none_or(|id| {
            self.sources
                .iter()
                .any(|source| source.attempt_id == id && source.foreground)
        })
    }
}

#[derive(Debug)]
pub struct LoopEventSubscription {
    pub runtime_epoch: RuntimeEpoch,
    pub last_event_seq: u64,
    pub view: Arc<ThreadSnapshot>,
    pub receiver: pl_bus::Subscription<LoopEventBatch, pl_bus::Broadcast>,
    pub(super) owner: Weak<OwnerObservation>,
}

impl LoopEventSubscription {
    /// Reset replaces the consumer's entire preview with the refreshed baseline.
    /// Closure is terminal. Cancelling a wait does not consume the next update.
    pub async fn next_update(&mut self) -> Option<LiveUpdate> {
        loop {
            match self.receiver.recv().await {
                Err(pl_bus::RecvError::Closed) => return None,
                Ok(batch)
                    if batch.runtime_epoch == self.runtime_epoch
                        && batch.event_seq <= self.last_event_seq =>
                {
                    continue;
                }
                Ok(batch)
                    if batch.runtime_epoch == self.runtime_epoch
                        && batch.event_seq == self.last_event_seq.saturating_add(1)
                        && !batch.resync_required =>
                {
                    self.last_event_seq = batch.event_seq;
                    return Some(LiveUpdate::Delta(batch));
                }
                Ok(_) | Err(pl_bus::RecvError::Lagged { .. }) => {
                    return self.resync().then_some(LiveUpdate::Reset);
                }
            }
        }
    }

    /// Atomically re-registers on `THREAD_LIVE_EVENTS` and refreshes the authoritative
    /// Owner cut (`view`, `last_event_seq`, `runtime_epoch`).
    ///
    /// Shared recovery path for `RecvError::Lagged`, `batch.resync_required`, and epoch
    /// mismatches. Returns `false` if the Owner has already closed or been dropped.
    pub fn resync(&mut self) -> bool {
        let Some(owner) = self.owner.upgrade() else {
            self.receiver = pl_bus::Subscription::closed();
            return false;
        };
        if owner.is_closed() {
            self.receiver = pl_bus::Subscription::closed();
            return false;
        }
        *self = owner.subscribe_events();
        !owner.is_closed()
    }

    /// Reconstructs the currently visible live activity after an observation gap.
    pub fn live_baseline(&self) -> Vec<super::CoreLiveEvent> {
        let mut baseline = vec![CoreLiveEvent::RunActivity {
            execution: self.view.execution.clone(),
        }];
        if let Some(compaction) = &self.view.active_context_compaction {
            baseline.push(CoreLiveEvent::CompactionStarted {
                turn_id: compaction.turn_id.clone(),
                revision: self.view.context.revision,
                manual: compaction.turn_id.is_none(),
            });
        }
        baseline.extend(
            self.view
                .tool_progress
                .keys()
                .filter_map(|id| super::events::tool_event(&self.view, id)),
        );
        if let Some(model) = &self.view.model_progress {
            super::events::ModelProgressTracker::default().observe(
                &model.attempt_id,
                &model.progress,
                &mut baseline,
            );
        }
        baseline
    }
}

/// A reset invalidates every previous item, including when the new view is empty.
#[derive(Debug)]
pub enum LiveUpdate {
    Reset,
    Delta(Arc<LoopEventBatch>),
}
