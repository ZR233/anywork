//! Lightweight live-event batch payload with conservative variable-length byte accounting,
//! foreground attribution, and unified resync recovery.
//!
//! Full durable `ThreadEffectBatch` records are NEVER held in the lossy `THREAD_LIVE_EVENTS`
//! broadcast ring: commits emit only the watermark (`commit_sequence`), `commit_updated`, and
//! `commit_has_tool_calls`. Consumers that need durable commit bodies read from `CommittedEvents`
//! (`AgentHost::observe()`) or `AgentHost::effects()`.

use super::observation_bus::OwnerObservation;
use super::{AttemptOutcome, CoreEvent, CoreLiveEvent, ThreadSnapshot, current::RuntimeEpoch};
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
    std::mem::size_of::<CoreEvent>().saturating_add(variable)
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
    pub events: Vec<CoreEvent>,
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
    /// Builds a bounded live-only batch with lightweight commit invalidation metadata.
    ///
    /// Full `CoreEvent::Durable` commits are dropped after extracting `commit_updated` and
    /// `commit_has_tool_calls` (no `serde_json` encoding inside `publication_gate`, and no
    /// durable commit bodies pinned in the ring).
    pub fn new(
        thread_id: Arc<str>,
        runtime_epoch: RuntimeEpoch,
        event_seq: u64,
        view: &ThreadSnapshot,
        events: Vec<CoreEvent>,
    ) -> Self {
        Self::with_budget(
            thread_id,
            runtime_epoch,
            event_seq,
            view,
            events,
            MAX_LOOP_EVENT_BATCH_BYTES,
        )
    }

    pub(crate) fn with_budget(
        thread_id: Arc<str>,
        runtime_epoch: RuntimeEpoch,
        event_seq: u64,
        view: &ThreadSnapshot,
        events: Vec<CoreEvent>,
        budget_bytes: usize,
    ) -> Self {
        let mut commit_updated = false;
        let mut commit_has_tool_calls = false;
        let mut live_events = Vec::new();
        let mut used = std::mem::size_of::<Self>().saturating_add(thread_id.len());
        let mut over_budget = used > budget_bytes;

        for event in events {
            match event {
                CoreEvent::Durable(commit) => {
                    commit_updated = true;
                    if commit.attempt.as_ref().is_some_and(|step| {
                        matches!(&step.outcome, AttemptOutcome::Committed(output) if !output.tool_calls.is_empty())
                    }) {
                        commit_has_tool_calls = true;
                    }
                }
                CoreEvent::Live(live) => {
                    if !over_budget {
                        used = used.saturating_add(live_event_bytes(&live));
                        if used > budget_bytes {
                            over_budget = true;
                            live_events.clear();
                        } else {
                            live_events.push(CoreEvent::Live(live));
                        }
                    }
                }
            }
        }

        if over_budget {
            return Self {
                thread_id,
                runtime_epoch,
                event_seq,
                commit_sequence: view.commit_sequence,
                commit_updated,
                commit_has_tool_calls,
                events: Vec::new(),
                resync_required: true,
                sources: Vec::new(),
            };
        }

        let active = view.execution.as_ref().and_then(|run| run.turn_id.as_ref());
        let mut sources: Vec<AttemptSource> = Vec::new();
        for event in &live_events {
            if let CoreEvent::Live(event) = event
                && let Some(id) = event.model_attempt()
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
                used = used.saturating_add(source.retained_bytes());
                if used > budget_bytes {
                    return Self {
                        thread_id,
                        runtime_epoch,
                        event_seq,
                        commit_sequence: view.commit_sequence,
                        commit_updated,
                        commit_has_tool_calls,
                        events: Vec::new(),
                        resync_required: true,
                        sources: Vec::new(),
                    };
                }
                sources.push(source);
            }
        }

        live_events.shrink_to_fit();
        sources.shrink_to_fit();
        Self {
            thread_id,
            runtime_epoch,
            event_seq,
            commit_sequence: view.commit_sequence,
            commit_updated,
            commit_has_tool_calls,
            events: live_events,
            resync_required: false,
            sources,
        }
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
        for (id, progress) in &self.view.tool_progress {
            if let Some(task) = self.view.tasks.get(id) {
                baseline.push(CoreLiveEvent::ToolProgress {
                    task_id: id.clone(),
                    call_id: task.call_id.clone(),
                    tool_id: task.tool_id.clone(),
                    progress: progress.clone(),
                });
            }
        }
        if let Some(model) = &self.view.model_progress {
            let events = super::events::EventBatch::default();
            super::events::ModelProgressTracker::default().observe(
                &model.attempt_id,
                &model.progress,
                &events,
            );
            baseline.extend(
                events
                    .take_pending()
                    .into_iter()
                    .filter_map(|event| match event {
                        CoreEvent::Live(event) => Some(event),
                        CoreEvent::Durable(_) => None,
                    }),
            );
        }
        baseline
    }
}
