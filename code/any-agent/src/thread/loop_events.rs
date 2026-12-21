//! Domain-event batch payload, foreground attribution, and baseline reconstruction.

use super::{CoreEvent, CoreLiveEvent, ThreadSnapshot, current::RuntimeEpoch};
use std::sync::Arc;

#[derive(Debug)]
pub struct LoopEventBatch {
    pub thread_id: Arc<str>,
    pub runtime_epoch: RuntimeEpoch,
    pub event_seq: u64,
    pub commit_sequence: u64,
    pub events: Vec<CoreEvent>,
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
    /// Keep only the identities needed to attribute this batch's streaming callbacks.
    /// A slow receiver must never keep a chain of historical snapshots alive.
    pub fn new(
        thread_id: Arc<str>,
        runtime_epoch: RuntimeEpoch,
        event_seq: u64,
        view: &ThreadSnapshot,
        events: Vec<CoreEvent>,
    ) -> Self {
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
            sources,
        }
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
}

impl LoopEventSubscription {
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
