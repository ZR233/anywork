//! AGY 生成明细测量 worker：每个 ACP 执行实例独占一个测量生命周期。
//!
//! 会话开始与活动期间只读增量：观察事件唤醒 worker，活动期间以约 100–250 ms 间隔检查；
//! 终态到达后做有界补读；空闲时不扫描。生成完成即可入账，不等待成功终态；迟到的
//! 修订归回原调用。归属无法证明的生成保持待定，绝不按最近一轮猜测。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use pl_acp::session::{Session, Snapshot};
use tokio_util::sync::CancellationToken;

use super::super::agy_telemetry::{self, PromptBoundary, PromptMatch};
use super::AcpResources;
use super::statistics::{AcpStatistics, PromptWindow, run_id};
use crate::studio::runtime::acp_launch::{AcpThroughputSource, AntigravityArchive};

/// 活动期间的检查间隔；事件唤醒可以更早触发一次读取。
const ACTIVE_INTERVAL: Duration = Duration::from_millis(180);
/// 终态后的有界补读次数；每次空闲读取都消耗一次，避免缺少输入用量时无限轮询。
const TERMINAL_BACKFILL_READS: u32 = 3;
/// 待定生成索引的保留上限；超出部分按测量缺口结算，不再重试。
const PENDING_LIMIT: usize = 64;

impl AcpResources {
    /// 远端会话建立后安装测量 worker：解析可识别的 AGY 库，再启动独占的测量生命周期。
    /// 源不可识别（版本、名称或会话 id 不匹配）时不安装，速度未知且不算缺口。
    pub(in crate::studio::runtime::acp_business) async fn start_measurement_worker(
        self: &Arc<Self>,
        source: AcpThroughputSource,
        session: &Session,
        session_id: &str,
    ) {
        let Some(statistics) = self.statistics().cloned() else {
            return;
        };
        let Ok(snapshot) = session.snapshot().await else {
            return;
        };
        let Some(database) = database_for(&source, &snapshot, session_id) else {
            return;
        };
        let mut owned = self.owned.lock().await;
        debug_assert!(
            owned.measurement_join.is_none(),
            "the measurement worker belongs to one preparation"
        );
        let cancellation = self.cancellation.clone();
        owned.measurement_join = Some(tokio::spawn(measure(
            database,
            source.archive,
            statistics,
            cancellation,
        )));
    }
}

/// 独占的测量生命周期；关闭封闭准入并收束在途读取，测量故障不阻塞对话。
///
/// 首次读取按派发边界定位当前轮次，不回扫旧库；待定与「已入账但仍有未知字段」的生成只在
/// 活动期或终态补读窗口内重试，空闲即有界收束为测量缺口，不再每 180 ms 轮询。
pub(super) async fn measure(
    database: PathBuf,
    archive: AntigravityArchive,
    statistics: Arc<AcpStatistics>,
    cancellation: CancellationToken,
) {
    let mut cursor: Option<i64> = None;
    let mut pending: Vec<i64> = Vec::new();
    let mut incomplete = BTreeMap::new();
    let mut backfill = TERMINAL_BACKFILL_READS;
    let mut settled = statistics.settled_prompts();
    loop {
        let current = statistics.settled_prompts();
        if current != settled {
            settled = current;
            backfill = TERMINAL_BACKFILL_READS;
        }
        let active = statistics.has_open_prompt();
        if !active && backfill == 0 {
            // 空闲有界收束：待定与不完整索引不再无限轮询，超期记缺口。
            if !pending.is_empty() || !incomplete.is_empty() {
                statistics.mark_measurement_gap();
                pending.clear();
                incomplete.clear();
            }
            tokio::select! {
                biased;
                () = cancellation.cancelled() => break,
                () = statistics.activity().notified() => {}
            }
            continue;
        }
        tokio::select! {
            biased;
            () = cancellation.cancelled() => break,
            () = statistics.activity().notified() => {}
            () = tokio::time::sleep(ACTIVE_INTERVAL) => {}
        }
        if cancellation.is_cancelled() {
            break;
        }

        if !active {
            backfill = backfill.saturating_sub(1);
        }
        let windows = statistics.prompt_windows();
        let boundaries: Vec<PromptBoundary> = windows
            .iter()
            .filter_map(|window| boundary_for(archive, window))
            .collect();
        let retry: Vec<i64> = pending.iter().chain(incomplete.keys()).copied().collect();
        let Some(scan) =
            agy_telemetry::read_generations(&database, &boundaries, cursor, &retry).await
        else {
            // 源暂时不可读：保留游标与待定索引，等待下一次唤醒。
            continue;
        };
        cursor = scan.cursor.or(cursor);

        pending = scan.pending.clone();
        if pending.len() > PENDING_LIMIT {
            // 保留最新待定；最旧的按测量缺口结算，不再重试。
            let overflow = pending.len() - PENDING_LIMIT;
            statistics.mark_measurement_gap();
            pending.drain(..overflow);
        }
        for index in &scan.skipped {
            statistics.mark_measurement_gap();
            tracing::debug!(generation = index, "AGY generation failed verification");
        }

        let mut still_incomplete = BTreeMap::new();
        for usage in &scan.generations {
            let Some(window) = windows
                .iter()
                .find(|window| run_id(window.run) == usage.owner_run_id)
            else {
                // 归属无法证明的生成只记测量缺口，不按最近一轮猜测。
                statistics.mark_measurement_gap();
                continue;
            };
            let Ok(index) = i64::try_from(usage.generation_index) else {
                statistics.mark_measurement_gap();
                continue;
            };
            if incomplete.get(&index) != Some(usage) {
                statistics.submit_generation(window, usage);
            }
            if usage.counters.input_tokens.is_none() {
                // 游标推进后未知字段仍做有界补读；窗口结束后按缺口结算。
                still_incomplete.insert(index, usage.clone());
            }
        }
        incomplete = still_incomplete;
        while incomplete.len() > PENDING_LIMIT {
            incomplete.pop_first();
            statistics.mark_measurement_gap();
        }
    }
    // 关闭时仍在待定或不完整的生成按测量缺口结算，不再重试。
    if !pending.is_empty() || !incomplete.is_empty() {
        statistics.mark_measurement_gap();
    }
}

