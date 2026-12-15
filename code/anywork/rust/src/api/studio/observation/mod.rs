//! One managed pull handle for explicitly exported ordinary observations.

pub(crate) mod factory;
mod source;
pub mod types;

use self::factory::BridgeObservationFactory;
use self::source::ObservationSource;
use self::types::{BridgeObservationFrame, BridgeObservationRequest};
use crate::api::studio::{bridge_runtime::active_bridge, types::BridgeError};
use crate::pull_observation::BridgePullObservation;

/// Opens a read-only observation of the active Studio runtime.
pub async fn open_observation(
    request: BridgeObservationRequest,
) -> Result<BridgeObservationHandle, BridgeError> {
    active_bridge()
        .await?
        .observation_factory
        .open_observation(request)
        .await
}

impl BridgeObservationFactory {
    pub(crate) async fn open_observation(
        &self,
        request: BridgeObservationRequest,
    ) -> Result<BridgeObservationHandle, BridgeError> {
        let runtime = self.source.clone();
        Ok(BridgeObservationHandle {
            inner: BridgePullObservation::open(
                &self.scope,
                "ordinaryObservation",
                "An observation next read is already in flight",
                move |shutdown| async move {
                    ObservationSource::open(runtime, request, shutdown.clone()).await
                },
            )
            .await?,
        })
    }
}

#[flutter_rust_bridge::frb(opaque)]
pub struct BridgeObservationHandle {
    inner: BridgePullObservation<ObservationSource>,
}

impl BridgeObservationHandle {
    /// Pulls one frame. Concurrent reads return `Busy`; a retired source returns `Closed`.
    pub async fn next(&self) -> Result<BridgeObservationFrame, BridgeError> {
        Ok(self
            .inner
            .next()
            .await?
            .unwrap_or(BridgeObservationFrame::Closed))
    }

    /// Seals admission, wakes and joins the pending read, then releases the source.
    /// A failed cleanup retains the original source and may be retried.
    pub async fn close(&self) -> Result<(), BridgeError> {
        self.inner.close().await
    }
}

#[cfg(test)]
mod tests;
