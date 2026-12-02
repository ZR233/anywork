//! 统计服务的定向回归：Live 差分、终态提交可见性、隔离、冷查询、历史分页、准入屏障、
//! 无观察者不读库与订阅合并。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use pl_protocol::{AgentId, FirstOutputSource, SessionId, ThreadId};
use pl_studio_statistics::{
    AcpCostObservation, AcpMeasurement, AgentExecutionKey, AgentKey, AgentStatisticsSnapshot,
    AgentUsageTotals, Completeness, Evidence, HistoryQuery, LiveIgnoredReason, LiveObservation,
    LiveSampleOutcome, MeasurementWindow, ObservationUnit, Outcome, RunCorrelation, Source,
    StatisticsAdmissionError, StatisticsError, StatisticsGapKind, StatisticsInput, StatisticsPhase,
    TerminalObservation, TimingObservation, UsageCounters, UsageReportStatus,
};

use super::*;
use crate::studio::storage::calls::CallAgentKey;
use crate::studio::storage::write_behind::ThreadWriteBehindWriter;
use crate::{
    InferenceAccounting, InferenceBillingRecord, InferenceTiming, PricingOutcome,
    RuntimeCostAmount, UsageReport,
};

/// 目录 owner 的确定性替身：按 thread 解析成员身份，不激活任何资源。
#[derive(Default)]
struct FakeDirectory {
    members: Mutex<HashMap<String, ResolvedAgent>>,
    known: Mutex<HashSet<AgentKey>>,
}

impl FakeDirectory {
    /// 永久删除后目录不再认识该成员；读端由此区分 NotFound 与空快照。
    fn forget(&self, member: &Member) -> Result<()> {
        self.members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(member.thread_id.as_str());
        self.known
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&member.agent);
        Ok(())
    }
}

impl AgentDirectory for FakeDirectory {
    fn resolve(&self, thread_id: &str) -> Result<Option<ResolvedAgent>> {
        Ok(self
            .members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(thread_id)
            .cloned())
    }

    fn knows(&self, agent: &AgentKey) -> bool {
        self.known
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(agent)
    }
}

/// 一个目录成员：会话、成员与 thread 的字节都由 fixture 显式给出。
#[derive(Clone)]
struct Member {
    agent: AgentKey,
    thread_id: ThreadId,
    root_thread_id: ThreadId,
}

fn member(session: &str, agent: &str, thread: &str, root: &str) -> Member {
    Member {
        agent: AgentKey {
            session_id: SessionId::new(session).expect("session id"),
            agent_id: AgentId::new(agent).expect("agent id"),
        },
        thread_id: ThreadId::new(thread).expect("thread id"),
        root_thread_id: ThreadId::new(root).expect("root thread id"),
    }
}

impl Member {
    fn execution(&self, instance: &str) -> AgentExecutionKey {
        AgentExecutionKey {
            agent: self.agent.clone(),
            thread_id: self.thread_id.clone(),
            instance_id: instance.into(),
        }
    }

    fn storage_key(&self) -> CallAgentKey {
        CallAgentKey::new(self.agent.session_id.as_str(), self.agent.agent_id.as_str())
            .expect("storage identity")
    }
}

struct Fixture {
    service: StatisticsService,
    store: StudioStore,
    _directory: Arc<FakeDirectory>,
    _temp: tempfile::TempDir,
}

async fn fixture(members: &[Member]) -> Result<Fixture> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let directory = Arc::new(FakeDirectory::default());
    for member in members {
        directory
            .members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                member.thread_id.as_str().to_owned(),
                ResolvedAgent {
                    agent: member.agent.clone(),
                    root_thread_id: member.root_thread_id.clone(),
                },
            );
        directory
            .known
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(member.agent.clone());
    }
    let service = StatisticsService::with_directory(
        store.clone(),
        ProductEventBus::new(store.clone(), ThreadWriteBehindWriter::new(store.clone())),
        "statistics-test".into(),
        directory.clone(),
    );
    Ok(Fixture {
        service,
        store,
        _directory: directory,
        _temp: temp,
    })
}

impl Fixture {
    /// 关机编排的真实顺序：先封闭写入器，再让统计服务用最终水位结算。
    async fn close(self) -> Result<()> {
        self.store.calls().stop_best_effort();
        self.service.close().await?;
        self.store.close().await
    }
}

/// 等唯一 writer 处理到已受理水位；受理入口同步分配 ticket。
async fn settle(store: &StudioStore) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), async {
        while store.calls().processed_ticket() < store.calls().admitted_ticket() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    Ok(())
}

async fn next_snapshot(
    subscription: &mut AgentStatisticsSubscription,
) -> Result<Arc<AgentStatisticsSnapshot>> {
    match tokio::time::timeout(Duration::from_secs(10), subscription.next()).await?? {
        Some(AgentStatisticsEvent::Snapshot(snapshot)) => Ok(snapshot),
        Some(AgentStatisticsEvent::Deleted { .. }) => bail!("agent was deleted"),
        None => bail!("subscription ended"),
    }
}

async fn wait_for(
    subscription: &mut AgentStatisticsSubscription,
    ready: impl Fn(&AgentStatisticsSnapshot) -> bool,
) -> Result<Arc<AgentStatisticsSnapshot>> {
    loop {
        let snapshot = next_snapshot(subscription).await?;
        if ready(&snapshot) {
            return Ok(snapshot);
        }
    }
}

