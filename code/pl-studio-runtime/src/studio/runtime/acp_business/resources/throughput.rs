//! AGY 私有日志测量 worker：每个 ACP 执行实例一个有界请求队列（容量 32），串行读同一
//! 远端库。
//!
//! 只有统计服务已受理、成功且带 `SuccessfulPromptWindow` 的终态才进入队列；队满只标
//! 测量缺口、保留估算，不丢已受理终态。worker 受执行实例 cancellation 管理：关闭先停止
//! 准入，在途读取按 cleanup budget 收束；退出前把仍在队列里的申请逐条结算为缺口。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pl_acp::session::{Session, Snapshot, SuccessfulPromptWindow};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::super::agy_telemetry;
use super::AcpResources;
use super::statistics::{AcpStatistics, MeasurementRequest};
use crate::studio::runtime::acp_launch::{AcpThroughputSource, AntigravityArchive};

/// 每个执行实例待处理的测量申请上限；与统计租约保留的候选终态数同量级。
pub(super) const MEASUREMENT_QUEUE: usize = 32;

impl AcpResources {
    /// 远端会话建立后安装测量 worker：解析可识别的 AGY 库，再把队列交给适配器。
    /// 源不可识别（版本、名称或会话 id 不匹配）时不安装，估算保持原样且不算缺口。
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
        let (requests, pending) = mpsc::channel::<MeasurementRequest>(MEASUREMENT_QUEUE);
        let mut owned = self.owned.lock().await;
        if !statistics.retain_measurement_queue(requests) {
            return;
        }
        let cancellation = self.cancellation.clone();
        debug_assert!(
            owned.measurement_join.is_none(),
            "the measurement worker belongs to one preparation"
        );
        // Even a cancelled instance spawns the worker: it drains what was admitted before the
        // cancellation and settles every request instead of dropping it silently.
        owned.measurement_join = Some(tokio::spawn(measure(
            pending,
            database,
            source.archive,
            statistics,
            cancellation,
        )));
    }
}

