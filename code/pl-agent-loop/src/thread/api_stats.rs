//! Bounded, lossy telemetry published by the transport that observed it.

use super::current::RuntimeEpoch;
use crate::model::ModelUsage;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::broadcast;

const CAPACITY: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiStatsObservation {
    Connecting,
    Submitted,
    FirstOutput(ApiFirstOutput),
    Usage { totals: ModelUsage, terminal: bool },
    Finished(ApiAttemptOutcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiFirstOutput {
    Incremental,
    CompletedToolInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiAttemptOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug)]
pub struct ApiStatsBatch {
    pub thread_id: Arc<str>,
    pub runtime_epoch: RuntimeEpoch,
    pub turn_id: Arc<str>,
    pub request_id: Arc<str>,
    pub transport_attempt: u32,
    pub api_seq: u64,
    pub elapsed_ms: u64,
    pub observation: ApiStatsObservation,
}

#[derive(Debug)]
pub struct ApiStatsSubscription {
    pub runtime_epoch: RuntimeEpoch,
    pub last_api_seq: u64,
    pub receiver: broadcast::Receiver<Arc<ApiStatsBatch>>,
}

#[derive(Debug, Clone)]
pub struct ApiTelemetrySink {
    bus: Weak<ApiTelemetryBus>,
    turn_id: Arc<str>,
    request_id: Arc<str>,
}

impl ApiTelemetrySink {
    /// Publishes directly to the request's telemetry lane. An absent reader never blocks.
    pub fn publish(
        &self,
        transport_attempt: u32,
        elapsed_ms: u64,
        observation: ApiStatsObservation,
    ) {
        let Some(bus) = self.bus.upgrade() else {
            return;
        };
        let mut state = bus
            .state
            .lock()
            .expect("API telemetry state is not poisoned");
        let Some(sequence) = state.sequence.checked_add(1) else {
            return;
        };
        let Some(sender) = &state.sender else { return };
        if sender.receiver_count() > 0 {
            let _ = sender.send(Arc::new(ApiStatsBatch {
                thread_id: Arc::clone(&bus.thread_id),
                runtime_epoch: bus.epoch,
                turn_id: Arc::clone(&self.turn_id),
                request_id: Arc::clone(&self.request_id),
                transport_attempt,
                api_seq: sequence,
                elapsed_ms,
                observation,
            }));
        }
        state.sequence = sequence;
    }
}

#[derive(Debug)]
pub(super) struct ApiTelemetryBus {
    thread_id: Arc<str>,
    epoch: RuntimeEpoch,
    state: Mutex<Publication>,
}

#[derive(Debug)]
struct Publication {
    sequence: u64,
    sender: Option<broadcast::Sender<Arc<ApiStatsBatch>>>,
}

impl ApiTelemetryBus {
    pub(super) fn new(thread_id: &str, epoch: RuntimeEpoch) -> Self {
        Self {
            thread_id: Arc::from(thread_id),
            epoch,
            state: Mutex::new(Publication {
                sequence: 0,
                sender: Some(broadcast::channel(CAPACITY).0),
            }),
        }
    }

    pub(super) fn bind(self: &Arc<Self>, turn_id: &str, request_id: &str) -> ApiTelemetrySink {
        ApiTelemetrySink {
            bus: Arc::downgrade(self),
            turn_id: Arc::from(turn_id),
            request_id: Arc::from(request_id),
        }
    }

    pub(super) fn subscribe(&self) -> ApiStatsSubscription {
        let state = self
            .state
            .lock()
            .expect("API telemetry state is not poisoned");
        ApiStatsSubscription {
            runtime_epoch: self.epoch,
            last_api_seq: state.sequence,
            receiver: state
                .sender
                .as_ref()
                .map_or_else(|| broadcast::channel(1).1, broadcast::Sender::subscribe),
        }
    }

    pub(super) fn close(&self) {
        self.state
            .lock()
            .expect("API telemetry state is not poisoned")
            .sender
            .take();
    }
}
