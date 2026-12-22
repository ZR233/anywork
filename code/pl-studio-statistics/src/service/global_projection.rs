//! Stats owner for the bounded global model-performance projection and feed.
//! Session costs are served on demand by the committed ledger query.

#[cfg(test)]
mod refresh_tests;

use std::sync::{Arc, Mutex};

use crate::{
    StatisticsFeed, StatisticsPublisher, StudioModelPerformanceSample,
    StudioModelPerformanceSnapshot, StudioModelPerformanceSummary, performance_sample,
    summary_snapshots,
};

use crate::ledger::calls::CallsStore;
use crate::service::wake::{StatisticsWakeBus, StatisticsWakeScope};
use crate::unix_seconds;

#[derive(Clone)]
pub struct GlobalStatisticsProjection {
    calls: CallsStore,
    /// Only external owners retain this cancellation/join owner. The observer's working clone
    /// carries None, so it cannot keep its own lifetime guard alive.
    observer: Option<Arc<PerformanceObserver>>,
    /// 串行化投影建立：调用库读取、提交与发布在同 owner 内按序完成。
    project_lock: Arc<tokio::sync::Mutex<()>>,
    /// 已发布的全局性能快照与选模窄摘要。
    published: Arc<tokio::sync::Mutex<PublishedProjection>>,
    /// Same-owner latest-value source for the independent GUI feed.
    statistics: StatisticsPublisher,
    /// Owner-side commit wakes; the observer adopts material, readers re-read after publication.
    wake: StatisticsWakeBus,
}

/// 当前已发布的展示投影；查询路径只 clone，不推进。
struct PublishedProjection {
    material_version: Option<u64>,
    global: StudioModelPerformanceSnapshot,
    native_summaries: Arc<[StudioModelPerformanceSummary]>,
}

struct PerformanceProjection {
    performance: Option<PerformanceMaterial>,
    version: u64,
}

struct PerformanceMaterial {
    summaries: Vec<StudioModelPerformanceSummary>,
    native_summaries: Vec<StudioModelPerformanceSummary>,
    history: Vec<StudioModelPerformanceSample>,
}

struct PerformanceObserver {
    stopping: tokio_util::sync::CancellationToken,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Drop for PerformanceObserver {
    fn drop(&mut self) {
        self.stopping.cancel();
    }
}

impl GlobalStatisticsProjection {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(calls: CallsStore, owner_epoch: String) -> Self {
        Self::with_bus(calls, owner_epoch, pl_bus::Bus::new())
    }

    /// Constructs the global projection over a caller-owned shared [`pl_bus::Bus`].
    pub fn with_bus(calls: CallsStore, owner_epoch: String, bus: pl_bus::Bus) -> Self {
        Self::with_wake(calls, owner_epoch, StatisticsWakeBus::new(bus))
    }

    /// The owner's wake bus: committed material wakes this projection, published material
    /// wakes its readers.
    pub(crate) fn with_wake(
        calls: CallsStore,
        owner_epoch: String,
        wake: StatisticsWakeBus,
    ) -> Self {
        let global = StudioModelPerformanceSnapshot::default();
        let statistics = StatisticsPublisher::new(owner_epoch, &global);
        Self {
            calls,
            observer: Some(Arc::new(PerformanceObserver {
                stopping: tokio_util::sync::CancellationToken::new(),
                task: Mutex::new(None),
            })),
            project_lock: Arc::new(tokio::sync::Mutex::new(())),
            published: Arc::new(tokio::sync::Mutex::new(PublishedProjection {
                material_version: None,
                global,
                native_summaries: Arc::default(),
            })),
            statistics,
            wake,
        }
    }

    /// Registers a reader before it reads the published snapshot.
    ///
    /// The wake carries no facts: the reader adopts the published projection itself.
    pub fn subscribe_wake(&self) -> Option<pl_bus::Subscription<(), pl_bus::Signal>> {
        self.wake.subscribe(StatisticsWakeScope::GlobalFeed).ok()
    }