/// 等投影任务取走本实例的最新 Live 样本，样本之间因此不会互相合并。
async fn wait_drained(sink: &StatisticsSink) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while sink.lease().state().live.is_some() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("live sample drained");
    tokio::time::sleep(Duration::from_millis(2)).await;
}

fn terminal(record: &str, output_tokens: u64, response_millis: u64) -> TerminalObservation {
    TerminalObservation {
        record_id: record.into(),
        unit: ObservationUnit::AcpPrompt,
        source: Source::AcpTextEstimate,
        outcome: Outcome::Succeeded,
        completed_at: 1_700_000_000,
        purpose: None,
        account_id: Some("agy".into()),
        account_name: Some("Agy".into()),
        configured_model: Some("gemini".into()),
        sent_model: None,
        reported_model: None,
        effort: None,
        requested_service_tier: Some("notApplicable".into()),
        correlation: RunCorrelation {
            turn_id: None,
            run_id: Some("run-1".into()),
        },
        call_count: None,
        usage: UsageCounters {
            output_tokens: Some(output_tokens),
            ..Default::default()
        },
        timing: TimingObservation {
            response_millis: Some(response_millis),
            ..Default::default()
        },
        usage_status: UsageReportStatus::Partial,
        evidence: Evidence::Estimated,
        cost: None,
    }
}

fn live_at(
    instance: &str,
    sequence: u64,
    elapsed_ms: u64,
    output_tokens: u64,
    transport_attempt: u32,
) -> LiveObservation {
    LiveObservation {
        instance_id: instance.into(),
        run_id: "run-live".into(),
        turn_id: None,
        purpose: None,
        transport_attempt,
        source_sequence: sequence,
        elapsed_ms,
        output_tokens: Some(output_tokens),
        context_used_tokens: None,
        context_size_tokens: None,
        phase: StatisticsPhase::Running,
        usage_status: UsageReportStatus::Partial,
        evidence: Evidence::Estimated,
    }
}

fn cost(instance: &str, sequence: u64, amount: f64, first_report: bool) -> AcpCostObservation {
    AcpCostObservation {
        account_id: "agy".into(),
        external_session_id: "remote-1".into(),
        currency: "USD".into(),
        reported_amount: amount,
        first_report,
        instance_id: instance.into(),
        source_sequence: sequence,
        observed_at: 1_700_000_000 + i64::try_from(sequence).unwrap(),
    }
}

fn measurement(agent: &AgentKey, record: &str, output_tokens: u64) -> AcpMeasurement {
    AcpMeasurement {
        record_id: record.into(),
        run_id: "run-1".into(),
        window: MeasurementWindow {
            started_at_millis: 1,
            finished_at_millis: 2,
        },
        agent: agent.clone(),
        account_id: "agy".into(),
        conversation_id: "conversation-1".into(),
        prompt_index: 1,
        output_tokens,
        response_millis: 1_000,
        calls: 3,
    }
}

fn rate_is(active: &pl_studio_statistics::ActiveStatistics, tokens: u64, millis: u64) -> bool {
    active.live_rate.as_ref().is_some_and(|rate| {
        rate.interval_tokens == tokens
            && rate.interval_millis == millis
            && (rate.tokens_per_second - tokens as f64 * 1_000.0 / millis as f64).abs() < 1e-9
    })
}

#[tokio::test]
async fn live_samples_publish_the_differential_rate_and_end_with_the_execution() -> Result<()> {
    let member = member("session-a", "parent", "thread-parent", "thread-parent");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let sink = fixture.service.bind(member.execution("instance-1"));
    let mut subscription = fixture
        .service
        .subscribe_agent(member.agent.clone())
        .await?;
    let baseline = next_snapshot(&mut subscription).await?;
    assert!(baseline.active.is_none());
    assert_eq!(
        baseline.revision, 0,
        "an agent without material keeps revision 0"
    );

    // 12@1000：首个样本只建立基线。
    sink.try_submit(StatisticsInput::Live(live_at(
        "instance-1",
        1,
        1_000,
        12,
        1,
    )))?;
    let first = wait_for(&mut subscription, |snapshot| {
        snapshot
            .active
            .as_ref()
            .is_some_and(|active| active.source_sequence == 1)
    })
    .await?;
    assert!(first.active.as_ref().unwrap().live_rate.is_none());

    // 12@1500：累计没有增长，不沿用也没有推进基线。
    sink.try_submit(StatisticsInput::Live(live_at(
        "instance-1",
        2,
        1_500,
        12,
        1,
    )))?;
    wait_drained(&sink).await;
    tokio::time::sleep(agent_projection::LIVE_PUBLISH_INTERVAL * 2).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), subscription.next())
            .await
            .is_err(),
        "an ignored sample publishes nothing"
    );

    // 36@2000：Δ24 / Δ1000ms = 24 t/s。
    sink.try_submit(StatisticsInput::Live(live_at(
        "instance-1",
        3,
        2_000,
        36,
        1,
    )))?;
    let third = wait_for(&mut subscription, |snapshot| {
        snapshot
            .active
            .as_ref()
            .is_some_and(|active| active.source_sequence == 3)
    })
    .await?;
    assert!(rate_is(third.active.as_ref().unwrap(), 24, 1_000));
    assert_eq!(
        third.totals,
        AgentUsageTotals::default(),
        "live never accumulates"
    );
    assert!(!third.health.live_gap);

    // ExecutionEnded 立即结束前台状态；之后的全部输入被拒绝。
    sink.try_submit(StatisticsInput::ExecutionEnded)?;
    let ended = wait_for(&mut subscription, |snapshot| snapshot.active.is_none()).await?;
    assert!(ended.revision > third.revision);
    assert_eq!(
        sink.try_submit(StatisticsInput::Live(live_at(
            "instance-1",
            4,
            2_500,
            48,
            1
        ))),
        Err(StatisticsAdmissionError::Closed)
    );
    assert_eq!(
        sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
            "acp:gen:1",
            1,
            1
        )))),
        Err(StatisticsAdmissionError::Closed)
    );
    settle(&fixture.store).await?;
    let material = fixture
        .store
        .calls()
        .read_agent_material(&member.storage_key())
        .await?;
    assert!(!material.exists, "rejected inputs never reach the ledger");

    // 租约释放不结束订阅流；状态没有变化时不发布新帧。
    drop(sink);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), subscription.next())
            .await
            .is_err(),
        "an unchanged state publishes nothing"
    );
    fixture.close().await?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), subscription.next()).await??,
        None,
        "closing the service ends the stream"
    );
    Ok(())
}

