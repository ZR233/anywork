//! Bounded, lossy transport telemetry types backed by `pl-bus`.

use super::current::RuntimeEpoch;
use super::observation_bus::OwnerObservationBus;
pub use crate::model::{ApiAttemptOutcome, ApiFirstOutput, ApiStatsObservation};
use std::sync::{Arc, Weak};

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
    pub receiver: pl_bus::Subscription<ApiStatsBatch, pl_bus::Broadcast>,
}

#[derive(Debug, Clone)]
pub struct ApiTelemetrySink {
    bus: Weak<OwnerObservationBus>,
    turn_id: Arc<str>,
    request_id: Arc<str>,
    foreground: bool,
}

impl ApiTelemetrySink {
    pub(super) fn new(
        bus: Weak<OwnerObservationBus>,
        turn_id: Arc<str>,
        request_id: Arc<str>,
        foreground: bool,
    ) -> Self {
        Self {
            bus,
            turn_id,
            request_id,
            foreground,
        }
    }

    /// Publishes directly to the owner's `pl-bus` observation endpoint. An absent reader never blocks.
    pub fn publish(
        &self,
        transport_attempt: u32,
        elapsed_ms: u64,
        observation: ApiStatsObservation,
    ) {
        let Some(bus) = self.bus.upgrade() else {
            return;
        };
        bus.publish_api_telemetry(
            &self.turn_id,
            &self.request_id,
            self.foreground,
            transport_attempt,
            elapsed_ms,
            observation,
        );
    }
}
