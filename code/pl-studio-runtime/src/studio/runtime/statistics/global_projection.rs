//! Stats owner for the bounded global model-performance projection and feed.
//! Session costs are served on demand by the committed ledger query.

#[cfg(test)]
mod refresh_tests;

use crate::studio::runtime::latest_observation::LatestObservation;
use pl_lifecycle::CancellationToken;
use std::sync::{Arc, Mutex};

use crate::{InferenceModelObservation, ModelMatchState};
use pl_studio_statistics::{
    StatisticsFeed, StatisticsPublisher, StudioModelPerformanceEffortSummary,
    StudioModelPerformanceSample, StudioModelPerformanceSnapshot, StudioModelPerformanceSummary,
};

use crate::studio::storage::calls::{PerformanceSampleRow, PerformanceSummaryRow};
use crate::studio::{StudioStore, unix_seconds};

const PROJECTION_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct GlobalStatisticsProjection {
    store: StudioStore,
    /// Only external owners retain this cancellation/join owner. The observer's working clone
    /// carries None, so it cannot keep its own lifetime guard alive.
    observer: Option<Arc<PerformanceObserver>>,
    /// 串行化投影建立：调用库读取、提交与发布在同 owner 内按序完成。
    project_lock: Arc<tokio::sync::Mutex<()>>,
    /// 已发布的全局性能快照与选模窄摘要。
    published: Arc<tokio::sync::Mutex<PublishedProjection>>,
    /// Same-owner latest-value source for the independent GUI feed.
    statistics: StatisticsPublisher,
    updates: Arc<tokio::sync::watch::Sender<()>>,
}