#[tokio::test]
async fn live_reducer_drops_its_baseline_on_lag_attempt_change_and_stale_samples() -> Result<()> {
    let member = member("session-a", "parent", "thread-parent", "thread-parent");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let sink = fixture.service.bind(member.execution("instance-1"));
    let projection = &fixture.service.inner.projection;
    let observe = |sequence: u64, elapsed_ms: u64, output_tokens: u64, attempt: u32| {
        projection.observe_live(
            &member.agent,
            &live_at("instance-1", sequence, elapsed_ms, output_tokens, attempt),
        )
    };
    let active = || {
        projection
            .live_active(&member.agent)
            .as_ref()
            .cloned()
            .expect("foreground state")
    };
    let health = || {
        projection
            .current(&member.agent)
            .map(|(snapshot, _)| snapshot.health)
            .expect("bound slot")
    };

    assert_eq!(observe(1, 1_000, 12, 1), LiveSampleOutcome::Accepted);
    assert_eq!(
        observe(2, 1_500, 12, 1),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::NonMonotonic)
    );
    assert_eq!(observe(3, 2_000, 36, 1), LiveSampleOutcome::Accepted);
    assert!(rate_is(&active(), 24, 1_000));

    // lag：基线作废，最近有效速率保留；下一样本只重建基线，再下一样本重新差分。
    sink.mark_gap(StatisticsGapKind::LiveGap);
    assert!(rate_is(&active(), 24, 1_000));
    assert!(health().live_gap);
    assert_eq!(observe(4, 2_500, 48, 1), LiveSampleOutcome::Accepted);
    assert!(
        rate_is(&active(), 24, 1_000),
        "no baseline means no new rate"
    );
    assert_eq!(observe(5, 3_000, 96, 1), LiveSampleOutcome::Accepted);
    assert!(rate_is(&active(), 48, 500));

    // 换 attempt：新尝试不带上一尝试的基线，速率在下一样本到来前保持未知。
    assert_eq!(observe(6, 500, 10, 2), LiveSampleOutcome::Accepted);
    assert!(active().live_rate.is_none());
    assert_eq!(observe(7, 1_000, 20, 2), LiveSampleOutcome::Accepted);
    assert!(rate_is(&active(), 10, 500));

    // 被替换尝试的迟到样本不改变任何状态。
    assert_eq!(
        observe(4, 9_000, 5_000, 1),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::StaleSequence)
    );
    assert!(rate_is(&active(), 10, 500));
    assert_eq!(active().source_sequence, 7);
    // 其他 run 的终态不结束本尝试；同 run 的终态提交后，迟到样本不复活前台状态。
    let commit = |record: &str, run_id: &str, completed_at: i64| {
        let mut observation = terminal(record, 1, 1);
        observation.correlation.run_id = Some(run_id.into());
        observation.completed_at = completed_at;
        observation
    };
    sink.try_submit(StatisticsInput::Terminal(Box::new(commit(
        "acp:gen:other",
        "run-other",
        1_700_000_000,
    ))))?;
    settle(&fixture.store).await?;
    fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(
        observe(11, 4_000, 200, 2),
        LiveSampleOutcome::Accepted,
        "a terminal of another run does not end this attempt"
    );
    sink.try_submit(StatisticsInput::Terminal(Box::new(commit(
        "acp:gen:live",
        "run-live",
        1_700_000_001,
    ))))?;
    settle(&fixture.store).await?;
    fixture.service.query_agent(member.agent.clone()).await?;
    assert!(
        projection.live_active(&member.agent).is_none(),
        "the run's committed terminal ends its live state"
    );
    assert_eq!(
        observe(12, 5_000, 300, 2),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::ExecutionEnded),
        "a late sample of the finished run never revives the foreground"
    );

    // 结束后的迟到样本：明确忽略，不复活前台状态。
    let later_run = |sequence: u64, elapsed_ms: u64, output_tokens: u64| {
        let mut sample = live_at("instance-1", sequence, elapsed_ms, output_tokens, 3);
        sample.run_id = "run-after".into();
        sample
    };
    assert_eq!(
        projection.observe_live(&member.agent, &later_run(20, 100, 10)),
        LiveSampleOutcome::Accepted
    );
    sink.try_submit(StatisticsInput::ExecutionEnded)?;
    assert!(projection.live_active(&member.agent).is_none());
    assert_eq!(
        projection.observe_live(&member.agent, &later_run(21, 3_000, 100)),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::ExecutionEnded)
    );
    drop(sink);
    fixture.close().await
}

