//! FRB pull handle and immutable read-scope handles for the latest statistics feed.

use super::convert::{
    bridge_effort_page, bridge_header, bridge_history_change_page, bridge_history_page,
    bridge_summary_change_page, bridge_summary_page, statistics_error,
};
use super::types::{
    BridgeStatisticsEffortPage, BridgeStatisticsFeedHeader, BridgeStatisticsHistoryChangePage,
    BridgeStatisticsHistoryPage, BridgeStatisticsScopeIdentity, BridgeStatisticsSummaryChangePage,
    BridgeStatisticsSummaryPage,
};
use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::observation::factory::BridgeObservationFactory;
use crate::api::studio::types::BridgeError;
use crate::pull_observation::{BridgePullObservation, PullObservationSource};
use pl_studio_statistics::{StatisticsFeed, StatisticsReadScope};

/// Opens one independent latest-value statistics feed from the canonical runtime owner.
pub async fn open_statistics_feed() -> Result<BridgeStatisticsFeed, BridgeError> {
    let bridge = active_bridge().await?;
    bridge.observation_factory.open_statistics().await
}

impl BridgeObservationFactory {
    pub(crate) async fn open_statistics(&self) -> Result<BridgeStatisticsFeed, BridgeError> {
        let source = self.source.clone();
        Ok(BridgeStatisticsFeed {
            inner: BridgePullObservation::open(
                &self.scope,
                "statisticsFeeds",
                "A statistics feed next read is already in flight",
                move |_| async move { Ok(source.statistics().open_feed().await) },
            )
            .await?,
        })
    }
}

impl PullObservationSource for StatisticsFeed {
    type Frame = BridgeStatisticsFeedHeader;

    async fn next(&self) -> Result<Option<Self::Frame>, BridgeError> {
        Ok(self
            .next()
            .await
            .map_err(statistics_error)?
            .map(bridge_header))
    }

    fn request_close(&self) {
        self.request_close();
    }

    async fn close(&self) -> Result<(), BridgeError> {
        self.close().await.map_err(statistics_error)
    }
}

/// Managed opaque pull handle. Its source and immutable read scopes remain owned by the
/// observation scope until close confirms their release.
pub struct BridgeStatisticsFeed {
    inner: BridgePullObservation<StatisticsFeed>,
}

impl BridgeStatisticsFeed {
    /// Pulls the next latest-value publication. The first returned publication is the baseline.
    pub async fn next(&self) -> Result<Option<BridgeStatisticsFeedHeader>, BridgeError> {
        self.inner.next().await
    }

    /// Opens a scope fixed to a publication previously returned by this feed.
    pub fn open_scope(
        &self,
        header: BridgeStatisticsFeedHeader,
    ) -> Result<BridgeStatisticsReadScope, BridgeError> {
        let scope = self
            .inner
            .source()
            .open_scope(
                &header.owner_epoch,
                &header.feed_id,
                header.delivery_sequence,
            )
            .map_err(statistics_error)?;
        Ok(BridgeStatisticsReadScope { scope })
    }

    /// Confirms the next contiguous delivery prefix; repeated old ACKs are idempotent.
    pub fn acknowledge(&self, delivery_sequence: u64) -> Result<(), BridgeError> {
        self.inner
            .source()
            .acknowledge(delivery_sequence)
            .map_err(statistics_error)
    }

    /// Synchronously seals this feed before asynchronous close/join begins.
    #[flutter_rust_bridge::frb(sync)]
    pub fn request_close(&self) {
        self.inner.request_close();
    }

    /// Seals admission, joins in-flight reads and immutable scopes, then releases the owner.
    /// A failed/abandoned wait leaves this exact handle available for retry.
    pub async fn close(&self) -> Result<(), BridgeError> {
        self.inner.close().await
    }
}

/// Opaque immutable publication scope; page methods never look up a newer publication.
pub struct BridgeStatisticsReadScope {
    scope: StatisticsReadScope,
}

