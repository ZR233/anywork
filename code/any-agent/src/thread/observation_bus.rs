//! Typed `pl-bus` channel families and atomic owner observation gate for one Thread incarnation.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::api_stats::{ApiAttemptOutcome, ApiFirstOutput, ApiStatsBatch, ApiStatsSubscription};
use super::current::RuntimeEpoch;
use super::loop_events::{LoopEventBatch, LoopEventSubscription};
use super::{CoreEvent, ThreadSnapshot};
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

// Ordered, lossy per-incarnation live and durable domain-event notifications.
// Replaces the bespoke LoopEventBus broadcast::channel(512).
pl_bus::channel_family!(
    pub THREAD_LIVE_EVENTS: ThreadExecutionKey => LoopEventBatch,
    Broadcast(512)
);

// Foreground active API transport latest sample (cumulative/absolute values only).
// Auxiliary, compaction, and background calls must never overwrite this slot.
pl_bus::channel_family!(
    pub API_LIVE_SAMPLE: ThreadExecutionKey => ApiLiveSample,
    Latest
);

// Narrow diagnostic lane for exact per-attempt transport transitions (Submitted -> Usage -> Finished).
// Retained for diagnostic consumers such as websocket_recovery tests; zero cost with 0 subscribers
// because pl-bus allocates channels lazily.
pl_bus::channel_family!(
    pub API_TRANSIENT_EVENTS: ThreadExecutionKey => ApiStatsBatch,
    Broadcast(128)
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

/// Immutable, bounded foreground API live sample shared via `Arc` on `pl-bus`.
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

#[derive(Debug)]
struct PublicationState {
    view: Arc<ThreadSnapshot>,
    event_seq: u64,
    api_seq: u64,
    /// `(turn_id, request_id)` currently allowed to publish to the foreground `API_LIVE_SAMPLE` slot.
    foreground_request: Option<(Arc<str>, Arc<str>)>,
    /// Context window capacity captured when the current foreground request was bound.
    foreground_context_size: Option<u64>,
    /// Authoritative latest foreground API sample owned here (survives 0 subscribers and `Latest` overwrites).
    active_api_sample: Option<Arc<ApiLiveSample>>,
    closed: bool,
}

/// Lightweight monotonic counters for observation publication (relaxed atomics, no hot lock).
#[derive(Debug, Default)]
pub(super) struct ObservationMetrics {
    published_batches: AtomicU64,
    published_api_samples: AtomicU64,
}

impl ObservationMetrics {
    pub(super) fn record_batch(&self) {
        self.published_batches.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn record_api_sample(&self) {
        self.published_api_samples.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(super) fn snapshot(&self) -> (u64, u64) {
        (
            self.published_batches.load(Ordering::Relaxed),
            self.published_api_samples.load(Ordering::Relaxed),
        )
    }
}

/// Owner-side coordinator combining a shared/owned `pl_bus::Bus` with the short synchronous
/// `publication_gate` required for atomic subscribe-then-baseline cuts.
///
/// Lock ordering invariant: always acquires `publication_gate` before calling into `pl_bus::Bus`
/// (which acquires its internal registry mutex and returns immediately without callbacks).
/// Never holds `publication_gate` across `.await`; old `Arc<ThreadSnapshot>` and `Arc<ApiLiveSample>`
/// values are always dropped outside the lock.
#[derive(Debug)]
pub(super) struct OwnerObservationBus {
    bus: pl_bus::Bus,
    owns_bus: bool,
    key: ThreadExecutionKey,
    publication_gate: Mutex<PublicationState>,
    metrics: ObservationMetrics,
}

impl OwnerObservationBus {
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
                event_seq: 0,
                api_seq: 0,
                foreground_request: None,
                foreground_context_size: None,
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

    #[cfg(test)]
    pub(super) fn metrics(&self) -> &ObservationMetrics {
        &self.metrics
    }

    fn closed_subscription<K, T, P>(key: pl_bus::ChannelKey<K, T, P>) -> pl_bus::Subscription<T, P>
    where
        K: Clone + Eq + std::hash::Hash + Send + Sync + 'static,
        T: Send + Sync + 'static,
        P: pl_bus::Policy,
    {
        let closed = pl_bus::Bus::new();
        let sub = closed
            .subscribe(key)
            .expect("fresh local bus is open before close");
        closed.close();
        sub
    }

    /// Registers on `THREAD_LIVE_EVENTS` before cloning the baseline snapshot and `event_seq`.
    /// Any batch with `event_seq <= last_event_seq` is already reflected in `view`; any batch
    /// with `event_seq > last_event_seq` is guaranteed to arrive on `receiver` in ascending order.
    pub(super) fn subscribe_events(&self) -> LoopEventSubscription {
        let key = THREAD_LIVE_EVENTS.at(self.key.clone());
        let state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        let receiver = if state.closed {
            Self::closed_subscription(key)
        } else {
            self.bus
                .subscribe(key.clone())
                .unwrap_or_else(|_| Self::closed_subscription(key))
        };
        LoopEventSubscription {
            runtime_epoch: self.key.runtime_epoch,
            last_event_seq: state.event_seq,
            view: Arc::clone(&state.view),
            receiver,
        }
    }

    /// Advances `event_seq`, replaces the baseline snapshot under `publication_gate`, publishes
    /// to `THREAD_LIVE_EVENTS` only when subscribed, and drops the old snapshot outside the lock.
    pub(super) fn publish_events(&self, view: Arc<ThreadSnapshot>, events: Vec<CoreEvent>) {
        let key = THREAD_LIVE_EVENTS.at(self.key.clone());
        let old_view;
        let mut published = false;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            state.event_seq = state
                .event_seq
                .checked_add(1)
                .expect("loop event sequence exhausted");
            let event_seq = state.event_seq;
            old_view = std::mem::replace(&mut state.view, Arc::clone(&view));
            if !state.closed && self.bus.has_subscribers(&key) {
                let batch = LoopEventBatch::new(
                    Arc::clone(&self.key.thread_id),
                    self.key.runtime_epoch,
                    event_seq,
                    &state.view,
                    events,
                );
                let _ = self.bus.publish(key, batch);
                published = true;
            }
        }
        drop(old_view);
        if published {
            self.metrics.record_batch();
        }
    }

    /// Subscribes to the narrow diagnostic `API_TRANSIENT_EVENTS` lane.
    pub(super) fn subscribe_api_stats(&self) -> ApiStatsSubscription {
        let key = API_TRANSIENT_EVENTS.at(self.key.clone());
        let state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        let receiver = if state.closed {
            Self::closed_subscription(key)
        } else {
            self.bus
                .subscribe(key.clone())
                .unwrap_or_else(|_| Self::closed_subscription(key))
        };
        ApiStatsSubscription {
            runtime_epoch: self.key.runtime_epoch,
            last_api_seq: state.api_seq,
            receiver,
        }
    }

    /// Registers a `Latest` subscription on `API_LIVE_SAMPLE`.
    /// Callers must call this *before* reading [`Self::latest_api_sample`] to avoid missing
    /// a concurrent update or finish/clear transition.
    pub(super) fn subscribe_api_sample(
        &self,
    ) -> Result<pl_bus::Subscription<ApiLiveSample, pl_bus::Latest>, pl_bus::BusClosed> {
        let key = API_LIVE_SAMPLE.at(self.key.clone());
        let state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        if state.closed {
            return Err(pl_bus::BusClosed);
        }
        self.bus.subscribe(key)
    }

    /// Reads the owner's current foreground `ApiLiveSample` synchronously.
    pub(super) fn latest_api_sample(&self) -> Option<Arc<ApiLiveSample>> {
        let state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
        state.active_api_sample.clone()
    }

    /// Marks `(turn_id, request_id)` as the active foreground request and clears any prior
    /// foreground sample synchronously.
    pub(super) fn bind_foreground(
        self: &Arc<Self>,
        turn_id: &str,
        request_id: &str,
        context_size_tokens: Option<u64>,
    ) -> super::api_stats::ApiTelemetrySink {
        let turn_id: Arc<str> = Arc::from(turn_id);
        let request_id: Arc<str> = Arc::from(request_id);
        let old_sample;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            old_sample = state.active_api_sample.take();
            if !state.closed {
                state.foreground_request = Some((Arc::clone(&turn_id), Arc::clone(&request_id)));
                state.foreground_context_size = context_size_tokens;
            }
        }
        drop(old_sample);
        super::api_stats::ApiTelemetrySink::new(Arc::downgrade(self), turn_id, request_id, true)
    }

    /// Creates a non-foreground telemetry sink (aux, compaction, background) that can never
    /// overwrite `API_LIVE_SAMPLE` or `active_api_sample`.
    #[cfg_attr(not(test), allow(dead_code))]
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

    /// Synchronously clears the foreground slot if it still belongs to `request_id`
    /// (even with 0 subscribers or if a `Latest` bus value was overwritten).
    pub(super) fn clear_foreground(&self, request_id: &str) {
        let old_sample;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            if state
                .foreground_request
                .as_ref()
                .is_some_and(|(_, active)| active.as_ref() == request_id)
            {
                state.foreground_request = None;
                state.foreground_context_size = None;
                old_sample = state.active_api_sample.take();
            } else {
                old_sample = None;
            }
        }
        drop(old_sample);
    }

    /// Synchronously clears the foreground slot on cancellation, close, or execution end.
    pub(super) fn clear_active_api_sample(&self) {
        let old_sample;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            state.foreground_request = None;
            state.foreground_context_size = None;
            old_sample = state.active_api_sample.take();
        }
        drop(old_sample);
    }

    /// Publishes one transport telemetry observation.
    ///
    /// - Diagnostic `API_TRANSIENT_EVENTS` is published only when subscribed (lazy zero-cost).
    /// - Foreground `API_LIVE_SAMPLE` and `active_api_sample` are updated only when
    ///   `foreground == true` and `(turn_id, request_id)` still owns the owner's foreground slot.
    /// - On `Finished`, publishes the terminal sample to active subscribers and clears
    ///   `active_api_sample` synchronously so cold readers never see a finished attempt.
    pub(super) fn publish_api_telemetry(
        &self,
        turn_id: &Arc<str>,
        request_id: &Arc<str>,
        foreground: bool,
        transport_attempt: u32,
        elapsed_ms: u64,
        observation: ApiStatsObservation,
    ) {
        let live_key = API_LIVE_SAMPLE.at(self.key.clone());
        let transient_key = API_TRANSIENT_EVENTS.at(self.key.clone());
        let old_sample;
        let mut published_sample = false;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            if state.closed {
                return;
            }
            let Some(sequence) = state.api_seq.checked_add(1) else {
                return;
            };
            state.api_seq = sequence;

            let is_active_foreground = foreground
                && state
                    .foreground_request
                    .as_ref()
                    .is_some_and(|(active_turn, active_req)| {
                        active_turn == turn_id && active_req == request_id
                    });

            if is_active_foreground {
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
                        ApiStatsObservation::Finished(outcome) => (
                            ApiLivePhase::Finished(*outcome),
                            prev_same_attempt.and_then(|p| p.cumulative_output_tokens),
                            prev_same_attempt.and_then(|p| p.context_used_tokens),
                            prev_same_attempt.and_then(|p| p.usage_status),
                        ),
                    };
                let is_finished = matches!(phase, ApiLivePhase::Finished(_));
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
                    context_size_tokens: state.foreground_context_size,
                    usage_status,
                    foreground: true,
                };
                if self.bus.has_subscribers(&live_key) {
                    let _ = self.bus.publish(live_key, sample.clone());
                    published_sample = true;
                }
                if is_finished {
                    old_sample = state.active_api_sample.take();
                } else {
                    old_sample = state.active_api_sample.replace(Arc::new(sample));
                }
            } else {
                old_sample = None;
            }

            if self.bus.has_subscribers(&transient_key) {
                let batch = ApiStatsBatch {
                    thread_id: Arc::clone(&self.key.thread_id),
                    runtime_epoch: self.key.runtime_epoch,
                    turn_id: Arc::clone(turn_id),
                    request_id: Arc::clone(request_id),
                    transport_attempt,
                    api_seq: sequence,
                    elapsed_ms,
                    observation,
                };
                let _ = self.bus.publish(transient_key, batch);
            }
        }
        drop(old_sample);
        if published_sample {
            self.metrics.record_api_sample();
        }
    }

    /// Closes this owner's observation endpoint.
    ///
    /// Always marks `state.closed = true` and clears the foreground sample synchronously.
    /// Calls `bus.close()` ONLY when `owns_bus == true` (standalone `AgentHost` instances).
    /// Shared buses injected from `StudioRuntime` are closed only by `StudioRuntime` shutdown.
    pub(super) fn close(&self) {
        let old_sample;
        {
            let mut state = self.publication_gate.lock().unwrap_or_else(unlock_poisoned);
            state.closed = true;
            state.foreground_request = None;
            state.foreground_context_size = None;
            old_sample = state.active_api_sample.take();
        }
        drop(old_sample);
        if self.owns_bus {
            self.bus.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModelUsage;
    use pl_bus::{Bus, RecvError, TryRecvError};

    #[test]
    fn atomic_subscribe_then_publish_cut_drops_old_view_outside_lock() {
        let bus = Bus::new();
        let owner = Arc::new(OwnerObservationBus::new(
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
        owner.publish_events(Arc::clone(&previous), vec![]);
        let mut subscription = owner.subscribe_events();
        assert_eq!(subscription.last_event_seq, 1);
        assert!(Arc::ptr_eq(&subscription.view, &previous));

        let updated = Arc::new(ThreadSnapshot {
            commit_sequence: 2,
            ..Default::default()
        });
        owner.publish_events(Arc::clone(&updated), vec![]);
        let next = subscription.receiver.try_recv().unwrap();
        assert_eq!(next.event_seq, subscription.last_event_seq + 1);
        assert_eq!(next.runtime_epoch, subscription.runtime_epoch);
        assert_eq!(next.commit_sequence, updated.commit_sequence);
        let released = Arc::downgrade(&updated);
        drop(updated);
        owner.publish_events(Arc::default(), vec![]);
        assert!(
            released.upgrade().is_none(),
            "a retained frame pinned the old view"
        );
    }

    #[test]
    fn lagged_readers_do_not_interfere_across_lanes_or_receivers() {
        let bus = Bus::new();
        let epoch = RuntimeEpoch::new();
        let view = Arc::new(ThreadSnapshot::default());
        let owner = Arc::new(OwnerObservationBus::new(
            "thread",
            epoch,
            Arc::clone(&view),
            bus,
            true,
        ));
        let stats_sink = owner.bind_foreground("turn", "logical-request", Some(4096));
        let mut domain_fast = owner.subscribe_events().receiver;
        let mut domain_slow = owner.subscribe_events().receiver;
        let mut stats_rx = owner.subscribe_api_stats().receiver;

        // Flood transient API lane beyond its 128-frame ring without touching domain lane.
        for time in 0..300u64 {
            stats_sink.publish(1, time, ApiStatsObservation::Submitted);
        }
        owner.publish_events(Arc::clone(&view), vec![]);
        assert!(matches!(
            stats_rx.try_recv(),
            Err(TryRecvError::Lagged { .. })
        ));
        assert_eq!(domain_fast.try_recv().unwrap().event_seq, 1);
        assert_eq!(domain_slow.try_recv().unwrap().event_seq, 1);

        // Flood domain lane beyond its 512-frame ring: slow lags, fast stays exact.
        let mut stats_rx = owner.subscribe_api_stats().receiver;
        for step in 0..600u64 {
            owner.publish_events(Arc::clone(&view), vec![]);
            let batch = domain_fast.try_recv().unwrap();
            assert_eq!(batch.event_seq, step + 2);
        }
        stats_sink.publish(2, 0, ApiStatsObservation::Submitted);
        assert!(matches!(
            domain_slow.try_recv(),
            Err(TryRecvError::Lagged { .. })
        ));
        let sample = stats_rx.try_recv().unwrap();
        assert_eq!(&*sample.request_id, "logical-request");
        assert_eq!(sample.transport_attempt, 2);
        assert_eq!(sample.runtime_epoch, epoch);

        let fresh = owner.subscribe_events();
        let mut final_rx = fresh.receiver;
        owner.close();
        assert!(matches!(final_rx.try_recv(), Err(TryRecvError::Closed)));
        assert!(matches!(stats_rx.try_recv(), Err(TryRecvError::Closed)));
    }

    #[tokio::test]
    async fn fanout_zero_one_ten_hundred_subscribers_and_reclaim_on_drop() {
        let bus = Bus::new();
        let view = Arc::new(ThreadSnapshot::default());
        let owner = Arc::new(OwnerObservationBus::new(
            "fanout",
            RuntimeEpoch::new(),
            Arc::clone(&view),
            bus.clone(),
            false,
        ));

        // 0 subscribers: no channel created, no batch published to bus.
        owner.publish_events(Arc::clone(&view), vec![]);
        assert_eq!(owner.metrics().snapshot().0, 0);
        assert!(!bus.has_subscribers(&THREAD_LIVE_EVENTS.at(owner.key().clone())));

        for count in [1usize, 10, 100] {
            let mut subs: Vec<_> = (0..count).map(|_| owner.subscribe_events()).collect();
            let before = subs[0].last_event_seq;
            owner.publish_events(Arc::clone(&view), vec![]);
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

        // Shared bus stays open when non-owning owner closes.
        owner.close();
        let other = Arc::new(OwnerObservationBus::new(
            "other-thread",
            RuntimeEpoch::new(),
            Arc::clone(&view),
            bus.clone(),
            false,
        ));
        let mut other_sub = other.subscribe_events();
        other.publish_events(Arc::clone(&view), vec![]);
        assert_eq!(other_sub.receiver.recv().await.unwrap().event_seq, 1);
        assert!(owner.subscribe_api_sample().is_err());
        drop(other_sub);
        other.close();
        bus.close();
    }

    #[tokio::test]
    async fn api_live_sample_skips_to_latest_and_isolates_background_calls() {
        let bus = Bus::new();
        let owner = Arc::new(OwnerObservationBus::new(
            "sample-thread",
            RuntimeEpoch::new(),
            Arc::default(),
            bus,
            true,
        ));
        let fg = owner.bind_foreground("turn-1", "req-fg", Some(8192));
        let aux = owner.bind_background("turn-1", "req-aux");

        // Cold updates with 0 subscribers still update owner's authoritative latest_api_sample.
        fg.publish(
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
        let cold = owner.latest_api_sample().expect("foreground sample kept");
        assert_eq!(cold.cumulative_output_tokens, Some(25));
        assert_eq!(
            cold.context_used_tokens, None,
            "non-terminal must not update context gauge"
        );
        assert_eq!(cold.context_size_tokens, Some(8192));
        assert!(cold.foreground);

        // Background/aux calls MUST NOT overwrite the foreground slot.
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
        let still_fg = owner.latest_api_sample().unwrap();
        assert_eq!(&*still_fg.request_id, "req-fg");
        assert_eq!(still_fg.cumulative_output_tokens, Some(25));

        // Latest subscriber sees only the newest intermediate value after burst.
        let mut sub = owner.subscribe_api_sample().unwrap();
        for out in [30u64, 40, 50, 60] {
            fg.publish(
                0,
                out,
                ApiStatsObservation::Usage {
                    totals: ModelUsage {
                        input_tokens: Some(100),
                        output_tokens: Some(out),
                        total_tokens: Some(100 + out),
                        ..Default::default()
                    },
                    terminal: false,
                },
            );
        }
        let latest = sub.recv().await.unwrap();
        assert_eq!(latest.cumulative_output_tokens, Some(60));

        // Finished emits terminal sample to subscriber and clears owner's active slot synchronously.
        fg.publish(
            0,
            70,
            ApiStatsObservation::Finished(ApiAttemptOutcome::Succeeded),
        );
        assert!(owner.latest_api_sample().is_none());
        let terminal = sub.recv().await.unwrap();
        assert_eq!(
            terminal.phase,
            ApiLivePhase::Finished(ApiAttemptOutcome::Succeeded)
        );

        // Late sample after clear cannot resurrect foreground slot.
        fg.publish(0, 80, ApiStatsObservation::Submitted);
        assert!(owner.latest_api_sample().is_some()); // still same foreground request until clear_foreground
        owner.clear_foreground("req-fg");
        assert!(owner.latest_api_sample().is_none());
        fg.publish(0, 90, ApiStatsObservation::Submitted);
        assert!(owner.latest_api_sample().is_none());

        owner.close();
        assert_eq!(sub.recv().await, Err(RecvError::Closed));
    }

    #[test]
    fn concurrent_subscribe_and_publish_misses_no_event_seq() {
        let bus = Bus::new();
        let owner = Arc::new(OwnerObservationBus::new(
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
                    vec![],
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
        let first = Arc::new(OwnerObservationBus::new(
            "same-thread",
            RuntimeEpoch::new(),
            Arc::default(),
            shared.clone(),
            false,
        ));
        let second = Arc::new(OwnerObservationBus::new(
            "same-thread",
            RuntimeEpoch::new(),
            Arc::default(),
            shared.clone(),
            false,
        ));
        let mut first_sub = first.subscribe_events();
        let mut second_sub = second.subscribe_events();
        first.publish_events(Arc::default(), vec![]);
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