#[tokio::test]
async fn terminal_facts_commit_before_they_publish_and_replays_change_no_amount() -> Result<()> {
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let sink = fixture.service.bind(member.execution("instance-1"));

    // 存在但无数据：空快照，用量与费用未知而不是 0。
    let empty = fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(empty.revision, 0);
    assert_eq!(empty.totals, AgentUsageTotals::default());
    assert_eq!(
        empty.totals.estimated.output_tokens.completeness,
        Completeness::Unknown
    );
    assert!(empty.cost.currencies.is_empty());
    assert_eq!(empty.cost.observations_without_cost, 0);
    assert!(empty.last_completed.is_none());

    // 受理只入队：提交由唯一 writer 完成，读端在提交后看到材料。
    sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:gen:1",
        80,
        2_000,
    ))))?;
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert!(!snapshot.health.statistics_pending);
    assert!(!snapshot.health.statistics_gap);
    assert_eq!(snapshot.totals.acp_prompts.succeeded, 1);
    assert_eq!(snapshot.totals.estimated.output_tokens.known, 80);
    assert_eq!(
        snapshot.totals.estimated.output_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(
        snapshot.totals.estimated.input_tokens.completeness,
        Completeness::Unknown,
        "counters that were never reported stay unknown"
    );
    assert_eq!(
        snapshot.totals.measured.output_tokens.completeness,
        Completeness::Unknown
    );
    assert_eq!(
        snapshot.cost.observations_without_cost, 1,
        "an ACP prompt without a session report has no cost"
    );
    assert!(snapshot.cost.currencies.is_empty());
    let completed = snapshot.last_completed.as_ref().expect("last completed");
    assert_eq!(completed.record_id, "acp:gen:1");
    assert_eq!(completed.response_millis, Some(2_000));
    assert!((completed.tokens_per_second.unwrap() - 40.0).abs() < 1e-9);
    assert_eq!(completed.evidence, Evidence::Estimated);
    let committed_revision = snapshot.revision;

    // 对端累计费用：接管会话的首个报告是 baseline，之后的报告按累计差归属。
    sink.try_submit(StatisticsInput::AcpCost(cost("instance-1", 1, 1.5, true)))?;
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert!(
        snapshot.revision > committed_revision,
        "committed cost advances the revision"
    );
    assert_eq!(snapshot.cost.currencies.len(), 1);
    let usd = &snapshot.cost.currencies[0];
    assert_eq!(usd.currency, "USD");
    assert_eq!(usd.reported_acp_attributed, Some(0.0));
    assert_eq!(usd.reported_acp_lifetime, Some(1.5));
    assert_eq!(usd.completeness, Completeness::Partial);
    assert_eq!(
        fixture.service.query_cost(member.agent.clone()).await?,
        snapshot.cost
    );
    sink.try_submit(StatisticsInput::AcpCost(cost("instance-1", 2, 2.5, false)))?;
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    let usd = &snapshot.cost.currencies[0];
    assert_eq!(usd.reported_acp_attributed, Some(1.0));
    assert_eq!(usd.reported_acp_lifetime, Some(2.5));
    assert_eq!(usd.known_attributed_total, Some(1.0));
    let before_replay = snapshot.clone();

    // 同一事实重放：金额与材料不变，revision 只随可见状态（pending 往返）前进。
    sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:gen:1",
        80,
        2_000,
    ))))?;
    sink.try_submit(StatisticsInput::AcpCost(cost("instance-1", 3, 2.5, false)))?;
    settle(&fixture.store).await?;
    let replayed = fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(replayed.totals, before_replay.totals);
    assert_eq!(replayed.cost, before_replay.cost);
    assert_eq!(replayed.last_completed, before_replay.last_completed);
    assert_eq!(replayed.health, before_replay.health);
    assert!(replayed.revision > before_replay.revision);
    let again = fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(
        again.revision, replayed.revision,
        "an unchanged snapshot keeps its revision"
    );
    assert_eq!(
        fixture
            .service
            .query_history(member.agent.clone(), HistoryQuery::default())
            .await?
            .items
            .len(),
        1
    );

    // 同一 record 的不同事实：冲突成为缺口，已结算记录不被覆盖。
    sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:gen:1",
        999,
        2_000,
    ))))?;
    settle(&fixture.store).await?;
    let conflicted = fixture.service.query_agent(member.agent.clone()).await?;
    assert!(conflicted.health.statistics_gap);
    assert_eq!(conflicted.totals, before_replay.totals);
    assert_eq!(conflicted.last_completed, before_replay.last_completed);
    assert_eq!(
        fixture
            .service
            .query_history(member.agent.clone(), HistoryQuery::default())
            .await?
            .items
            .len(),
        1
    );
    assert!(fixture.store.calls().statistics_gap());

    drop(sink);
    fixture.close().await
}

