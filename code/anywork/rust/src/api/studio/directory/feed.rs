use super::{convert, types::*};
use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::subscription::factory::BridgeObservationFactory;
use crate::api::studio::types::BridgeError;
use crate::pull_observation::{BridgePullObservation, PullObservationSource};
use pl_studio_runtime::{ThreadMetadataObservation, ThreadsObservation};

const DIRECTORY_BUSY_MESSAGE: &str = "A directory observation next read is already in flight";

pub async fn open_threads_observation(
    query: BridgeThreadDirectoryQuery,
    window: BridgeThreadDirectoryWindow,
) -> Result<BridgeThreadsObservation, BridgeError> {
    let bridge = active_bridge().await?;
    bridge.observation_factory.open_threads(query, window).await
}

pub async fn open_thread_observation(
    thread_id: String,
) -> Result<BridgeThreadObservation, BridgeError> {
    let bridge = active_bridge().await?;
    bridge.observation_factory.open_thread(thread_id).await
}

impl BridgeObservationFactory {
    pub(crate) async fn open_threads(
        &self,
        query: BridgeThreadDirectoryQuery,
        window: BridgeThreadDirectoryWindow,
    ) -> Result<BridgeThreadsObservation, BridgeError> {
        let source = self.source.clone();
        Ok(BridgeThreadsObservation {
            inner: BridgePullObservation::open(
                &self.scope,
                "directoryObservations",
                DIRECTORY_BUSY_MESSAGE,
                move |_| async move { Ok(source.observe_threads(query.into(), window.into())?) },
            )
            .await?,
        })
    }

    pub(crate) async fn open_thread(
        &self,
        thread_id: String,
    ) -> Result<BridgeThreadObservation, BridgeError> {
        let source = self.source.clone();
        Ok(BridgeThreadObservation {
            inner: BridgePullObservation::open(
                &self.scope,
                "directoryObservations",
                DIRECTORY_BUSY_MESSAGE,
                move |_| async move { Ok(source.observe_thread(thread_id)?) },
            )
            .await?,
        })
    }
}

impl PullObservationSource for ThreadsObservation {
    type Frame = BridgeThreadDirectoryFrame;

    async fn next(&self) -> Result<Option<Self::Frame>, BridgeError> {
        Ok(self.next().await?.map(convert::directory_frame))
    }

    fn request_close(&self) {
        self.request_close();
    }

    async fn close(&self) -> Result<(), BridgeError> {
        Ok(self.close().await?)
    }
}

impl PullObservationSource for ThreadMetadataObservation {
    type Frame = BridgeThreadMetadataFrame;

    async fn next(&self) -> Result<Option<Self::Frame>, BridgeError> {
        Ok(self.next().await?.map(convert::metadata_frame))
    }

    fn request_close(&self) {
        self.request_close();
    }

    async fn close(&self) -> Result<(), BridgeError> {
        Ok(self.close().await?)
    }
}

/// 具名的不透明拉取句柄；接入与生命周期由 `BridgePullObservation` 唯一持有。
pub struct BridgeThreadsObservation {
    inner: BridgePullObservation<ThreadsObservation>,
}

/// 具名的不透明拉取句柄；接入与生命周期由 `BridgePullObservation` 唯一持有。
pub struct BridgeThreadObservation {
    inner: BridgePullObservation<ThreadMetadataObservation>,
}

impl BridgeThreadsObservation {
    pub async fn next(&self) -> Result<Option<BridgeThreadDirectoryFrame>, BridgeError> {
        self.inner.next().await
    }

    #[flutter_rust_bridge::frb(sync)]
    pub fn request_close(&self) {
        self.inner.request_close();
    }

    /// 取消或超时保留同一个已登记 owner，供显式重试。
    pub async fn close(&self) -> Result<(), BridgeError> {
        self.inner.close().await
    }
}

impl BridgeThreadObservation {
    pub async fn next(&self) -> Result<Option<BridgeThreadMetadataFrame>, BridgeError> {
        self.inner.next().await
    }

    #[flutter_rust_bridge::frb(sync)]
    pub fn request_close(&self) {
        self.inner.request_close();
    }

    /// 取消或超时保留同一个已登记 owner，供显式重试。
    pub async fn close(&self) -> Result<(), BridgeError> {
        self.inner.close().await
    }
}