    pub(crate) async fn subscribe_statistics(&self) -> StatisticsFeed {
        // Register before adopting committed material: a commit racing the read is still
        // delivered by this feed instead of being lost between the read and the subscription.
        let feed = self.statistics.subscribe();
        self.publish_projection().await;
        feed
    }

    /// 全局模型性能快照（已发布值；不含按 root 会话费用）。
    pub async fn snapshot(&self) -> StudioModelPerformanceSnapshot {
        self.published.lock().await.global.clone()
    }

    /// One published Native snapshot for the entire candidate list, without sample history.
    pub async fn native_model_summaries(&self) -> (i64, Arc<[StudioModelPerformanceSummary]>) {
        let published = self.published.lock().await;
        (
            published.global.updated_at,
            Arc::clone(&published.native_summaries),
        )
    }

    /// Small read projection for model selection; never clones the retained sample history.
    pub async fn model_summary(
        &self,
        account: &str,
        model: &str,
    ) -> Option<(i64, StudioModelPerformanceSummary)> {
        let (updated_at, summaries) = self.native_model_summaries().await;
        summaries
            .iter()
            .find(|summary| summary.account_id == account && summary.model_id == model)
            .cloned()
            .map(|summary| (updated_at, summary))
    }

    async fn commit_projection(
        &self,
        projection: PerformanceProjection,
        flags: (bool, bool),
    ) -> Option<StudioModelPerformanceSnapshot> {
        let mut published = self.published.lock().await;
        let mut changed = published.material_version.is_none();
        let mut read_failed = published.global.read_failed;
        if let Some(material) = projection.performance {
            read_failed = false;
            // The native narrow projection keeps its identity while it is unchanged, exactly
            // like the shared materials; a re-read must not invalidate its readers.
            if published.native_summaries.as_ref() != material.native_summaries.as_slice() {
                published.native_summaries = material.native_summaries.into();
            }
            if published.global.summaries.as_ref() != &material.summaries {
                published.global.summaries = Arc::new(material.summaries);
                changed = true;
            }
            if published.global.history.as_ref() != &material.history {
                published.global.history = Arc::new(material.history);
                changed = true;
            }
        }
        published.material_version = Some(projection.version);
        Self::update_snapshot(&mut published.global, flags, read_failed, changed)
    }

    async fn commit_read_failure(
        &self,
        flags: (bool, bool),
    ) -> Option<StudioModelPerformanceSnapshot> {
        let mut published = self.published.lock().await;
        Self::update_snapshot(&mut published.global, flags, true, false)
    }

    fn update_snapshot(
        global: &mut StudioModelPerformanceSnapshot,
        flags: (bool, bool),
        read_failed: bool,
        material_changed: bool,
    ) -> Option<StudioModelPerformanceSnapshot> {
        if !material_changed
            && (
                global.statistics_pending,
                global.statistics_gap,
                global.read_failed,
            ) == (flags.0, flags.1, read_failed)
        {
            return None;
        }
        global.revision = global.revision.saturating_add(1);
        global.updated_at = unix_seconds();
        global.statistics_pending = flags.0;
        global.statistics_gap = flags.1;
        global.read_failed = read_failed;
        Some(global.clone())
    }

    async fn read_projection(&self, force: bool) -> anyhow::Result<PerformanceProjection> {
        let calls = self.calls.clone();
        let version = calls.subscribe_materials().borrow().versions.performance;
        if !force && self.published.lock().await.material_version == Some(version) {
            return Ok(PerformanceProjection {
                performance: None,
                version,
            });
        }
        #[cfg(feature = "benchmarks")]
        calls
            .observation()
            .increment(crate::ledger::calls::observation::Metric::MaterializedRefresh);
        let read = calls.read_performance_statistics().await?;
        Ok(PerformanceProjection {
            performance: Some(PerformanceMaterial {
                summaries: summary_snapshots(&read.summary),
                native_summaries: summary_snapshots(&read.native_summary),
                history: read.history.iter().map(performance_sample).collect(),
            }),
            version,
        })
    }