#[tokio::test]
async fn agy_measurement_upgrades_the_estimated_terminal_in_place() -> Result<()> {
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let sink = fixture.service.bind(member.execution("instance-1"));
    sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:gen:1",
        80,
        2_000,
    ))))?;
    settle(&fixture.store).await?;
    sink.try_submit(StatisticsInput::AcpMeasurement(measurement(
        &member.agent,
        "acp:gen:1",
        120,
    )))?;
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(snapshot.totals.measured.output_tokens.known, 120);
    assert_eq!(
        snapshot.totals.measured.output_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(
        snapshot.totals.measured.input_tokens.completeness,
        Completeness::Unknown,
        "AGY never proves input tokens"
    );
    assert_eq!(
        snapshot.totals.estimated.output_tokens.completeness,
        Completeness::Unknown,
        "the estimate is replaced, not kept"
    );
    assert_eq!(snapshot.totals.known_internal_api_calls.known, 3);
    assert_eq!(snapshot.totals.acp_prompts.succeeded, 1);
    let completed = snapshot.last_completed.as_ref().unwrap();
    assert_eq!(completed.evidence, Evidence::Measured);
    assert_eq!(completed.source, Source::AgYLog);
    assert_eq!(completed.response_millis, Some(1_000));
    assert!(completed.ttft_millis.is_none());
    let page = fixture
        .service
        .query_history(member.agent.clone(), HistoryQuery::default())
        .await?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].observation.call_count, Some(3));
    assert_eq!(
        page.items[0].observation.usage_status,
        UsageReportStatus::Partial
    );

    // 另一执行实例没有保留的终态：补全被明确拒绝，估算保持不变。
    let other = fixture.service.bind(member.execution("instance-2"));
    assert!(matches!(
        other.try_submit(StatisticsInput::AcpMeasurement(measurement(
            &member.agent,
            "acp:gen:1",
            999
        ))),
        Err(StatisticsAdmissionError::Conflict { .. })
    ));
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(snapshot.totals.measured.output_tokens.known, 120);
    assert!(!snapshot.health.statistics_gap);

    // 绑定身份非法的租约从第一条输入起就拒绝。
    let invalid = fixture.service.bind(AgentExecutionKey {
        agent: member.agent.clone(),
        thread_id: member.thread_id.clone(),
        instance_id: " ".into(),
    });
    assert!(matches!(
        invalid.try_submit(StatisticsInput::Terminal(Box::new(terminal(
            "acp:gen:2",
            1,
            1
        )))),
        Err(StatisticsAdmissionError::Invalid { .. })
    ));
    // 另一实例的 Live 与费用报告不属于本租约。
    assert!(matches!(
        sink.try_submit(StatisticsInput::Live(live_at("instance-2", 1, 1, 1, 1))),
        Err(StatisticsAdmissionError::Invalid { .. })
    ));
    assert!(matches!(
        sink.try_submit(StatisticsInput::AcpCost(cost("instance-2", 9, 1.0, false))),
        Err(StatisticsAdmissionError::Invalid { .. })
    ));
    // Native 终态不能伪装成 ACP prompt 行。
    let mut native = terminal("native:1", 1, 1);
    native.unit = ObservationUnit::ApiAttempt;
    assert!(matches!(
        sink.try_submit(StatisticsInput::Terminal(Box::new(native))),
        Err(StatisticsAdmissionError::Invalid { .. })
    ));
    drop(sink);
    drop(other);
    drop(invalid);
    fixture.close().await
}

#[tokio::test]
async fn agents_with_distinct_identity_bytes_never_share_material() -> Result<()> {
    let parent = member("session-a", "parent", "thread-parent", "thread-parent");
    let child = member("session-a", "child", "thread-child", "thread-parent");
    let other = member("session-b", "other", "thread-other", "thread-other");
    let fixture = fixture(&[parent.clone(), child.clone(), other.clone()]).await?;
    let parent_sink = fixture.service.bind(parent.execution("instance-1"));
    let child_sink = fixture.service.bind(child.execution("instance-1"));
    let other_sink = fixture.service.bind(other.execution("instance-1"));
    parent_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:p:1", 10, 1_000,
    ))))?;
    child_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:c:1", 20, 2_000,
    ))))?;
    child_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:c:2", 30, 3_000,
    ))))?;
    other_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:o:1", 40, 4_000,
    ))))?;
    settle(&fixture.store).await?;

    let parent_snapshot = fixture.service.query_agent(parent.agent.clone()).await?;
    assert_eq!(
        parent_snapshot.totals.acp_prompts.succeeded, 1,
        "a child of the same session is not the parent"
    );
    assert_eq!(parent_snapshot.totals.estimated.output_tokens.known, 10);
    assert_eq!(
        parent_snapshot.last_completed.as_ref().unwrap().record_id,
        "acp:p:1"
    );
    let child_snapshot = fixture.service.query_agent(child.agent.clone()).await?;
    assert_eq!(child_snapshot.totals.acp_prompts.succeeded, 2);
    assert_eq!(child_snapshot.totals.estimated.output_tokens.known, 50);
    let other_snapshot = fixture.service.query_agent(other.agent.clone()).await?;
    assert_eq!(other_snapshot.totals.acp_prompts.succeeded, 1);
    assert_eq!(other_snapshot.totals.estimated.output_tokens.known, 40);
    assert_eq!(child_snapshot.agent, child.agent);
    for (member, expected) in [
        (&parent, "acp:p:1"),
        (&child, "acp:c:2"),
        (&other, "acp:o:1"),
    ] {
        let page = fixture
            .service
            .query_history(member.agent.clone(), HistoryQuery::default())
            .await?;
        assert_eq!(
            page.items.len(),
            if std::ptr::eq(member, &child) { 2 } else { 1 }
        );
        assert_eq!(page.items[0].observation.record_id, expected);
    }

    // 同会话里目录不认识、库里也没有的成员：NotFound，不是空快照。
    let ghost = member("session-a", "ghost", "thread-ghost", "thread-parent");
    for error in [
        fixture
            .service
            .query_agent(ghost.agent.clone())
            .await
            .map(|_| ()),
        fixture
            .service
            .query_cost(ghost.agent.clone())
            .await
            .map(|_| ()),
        fixture
            .service
            .query_history(ghost.agent.clone(), HistoryQuery::default())
            .await
            .map(|_| ()),
        fixture
            .service
            .subscribe_agent(ghost.agent.clone())
            .await
            .map(|_| ()),
    ] {
        assert!(
            matches!(error, Err(StatisticsQueryError::NotFound { .. })),
            "{error:?}"
        );
    }
    drop((parent_sink, child_sink, other_sink));
    fixture.close().await
}

