//! Owner-authoritative live observation cuts and typed `pl-bus` families for one Thread incarnation.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::ThreadSnapshot;
use super::api_stats::{ApiAttemptOutcome, ApiFirstOutput};
use super::current::RuntimeEpoch;
use super::events::{ModelProgressTracker, PendingEvents};
use super::loop_events::{LoopEventBatch, LoopEventSubscription};
use crate::model::ApiStatsObservation;

fn unlock_poisoned<T>(poisoned: PoisonError<T>) -> T {
    poisoned.into_inner()
}

/// Identifies one in-process Thread owner incarnation on the shared `pl-bus`.
///
/// Uses the per-`spawn_owner` observation epoch, never the durable `saved_runtime_epoch`,
/// so two in-process restorations of the same `thread_id` never share a bus channel.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThreadExecutionKey {
    pub thread_id: Arc<str>,
    pub runtime_epoch: RuntimeEpoch,
}

impl ThreadExecutionKey {
    pub fn new(thread_id: Arc<str>, runtime_epoch: RuntimeEpoch) -> Self {
        Self {
            thread_id,
            runtime_epoch,
        }
    }
}

// Ordered, lossy per-incarnation live-event notifications with commit watermark flags and
// conservative variable-length byte accounting. Retired per-key when the Owner closes.
pl_bus::channel_family!(
    pub THREAD_LIVE_EVENTS: ThreadExecutionKey => LoopEventBatch,
    Broadcast(super::loop_events::LOOP_EVENT_RING_CAPACITY)
);

// Coalescing wakeup signal emitted whenever the Owner's single authoritative `ApiLiveCut` changes
// (including clearing `sample` to `None`). Consumers register Signal -> mark_current -> read
// `AgentHost::api_live_cut()`, comparing `(runtime_epoch, revision)`.
pl_bus::channel_family!(
    pub API_LIVE_CHANGED: ThreadExecutionKey => (),
    Signal
);

/// Lifecycle phase of the foreground API transport attempt carried in [`ApiLiveSample`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiLivePhase {
    Connecting,
    Submitted,
    FirstOutput(ApiFirstOutput),
    Streaming,
    Finished(ApiAttemptOutcome),
}

/// Immutable, bounded foreground API live sample owned by `OwnerObservation`.
///
/// Carries only cumulative/absolute values (never fragment deltas) and no business handles,
/// callbacks, or snapshot chains.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiLiveSample {
    pub thread_id: Arc<str>,
    pub runtime_epoch: RuntimeEpoch,
    pub turn_id: Arc<str>,
    pub request_id: Arc<str>,
    pub transport_attempt: u32,
    pub api_seq: u64,
    pub phase: ApiLivePhase,
    pub elapsed_ms: u64,
    /// Cumulative known output tokens for this transport attempt (never deltas).
    pub cumulative_output_tokens: Option<u64>,
    /// Context tokens reported on a valid terminal usage observation for this attempt.
    pub context_used_tokens: Option<u64>,
    /// Configured context capacity limit for this owner, if bounded.
    pub context_size_tokens: Option<u64>,
    pub usage_status: Option<pl_model_types::usage::UsageStatus>,
    /// True only when this sample belongs to the owner's current foreground request/attempt.
    pub foreground: bool,
}

/// Single authoritative cut of an owner incarnation's foreground API live state.
///
/// `sample: None` explicitly means there is no active foreground attempt; `revision` increments
/// monotonically on every state transition (including clears to `None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiLiveCut {
    pub runtime_epoch: RuntimeEpoch,
    pub revision: u64,
    pub sample: Option<Arc<ApiLiveSample>>,
}

#[derive(Debug)]
struct ForegroundSlot {
    turn_id: Arc<str>,
    request_id: Arc<str>,
    context_size_tokens: Option<u64>,
    /// Highest `transport_attempt` accepted for this foreground request.
    active_attempt: Option<u32>,
    /// Once true, late telemetry from `active_attempt` is ignored; only a higher attempt's
    /// `Connecting`/`Submitted` may start a retry on the same request.
    attempt_finished: bool,
}

#[derive(Debug)]
struct PublicationState {
    view: Arc<ThreadSnapshot>,
    tracker: Option<ModelProgressTracker>,
    event_seq: u64,
    api_seq: u64,
    api_live_revision: u64,
    foreground: Option<ForegroundSlot>,
    /// Single authoritative foreground API sample (no second copy in `pl-bus`).
    active_api_sample: Option<Arc<ApiLiveSample>>,
    closed: bool,
}

/// Lightweight monotonic counters for observation publication (relaxed atomics, no hot lock).
#[derive(Debug, Default)]
pub(super) struct ObservationMetrics {
    published_batches: AtomicU64,
    api_live_notifications: AtomicU64,
}