/// 当前已发布的展示投影；查询路径只 clone，不推进。
struct PublishedProjection {
    material_version: Option<u64>,
    global: StudioModelPerformanceSnapshot,
    native_summaries: Vec<StudioModelPerformanceSummary>,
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
    pub(crate) fn observe_model_performance(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<pl_studio_statistics::StudioModelPerformanceSnapshot> {
        let signal = self.subscribe_state();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                let owner = owner.clone();
                async move { Ok(Some(owner.snapshot().await)) }
            },
            |value| value.revision,
        )
    }

    pub(in crate::studio) fn new(store: StudioStore, owner_epoch: String) -> Self {
        let global = StudioModelPerformanceSnapshot::default();
        let statistics = StatisticsPublisher::new(owner_epoch, &global);
        Self {
            store,
            observer: Some(Arc::new(PerformanceObserver {
                stopping: tokio_util::sync::CancellationToken::new(),
                task: Mutex::new(None),
            })),
            project_lock: Arc::new(tokio::sync::Mutex::new(())),
            published: Arc::new(tokio::sync::Mutex::new(PublishedProjection {
                material_version: None,
                global,
                native_summaries: Vec::new(),
            })),
            statistics,
            updates: Arc::new(tokio::sync::watch::Sender::new(())),
        }
    }

    pub(crate) fn subscribe_state(&self) -> tokio::sync::watch::Receiver<()> {
        self.updates.subscribe()
    }

    pub(crate) async fn subscribe_statistics(&self) -> StatisticsFeed {
        // A one-shot consumer only reads the baseline. Adopt committed changes
        // before opening the feed, even if the periodic observer has not ticked.
        self.publish_projection().await;
        self.statistics.subscribe()
    }

    /// 全局模型性能快照（已发布值；不含按 root 会话费用）。
    pub(crate) async fn snapshot(&self) -> StudioModelPerformanceSnapshot {
        self.published.lock().await.global.clone()
    }

    /// Small read projection for model selection; never clones the retained sample history.
    pub(crate) async fn model_summary(
        &self,
        account: &str,
        model: &str,
    ) -> Option<(i64, StudioModelPerformanceSummary)> {
        let published = self.published.lock().await;
        published
            .native_summaries
            .iter()
            .find(|summary| summary.account_id == account && summary.model_id == model)
            .cloned()
            .map(|summary| (published.global.updated_at, summary))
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
            published.native_summaries = material.native_summaries;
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
        let calls = self.store.calls();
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
            .increment(crate::studio::storage::calls::observation::Metric::MaterializedRefresh);
        let read = calls.read_performance_statistics().await?;
        Ok(PerformanceProjection {
            performance: Some(PerformanceMaterial {
                summaries: summary_snapshots(&read.summary),
                native_summaries: summary_snapshots(&read.native_summary),
                history: read.history.iter().map(history_sample).collect(),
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
        let mut progress = self.store.calls().subscribe_materials();
        let stopping = observer.stopping.clone();
        let mut owner = self.clone();
        owner.observer = None;
        let mut refresh = tokio::time::interval_at(
            tokio::time::Instant::now() + PROJECTION_REFRESH_INTERVAL,
            PROJECTION_REFRESH_INTERVAL,
        );
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        *slot = Some(handle.spawn(async move {
            let mut dirty = false;
            loop {
                tokio::select! {
                    () = stopping.cancelled() => break,
                    change = progress.changed() => {
                        if change.is_err() { break; }
                        dirty = true;
                    },
                    _ = refresh.tick() => {
                        if !dirty { continue; }
                        dirty = false;
                        // Adopt the latest absolute material at the refresh boundary. A commit
                        // racing the read stays unseen and marks the next period dirty.
                        let _observed = progress.borrow_and_update().clone();
                        owner.publish_projection().await;
                    },
                }
            }
        }));
    }

    pub(crate) async fn close(&self) -> anyhow::Result<()> {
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
        let calls = self.store.calls();
        if let Err(error) = calls.join_stopped_writer().await {
            calls.mark_statistics_gap();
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
    pub(crate) async fn initialize_projection(&self) {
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
        let calls = self.store.calls();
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
            self.updates.send_replace(());
        }
    }
}

/// 把 (account_id, model_id, effort, requested_service_tier) 分组折叠为唯一顶层汇总。
///
/// 同一账号模型在不同推理强度下的样本先在该组内累加得到顶层指标，再以
/// `effort_breakdowns` 提供推理强度与请求档位的交叉细分。调用库已按这些键稳定排序，
/// 沿相邻身份折叠即可；显示名保留有序输入中首个非空值，不参与身份。
fn summary_snapshots(rows: &[PerformanceSummaryRow]) -> Vec<StudioModelPerformanceSummary> {
    let mut groups: Vec<StudioModelPerformanceSummary> = Vec::new();
    for row in rows {
        if groups.last().is_none_or(|summary| {
            summary.account_id != row.account_id || summary.model_id != row.model_id
        }) {
            groups.push(StudioModelPerformanceSummary {
                account_id: row.account_id.clone(),
                account_display_name: row.account_display_name.clone(),
                model_id: row.model_id.clone(),
                sample_count: 0,
                completion_tokens: 0,
                total_ttft_millis: 0,
                ttft_sample_count: 0,
                total_response_millis: 0,
                tokens_per_second: 0.0,
                average_ttft_millis: None,
                average_response_millis: 0.0,
                effort_breakdowns: Vec::new(),
            });
        }
        let summary = groups
            .last_mut()
            .expect("group created for the current row");
        if summary.account_display_name.is_empty() && !row.account_display_name.is_empty() {
            summary.account_display_name = row.account_display_name.clone();
        }
        summary.sample_count = summary.sample_count.saturating_add(row.sample_count);
        summary.completion_tokens = summary
            .completion_tokens
            .saturating_add(row.completion_tokens);
        summary.total_ttft_millis = summary
            .total_ttft_millis
            .saturating_add(row.total_ttft_millis);
        summary.ttft_sample_count = summary
            .ttft_sample_count
            .saturating_add(row.ttft_sample_count);
        summary.total_response_millis = summary
            .total_response_millis
            .saturating_add(row.total_response_millis);
        summary
            .effort_breakdowns
            .push(StudioModelPerformanceEffortSummary {
                effort: row.effort.clone(),
                requested_service_tier: row.requested_service_tier.clone(),
                sample_count: row.sample_count,
                completion_tokens: row.completion_tokens,
                total_ttft_millis: row.total_ttft_millis,
                ttft_sample_count: row.ttft_sample_count,
                total_response_millis: row.total_response_millis,
                tokens_per_second: throughput(row.completion_tokens, row.total_response_millis),
                average_ttft_millis: average_ttft(row.total_ttft_millis, row.ttft_sample_count),
                average_response_millis: row.total_response_millis as f64 / row.sample_count as f64,
            });
    }
    groups
        .into_iter()
        .map(|mut summary| {
            let samples = summary.sample_count as f64;
            summary.tokens_per_second =
                throughput(summary.completion_tokens, summary.total_response_millis);
            summary.average_ttft_millis =
                average_ttft(summary.total_ttft_millis, summary.ttft_sample_count);
            summary.average_response_millis = summary.total_response_millis as f64 / samples;
            summary
        })
        .collect()
}

fn history_sample(row: &PerformanceSampleRow) -> StudioModelPerformanceSample {
    let observation = row
        .model_id
        .as_ref()
        .map(|model_id| InferenceModelObservation {
            configured_model: model_id.clone(),
            sent_model: row.sent_model.clone(),
            reported_model: row.reported_model.clone(),
            reported_service_tier: None,
        });
    StudioModelPerformanceSample {
        thread_id: row.thread_id.clone(),
        call_id: row.call_id.clone(),
        agent: row
            .session_id
            .as_ref()
            .zip(row.agent_id.as_ref())
            .and_then(|(session, agent)| {
                Some(pl_studio_statistics::AgentKey {
                    session_id: pl_protocol::SessionId::new(session.as_str()).ok()?,
                    agent_id: pl_protocol::AgentId::new(agent.as_str()).ok()?,
                })
            }),
        purpose: row.purpose.clone(),
        source: row.source,
        evidence: row.evidence,
        unit: row.unit,
        call_count: row.call_count,
        usage: row.usage,
        first_output_source: row.first_output_source,
        usage_status: crate::studio::thread_projection::usage_status(row.usage_status),
        ttft_availability: ttft_availability(row),
        throughput_availability: throughput_availability(row),
        completed_at: row.completed_at,
        account_id: row.account_id.clone(),
        account_display_name: row.account_display_name.clone(),
        model_id: row.model_id.clone(),
        sent_model: observation.as_ref().map(|value| value.sent_model.clone()),
        reported_model: if row.source == pl_studio_statistics::Source::AgYLog {
            row.reported_model.clone()
        } else {
            observation
                .as_ref()
                .and_then(|value| value.reported_model.clone())
        },
        model_match_state: observation
            .as_ref()
            .map_or(ModelMatchState::LegacyUnknown, |value| {
                ModelMatchState::from_observation(
                    &value.sent_model,
                    value.reported_model.as_deref(),
                )
            }),
        effort: row.effort.clone(),
        requested_service_tier: row.requested_service_tier.clone(),
        completion_tokens: row.completion_tokens,
        ttft_millis: row.ttft_millis,
        decode_millis: row.decode_millis,
        total_response_millis: row.response_millis,
        tokens_per_second: row
            .completion_tokens
            .zip(row.response_millis)
            .filter(|_| row.has_throughput_sample)
            .map(|(tokens, millis)| throughput(tokens, millis)),
    }
}

fn ttft_availability(row: &PerformanceSampleRow) -> crate::MetricAvailability {
    use crate::{FirstOutputSource, MetricAvailability as Availability};
    if row.source == pl_studio_statistics::Source::AcpTextEstimate {
        return Availability::NotCollected;
    }
    match (row.ttft_millis, row.decode_millis, row.response_millis) {
        (Some(ttft), Some(decode), Some(response))
            if ttft <= response && decode == response - ttft =>
        {
            Availability::Available
        }
        (None, None, _) if row.first_output_source == FirstOutputSource::LegacyUnknown => {
            Availability::LegacyUnknown
        }
        (None, None, None) => Availability::NotCollected,
        (None, None, Some(_)) => Availability::NoVisibleOutput,
        _ => Availability::InvalidTiming,
    }
}

fn throughput_availability(row: &PerformanceSampleRow) -> crate::MetricAvailability {
    use crate::MetricAvailability as Availability;
    use any_agent::usage::UsageStatus;
    if row.usage_status == UsageStatus::LegacyUnknown {
        return Availability::LegacyUnknown;
    }
    if row.usage_status == UsageStatus::Invalid {
        return Availability::InvalidUsage;
    }
    match row.completion_tokens {
        None => return Availability::MissingOutput,
        Some(0) => return Availability::ZeroOutput,
        Some(_) => {}
    }
    if row.response_millis.is_none() {
        return Availability::NotCollected;
    }
    if row.has_throughput_sample {
        Availability::Available
    } else {
        Availability::InvalidTiming
    }
}

/// 平均首字延迟只用真正测得首字的样本；没有此类样本时保持未知。
fn average_ttft(total_ttft_millis: u64, ttft_sample_count: u64) -> Option<f64> {
    (ttft_sample_count > 0).then(|| total_ttft_millis as f64 / ttft_sample_count as f64)
}

/// 含首字等待的输出吞吐：成对加权 output / 总响应耗时，不平均各次速率。
fn throughput(completion_tokens: u64, response_millis: u64) -> f64 {
    completion_tokens as f64 * 1_000.0 / response_millis as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InferenceBillingRecord;
    use crate::studio::storage::calls::{CallRetention, CallStatus};
    use crate::studio::storage::write_behind::ThreadWriteBehindWriter;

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

    #[test]
    fn sorted_summary_groups_preserve_identity_order_and_weighted_metrics() {
        let mut unknown_effort = summary_row("account-a", "model-a", None);
        unknown_effort.account_display_name.clear();
        let mut high = summary_row("account-a", "model-a", Some("high"));
        high.completion_tokens = 4;
        high.total_response_millis = 900;
        high.ttft_sample_count = 0;
        let rows = [
            unknown_effort,
            high,
            summary_row("account-a", "model-b", Some("low")),
            summary_row("account-b", "model-a", None),
        ];
        let summaries = summary_snapshots(&rows);
        assert_eq!(
            summaries
                .iter()
                .map(|row| (row.account_id.as_str(), row.model_id.as_str()))
                .collect::<Vec<_>>(),
            [
                ("account-a", "model-a"),
                ("account-a", "model-b"),
                ("account-b", "model-a")
            ]
        );
        let first = &summaries[0];
        assert_eq!(first.account_display_name, "Shared label");
        assert_eq!(first.sample_count, 2);
        assert_eq!(first.completion_tokens, 24);
        assert_eq!(first.tokens_per_second, 24.0);
        assert_eq!(first.average_response_millis, 500.0);
        assert_eq!(first.ttft_sample_count, 1);
        assert_eq!(first.average_ttft_millis, Some(0.0));
        assert_eq!(
            first
                .effort_breakdowns
                .iter()
                .map(|row| row.effort.as_deref())
                .collect::<Vec<_>>(),
            [None, Some("high")]
        );
        assert_eq!(first.effort_breakdowns[1].average_ttft_millis, None);
        assert!(summary_snapshots(&[]).is_empty());
    }

    #[tokio::test]
    async fn request_tiers_keep_independent_weights_and_one_account_model_total()
    -> anyhow::Result<()> {
        use crate::studio::storage::calls::{
            AcpEstimateSample, AcpTerminalFact, CallAgentKey, CallsStore,
        };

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
                "timing": pl_studio_statistics::TimingObservation {
                    response_millis: Some(1),
                    first_output_source: crate::FirstOutputSource::Unobserved,
                    ..Default::default()
                },
                "usageStatus": "partial", "evidence": "estimated",
                "costs": pl_studio_statistics::UsageCosts::default()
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
        let history: Vec<_> = material.history.iter().map(history_sample).collect();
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
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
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
        owner.publish_changes(Some(initial.clone()));
        let feed = owner.statistics.subscribe();
        let first = feed.next().await?.expect("first publication");
        let scope = feed.open_scope(&first.owner_epoch, &first.feed_id, first.delivery_sequence)?;
        let mut updates = owner.subscribe_state();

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
        writer.shutdown().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn forced_equal_read_does_not_wake_observers() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
        let owner = GlobalStatisticsProjection::new(store.clone(), "equal-refresh".into());
        let mut updates = owner.subscribe_state();
        owner.initialize_projection().await;
        updates.changed().await?;
        let initial = owner.snapshot().await;
        owner.initialize_projection().await; // still forces the real SQLite read
        assert!(!updates.has_changed()?);
        assert_eq!(owner.snapshot().await.revision, initial.revision);
        owner.close().await?;
        writer.shutdown().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn no_read_wakeup_preserves_a_real_same_version_read_failure() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
        let owner = GlobalStatisticsProjection::new(store.clone(), "read-failure".into());
        // Use the production forced-read path without starting the background observer.
        owner.publish_locked_projection(true).await;
        let initial = owner.snapshot().await;
        assert!(!initial.read_failed);
        store.calls().close().await?;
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
        writer.shutdown().await?;
        store.close().await?;
        Ok(())
    }
}
