//! One managed pull handle for explicitly exported ordinary observations.

mod source;
pub mod types;

use pl_lifecycle::Managed;

use self::source::ObservationSource;
use self::types::{BridgeObservationFrame, BridgeObservationRequest};
use crate::api::studio::{
    bridge_runtime::active_bridge,
    subscription::{
        error::{close_error, open_error},
        factory::BridgeObservationFactory,
    },
    types::BridgeError,
};
use crate::pull_observation::ManagedPullObservation;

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
        let inner = self
            .scope
            .open("ordinaryObservation", move |shutdown| async move {
                let source = ObservationSource::open(runtime, request, shutdown.clone()).await?;
                Ok(ManagedPullObservation::new(
                    source,
                    shutdown,
                    "An observation next read is already in flight",
                ))
            })
            .await
            .map_err(open_error)?;
        Ok(BridgeObservationHandle { inner })
    }
}

#[flutter_rust_bridge::frb(opaque)]
pub struct BridgeObservationHandle {
    inner: Managed<ManagedPullObservation<ObservationSource>>,
}

impl BridgeObservationHandle {
    /// Pulls one frame. Concurrent reads return `Busy`; a retired source returns `Closed`.
    pub async fn next(&self) -> Result<BridgeObservationFrame, BridgeError> {
        Ok(self
            .inner
            .get()
            .next()
            .await?
            .unwrap_or(BridgeObservationFrame::Closed))
    }

    /// Seals admission, wakes and joins the pending read, then releases the source.
    /// A failed cleanup retains the original source and may be retried.
    pub async fn close(&self) -> Result<(), BridgeError> {
        self.inner.retry_close().await.map_err(close_error)
    }
}

#[cfg(test)]
mod tests;