    fn start_observer(&self) {
        let Some(observer) = &self.observer else {
            return;
        };
        if observer.stopping.is_cancelled() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut slot = observer
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        // Register before the first read so a commit racing that read stays unread and
        // produces exactly one more adoption.
        let Ok(mut committed) = self.wake.subscribe(StatisticsWakeScope::Committed) else {
            return;
        };
        let stopping = observer.stopping.clone();
        let mut owner = self.clone();
        owner.observer = None;
        *slot = Some(handle.spawn(async move {
            loop {
                tokio::select! {
                    () = stopping.cancelled() => break,
                    change = committed.changed() => {
                        if change.is_err() { break; }
                        // Adopt the latest absolute material. A commit racing the read stays
                        // unread on the signal and produces one more adoption.
                        owner.publish_projection().await;
                    },
                }
            }
        }));
    }

    pub async fn close(&self) -> anyhow::Result<()> {
        self.request_close();
        if let Some(observer) = &self.observer {
            let task = observer
                .task
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(task) = task {
                task.await?;
            }
        }
        // Studio stops calls admission after the Thread writers drain. Join that writer
        // while its database is still open, then adopt the committed summaries and flags.
        let calls = self.calls.clone();
        if let Err(error) = calls.join_stopped_writer().await {
            tracing::warn!(%error, "failed to finish call statistics before final publication");
        }
        self.publish_projection().await;
        Ok(())
    }

    pub(crate) fn request_close(&self) {
        if let Some(observer) = &self.observer {
            observer.stopping.cancel();
        }
    }

    /// Build the first performance snapshot before exposing the runtime.
    pub async fn initialize_projection(&self) {
        let _guard = self.project_lock.lock().await;
        self.start_observer();
        self.publish_locked_projection(true).await;
    }

    async fn publish_projection(&self) {
        let _guard = self.project_lock.lock().await;
        self.publish_locked_projection(false).await;
    }

    async fn publish_locked_projection(&self, force: bool) {
        let projection = self.read_projection(force).await;
        let calls = self.calls.clone();
        let flags = (
            calls.admitted_ticket() > calls.processed_ticket(),
            calls.statistics_gap(),
        );
        let global = match projection {
            Ok(projection) => self.commit_projection(projection, flags).await,
            Err(error) => {
                tracing::warn!(%error, "model performance projection read failed");
                self.commit_read_failure(flags).await
            }
        };
        self.publish_changes(global);
    }

