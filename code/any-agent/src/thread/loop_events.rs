//! Atomic snapshot and bounded domain-event subscription for one owner incarnation.

use super::{CoreEvent, CoreLiveEvent, ThreadSnapshot, current::RuntimeEpoch};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

const CAPACITY: usize = 512;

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
    pub receiver: broadcast::Receiver<Arc<LoopEventBatch>>,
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

#[derive(Debug)]
pub(super) struct LoopEventBus {
    thread_id: Arc<str>,
    epoch: RuntimeEpoch,
    state: Mutex<Publication>,
}

#[derive(Debug)]
struct Publication {
    view: Arc<ThreadSnapshot>,
    sequence: u64,
    sender: Option<broadcast::Sender<Arc<LoopEventBatch>>>,
}

impl LoopEventBus {
    pub(super) fn new(thread_id: &str, epoch: RuntimeEpoch, view: Arc<ThreadSnapshot>) -> Self {
        let (sender, _) = broadcast::channel(CAPACITY);
        Self {
            thread_id: Arc::from(thread_id),
            epoch,
            state: Mutex::new(Publication {
                view,
                sequence: 0,
                sender: Some(sender),
            }),
        }
    }

    pub(super) fn subscribe(&self) -> LoopEventSubscription {
        let current = self.state.lock().expect("loop publication is not poisoned");
        LoopEventSubscription {
            runtime_epoch: self.epoch,
            last_event_seq: current.sequence,
            view: Arc::clone(&current.view),
            receiver: current
                .sender
                .as_ref()
                .map_or_else(|| broadcast::channel(1).1, broadcast::Sender::subscribe),
        }
    }

    pub(super) fn publish(&self, view: Arc<ThreadSnapshot>, events: Vec<CoreEvent>) {
        let mut current = self.state.lock().expect("loop publication is not poisoned");
        current.sequence = current
            .sequence
            .checked_add(1)
            .expect("loop sequence exhausted");
        current.view = view;
        if let Some(sender) = &current.sender
            && sender.receiver_count() > 0
        {
            let _ = sender.send(Arc::new(LoopEventBatch::new(
                Arc::clone(&self.thread_id),
                self.epoch,
                current.sequence,
                &current.view,
                events,
            )));
        }
    }

    pub(super) fn close(&self) {
        self.state
            .lock()
            .expect("loop publication is not poisoned")
            .sender
            .take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread::{ApiStatsObservation, api_stats::ApiTelemetryBus};

    #[test]
    fn subscription_starts_at_one_atomic_cut() {
        let domain = LoopEventBus::new("thread", RuntimeEpoch::new(), Arc::default());
        let previous = Arc::new(ThreadSnapshot {
            commit_sequence: 1,
            ..Default::default()
        });
        domain.publish(Arc::clone(&previous), vec![]);
        let mut subscription = domain.subscribe();
        assert_eq!(subscription.last_event_seq, 1);
        assert!(Arc::ptr_eq(&subscription.view, &previous));

        let updated = Arc::new(ThreadSnapshot {
            commit_sequence: 2,
            ..Default::default()
        });
        domain.publish(Arc::clone(&updated), vec![]);
        let next = subscription.receiver.try_recv().unwrap();
        assert_eq!(next.event_seq, subscription.last_event_seq + 1);
        assert_eq!(next.runtime_epoch, subscription.runtime_epoch);
        assert_eq!(next.commit_sequence, updated.commit_sequence);
        let released = Arc::downgrade(&updated);
        drop(updated);
        domain.publish(Arc::default(), vec![]);
        assert!(
            released.upgrade().is_none(),
            "a retained frame pinned the old view"
        );
    }

    #[test]
    fn lagged_readers_do_not_interfere_across_lanes() {
        let epoch = RuntimeEpoch::new();
        let view = Arc::new(ThreadSnapshot::default());
        let domain = LoopEventBus::new("thread", epoch, Arc::clone(&view));
        let telemetry = Arc::new(ApiTelemetryBus::new("thread", epoch));
        let stats_sink = telemetry.bind("turn", "logical-request");
        let mut domain_rx = domain.subscribe().receiver;
        let mut stats_rx = telemetry.subscribe().receiver;

        for time in 0..(2 * CAPACITY as u64) {
            stats_sink.publish(1, time, ApiStatsObservation::Submitted);
        }
        domain.publish(Arc::clone(&view), vec![]);
        assert!(matches!(
            stats_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        assert_eq!(domain_rx.try_recv().unwrap().event_seq, 1);

        let mut stats_rx = telemetry.subscribe().receiver;
        for _ in 0..(2 * CAPACITY) {
            domain.publish(Arc::clone(&view), vec![]);
        }
        stats_sink.publish(2, 0, ApiStatsObservation::Submitted);
        assert!(matches!(
            domain_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        let sample = stats_rx.try_recv().unwrap();
        assert_eq!(&*sample.request_id, "logical-request");
        assert_eq!(sample.transport_attempt, 2);
        assert_eq!(sample.runtime_epoch, epoch);

        let fresh = domain.subscribe();
        let mut final_rx = fresh.receiver;
        domain.close();
        telemetry.close();
        assert!(matches!(
            final_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Closed)
        ));
        assert!(matches!(
            stats_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Closed)
        ));
    }
}