#[tokio::test]
async fn history_pages_by_keyset_without_gaps_or_repeats_within_one_second() -> Result<()> {
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let sink = fixture.service.bind(member.execution("instance-1"));
    for index in 1..=5u64 {
        sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
            &format!("acp:gen:{index}"),
            index * 10,
            1_000,
        ))))?;
    }
    settle(&fixture.store).await?;
    let all = fixture
        .service
        .query_history(member.agent.clone(), HistoryQuery::default())
        .await?;
    assert_eq!(all.items.len(), 5);
    assert_eq!(all.next_cursor, None);
    assert!(
        all.items
            .iter()
            .all(|item| item.recorded_at == 1_700_000_000),
        "every record shares one second"
    );

    let mut seen = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = fixture
            .service
            .query_history(
                member.agent.clone(),
                HistoryQuery {
                    cursor: cursor.clone(),
                    limit: 2,
                },
            )
            .await?;
        pages += 1;
        seen.extend(
            page.items
                .iter()
                .map(|item| item.observation.record_id.clone()),
        );
        match &page.next_cursor {
            Some(next) => {
                assert_eq!(
                    page.next_cursor,
                    page.items.last().map(|item| item.cursor())
                );
                assert!(cursor.as_ref() != Some(next), "the cursor advances");
                cursor = Some(next.clone());
            }
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(
        seen,
        [
            "acp:gen:5",
            "acp:gen:4",
            "acp:gen:3",
            "acp:gen:2",
            "acp:gen:1"
        ]
        .map(str::to_owned)
    );
    assert_eq!(HistoryQuery::default().limit, 64);
    for limit in [0, 129] {
        assert!(matches!(
            fixture
                .service
                .query_history(
                    member.agent.clone(),
                    HistoryQuery {
                        cursor: None,
                        limit
                    }
                )
                .await,
            Err(StatisticsQueryError::History(
                StatisticsError::InvalidPageLimit
            ))
        ));
    }
    drop(sink);
    fixture.close().await
}

#[tokio::test]
async fn ended_deleted_and_closed_executions_reject_every_input() -> Result<()> {
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;

    // 永久删除：先撤销租约，再删除账本；已受理未提交的事实被墓碑丢弃，迟到写入不复活。
    let sink = fixture.service.bind(member.execution("instance-1"));
    sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:gen:1",
        80,
        2_000,
    ))))?;
    fixture.service.revoke_agent(&member.agent);
    fixture
        ._directory
        .forget(&member)
        .expect("fixture directory");
    fixture
        .store
        .calls()
        .delete_threads_and_agents(
            &[member.thread_id.as_str().to_owned()],
            &[member.storage_key()],
        )
        .await?;
    settle(&fixture.store).await?;
    for input in [
        StatisticsInput::Terminal(Box::new(terminal("acp:gen:2", 1, 1))),
        StatisticsInput::Live(live_at("instance-1", 1, 1, 1, 1)),
        StatisticsInput::AcpCost(cost("instance-1", 1, 1.0, false)),
    ] {
        assert_eq!(
            sink.try_submit(input),
            Err(StatisticsAdmissionError::Closed)
        );
    }
    assert!(
        !fixture
            .store
            .calls()
            .read_agent_material(&member.storage_key())
            .await?
            .exists,
        "the admitted terminal never landed"
    );
    // 删除之后的新绑定同样被墓碑拒绝。
    let rebound = fixture.service.bind(member.execution("instance-2"));
    assert_eq!(
        rebound.try_submit(StatisticsInput::Terminal(Box::new(terminal(
            "acp:gen:3",
            1,
            1
        )))),
        Err(StatisticsAdmissionError::Closed)
    );
    let subscription = fixture.service.subscribe_agent(member.agent.clone()).await;
    assert!(matches!(
        subscription,
        Err(StatisticsQueryError::NotFound { .. })
    ));

    // 服务关闭：读端与写端都明确返回 Closed，且不写账本。
    fixture.service.request_close();
    fixture.service.request_close();
    assert_eq!(
        rebound.try_submit(StatisticsInput::Terminal(Box::new(terminal(
            "acp:gen:4",
            1,
            1
        )))),
        Err(StatisticsAdmissionError::Closed)
    );
    assert!(matches!(
        fixture.service.query_agent(member.agent.clone()).await,
        Err(StatisticsQueryError::Closed)
    ));
    assert!(matches!(
        fixture.service.subscribe_agent(member.agent.clone()).await,
        Err(StatisticsQueryError::Closed)
    ));
    settle(&fixture.store).await?;
    drop((sink, rebound));
    fixture.close().await
}