    fn publish_changes(&self, global: Option<StudioModelPerformanceSnapshot>) {
        if let Some(global) = global {
            self.statistics.publish(&global);
            self.wake.notify(StatisticsWakeScope::GlobalFeed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InferenceBillingRecord;
    use crate::PerformanceSummaryRow;
    use crate::ledger::calls::{CallRetention, CallStatus};

    fn summary_row(account: &str, model: &str, effort: Option<&str>) -> PerformanceSummaryRow {
        PerformanceSummaryRow {
            account_id: account.into(),
            account_display_name: "Shared label".into(),
            model_id: model.into(),
            effort: effort.map(str::to_owned),
            requested_service_tier: None,
            sample_count: 1,
            completion_tokens: 20,
            total_ttft_millis: 0,
            ttft_sample_count: 1,
            total_response_millis: 100,
        }
    }

    #[tokio::test]
    async fn request_tiers_keep_independent_weights_and_one_account_model_total()
    -> anyhow::Result<()> {
        use crate::ledger::calls::{AcpEstimateSample, AcpTerminalFact, CallAgentKey, CallsStore};

        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        let store = CallsStore::open(&path).await?;
        let cases = [
            (None, 10, 100),
            (Some("notApplicable"), 20, 200),
            (Some("standard"), 30, 300),
            (Some("standard"), 60, 900),
            (Some("tier:priority"), 40, 400),
            (Some("tier:priority"), 20, 1_000),
            (Some("tier:ultrafast"), 50, 500),
            // An explicit ID called standard must not become the standard sentinel.
            (Some("tier:standard"), 5, 100),
        ];
        for (index, (tier, tokens, millis)) in cases.iter().enumerate() {
            let billing: InferenceBillingRecord = serde_json::from_value(serde_json::json!({
                "inferenceId": format!("call-{index}"),
                "accountId": "account", "modelId": "model", "effort": "high",
                "requestedServiceTier": tier,
                "accounting": crate::InferenceAccounting {
                    usage: crate::UsageReport { output_tokens: Some(*tokens), ..Default::default() },
                    ..Default::default()
                },
                "timing": crate::InferenceTiming { response_millis: *millis, ..Default::default() },
                "recordedAt": unix_seconds(),
            }))?;
            store.admit_billing(
                "root",
                "thread",
                &billing,
                CallStatus::Committed,
                CallRetention::Turn,
            )?;
        }
        // ACP 正文估算随同一 prompt 的终态写入：与 Native 样本同账号/模型/档位，但来源是
        // 估算，必须留在模型性能汇总之外。
        store.admit_acp_terminal(AcpTerminalFact {
            agent: CallAgentKey::new("session", "agent")?,
            instance_id: "instance".into(),
            root_thread_id: "root".into(),
            thread_id: "thread".into(),
            run_id: None,
            record_id: "acp".into(),
            completed_at: unix_seconds(),
            observation_json: serde_json::json!({
                "recordId": "acp", "outcome": "succeeded", "unit": "acpPrompt",
                "source": "acpTextEstimate", "completedAt": unix_seconds(),
                "accountId": "account", "configuredModel": "model", "correlation": {},
                "usage": {"outputTokens": 9999},
                "timing": crate::TimingObservation {
                    response_millis: Some(1),
                    first_output_source: crate::FirstOutputSource::Unobserved,
                    ..Default::default()
                },
                "usageStatus": "partial", "evidence": "estimated",
                "costs": crate::UsageCosts::default()
            })
            .to_string(),
            estimate: Some(AcpEstimateSample {
                account_id: "account".into(),
                account_display_name: "Account".into(),
                model_id: Some("model".into()),
                effort: Some("high".into()),
                output_tokens: 9_999,
                response_millis: 1,
            }),
        })?;
        store.close().await?;
        assert_eq!(store.last_error(), None);
        let store = CallsStore::open(&path).await?;
        let material = store.read_performance_statistics().await?;
        let summaries = summary_snapshots(&material.summary);
        assert_eq!(summaries.len(), 1);
        let summary = &summaries[0];
        assert_eq!(summary.sample_count, 8);
        assert_eq!(summary.completion_tokens, 235);
        assert_eq!(summary.total_response_millis, 3_500);
        assert_eq!(summary.tokens_per_second, 235_000.0 / 3_500.0);
        let expected = [
            (None, 1, 10, 100),
            (Some("notApplicable"), 1, 20, 200),
            (Some("standard"), 2, 90, 1_200),
            (Some("tier:priority"), 2, 60, 1_400),
            (Some("tier:standard"), 1, 5, 100),
            (Some("tier:ultrafast"), 1, 50, 500),
        ];
        assert_eq!(summary.effort_breakdowns.len(), expected.len());
        for (group, (tier, count, tokens, millis)) in summary.effort_breakdowns.iter().zip(expected)
        {
            assert_eq!(group.effort.as_deref(), Some("high"));
            assert_eq!(group.requested_service_tier.as_deref(), tier);
            assert_eq!(group.sample_count, count, "{tier:?}");
            assert_eq!(group.completion_tokens, tokens, "{tier:?}");
            assert_eq!(group.total_response_millis, millis, "{tier:?}");
            assert_eq!(
                group.tokens_per_second,
                tokens as f64 * 1_000.0 / millis as f64,
                "{tier:?}"
            );
        }
        let history: Vec<_> = material.history.iter().map(performance_sample).collect();
        assert_eq!(history.len(), 9);
        for (index, (tier, _, _)) in cases.iter().enumerate() {
            let sample = history
                .iter()
                .find(|sample| sample.call_id == format!("call-{index}"))
                .unwrap();
            assert_eq!(sample.requested_service_tier.as_deref(), *tier);
        }
        assert_eq!(
            history
                .iter()
                .find(|sample| sample.call_id == "acp")
                .unwrap()
                .requested_service_tier
                .as_deref(),
            Some("notApplicable")
        );
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn owner_shares_frozen_material_and_only_publishes_visible_changes() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
        let owner = GlobalStatisticsProjection::new(store.clone(), "shared-material".into());
        let summaries = summary_snapshots(&[summary_row("account", "model", None)]);
        let projection = || PerformanceProjection {
            performance: Some(PerformanceMaterial {
                native_summaries: summaries.clone(),
                summaries: summaries.clone(),
                history: Vec::new(),
            }),
            version: 0,
        };
        let initial = owner.commit_projection(projection(), (false, false)).await;
        let initial = initial.expect("first projection must publish");
        let (updated_at, native) = owner.native_model_summaries().await;
        assert_eq!(updated_at, initial.updated_at);
        assert_eq!(native.as_ref(), summaries.as_slice());
        assert!(Arc::ptr_eq(
            &native,
            &owner.native_model_summaries().await.1
        ));
        owner.publish_changes(Some(initial.clone()));
        let feed = owner.statistics.subscribe();
        let first = feed.next().await?.expect("first publication");
        let scope = feed.open_scope(&first.owner_epoch, &first.feed_id, first.delivery_sequence)?;
        let mut updates = owner.subscribe_wake().expect("reader registration");

        let unchanged = owner.commit_projection(projection(), (false, false)).await;
        assert!(unchanged.is_none());
        assert_eq!(owner.snapshot().await, initial);

        let pending = owner.commit_projection(projection(), (true, false)).await;
        let pending = pending.expect("pending flag changes are public");
        owner.publish_changes(Some(pending.clone()));
        assert!(Arc::ptr_eq(&initial.summaries, &pending.summaries));
        assert!(Arc::ptr_eq(&initial.history, &pending.history));
        tokio::time::timeout(std::time::Duration::from_secs(5), updates.changed()).await??;
        assert_eq!(owner.snapshot().await.revision, pending.revision);
        // The native signal does not ACK or retire the feed's pending version.
        let still_pending =
            feed.open_scope(&first.owner_epoch, &first.feed_id, first.delivery_sequence)?;
        assert_eq!(still_pending.read_summaries(0, 128)?.items.len(), 1);
        still_pending.close().await?;
        feed.acknowledge(first.delivery_sequence)?;
        assert!(
            feed.open_scope(&first.owner_epoch, &first.feed_id, first.delivery_sequence)
                .is_err()
        );
        let next = feed.next().await?.expect("status publication");
        assert_eq!(next.summaries_revision, first.summaries_revision);
        assert_eq!(next.history_revision, first.history_revision);
        assert!(next.publication_revision > first.publication_revision);
        feed.acknowledge(next.delivery_sequence)?;

        let failed = owner
            .commit_read_failure((true, true))
            .await
            .expect("failure must publish");
        owner.publish_changes(Some(failed.clone()));
        assert!(failed.read_failed);
        assert!(Arc::ptr_eq(&initial.summaries, &failed.summaries));
        assert!(owner.commit_read_failure((true, true)).await.is_none());
        let failed_header = feed.next().await?.expect("failure publication");
        feed.acknowledge(failed_header.delivery_sequence)?;
        let recovered = owner
            .commit_projection(projection(), (false, true))
            .await
            .expect("actual performance read recovery must publish");
        assert!(!recovered.read_failed);
        assert!(
            recovered.statistics_gap,
            "recovery does not clear a real gap"
        );

        let mut candidate = initial.clone();
        Arc::make_mut(&mut candidate.summaries).clear();
        assert_eq!(owner.snapshot().await.summaries.len(), 1);
        assert_eq!(scope.read_summaries(0, 128)?.items.len(), 1);
        let encoded = serde_json::to_value(&recovered)?;
        assert!(encoded["summaries"].is_array());
        assert!(encoded["history"].is_array());
        assert_eq!(
            serde_json::from_value::<StudioModelPerformanceSnapshot>(encoded)?,
            recovered
        );
        scope.close().await?;
        feed.close().await?;
        owner.close().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn unchanged_native_summaries_keep_their_identity_and_a_real_change_replaces_it()
    -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
        let owner = GlobalStatisticsProjection::new(store.clone(), "native-identity".into());
        let summaries = summary_snapshots(&[summary_row("account", "model", None)]);
        let projection = || PerformanceProjection {
            performance: Some(PerformanceMaterial {
                native_summaries: summaries.clone(),
                summaries: summaries.clone(),
                history: Vec::new(),
            }),
            version: 0,
        };
        owner
            .commit_projection(projection(), (false, false))
            .await
            .expect("first projection must publish");
        let first = owner.native_model_summaries().await.1;

        // An equal re-read must not invalidate the identity readers already hold.
        assert!(
            owner
                .commit_projection(projection(), (false, false))
                .await
                .is_none()
        );
        let second = owner.native_model_summaries().await.1;
        assert!(Arc::ptr_eq(&first, &second));

        // A real native change still replaces the narrow projection; its own semantics stay
        // the Native-only summaries of this read.
        let changed_native = summary_snapshots(&[summary_row("account", "model", Some("high"))]);
        owner
            .commit_projection(
                PerformanceProjection {
                    performance: Some(PerformanceMaterial {
                        native_summaries: changed_native.clone(),
                        summaries: summaries.clone(),
                        history: Vec::new(),
                    }),
                    version: 0,
                },
                (false, false),
            )
            .await;
        let third = owner.native_model_summaries().await.1;
        assert!(!Arc::ptr_eq(&first, &third));
        assert_eq!(third.as_ref(), changed_native.as_slice());

        owner.close().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn forced_equal_read_does_not_wake_observers() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
        let owner = GlobalStatisticsProjection::new(store.clone(), "equal-refresh".into());
        let mut updates = owner.subscribe_wake().expect("reader registration");
        owner.initialize_projection().await;
        updates.changed().await?;
        let initial = owner.snapshot().await;
        owner.initialize_projection().await; // still forces the real SQLite read
        let mut pending = Box::pin(updates.changed());
        assert!(futures::poll!(pending.as_mut()).is_pending());
        drop(pending);
        assert_eq!(owner.snapshot().await.revision, initial.revision);
        owner.close().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn no_read_wakeup_preserves_a_real_same_version_read_failure() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
        let owner = GlobalStatisticsProjection::new(store.clone(), "read-failure".into());
        // Use the production forced-read path without starting the background observer.
        owner.publish_locked_projection(true).await;
        let initial = owner.snapshot().await;
        assert!(!initial.read_failed);
        store.close().await?;
        owner.publish_locked_projection(true).await;
        let failed = owner.snapshot().await;
        assert!(failed.read_failed);
        assert!(Arc::ptr_eq(&initial.history, &failed.history));

        // The DB is still actually closed. A status-only wake uses the no-SQL path and may
        // publish pending, but cannot assert that a material read recovered.
        let cached = owner
            .read_projection(false)
            .await
            .expect("unchanged material must not query the closed DB");
        assert!(cached.performance.is_none());
        let pending = owner.commit_projection(cached, (true, false)).await;
        let pending = pending.expect("pending status changes");
        assert!(pending.statistics_pending);
        assert!(pending.read_failed);
        assert!(Arc::ptr_eq(&failed.history, &pending.history));
        owner.publish_locked_projection(false).await;
        assert!(owner.snapshot().await.read_failed);
        owner.close().await?;
        store.close().await?;
        Ok(())
    }
}