impl ObservationMetrics {
    pub(super) fn record_batch(&self) {
        self.published_batches.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_api_live_notify(&self) {
        self.api_live_notifications.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(super) fn snapshot(&self) -> (u64, u64) {
        (
            self.published_batches.load(Ordering::Relaxed),
            self.api_live_notifications.load(Ordering::Relaxed),
        )
    }
}

/// Owner-side authoritative observation state paired with a shared or owned `pl_bus::Bus`.
///
/// Lock ordering invariant: `publication_gate` is always acquired before calling into `pl_bus::Bus`
/// (which acquires its internal registry mutex and returns without callbacks). Never holds
/// `publication_gate` across `.await`; old `Arc<ThreadSnapshot>` and `Arc<ApiLiveSample>` values
/// and `pl_bus::Bus::notify` / `retire` calls run outside the lock.
#[derive(Debug)]
pub(super) struct OwnerObservation {
    bus: pl_bus::Bus,
    owns_bus: bool,
    key: ThreadExecutionKey,
    publication_gate: Mutex<PublicationState>,
    metrics: ObservationMetrics,
}

impl OwnerObservation {
    pub(super) fn new(
        thread_id: &str,
        runtime_epoch: RuntimeEpoch,
        initial_view: Arc<ThreadSnapshot>,
        bus: pl_bus::Bus,
        owns_bus: bool,
    ) -> Self {
        Self {
            bus,
            owns_bus,
            key: ThreadExecutionKey::new(Arc::from(thread_id), runtime_epoch),
            publication_gate: Mutex::new(PublicationState {
                view: initial_view,
                tracker: None,
                event_seq: 0,
                api_seq: 0,
                api_live_revision: 0,
                foreground: None,
                active_api_sample: None,
                closed: false,
            }),
            metrics: ObservationMetrics::default(),
        }
    }

    pub(super) fn key(&self) -> &ThreadExecutionKey {
        &self.key
    }

    pub(super) fn runtime_epoch(&self) -> RuntimeEpoch {
        self.key.runtime_epoch
    }

    pub(super) fn is_closed(&self) -> bool {
        self.publication_gate
            .lock()
            .unwrap_or_else(unlock_poisoned)
            .closed
    }

    #[cfg(test)]
    pub(super) fn metrics(&self) -> &ObservationMetrics {
        &self.metrics
    }

    fn notify_api_live_changed(&self) {
        if self
            .bus
            .notify(API_LIVE_CHANGED.at(self.key.clone()))
            .is_ok()
        {
            self.metrics.record_api_live_notify();
        }
    }

    /// Registers on `THREAD_LIVE_EVENTS` before cloning the baseline snapshot and `event_seq`.
    /// Any batch with `event_seq <= last_event_seq` is already reflected in `view`; any batch
    /// with `event_seq > last_event_seq` is ordered on the bounded receiver or covered by a reset.
    pub(super) fn subscribe_events(self: &Arc<Self>) -> LoopEventSubscription {
        let key = THREAD_LIVE_EVENTS.at(self.key.clone());
        let state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        let receiver = if state.closed {
            pl_bus::Subscription::closed()
        } else {
            self.bus
                .subscribe(key)
                .unwrap_or_else(|_| pl_bus::Subscription::closed())
        };
        LoopEventSubscription {
            runtime_epoch: self.key.runtime_epoch,
            last_event_seq: state.event_seq,
            view: Arc::clone(&state.view),
            receiver,
            owner: Arc::downgrade(self),
        }
    }

    /// Only the serial Owner publishes. While projecting outside the gate a
    /// new subscriber still gets the previous view and will receive this delta.
    pub(super) fn publish_events(&self, view: Arc<ThreadSnapshot>, pending: PendingEvents) {
        let key = THREAD_LIVE_EVENTS.at(self.key.clone());
        let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        let event_seq = state
            .event_seq
            .checked_add(1)
            .expect("loop event sequence exhausted");
        let tracker = state.tracker.take();
        if state.closed || !self.bus.has_subscribers(&key) {
            state.event_seq = event_seq;
            let old = std::mem::replace(&mut state.view, view);
            drop(state);
            drop((old, tracker));
            return;
        }
        let previous = Arc::clone(&state.view);
        drop(state);

        let mut tracker = tracker.unwrap_or_else(|| ModelProgressTracker::from_view(&previous));
        let commit = pending.commit;
        let events = pending.project(&view, &mut tracker);
        let batch = LoopEventBatch::new(
            Arc::clone(&self.key.thread_id),
            self.key.runtime_epoch,
            event_seq,
            &view,
            events,
            commit,
        );

        let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        debug_assert_eq!(state.event_seq + 1, event_seq);
        state.view = view;
        state.event_seq = event_seq;
        state.tracker = Some(tracker);
        let delivered = !state.closed
            && matches!(
                self.bus.publish(key, batch),
                Ok(pl_bus::PublishOutcome::Delivered { .. })
            );
        drop(state);
        drop(previous);
        if delivered {
            self.metrics.record_batch();
        }
    }

    /// Registers a coalescing `Signal` subscription on `API_LIVE_CHANGED`.
    /// Callers must register -> `mark_current()` -> read [`Self::api_live_cut`].
    pub(super) fn subscribe_api_live_signal(
        &self,
    ) -> Result<pl_bus::Subscription<(), pl_bus::Signal>, pl_bus::BusClosed> {
        let key = API_LIVE_CHANGED.at(self.key.clone());
        let state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        if state.closed {
            return Err(pl_bus::BusClosed);
        }
        self.bus.subscribe(key)
    }

    /// Reads the owner's single authoritative [`ApiLiveCut`] synchronously.
    pub(super) fn api_live_cut(&self) -> ApiLiveCut {
        let state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        ApiLiveCut {
            runtime_epoch: self.key.runtime_epoch,
            revision: state.api_live_revision,
            sample: state.active_api_sample.clone(),
        }
    }

    /// Marks `(turn_id, request_id)` as the active foreground request and clears any prior
    /// foreground sample synchronously (notifying `API_LIVE_CHANGED` if a sample was cleared).
    pub(super) fn bind_foreground(
        self: &Arc<Self>,
        turn_id: &str,
        request_id: &str,
        context_size_tokens: Option<u64>,
    ) -> super::api_stats::ApiTelemetrySink {
        let turn_id: Arc<str> = Arc::from(turn_id);
        let request_id: Arc<str> = Arc::from(request_id);
        let old_sample;
        let notify;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            old_sample = state.active_api_sample.take();
            notify = old_sample.is_some() && !state.closed;
            if notify {
                state.api_live_revision = state
                    .api_live_revision
                    .checked_add(1)
                    .expect("api live revision exhausted");
            }
            if !state.closed {
                state.foreground = Some(ForegroundSlot {
                    turn_id: Arc::clone(&turn_id),
                    request_id: Arc::clone(&request_id),
                    context_size_tokens,
                    active_attempt: None,
                    attempt_finished: false,
                });
            }
        }
        drop(old_sample);
        if notify {
            self.notify_api_live_changed();
        }
        super::api_stats::ApiTelemetrySink::new(Arc::downgrade(self), turn_id, request_id, true)
    }

    /// Creates a non-foreground telemetry sink (aux, compaction, background) that can never
    /// modify the foreground `ApiLiveCut`.
    #[cfg(test)]
    pub(super) fn bind_background(
        self: &Arc<Self>,
        turn_id: &str,
        request_id: &str,
    ) -> super::api_stats::ApiTelemetrySink {
        super::api_stats::ApiTelemetrySink::new(
            Arc::downgrade(self),
            Arc::from(turn_id),
            Arc::from(request_id),
            false,
        )
    }

    /// Synchronously clears the foreground slot if it still belongs to `request_id`,
    /// advancing `api_live_revision` and notifying `API_LIVE_CHANGED` if a sample was cleared.
    pub(super) fn clear_foreground(&self, request_id: &str) {
        let old_sample;
        let notify;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            if state
                .foreground
                .as_ref()
                .is_some_and(|slot| slot.request_id.as_ref() == request_id)
            {
                state.foreground = None;
                old_sample = state.active_api_sample.take();
                notify = old_sample.is_some() && !state.closed;
                if notify {
                    state.api_live_revision = state
                        .api_live_revision
                        .checked_add(1)
                        .expect("api live revision exhausted");
                }
            } else {
                old_sample = None;
                notify = false;
            }
        }
        drop(old_sample);
        if notify {
            self.notify_api_live_changed();
        }
    }