/// 串行处理测量申请；取消后不再开始新的读取，队列里剩余的申请按缺口结算。
pub(super) async fn measure(
    mut pending: mpsc::Receiver<MeasurementRequest>,
    database: PathBuf,
    archive: AntigravityArchive,
    statistics: Arc<AcpStatistics>,
    cancellation: CancellationToken,
) {
    loop {
        let request = tokio::select! {
            biased;
            () = cancellation.cancelled() => break,
            request = pending.recv() => match request {
                Some(request) => request,
                None => break,
            },
        };
        let usage = read_usage(&database, archive, request.window, &cancellation).await;
        statistics.complete_measurement(request, usage);
    }
    while let Ok(request) = pending.try_recv() {
        statistics.complete_measurement(request, None);
    }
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

async fn read_usage(
    database: &Path,
    archive: AntigravityArchive,
    window: SuccessfulPromptWindow,
    cancellation: &CancellationToken,
) -> Option<agy_telemetry::TurnUsage> {
    use agy_telemetry::PromptMatch;

    let prompt = match archive {
        AntigravityArchive::Cli => PromptMatch::LastUserText(window.text.last_user_text),
        AntigravityArchive::Standalone => {
            PromptMatch::SpaceJoinedText(window.text.space_joined_text?)
        }
    };
    // Some releases commit the trajectory just after the protocol response.
    // Keep the opposite bound fixed across attempts so a new turn cannot enter
    // this lookup when the writer makes another commit.
    let mut previous = None;
    for delay in [0, 75, 150] {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => return None,
            () = tokio::time::sleep(Duration::from_millis(delay)) => {},
        }
        let current =
            agy_telemetry::read_turn(database, window.started_at, window.finished_at, prompt).await;
        if current.is_some() && current == previous {
            return current;
        }
        previous = current;
    }
    None
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use pl_acp::session::{PromptOutcome, PromptTextFingerprints};
    use pl_studio_statistics::{Completeness, Evidence, HistoryQuery, Source};
    use tokio::sync::mpsc;

    use crate::studio::runtime::acp_business::agy_telemetry::fixture::{
        self, FINISH, Fixture, START, TEXT,
    };

    use super::*;
    use crate::studio::runtime::acp_business::resources::statistics::test_support::*;
    use pl_studio_statistics::ledger::calls::AcpCostSessionOrigin;

    /// 一轮 prompt 的三次生成；第三次只读取缓存，第二次没有缓存写入。
    async fn three_step_turn(fixture: &mut Fixture) {
        fixture.prompt(2, 100).await;
        for (model, start, counters) in [
            (3, 101, &[0x10, 50, 0x20, 10, 0x28, 30][..]),
            (4, 103, &[0x10, 20, 0x28, 60]),
            (5, 105, &[0x28, 90]),
        ] {
            fixture
                .model_with_counters(model, start, start + 1, 40, counters)
                .await;
            fixture
                .generation_with_counters(
                    model - 1,
                    &[u8::try_from(model).unwrap()],
                    40,
                    None,
                    counters,
                )
                .await;
        }
    }

    /// 与合成日志当前轮次匹配的协议窗口。
    fn matched_window() -> SuccessfulPromptWindow {
        SuccessfulPromptWindow {
            started_at: fixture::at(START),
            finished_at: fixture::at(FINISH),
            text: PromptTextFingerprints {
                last_user_text: fixture::fingerprint(TEXT),
                space_joined_text: None,
            },
        }
    }

    #[tokio::test]
    async fn a_verified_turn_upgrades_its_terminal_without_touching_the_active_run() -> Result<()> {
        assert_terminal_upgrade(AntigravityArchive::Cli).await
    }

    #[tokio::test]
    async fn a_self_hosted_turn_upgrades_through_the_same_ledger() -> Result<()> {
        assert_terminal_upgrade(AntigravityArchive::Standalone).await
    }

    async fn assert_terminal_upgrade(archive: AntigravityArchive) -> Result<()> {
        let mut fixture = Fixture::new().await;
        three_step_turn(&mut fixture).await;
        let mut window = matched_window();
        if archive == AntigravityArchive::Standalone {
            // Standalone writes one joined block, not the CLI's final user item.
            // The last-user fingerprint stays unchanged so using the wrong
            // matcher would fail rather than passing the same fixture.
            let joined = format!("宿主上下文 {TEXT}");
            fixture.set_prompt_payload(2, &joined, &[&joined]).await;
            window.text.space_joined_text = Some(fixture::fingerprint(&joined));
        }
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        // Establish the empty baseline without starting the periodic observer.
        let feed = harness.service.subscribe_global().await;
        let baseline = feed.next().await?.expect("initial statistics baseline");
        assert_eq!(baseline.history_count, 0);
        feed.close().await?;
        harness.observe(completed(
            1,
            PromptOutcome::Succeeded,
            Some(2_000),
            Some((320, 2_000)),
        ));
        // 先等终态提交：订阅只对已有材料的 Agent 开放。
        harness.snapshot().await?;
        let mut subscription = harness
            .service
            .open_agent_statistics_feed(harness.agent.clone())
            .await?;
        // 下一轮已在前台运行时，上一轮的实测才到达。
        harness.observe(started(2));
        harness.observe(progress(2, 160, 1_000));
        wait_for(&mut subscription, |snapshot| {
            snapshot
                .active
                .as_ref()
                .is_some_and(|active| active.run_id == "7:2")
        })
        .await?;
        harness.observe(progress(2, 320, 2_000));
        wait_for(&mut subscription, |snapshot| {
            snapshot
                .active
                .as_ref()
                .is_some_and(|active| active.live_rate.is_some())
        })
        .await?;

        let (requests, pending) = mpsc::channel(MEASUREMENT_QUEUE);
        assert!(harness.statistics.retain_measurement_queue(requests));
        let worker = tokio::spawn(measure(
            pending,
            fixture.database.clone(),
            archive,
            harness.statistics.clone(),
            harness.cancellation.clone(),
        ));
        harness.statistics.request_measurement(run(1), window);
        let upgraded = wait_for(&mut subscription, |snapshot| {
            snapshot.last_completed.as_ref().is_some_and(|done| {
                done.record_id == record(1) && done.evidence == Evidence::Measured
            })
        })
        .await?;
        assert!(!upgraded.health.measurement_unavailable);
        let active = upgraded
            .active
            .as_ref()
            .expect("the next run stays in the foreground");
        assert_eq!(active.run_id, "7:2");
        assert_eq!(
            active.live_rate.as_ref().map(|rate| rate.interval_tokens),
            Some(40)
        );
        assert_eq!(upgraded.totals.measured.output_tokens.known, 120);
        let measured = &upgraded.totals.measured;
        assert_eq!(measured.input_tokens.known, 260);
        assert_eq!(measured.cache_read_tokens.known, 180);
        assert_eq!(measured.cache_write_tokens.known, 10);
        assert_eq!(measured.reasoning_tokens.known, 30);
        assert_eq!(
            upgraded.totals.estimated.output_tokens.completeness,
            Completeness::Unknown,
            "the estimate sample was replaced by the measurement"
        );
        assert_eq!(upgraded.totals.known_internal_api_calls.known, 3);
        let page = harness
            .service
            .query_history(harness.agent.clone(), HistoryQuery::default())
            .await?;
        let [item] = page.items.as_slice() else {
            panic!("expected one terminal, with its estimate replaced in place");
        };
        let row = &item.observation;
        assert_eq!(
            (row.source, row.evidence),
            (Source::AgYLog, Evidence::Measured)
        );
        assert_eq!(row.usage.output_tokens, Some(120));
        assert_eq!(row.usage.input_tokens, Some(260));
        assert_eq!(row.usage.cache_read_tokens, Some(180));
        assert_eq!(row.usage.cache_write_tokens, Some(10));
        assert_eq!(row.usage.reasoning_tokens, Some(30));
        assert_eq!(row.usage.total_tokens, Some(380));
        assert_eq!(row.timing.response_millis, Some(3_000));
        assert_eq!(row.timing.ttft_millis, None);
        assert_eq!(row.call_count, Some(3));

        // Settings opens a new feed and only reads the baseline. The measurement
        // is committed, but the periodic observer has not refreshed the projection.
        let feed = harness.service.subscribe_global().await;
        let baseline = feed.next().await?.expect("updated statistics baseline");
        let scope = feed.open_scope(
            &baseline.owner_epoch,
            &baseline.feed_id,
            baseline.delivery_sequence,
        )?;
        let page = scope.read_history(0, 10)?;
        let [sample] = page.items.as_slice() else {
            panic!("expected the upgraded prompt exactly once in global history");
        };
        let wire = serde_json::to_value(sample)?;
        assert_eq!(wire["callId"], row.record_id);
        assert_eq!(wire["source"], "agYLog");
        assert_eq!(wire["evidence"], "measured");
        assert_eq!(wire["unit"], "acpPrompt");
        assert_eq!(wire["callCount"], 3);
        assert_eq!(wire["usage"], serde_json::to_value(row.usage)?);
        assert!(sample.model_id.is_none() && sample.reported_model.is_none());
        feed.acknowledge(baseline.delivery_sequence)?;
        scope.close().await?;
        feed.close().await?;

        // 下一轮没有可验证的档案窗口，只标测量缺口、保留估算。
        harness.observe(completed(
            2,
            PromptOutcome::Succeeded,
            Some(2_000),
            Some((160, 2_000)),
        ));
        let snapshot = wait_for(&mut subscription, |snapshot| {
            snapshot.health.measurement_unavailable
                && snapshot
                    .last_completed
                    .as_ref()
                    .is_some_and(|done| done.record_id == record(2))
        })
        .await?;
        assert_eq!(snapshot.totals.measured.output_tokens.known, 120);
        assert_eq!(snapshot.totals.estimated.output_tokens.known, 40);
        assert!(!snapshot.health.statistics_gap);
        // 关闭先取消：worker 停止读取、结算在队列里的申请后退出，没有悬挂任务。
        harness.cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(10), worker)
            .await
            .expect("the worker exits once the instance is cancelled")?;
        harness.close().await
    }

    #[tokio::test]
    async fn a_cancelled_worker_settles_queued_requests_without_reading_the_log() -> Result<()> {
        let mut fixture = Fixture::new().await;
        three_step_turn(&mut fixture).await;
        let harness = harness(AcpCostSessionOrigin::Fresh).await;
        harness.observe(completed(
            1,
            PromptOutcome::Succeeded,
            Some(2_000),
            Some((320, 2_000)),
        ));
        let (requests, pending) = mpsc::channel(MEASUREMENT_QUEUE);
        assert!(harness.statistics.retain_measurement_queue(requests));
        harness
            .statistics
            .request_measurement(run(1), matched_window());
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        measure(
            pending,
            fixture.database.clone(),
            AntigravityArchive::Cli,
            harness.statistics.clone(),
            cancellation,
        )
        .await;
        let snapshot = harness.snapshot().await?;
        assert!(snapshot.health.measurement_unavailable);
        assert_eq!(
            snapshot.totals.measured.output_tokens.completeness,
            Completeness::Unknown,
            "a cancelled worker never reads the log"
        );
        assert_eq!(snapshot.totals.estimated.output_tokens.known, 80);
        assert_eq!(snapshot.totals.acp_prompts.succeeded, 1);
        assert!(!snapshot.health.statistics_gap);
        harness.close().await
    }
}