fn boundary_for(archive: AntigravityArchive, window: &PromptWindow) -> Option<PromptBoundary> {
    let text = window.text?;
    let prompt = match archive {
        AntigravityArchive::Cli => PromptMatch::LastUserText(text.last_user_text),
        AntigravityArchive::Standalone => PromptMatch::SpaceJoinedText(text.space_joined_text?),
    };
    Some(PromptBoundary {
        run_id: run_id(window.run),
        record_id: window.record_id.clone(),
        started_at: window.started_at,
        finished_at: window.finished_at,
        prompt,
    })
}

fn database_for(source: &AcpThroughputSource, snapshot: &Snapshot, id: &str) -> Option<PathBuf> {
    let server = snapshot.server_info.as_ref()?;
    let version = semver::Version::parse(&server.version).ok()?;
    if server.name != source.archive.peer_name() || version.major != 1 {
        return None;
    }
    let id = uuid::Uuid::parse_str(id).ok()?;
    Some(source.conversations.join(format!("{id}.db")))
}

/// 读取路径只在 worker 内使用；保留显式签名以便验收入口复用同一读取。
#[allow(dead_code)]
pub(super) fn database_path(source: &AcpThroughputSource, id: &str) -> Option<PathBuf> {
    let id = uuid::Uuid::parse_str(id).ok()?;
    Some(source.conversations.join(format!("{id}.db")))
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use anyhow::Result;
    use pl_acp::session::{
        PromptCompleted, PromptOutcome, PromptStarted, PromptTextFingerprints,
        StatisticsObservation, SuccessfulPromptWindow,
    };
    use pl_studio_statistics::{Completeness, Evidence, HistoryQuery, Source};

    use crate::studio::runtime::acp_business::agy_telemetry::fixture::{
        self, FINISH, Fixture, START, TEXT,
    };
    use crate::studio::runtime::acp_business::resources::statistics::test_support::*;

    use super::*;
    use pl_studio_statistics::ledger::calls::AcpCostSessionOrigin;

    /// 一轮 prompt 的两条生成；第一条同时引用模型步与工具步。
    async fn two_generation_turn(fixture: &mut Fixture) {
        fixture.prompt(2, 100).await;
        fixture.step(4, 132, 3, &[0x0a, 2, 0x08, 102]).await;
        for (model, start, counters) in [
            (3, 101, &[0x10, 50, 0x20, 10, 0x28, 30][..]),
            (5, 105, &[0x10, 20, 0x28, 60]),
        ] {
            fixture
                .model_with_counters(model, start, start + 1, 40, counters)
                .await;
        }
        fixture
            .generation_with_counters(0, &[3, 4], 40, None, &[0x10, 50, 0x20, 10, 0x28, 30])
            .await;
        fixture
            .generation_with_counters(1, &[5], 40, None, &[0x10, 20, 0x28, 60])
            .await;
    }

    fn matched_text() -> PromptTextFingerprints {
        PromptTextFingerprints {
            last_user_text: fixture::fingerprint(TEXT),
            space_joined_text: None,
        }
    }

    fn started_at(sequence: u64, started_at: SystemTime) -> StatisticsObservation {
        StatisticsObservation::PromptStarted(PromptStarted {
            run: run(sequence),
            started_at,
            text: Some(matched_text()),
            model: Some(MODEL.into()),
            effort: None,
        })
    }

    fn completed_at(
        sequence: u64,
        started_at: SystemTime,
        finished_at: SystemTime,
    ) -> StatisticsObservation {
        StatisticsObservation::PromptCompleted(Box::new(PromptCompleted {
            run: run(sequence),
            started_at,
            text: Some(matched_text()),
            completed_at: finished_at,
            outcome: PromptOutcome::Succeeded,
            model: Some(MODEL.into()),
            effort: None,
            successful_prompt_window: Some(SuccessfulPromptWindow {
                started_at,
                finished_at,
                text: matched_text(),
            }),
            usage: None,
            cost: None,
        }))
    }

    #[tokio::test]
    async fn generations_book_before_the_terminal_without_touching_the_active_run() -> Result<()> {
        let mut fixture = Fixture::new().await;
        two_generation_turn(&mut fixture).await;
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        // 轮次 1 仍在进行：会话开始与活动期间只读增量。
        harness.observe(started_at(1, fixture::at(START)));
        let worker = tokio::spawn(measure(
            fixture.database.clone(),
            AntigravityArchive::Cli,
            harness.statistics.clone(),
            harness.cancellation.clone(),
        ));
        let settled = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let snapshot = harness.snapshot().await?;
                if snapshot.totals.measured.output_tokens.known == 80 {
                    return Ok::<_, anyhow::Error>(snapshot);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await??;
        // 生成完成即可入账，不等待成功终态；也没有整轮估算可叠加。
        assert_eq!(settled.totals.measured.output_tokens.known, 80);
        assert_eq!(settled.totals.known_internal_api_calls.known, 2);
        assert_eq!(settled.totals.acp_prompts.succeeded, 0);
        assert!(settled.last_completed.is_none());
        let speed = crate::TokenSpeed::from_snapshot(&settled);
        assert_eq!(speed.tokens_per_second, Some(40.0));
        assert_eq!(speed.evidence, Some(Evidence::Measured));
        assert_eq!(
            settled.totals.measured.output_tokens.completeness,
            Completeness::Complete
        );

        // 终态到达后有界补读；轮次保持自己的状态，估算不再叠加。
        harness.observe(completed_at(1, fixture::at(START), fixture::at(FINISH)));
        let snapshot = harness.snapshot().await?;
        assert_eq!(snapshot.totals.acp_prompts.succeeded, 1);
        assert_eq!(snapshot.totals.measured.output_tokens.known, 80);
        assert_eq!(
            snapshot.totals.estimated.output_tokens.completeness,
            Completeness::Unknown
        );

        let page = harness
            .service
            .query_history(harness.agent.clone(), HistoryQuery::default())
            .await?;
        let details: Vec<_> = page
            .items
            .iter()
            .filter(|item| {
                item.observation.unit == pl_studio_statistics::ObservationUnit::AcpGeneration
            })
            .collect();
        assert_eq!(details.len(), 2, "两条生成明细各自一行");
        assert!(
            details
                .iter()
                .all(|item| item.observation.source == Source::AgYLog
                    && item.observation.evidence == Evidence::Measured)
        );

        // 关闭封闭准入并收束在途任务，没有悬挂 worker。
        harness.cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(10), worker)
            .await
            .expect("the worker exits once the instance is cancelled")?;
        harness.close().await
    }

    #[tokio::test]
    async fn missing_input_settles_as_a_gap_without_losing_the_measured_rate() -> Result<()> {
        let mut fixture = Fixture::new().await;
        fixture.prompt(2, 100).await;
        fixture.model(3, 101, 102, 40).await;
        fixture.generation(0, &[3], 40).await;
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        harness.observe(completed_at(1, fixture::at(START), fixture::at(FINISH)));
        let mut subscription = harness
            .service
            .subscribe_agent_watch(harness.agent.clone())
            .await?;
        let worker = tokio::spawn(measure(
            fixture.database.clone(),
            AntigravityArchive::Cli,
            harness.statistics.clone(),
            harness.cancellation.clone(),
        ));
        let snapshot = wait_for(&mut subscription, |snapshot| {
            snapshot.health.measurement_unavailable
        })
        .await?;
        assert_eq!(snapshot.totals.known_internal_api_calls.known, 1);
        assert_eq!(
            snapshot.totals.measured.input_tokens.completeness,
            Completeness::Unknown
        );
        assert_eq!(
            crate::TokenSpeed::from_snapshot(&snapshot).tokens_per_second,
            Some(40.0)
        );
        harness.cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(10), worker).await??;
        drop(subscription);
        harness.close().await
    }

    #[tokio::test]
    async fn a_cancelled_worker_never_reads_the_log() -> Result<()> {
        let mut fixture = Fixture::new().await;
        two_generation_turn(&mut fixture).await;
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        harness.observe(started_at(1, fixture::at(START)));
        harness.cancellation.cancel();
        measure(
            fixture.database.clone(),
            AntigravityArchive::Cli,
            harness.statistics.clone(),
            harness.cancellation.clone(),
        )
        .await;
        let snapshot = harness.snapshot().await?;
        assert_eq!(
            snapshot.totals.measured.output_tokens.completeness,
            Completeness::Unknown,
            "a cancelled worker never reads the log"
        );
        assert!(!snapshot.health.statistics_gap);
        harness.close().await
    }
}
