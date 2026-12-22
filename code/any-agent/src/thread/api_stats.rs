//! Best-effort foreground transport telemetry sink feeding the Owner's single `ApiLiveCut`.

use super::observation_bus::OwnerObservation;
pub use crate::model::{ApiAttemptOutcome, ApiFirstOutput, ApiStatsObservation};
use std::sync::{Arc, Weak};

#[derive(Debug, Clone)]
pub struct ApiTelemetrySink {
    owner: Weak<OwnerObservation>,
    turn_id: Arc<str>,
    request_id: Arc<str>,
    foreground: bool,
}

impl ApiTelemetrySink {
    pub(super) fn new(
        owner: Weak<OwnerObservation>,
        turn_id: Arc<str>,
        request_id: Arc<str>,
        foreground: bool,
    ) -> Self {
        Self {
            owner,
            turn_id,
            request_id,
            foreground,
        }
    }

    /// Updates the owner's single authoritative `ApiLiveCut` and notifies `API_LIVE_CHANGED`
    /// only when the visible foreground sample changes. An absent reader never blocks.
    pub fn publish(
        &self,
        transport_attempt: u32,
        elapsed_ms: u64,
        observation: ApiStatsObservation,
    ) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        owner.publish_api_telemetry(
            &self.turn_id,
            &self.request_id,
            self.foreground,
            transport_attempt,
            elapsed_ms,
            observation,
        );
    }
}