#[tokio::test]
async fn writes_without_observers_never_read_the_database() -> Result<()> {
    let watched = member("session-a", "watched", "thread-1", "root-1");
    let unwatched = member("session-a", "unwatched", "thread-2", "root-2");
    let fixture = fixture(&[watched.clone(), unwatched.clone()]).await?;
    let watched_sink = fixture.service.bind(watched.execution("instance-1"));
    let unwatched_sink = fixture.service.bind(unwatched.execution("instance-1"));
    let reads = || fixture.service.inner.projection.reads();

    assert_eq!(reads(), 0);
    watched_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:w:1", 10, 1_000,
    ))))?;
    settle(&fixture.store).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        reads(),
        0,
        "admission and commit alone never scan the store"
    );

    // 冷查询只读一次，随后由槽提供；第二个 Agent 的写入不触发任何读取。
    let snapshot = fixture.service.query_agent(watched.agent.clone()).await?;
    assert_eq!(snapshot.totals.acp_prompts.succeeded, 1);
    assert_eq!(reads(), 1);
    let cached = fixture.service.query_agent(watched.agent.clone()).await?;
    assert_eq!(cached.revision, snapshot.revision);
    assert_eq!(reads(), 1);
    unwatched_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:u:1", 10, 1_000,
    ))))?;
    settle(&fixture.store).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(reads(), 1, "an unobserved agent only gets dirty");

    // 有观察者时：订阅基线读一次，提交后按 dirty 批读一次，并且只读被观察的 Agent。
    let mut subscription = fixture
        .service
        .subscribe_agent(watched.agent.clone())
        .await?;
    let baseline = next_snapshot(&mut subscription).await?;
    assert_eq!(baseline.totals.acp_prompts.succeeded, 1);
    assert_eq!(reads(), 2);
    watched_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:w:2", 20, 1_000,
    ))))?;
    unwatched_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:u:2", 20, 1_000,
    ))))?;
    let updated = wait_for(&mut subscription, |snapshot| {
        snapshot.totals.acp_prompts.succeeded == 2
    })
    .await?;
    assert_eq!(updated.totals.estimated.output_tokens.known, 30);
    assert!(!updated.health.statistics_pending);
    assert_eq!(
        reads(),
        3,
        "one refresh for the observed agent, none for the other"
    );

    drop((watched_sink, unwatched_sink));
    fixture.close().await
}

#[tokio::test]
async fn subscribers_register_before_the_baseline_and_merge_live_samples() -> Result<()> {
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let sink = fixture.service.bind(member.execution("instance-1"));
    let mut subscription = fixture
        .service
        .subscribe_agent(member.agent.clone())
        .await?;
    let baseline = next_snapshot(&mut subscription).await?;
    assert_eq!(baseline.totals.acp_prompts.succeeded, 0);

    // 快速连续终态：最终状态必达，revision 单调，不丢最后一条。
    for index in 1..=3u64 {
        sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
            &format!("acp:gen:{index}"),
            index * 10,
            1_000,
        ))))?;
    }
    settle(&fixture.store).await?;
    let mut revisions = vec![baseline.revision];
    let final_state = loop {
        let snapshot = next_snapshot(&mut subscription).await?;
        assert!(snapshot.revision > *revisions.last().unwrap());
        revisions.push(snapshot.revision);
        if snapshot.totals.acp_prompts.succeeded == 3 && !snapshot.health.statistics_pending {
            break snapshot;
        }
    };
    assert_eq!(final_state.totals.estimated.output_tokens.known, 60);
    assert_eq!(
        final_state.last_completed.as_ref().unwrap().record_id,
        "acp:gen:3"
    );

    // Live 中间值可合并：三条样本只交付最新的一条，速率按最后两条有效样本差分。
    for (sequence, elapsed_ms, output_tokens) in [(1, 100, 10), (2, 200, 20), (3, 300, 30)] {
        sink.try_submit(StatisticsInput::Live(live_at(
            "instance-1",
            sequence,
            elapsed_ms,
            output_tokens,
            1,
        )))?;
    }
    let live = wait_for(&mut subscription, |snapshot| {
        snapshot
            .active
            .as_ref()
            .is_some_and(|active| active.source_sequence == 3)
    })
    .await?;
    assert!(
        live.active.as_ref().unwrap().live_rate.is_none(),
        "a merged sample has no predecessor"
    );
    assert_eq!(live.active.as_ref().unwrap().elapsed_ms, 300);
    sink.try_submit(StatisticsInput::Live(live_at("instance-1", 4, 400, 50, 1)))?;
    let rated = wait_for(&mut subscription, |snapshot| {
        snapshot
            .active
            .as_ref()
            .is_some_and(|active| active.source_sequence == 4)
    })
    .await?;
    assert!(rate_is(rated.active.as_ref().unwrap(), 20, 100));
    assert_eq!(
        rated.totals, final_state.totals,
        "live never enters the committed totals"
    );
    drop(sink);
    fixture.close().await
}

