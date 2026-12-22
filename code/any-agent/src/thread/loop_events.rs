//! Domain-event batch payload with per-frame byte budget, foreground attribution, and baseline reconstruction.

use super::observation_bus::OwnerObservation;
use super::{CoreEvent, CoreLiveEvent, ThreadSnapshot, current::RuntimeEpoch};
use std::io::{self, Write};
use std::sync::{Arc, Weak};

/// Maximum serialized/estimated bytes allowed for a single `THREAD_LIVE_EVENTS` frame.
///
/// With a 512-slot `pl-bus` Broadcast ring, this caps worst-case retained memory per channel
/// at 8 MiB even under sustained large tool outputs or text bursts. Oversized batches are
/// published as a lightweight `resync_required: true` marker without truncating reliable history.
pub const MAX_LOOP_EVENT_BATCH_BYTES: usize = 16 * 1024;

struct BudgetWriter {
    bytes: usize,
    limit: usize,
}

impl Write for BudgetWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let next = self.bytes.saturating_add(buf.len());
        if next > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "loop event batch byte budget exceeded",
            ));
        }
        self.bytes = next;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn event_within_budget(event: &CoreEvent, remaining: &mut usize) -> bool {
    let needed = match event {
        CoreEvent::Durable(effect) => {
            let mut writer = BudgetWriter {
                bytes: 0,
                limit: *remaining,
            };
            if serde_json::to_writer(&mut writer, effect.as_ref()).is_err() {
                return false;
            }
            writer.bytes
        }
        CoreEvent::Live(live) => match live {
            CoreLiveEvent::TextStreamStarted {
                attempt_id,
                item_id,
                ..
            }
            | CoreLiveEvent::TextStreamEnded {
                attempt_id,
                item_id,
                ..
            } => attempt_id.len() + item_id.len() + 32,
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
            } => attempt_id.len() + item_id.len() + text.len() + 32,
            CoreLiveEvent::ToolProgress {
                task_id,
                call_id,
                tool_id,
                progress,
            } => {
                task_id.len()
                    + call_id.len()
                    + tool_id.len()
                    + progress
                        .parts()
                        .iter()
                        .map(|part| part.id().len() + part.len() + 16)
                        .sum::<usize>()
                    + 32
            }
            CoreLiveEvent::CompactionStarted { turn_id, .. } => {
                turn_id.as_ref().map_or(0, String::len) + 32
            }
            CoreLiveEvent::ModelRecovery { attempt_id, .. } => attempt_id.len() + 128,
            CoreLiveEvent::ModelRecoveryCleared { attempt_id } => attempt_id.len() + 32,
            CoreLiveEvent::RunActivity { .. } => 128,
            CoreLiveEvent::ExecutionEnded { execution_id } => execution_id.len() + 32,
        },
    };
    if needed > *remaining {
        return false;
    }
    *remaining -= needed;
    true
}

#[derive(Debug)]
pub struct LoopEventBatch {
    pub thread_id: Arc<str>,
    pub runtime_epoch: RuntimeEpoch,
    pub event_seq: u64,
    pub commit_sequence: u64,
    pub events: Vec<CoreEvent>,
    /// True when the original batch exceeded [`MAX_LOOP_EVENT_BATCH_BYTES`]; consumers must
    /// resynchronize from the authoritative Owner cut and reliable history cursor.
    pub resync_required: bool,
    sources: Vec<AttemptSource>,
}

#[derive(Debug)]
struct AttemptSource {
    attempt_id: String,
    turn_id: String,
    foreground: bool,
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
    /// Keep only the identities needed to attribute this batch's streaming callbacks,
    /// enforcing [`MAX_LOOP_EVENT_BATCH_BYTES`] so a slow receiver never pins huge payloads
    /// or a chain of historical snapshots in the ring.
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
        let mut remaining = budget_bytes;
        let fits = events
            .iter()
            .all(|event| event_within_budget(event, &mut remaining));
        if !fits {
            return Self {
                thread_id,
                runtime_epoch,
                event_seq,
                commit_sequence: view.commit_sequence,
                events: Vec::new(),
                resync_required: true,
                sources: Vec::new(),
            };
        }

        let active = view.execution.as_ref().and_then(|run| run.turn_id.as_ref());
        let mut sources: Vec<AttemptSource> = Vec::new();
        for event in &events {
            if let CoreEvent::Live(event) = event
                && let Some(id) = event.model_attempt()
                && !sources.iter().any(|source| source.attempt_id == id)
                && let Some(attempt) = view
                    .attempts
                    .iter()
                    .rev()
                    .find(|attempt| attempt.attempt_id == id)
            {
                sources.push(AttemptSource {
                    attempt_id: attempt.attempt_id.clone(),
                    turn_id: attempt.turn_id.clone(),
                    foreground: active == Some(&attempt.turn_id),
                });
            }
        }
        Self {
            thread_id,
            runtime_epoch,
            event_seq,
            commit_sequence: view.commit_sequence,
            events,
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
