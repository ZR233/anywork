//! Atomic snapshot and bounded domain-event subscription for one owner incarnation.

use super::{CoreEvent, ThreadSnapshot, current::RuntimeEpoch};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

const CAPACITY: usize = 512;

#[derive(Debug)]
pub struct LoopEventBatch {
    pub thread_id: Arc<str>,
    pub runtime_epoch: RuntimeEpoch,
    pub event_seq: u64,
    pub view: Arc<ThreadSnapshot>,
    pub events: Vec<CoreEvent>,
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
        use super::CoreLiveEvent;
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
        current.view = Arc::clone(&view);
        if let Some(sender) = &current.sender
            && sender.receiver_count() > 0
        {
            let _ = sender.send(Arc::new(LoopEventBatch {
                thread_id: Arc::clone(&self.thread_id),
                runtime_epoch: self.epoch,
                event_seq: current.sequence,
                view,
                events,
            }));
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
        assert!(Arc::ptr_eq(&next.view, &updated));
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