/// 与存储层测试相同的原生回执：`OpaquePayload` 信封内是一条成功子尝试的结算。
fn native_event(attempt: &str, output: u64, amount: f64) -> Result<any_agent::model::ApiCallEvent> {
    use pl_model::completion::{InferenceAttemptMetadata, InferenceAttemptOutcome};
    let receipt = pl_model::runtime::ModelSubAttemptReceipt {
        turn_id: None,
        attempt_id: attempt.into(),
        logical_request_id: attempt.into(),
        generation: 0,
        retry: 0,
        provider_failure: None,
        message: None,
        billing: InferenceBillingRecord {
            attempt: Some(InferenceAttemptMetadata {
                logical_request_id: attempt.into(),
                core_attempt_id: attempt.into(),
                generation: 0,
                stage: pl_protocol::ProviderFailureStage::Stream,
                outcome: InferenceAttemptOutcome::Succeeded,
                usage_is_terminal: true,
            }),
            inference_id: pl_model::runtime::model_sub_attempt_id(attempt, 0),
            purpose: Some("turn".into()),
            account_id: "account".into(),
            account_display_name: Some("Account".into()),
            model_id: Some("model".into()),
            model_observation: None,
            effort: None,
            requested_service_tier: None,
            context_window: None,
            accounting: InferenceAccounting {
                usage: UsageReport {
                    input_tokens: Some(2),
                    output_tokens: Some(output),
                    cache_read_tokens: Some(0),
                    cache_write_tokens: Some(0),
                    reasoning_tokens: Some(0),
                    total_tokens: Some(output + 2),
                },
                pricing: PricingOutcome::Estimated {
                    cost: RuntimeCostAmount {
                        currency: "USD".into(),
                        amount,
                    },
                    cache_savings: None,
                },
                ..Default::default()
            },
            prompt_generation: None,
            prompt_cache_policy: None,
            prefix_changed_reason: None,
            orchestration: Default::default(),
            timing: Some(InferenceTiming {
                first_output_source: FirstOutputSource::Incremental,
                ttft_millis: Some(200),
                decode_millis: Some(800),
                response_millis: 1_000,
            }),
            recorded_at: 1_700_000_000,
        },
    };
    Ok(any_agent::model::ApiCallEvent {
        turn_id: None,
        attempt_id: attempt.into(),
        generation: 0,
        payload: any_agent::context::OpaquePayload::new(
            "pl.model.sub-attempt-settlement",
            2,
            serde_json::to_string(&receipt)?,
        )?,
    })
}

/// Native 回执走既有原生通道进入账本，身份随绑定进入累计；读端把它与 ACP 终态一样派生
/// 为 Terminal，费用只来自已保存的定价结果。
#[tokio::test]
async fn native_receipts_carry_the_bound_identity_into_the_agent_material() -> Result<()> {
    use any_agent::thread::ApiCallEventSink as _;
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let execution = member.execution("instance-1");
    let sink = fixture.service.bind(execution.clone());
    assert_eq!(sink.execution(), &execution);
    let native = sink.native_call_sink(Some("run-1".into()))?;
    let admitted_before = fixture.store.calls().admitted_ticket();
    native.publish(native_event("attempt-1", 40, 0.4)?);
    tokio::time::timeout(Duration::from_secs(60), async {
        while fixture.store.calls().admitted_ticket() <= admitted_before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    settle(&fixture.store).await?;

    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(snapshot.totals.native_api_attempts.succeeded, 1);
    assert_eq!(snapshot.totals.acp_prompts.succeeded, 0);
    assert_eq!(snapshot.totals.measured.input_tokens.known, 2);
    assert_eq!(snapshot.totals.measured.output_tokens.known, 40);
    assert_eq!(
        snapshot.totals.measured.output_tokens.completeness,
        Completeness::Complete
    );
    let completed = snapshot.last_completed.as_ref().expect("native terminal");
    assert_eq!(
        completed.record_id,
        pl_model::runtime::model_sub_attempt_id("attempt-1", 0)
    );
    assert_eq!(completed.source, Source::NativeApi);
    assert_eq!(completed.evidence, Evidence::Measured);
    assert_eq!(completed.response_millis, Some(1_000));
    assert_eq!(completed.ttft_millis, Some(200));
    assert!((completed.tokens_per_second.unwrap() - 40.0).abs() < 1e-9);
    let samples = fixture.store.calls().recent_performance_samples(10).await?;
    assert_eq!(
        crate::studio::thread_projection::usage_status(samples[0].usage_status),
        completed.usage_status,
        "the terminal keeps the writer's own usage status"
    );
    assert_eq!(samples[0].session_id.as_deref(), Some("session-a"));
    assert_eq!(samples[0].agent_id.as_deref(), Some("agent-1"));
    let usd = &snapshot.cost.currencies[0];
    assert_eq!(usd.currency, "USD");
    assert_eq!(usd.native_estimated, Some(0.4));
    assert_eq!(usd.known_attributed_total, Some(0.4));
    assert_eq!(usd.completeness, Completeness::Complete);
    assert_eq!(snapshot.cost.observations_without_cost, 0);
    assert!(!snapshot.health.statistics_pending);
    let page = fixture
        .service
        .query_history(member.agent.clone(), HistoryQuery::default())
        .await?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].kind,
        pl_studio_statistics::StatisticsRecordKind::Native
    );
    assert_eq!(
        page.items[0]
            .observation
            .cost
            .as_ref()
            .map(|cost| cost.amount),
        Some(Some(0.4))
    );
    assert_eq!(
        page.items[0].observation.correlation.run_id.as_deref(),
        Some("run-1")
    );

    // 服务关闭后不再交付原生入口。
    fixture.service.request_close();
    assert!(matches!(
        sink.native_call_sink(None),
        Err(StatisticsAdmissionError::Closed)
    ));
    drop(sink);
    fixture.close().await
}