    /// Synchronously clears the foreground slot on cancellation, close, or execution end,
    /// advancing `api_live_revision` and notifying `API_LIVE_CHANGED` if a sample was cleared.
    pub(super) fn clear_active_api_sample(&self) {
        let old_sample;
        let notify;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            state.foreground = None;
            old_sample = state.active_api_sample.take();
            notify = old_sample.is_some() && !state.closed;
            if notify {
                state.api_live_revision = state
                    .api_live_revision
                    .checked_add(1)
                    .expect("api live revision exhausted");
            }
        }
        drop(old_sample);
        if notify {
            self.notify_api_live_changed();
        }
    }

    /// Updates the owner's single authoritative foreground [`ApiLiveCut`].
    ///
    /// - Non-foreground sinks (aux, compaction, background) are ignored.
    /// - Strict `(turn_id, request_id, transport_attempt)` attribution ensures late callbacks
    ///   from a superseded request or an already-finished attempt cannot resurrect cleared state.
    /// - A retry on the same request begins only via a higher `transport_attempt`'s
    ///   `Connecting` or `Submitted` observation.
    /// - `Finished` clears `active_api_sample` to `None`, increments `api_live_revision`, and
    ///   notifies `API_LIVE_CHANGED` outside the lock.
    pub(super) fn publish_api_telemetry(
        &self,
        turn_id: &Arc<str>,
        request_id: &Arc<str>,
        foreground: bool,
        transport_attempt: u32,
        elapsed_ms: u64,
        observation: ApiStatsObservation,
    ) {
        if !foreground {
            return;
        }
        let old_sample;
        let mut notify = false;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            if state.closed {
                return;
            }
            let Some(slot) = state.foreground.as_mut() else {
                return;
            };
            if slot.turn_id != *turn_id || slot.request_id != *request_id {
                return;
            }
            let is_attempt_start = matches!(
                observation,
                ApiStatsObservation::Connecting | ApiStatsObservation::Submitted
            );
            match slot.active_attempt {
                Some(active) if transport_attempt < active => return,
                Some(active) if transport_attempt == active && slot.attempt_finished => return,
                Some(active) if transport_attempt > active => {
                    if !is_attempt_start {
                        return;
                    }
                    slot.active_attempt = Some(transport_attempt);
                    slot.attempt_finished = false;
                }
                Some(_) => {}
                None => {
                    slot.active_attempt = Some(transport_attempt);
                    slot.attempt_finished = false;
                }
            }
            let context_size_tokens = slot.context_size_tokens;

            if matches!(observation, ApiStatsObservation::Finished(_)) {
                slot.attempt_finished = true;
                old_sample = state.active_api_sample.take();
                if old_sample.is_some() {
                    state.api_live_revision = state
                        .api_live_revision
                        .checked_add(1)
                        .expect("api live revision exhausted");
                    notify = true;
                }
            } else {
                let prev_same_attempt = state.active_api_sample.as_deref().filter(|prev| {
                    prev.request_id == *request_id && prev.transport_attempt == transport_attempt
                });
                let (phase, cumulative_output_tokens, context_used_tokens, usage_status) =
                    match &observation {
                        ApiStatsObservation::Connecting => {
                            (ApiLivePhase::Connecting, None, None, None)
                        }
                        ApiStatsObservation::Submitted => {
                            (ApiLivePhase::Submitted, None, None, None)
                        }
                        ApiStatsObservation::FirstOutput(source) => (
                            ApiLivePhase::FirstOutput(*source),
                            prev_same_attempt.and_then(|p| p.cumulative_output_tokens),
                            prev_same_attempt.and_then(|p| p.context_used_tokens),
                            prev_same_attempt.and_then(|p| p.usage_status),
                        ),
                        ApiStatsObservation::Usage { totals, terminal } => {
                            let analysis = pl_model_types::usage::analyze_usage(totals);
                            let context_used_tokens = if *terminal {
                                analysis.context_tokens
                            } else {
                                None
                            };
                            (
                                prev_same_attempt
                                    .map(|p| p.phase)
                                    .unwrap_or(ApiLivePhase::Streaming),
                                totals.output_tokens,
                                context_used_tokens,
                                Some(analysis.status),
                            )
                        }
                        ApiStatsObservation::Finished(_) => unreachable!("handled above"),
                    };

                let unchanged = prev_same_attempt.is_some_and(|prev| {
                    prev.phase == phase
                        && prev.elapsed_ms == elapsed_ms
                        && prev.cumulative_output_tokens == cumulative_output_tokens
                        && prev.context_used_tokens == context_used_tokens
                        && prev.context_size_tokens == context_size_tokens
                        && prev.usage_status == usage_status
                });
                if unchanged {
                    return;
                }
                let Some(sequence) = state.api_seq.checked_add(1) else {
                    return;
                };
                state.api_seq = sequence;
                state.api_live_revision = state
                    .api_live_revision
                    .checked_add(1)
                    .expect("api live revision exhausted");
                let sample = ApiLiveSample {
                    thread_id: Arc::clone(&self.key.thread_id),
                    runtime_epoch: self.key.runtime_epoch,
                    turn_id: Arc::clone(turn_id),
                    request_id: Arc::clone(request_id),
                    transport_attempt,
                    api_seq: sequence,
                    phase,
                    elapsed_ms,
                    cumulative_output_tokens,
                    context_used_tokens,
                    context_size_tokens,
                    usage_status,
                    foreground: true,
                };
                old_sample = state.active_api_sample.replace(Arc::new(sample));
                notify = true;
            }
        }
        drop(old_sample);
        if notify {
            self.notify_api_live_changed();
        }
    }

    /// Closes this owner's observation endpoint.
    ///
    /// Marks `state.closed = true`, clears the foreground cut synchronously (advancing revision
    /// if occupied), and retires this owner's own keys on the `pl-bus` so waiting and buffered
    /// subscribers terminate immediately with `Closed`. Calls `bus.close()` ONLY when
    /// `owns_bus == true` (standalone `AgentHost` instances).
    pub(super) fn close(&self) {
        let old_sample;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            if state.closed {
                return;
            }
            state.closed = true;
            state.foreground = None;
            old_sample = state.active_api_sample.take();
            if old_sample.is_some() {
                state.api_live_revision = state
                    .api_live_revision
                    .checked_add(1)
                    .expect("api live revision exhausted");
            }
        }
        drop(old_sample);
        if self.owns_bus {
            self.bus.close();
        } else {
            self.bus.retire(THREAD_LIVE_EVENTS.at(self.key.clone()));
            self.bus.retire(API_LIVE_CHANGED.at(self.key.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModelUsage;
    use pl_bus::{Bus, RecvError, TryRecvError};
    use std::time::Duration;

    #[test]
    fn atomic_subscribe_then_publish_cut_drops_old_view_outside_lock() {
        let bus = Bus::new();
        let owner = Arc::new(OwnerObservation::new(
            "thread",
            RuntimeEpoch::new(),
            Arc::default(),
            bus,
            true,
        ));
        let previous = Arc::new(ThreadSnapshot {
            commit_sequence: 1,
            ..Default::default()
        });
        owner.publish_events(Arc::clone(&previous), PendingEvents::default());
        let mut subscription = owner.subscribe_events();
        assert_eq!(subscription.last_event_seq, 1);
        assert!(Arc::ptr_eq(&subscription.view, &previous));

        let updated = Arc::new(ThreadSnapshot {
            commit_sequence: 2,
            ..Default::default()
        });
        owner.publish_events(Arc::clone(&updated), PendingEvents::default());
        let next = subscription.receiver.try_recv().unwrap();
        assert_eq!(next.event_seq, subscription.last_event_seq + 1);
        assert_eq!(next.runtime_epoch, subscription.runtime_epoch);
        assert_eq!(next.commit_sequence, updated.commit_sequence);
        let released = Arc::downgrade(&updated);
        drop(updated);
        owner.publish_events(Arc::default(), PendingEvents::default());
        assert!(
            released.upgrade().is_none(),
            "a retained frame pinned the old view"
        );
    }

    #[tokio::test]
    async fn first_observer_and_reset_resume_after_the_exact_visible_prefix() {
        use crate::model::{
            ActiveModelProgress, AggregateChannel, ModelProgress, ObservedPart,
            ObservedPartIdentity,
        };
        use crate::thread::{CoreLiveEvent, LiveUpdate};

        let owner = Arc::new(OwnerObservation::new(
            "prefix",
            RuntimeEpoch::new(),
            Arc::default(),
            Bus::new(),
            true,
        ));
        let publish = |version, part: &ObservedPart| {
            let view = ThreadSnapshot {
                model_progress: Some(ActiveModelProgress {
                    attempt_id: "attempt".into(),
                    progress: ModelProgress::new(version, vec![part.clone()]),
                }),
                ..Default::default()
            };
            owner.publish_events(Arc::new(view), PendingEvents::default());
        };
        let text = ObservedPart::new(ObservedPartIdentity::Aggregate {
            channel: AggregateChannel::Text,
        })
        .appended("ABC");
        publish(1, &text);
        let mut reader = owner.subscribe_events();
        let next = text.appended("D");
        publish(2, &next);
        let Some(LiveUpdate::Delta(batch)) = reader.next_update().await else {
            panic!("expected first delta after attachment");
        };
        assert!(
            matches!(batch.events.as_slice(), [CoreLiveEvent::TextStreamDelta {
            text, replace: false, ..
        }] if text == "D")
        );

        let big = next.appended(&"x".repeat(crate::thread::MAX_LOOP_EVENT_BATCH_BYTES));
        publish(3, &big);
        assert!(matches!(
            reader.next_update().await,
            Some(LiveUpdate::Reset)
        ));
        assert!(reader.live_baseline().iter().any(|event| matches!(event,
            CoreLiveEvent::TextStreamDelta { text, .. } if *text == big.text())));
        // Re-publishing unchanged progress must not duplicate the prefix.
        publish(3, &big);
        publish(4, &big.appended("E"));
        assert!(
            matches!(reader.next_update().await, Some(LiveUpdate::Delta(batch)) if batch.events.is_empty())
        );
        assert!(
            matches!(reader.next_update().await, Some(LiveUpdate::Delta(batch))
            if matches!(batch.events.as_slice(), [CoreLiveEvent::TextStreamDelta {
                text, replace: false, ..
            }] if text == "E"))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn closing_one_owner_on_shared_bus_terminates_its_subscribers_immediately() {
        let shared = Bus::new();
        let view = Arc::new(ThreadSnapshot::default());
        let owner_a = Arc::new(OwnerObservation::new(
            "owner-a",
            RuntimeEpoch::new(),
            Arc::clone(&view),
            shared.clone(),
            false,
        ));
        let owner_b = Arc::new(OwnerObservation::new(
            "owner-b",
            RuntimeEpoch::new(),
            Arc::clone(&view),
            shared.clone(),
            false,
        ));

        let mut a_wait = owner_a.subscribe_events();
        let mut a_buf = owner_a.subscribe_events();
        let mut a_sig = owner_a.subscribe_api_live_signal().unwrap();
        let mut b_sub = owner_b.subscribe_events();

        // Buffer one frame on A's slow subscriber while a_wait stays empty/pending.
        owner_a.publish_events(Arc::clone(&view), PendingEvents::default());
        assert_eq!(a_wait.receiver.recv().await.unwrap().event_seq, 1);
        a_sig.mark_current();

        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
        let waiters = tokio::spawn(async move {
            let mut f1 = Box::pin(a_wait.receiver.recv());
            let mut f2 = Box::pin(a_sig.changed());
            assert!(futures::poll!(&mut f1).is_pending());
            assert!(futures::poll!(&mut f2).is_pending());
            ready_tx.send(()).unwrap();
            (f1.await, f2.await)
        });
        ready_rx.await.unwrap();

        owner_a.close();
        let (r1, r2) = tokio::time::timeout(Duration::from_secs(5), waiters)
            .await
            .expect("owner close must wake all waiting subscriptions on shared Bus")
            .unwrap();
        assert_eq!(r1.err(), Some(RecvError::Closed));
        assert_eq!(r2, Err(RecvError::Closed));
        assert!(matches!(
            a_buf.receiver.try_recv(),
            Err(TryRecvError::Closed)
        ));
        // Owner A cannot revive or admit new subscriptions after close.
        assert!(owner_a.subscribe_api_live_signal().is_err());
        let mut post_close = owner_a.subscribe_events();
        assert!(matches!(
            post_close.receiver.try_recv(),
            Err(TryRecvError::Closed)
        ));
        assert!(!post_close.resync());

        // Owner B on the same shared Bus continues unaffected.
        owner_b.publish_events(Arc::clone(&view), PendingEvents::default());
        assert_eq!(b_sub.receiver.recv().await.unwrap().event_seq, 1);
        owner_b.close();
        shared.close();
    }

    #[test]
    fn lagged_readers_do_not_interfere_across_receivers() {
        let bus = Bus::new();
        let epoch = RuntimeEpoch::new();
        let view = Arc::new(ThreadSnapshot::default());
        let owner = Arc::new(OwnerObservation::new(
            "thread",
            epoch,
            Arc::clone(&view),
            bus,
            true,
        ));
        let mut domain_fast = owner.subscribe_events().receiver;
        let mut domain_slow = owner.subscribe_events().receiver;

        for step in 0..600u64 {
            owner.publish_events(Arc::clone(&view), PendingEvents::default());
            let batch = domain_fast.try_recv().unwrap();
            assert_eq!(batch.event_seq, step + 1);
        }
        assert!(matches!(
            domain_slow.try_recv(),
            Err(TryRecvError::Lagged { .. })
        ));

        let fresh = owner.subscribe_events();
        let mut final_rx = fresh.receiver;
        owner.close();
        assert!(matches!(final_rx.try_recv(), Err(TryRecvError::Closed)));
    }

    #[tokio::test]
    async fn fanout_zero_one_ten_hundred_subscribers_and_reclaim_on_drop() {
        let bus = Bus::new();
        let view = Arc::new(ThreadSnapshot::default());
        let owner = Arc::new(OwnerObservation::new(
            "fanout",
            RuntimeEpoch::new(),
            Arc::clone(&view),
            bus.clone(),
            false,
        ));

        owner.publish_events(Arc::clone(&view), PendingEvents::default());
        assert_eq!(owner.metrics().snapshot().0, 0);
        assert!(!bus.has_subscribers(&THREAD_LIVE_EVENTS.at(owner.key().clone())));

        for count in [1usize, 10, 100] {
            let mut subs: Vec<_> = (0..count).map(|_| owner.subscribe_events()).collect();
            let before = subs[0].last_event_seq;
            owner.publish_events(Arc::clone(&view), PendingEvents::default());
            for sub in &mut subs {
                let batch = sub.receiver.recv().await.unwrap();
                assert_eq!(batch.event_seq, before + 1);
            }
            drop(subs);
            assert!(
                !bus.has_subscribers(&THREAD_LIVE_EVENTS.at(owner.key().clone())),
                "subscribers must reclaim channel entry immediately on drop for count={count}"
            );
        }

        owner.close();
        bus.close();
    }

    #[tokio::test]
    async fn api_live_cut_single_source_strict_attribution_and_signal_recovery() {
        let bus = Bus::new();
        let epoch = RuntimeEpoch::new();
        let owner = Arc::new(OwnerObservation::new(
            "sample-thread",
            epoch,
            Arc::default(),
            bus,
            true,
        ));
        let fg_a = owner.bind_foreground("turn-1", "req-a", Some(8192));
        let aux = owner.bind_background("turn-1", "req-aux");

        // Zero-observer update is visible on first read.
        fg_a.publish(
            0,
            10,
            ApiStatsObservation::Usage {
                totals: ModelUsage {
                    input_tokens: Some(100),
                    output_tokens: Some(25),
                    total_tokens: Some(125),
                    ..Default::default()
                },
                terminal: false,
            },
        );
        let cold = owner.api_live_cut();
        assert_eq!(cold.runtime_epoch, epoch);
        let cold_sample = cold.sample.expect("foreground sample kept");
        assert_eq!(cold_sample.cumulative_output_tokens, Some(25));
        assert_eq!(
            cold_sample.context_used_tokens, None,
            "non-terminal must not update context gauge"
        );
        assert_eq!(cold_sample.context_size_tokens, Some(8192));
        let rev_after_usage = cold.revision;

        // Background/aux calls never modify the foreground cut or notify.
        aux.publish(
            0,
            15,
            ApiStatsObservation::Usage {
                totals: ModelUsage {
                    input_tokens: Some(999),
                    output_tokens: Some(999),
                    total_tokens: Some(1998),
                    ..Default::default()
                },
                terminal: true,
            },
        );
        assert_eq!(owner.api_live_cut().revision, rev_after_usage);

        // Register Signal -> mark_current -> read cut; clear advances revision and notifies.
        let mut sig = owner.subscribe_api_live_signal().unwrap();
        sig.mark_current();
        fg_a.publish(
            0,
            70,
            ApiStatsObservation::Finished(ApiAttemptOutcome::Succeeded),
        );
        sig.changed().await.unwrap();
        let cleared = owner.api_live_cut();
        assert!(cleared.sample.is_none());
        assert!(cleared.revision > rev_after_usage);

        // Late callback from finished attempt 0 cannot resurrect state.
        fg_a.publish(0, 75, ApiStatsObservation::Submitted);
        assert!(owner.api_live_cut().sample.is_none());

        // Higher attempt retry must start with Connecting/Submitted (not raw Usage).
        fg_a.publish(
            1,
            80,
            ApiStatsObservation::Usage {
                totals: ModelUsage {
                    output_tokens: Some(50),
                    ..Default::default()
                },
                terminal: false,
            },
        );
        assert!(owner.api_live_cut().sample.is_none());
        fg_a.publish(1, 81, ApiStatsObservation::Submitted);
        let retry_cut = owner.api_live_cut();
        assert_eq!(retry_cut.sample.as_ref().unwrap().transport_attempt, 1);

        // Bind request B clears A; late A callback cannot overwrite B or resurrect state.
        sig.mark_current();
        let fg_b = owner.bind_foreground("turn-1", "req-b", Some(16384));
        sig.changed().await.unwrap();
        let b_cleared = owner.api_live_cut();
        assert!(b_cleared.sample.is_none());
        fg_a.publish(2, 90, ApiStatsObservation::Submitted);
        assert!(owner.api_live_cut().sample.is_none());
        fg_b.publish(0, 1, ApiStatsObservation::Submitted);
        let b_sample = owner.api_live_cut().sample.unwrap();
        assert_eq!(&*b_sample.request_id, "req-b");
        assert_eq!(b_sample.context_size_tokens, Some(16384));

        // Identical duplicate update does not advance revision.
        let before_dup = owner.api_live_cut().revision;
        fg_b.publish(0, 1, ApiStatsObservation::Submitted);
        assert_eq!(owner.api_live_cut().revision, before_dup);

        // Close clears sample and terminates Signal immediately.
        owner.close();
        assert!(owner.api_live_cut().sample.is_none());
        assert_eq!(sig.changed().await, Err(RecvError::Closed));
    }

    #[test]
    fn oversized_loop_event_batch_emits_resync_required_without_pinning_payload() {
        let big = "x".repeat(super::super::loop_events::MAX_LOOP_EVENT_BATCH_BYTES + 128);
        let batch = LoopEventBatch::new(
            Arc::from("thread"),
            RuntimeEpoch::new(),
            7,
            &ThreadSnapshot {
                commit_sequence: 3,
                ..Default::default()
            },
            vec![super::super::CoreLiveEvent::TextStreamDelta {
                attempt_id: "a".into(),
                item_id: "i".into(),
                generation: 0,
                text: big.clone(),
                replace: false,
            }],
            None,
        );
        assert!(batch.is_resync_required());
        assert!(batch.events.is_empty());
        assert_eq!(batch.event_seq, 7);
        assert_eq!(batch.commit_sequence, 3);

        // Variable-length ModelRecovery fields must also be accounted for without fixed constants.
        let recovery_batch = LoopEventBatch::new(
            Arc::from("thread"),
            RuntimeEpoch::new(),
            8,
            &ThreadSnapshot {
                commit_sequence: 4,
                ..Default::default()
            },
            vec![super::super::CoreLiveEvent::ModelRecovery {
                attempt_id: "a".into(),
                status: crate::model::ModelRecoveryStatus {
                    phase: crate::model::ModelRecoveryPhase::Retrying,
                    retry: 1,
                    max_retries: 3,
                    message: Some(big),
                    transport: None,
                    fallback_transport: None,
                    reason_kind: None,
                    started_at_ms: None,
                    retry_after_ms: None,
                },
            }],
            None,
        );
        assert!(recovery_batch.is_resync_required());
        assert!(recovery_batch.events.is_empty());

        // Full Durable commit bodies must never be retained inside the lossy broadcast ring.
        let effect = super::super::ThreadEffectBatch {
            sequence: 5,
            attempt: Some(super::super::journal::AttemptUpdate {
                turn_id: "t".into(),
                attempt_id: "a".into(),
                request_metadata: None,
                usage_binding: None,
                tool_projection: None,
                retry_of: None,
                input_revision: 0,
                tools: Default::default(),
                outcome: super::super::AttemptOutcome::Committed(crate::model::ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: "a".into(),
                    base_context_revision: 0,
                    content: vec![],
                    tool_calls: vec![crate::model::ModelToolCall {
                        call_id: "c1".into(),
                        tool_id: "run_code".into(),
                        arguments: crate::context::OpaquePayload::text("{}"),
                        presentation_contract: None,
                        rejection: None,
                    }],
                    private_context: None,
                    usage: Default::default(),
                }),
                input_estimate: None,
            }),
            ..Default::default()
        };
        let durable_batch = LoopEventBatch::new(
            Arc::from("thread"),
            RuntimeEpoch::new(),
            9,
            &ThreadSnapshot {
                commit_sequence: 5,
                ..Default::default()
            },
            vec![],
            Some((&effect).into()),
        );
        assert!(durable_batch.events.is_empty());
        assert!(durable_batch.commit_updated);
        assert!(durable_batch.commit_has_tool_calls);
        assert!(!durable_batch.is_resync_required());
        assert_eq!(durable_batch.commit_sequence, 5);
    }

    #[test]
    fn concurrent_subscribe_and_publish_misses_no_event_seq() {
        let bus = Bus::new();
        let owner = Arc::new(OwnerObservation::new(
            "concurrent",
            RuntimeEpoch::new(),
            Arc::default(),
            bus,
            true,
        ));
        let publisher = Arc::clone(&owner);
        let handle = std::thread::spawn(move || {
            for commit in 1..=200u64 {
                publisher.publish_events(
                    Arc::new(ThreadSnapshot {
                        commit_sequence: commit,
                        ..Default::default()
                    }),
                    PendingEvents::default(),
                );
            }
        });
        for _ in 0..50 {
            let mut sub = owner.subscribe_events();
            let mut expected = sub.last_event_seq + 1;
            let baseline_commit = sub.view.commit_sequence;
            while let Ok(batch) = sub.receiver.try_recv() {
                assert_eq!(batch.runtime_epoch, sub.runtime_epoch);
                assert_eq!(batch.event_seq, expected);
                assert!(batch.commit_sequence >= baseline_commit);
                expected += 1;
            }
        }
        handle.join().unwrap();
        owner.close();
    }

    #[test]
    fn distinct_observation_epochs_never_share_bus_channel() {
        let shared = Bus::new();
        let first = Arc::new(OwnerObservation::new(
            "same-thread",
            RuntimeEpoch::new(),
            Arc::default(),
            shared.clone(),
            false,
        ));
        let second = Arc::new(OwnerObservation::new(
            "same-thread",
            RuntimeEpoch::new(),
            Arc::default(),
            shared.clone(),
            false,
        ));
        let mut first_sub = first.subscribe_events();
        let mut second_sub = second.subscribe_events();
        first.publish_events(Arc::default(), PendingEvents::default());
        assert_eq!(
            first_sub.receiver.try_recv().unwrap().runtime_epoch,
            first.runtime_epoch()
        );
        assert!(matches!(
            second_sub.receiver.try_recv(),
            Err(TryRecvError::Empty)
        ));
        first.close();
        second.close();
        shared.close();
    }
}