impl BridgeStatisticsReadScope {
    pub fn identity(&self) -> Result<BridgeStatisticsScopeIdentity, BridgeError> {
        Ok(BridgeStatisticsScopeIdentity {
            owner_epoch: self.scope.owner_epoch(),
            feed_id: self.scope.feed_id().map_err(statistics_error)?,
            scope_id: self.scope.scope_id().to_owned(),
            publication_revision: self.scope.publication_revision(),
        })
    }

    pub fn read_summaries(
        &self,
        offset: u64,
        limit: u32,
    ) -> Result<BridgeStatisticsSummaryPage, BridgeError> {
        self.scope
            .read_summaries(offset, limit)
            .map(bridge_summary_page)
            .map_err(statistics_error)
    }

    pub fn read_history(
        &self,
        offset: u64,
        limit: u32,
    ) -> Result<BridgeStatisticsHistoryPage, BridgeError> {
        self.scope
            .read_history(offset, limit)
            .map(bridge_history_page)
            .map_err(statistics_error)
    }

    pub fn read_efforts(
        &self,
        summary_index: u64,
        offset: u64,
        limit: u32,
    ) -> Result<BridgeStatisticsEffortPage, BridgeError> {
        self.scope
            .read_efforts(summary_index, offset, limit)
            .map(bridge_effort_page)
            .map_err(statistics_error)
    }

    pub async fn close(&self) -> Result<(), BridgeError> {
        self.scope.close().await.map_err(statistics_error)
    }

    /// Reads one page of stable-identity summary changes of this exact publication.
    pub fn read_summary_changes(
        &self,
        offset: u64,
        limit: u32,
    ) -> Result<BridgeStatisticsSummaryChangePage, BridgeError> {
        self.scope
            .read_summary_changes(offset, limit)
            .map(bridge_summary_change_page)
            .map_err(statistics_error)
    }

    /// Reads one page of stable-identity history changes of this exact publication.
    pub fn read_history_changes(
        &self,
        offset: u64,
        limit: u32,
    ) -> Result<BridgeStatisticsHistoryChangePage, BridgeError> {
        self.scope
            .read_history_changes(offset, limit)
            .map(bridge_history_change_page)
            .map_err(statistics_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Result, ensure};
    use pl_lifecycle::ScopeOwner;
    use std::time::Duration;

    use crate::api::studio::observation::factory::tests::Environment;

    #[tokio::test]
    async fn closing_read_scope_keeps_feed_and_runtime_usable() -> Result<()> {
        let env = Environment::new().await?;
        let result = async {
            let scope = ScopeOwner::new("bridge", tokio::runtime::Handle::current());
            let factory = BridgeObservationFactory::new(env.runtime.clone(), scope.handle());
            let feed = factory.open_statistics().await?;
            let header = feed
                .next()
                .await?
                .ok_or_else(|| anyhow::anyhow!("initial statistics publication"))?;

            let first = feed.open_scope(header.clone())?;
            let first_identity = first.identity()?;
            first.close().await?;
            ensure!(
                first.read_summaries(0, 1).is_err(),
                "closed statistics read scope accepted another page read"
            );

            let second = feed.open_scope(header.clone())?;
            let second_identity = second.identity()?;
            ensure!(first_identity.scope_id != second_identity.scope_id);
            ensure!(second_identity.feed_id == header.feed_id);
            second.read_summaries(0, 1)?;
            ensure!(
                env.runtime.runtime_snapshot().await?.state.kind()
                    == pl_studio_runtime::StudioRuntimeStateKind::Ready
            );
            second.close().await?;

            feed.acknowledge(header.delivery_sequence)?;
            feed.close().await?;
            ensure!(
                scope
                    .close(tokio::time::Instant::now() + Duration::from_secs(5))
                    .await
                    .is_clean()
            );
            Ok(())
        }
        .await;
        env.finish(result).await
    }
}
