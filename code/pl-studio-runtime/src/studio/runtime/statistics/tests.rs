//! 统计服务的定向回归：Live 差分、终态提交可见性、隔离、冷查询、历史分页、准入屏障、
//! 无观察者不读库与订阅合并。

use pl_studio_protocol::run_capture::RunLedgerSource;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use pl_protocol::{AgentId, FirstOutputSource, SessionId, ThreadId};
use pl_studio_statistics::{
    AcpCostClassification, AcpCostCoverageScope, AcpCostInterval, AcpCostObservation,
    AcpCostSessionOrigin, AcpMeasurement, AcpRemoteSession, AgentExecutionKey, AgentKey,
    AgentStatisticsSnapshot, AgentUsageTotals, Completeness, CostCompleteness, CostEvidence,
    Currency, Decimal, Evidence, HistoryQuery, LiveIgnoredReason, LiveObservation,
    LiveSampleOutcome, MeasurementWindow, ObservationUnit, Outcome, ReportedCostKind,
    RunCorrelation, Source, StatisticsAdmissionError, StatisticsError, StatisticsGapKind,
    StatisticsInput, StatisticsPhase, TerminalObservation, TimingObservation, UsageCosts,
    UsageCounters, UsageReportStatus,
};

use super::*;
use crate::studio::storage::calls::CallAgentKey;
use crate::{InferenceAccounting, InferenceBillingRecord, InferenceTiming, UsageReport};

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

#[tokio::test]
async fn failed_thread_statistics_reads_keep_the_scope_and_retry_while_idle() -> Result<()> {
    use crate::studio::storage::calls::{CallIdentity, native_call_fixture};
    use any_agent::thread::ApiCallEventSink;

    let target = member("stats-session", "stats-agent", "stats-thread", "stats-root");
    let other = member("other-session", "other-agent", "other-thread", "other-root");
    let fixture = fixture(&[target.clone(), other.clone()]).await?;
    let thread = target.thread_id.as_str();
    let projection = &fixture.service.inner.projection;
    let mut unrelated = fixture
        .service
        .observe_thread(other.thread_id.as_str())?
        .context("known unrelated thread")?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while unrelated
            .next()
            .await
            .context("unrelated observation closed")?
            .usage
            .is_none()
        {}
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    let mut observation = {
        fixture
            .service
            .set_thread_read_control(thread, CallReadControl::Fail);
        fixture
            .service
            .observe_thread(thread)?
            .context("known target")?
    };
    let observed = tokio::time::timeout(Duration::from_secs(10), async {
        let mut failures = 0;
        loop {
            let frame = observation
                .next()
                .await
                .context("statistics observation ended")?;
            if frame.statistics.health.read_failed {
                assert!(
                    frame.usage.is_none(),
                    "a failed baseline must not present zero"
                );
                failures += 1;
            }
            if let Some(usage) = frame.usage {
                assert_eq!(usage.totals.inference_count, 0);
                assert!(failures > 0, "baseline failure must be observable");
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?;
    observed?;
    let reads_after_baseline = projection.reads();
    let calls = fixture.store.calls();
    let sink = calls.native_call_sink_for_agent(
        target.root_thread_id.as_str(),
        thread,
        None,
        Some(CallIdentity::new(
            target.storage_key(),
            "stats-test-instance",
        )?),
    );
    fixture
        .service
        .set_thread_read_control(thread, CallReadControl::Fail);
    sink.publish(native_call_fixture("after-baseline", 10, 0.25)?);
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut saw_failure = false;
        loop {
            let frame = observation
                .next()
                .await
                .context("statistics observation ended")?;
            if frame.statistics.health.read_failed {
                let usage = frame.usage.as_ref().context("last successful value")?;
                assert_eq!(usage.totals.inference_count, 0);
                assert_eq!(frame.statistics.committed_revision, 0);
                saw_failure = true;
            }
            if frame
                .usage
                .as_ref()
                .is_some_and(|usage| usage.totals.inference_count == 1)
            {
                assert!(!frame.statistics.health.read_failed);
                assert!(saw_failure, "the committed read failure must be observable");
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    assert_eq!(projection.reads() - reads_after_baseline, 2);
    drop(observation);
    drop(unrelated);
    fixture.close().await
}

#[tokio::test]
async fn paused_thread_read_does_not_hold_back_another_agents_ledger_or_live_rate() -> Result<()> {
    use crate::studio::storage::calls::{CallIdentity, native_call_fixture};
    use any_agent::thread::ApiCallEventSink;

    let a = member("session-a", "agent-a", "thread-a", "root-a");
    let b = member("session-b", "agent-b", "thread-b", "root-b");
    let fixture = fixture(&[a.clone(), b.clone()]).await?;
    let live = fixture.service.bind(b.execution("live-b"));
    let mut b_observer = fixture.service.subscribe_agent(b.agent.clone()).await?;
    let entered = CancellationToken::new();
    let resume = CancellationToken::new();
    let release = resume.clone().drop_guard();
    fixture.service.set_thread_read_control(
        a.thread_id.as_str(),
        CallReadControl::Pause {
            entered: entered.clone(),
            resume: resume.clone(),
        },
    );
    let mut a_observer = fixture
        .service
        .observe_thread(a.thread_id.as_str())?
        .context("A observer")?;
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        entered.cancelled().await;
        let calls = fixture.store.calls().native_call_sink_for_agent(
            b.root_thread_id.as_str(),
            b.thread_id.as_str(),
            None,
            Some(CallIdentity::new(b.storage_key(), "ledger-b")?),
        );
        calls.publish(native_call_fixture("b-while-a-paused", 10, 0.25)?);
        live.try_submit(StatisticsInput::Live(live_at("live-b", 1, 1_000, 10, 1)))?;
        wait_for(&mut b_observer, |frame| {
            frame.committed_revision > 0
                && frame
                    .active
                    .as_ref()
                    .is_some_and(|active| active.source_sequence == 1)
        })
        .await?;
        live.try_submit(StatisticsInput::Live(live_at("live-b", 2, 2_000, 26, 1)))?;
        wait_for(&mut b_observer, |frame| {
            frame
                .active
                .as_ref()
                .is_some_and(|active| rate_is(active, 16, 1_000))
        })
        .await?;
        assert!(!resume.is_cancelled());
        resume.cancel();
        while a_observer
            .next()
            .await
            .context("A observer closed")?
            .usage
            .is_none()
        {}
        assert_eq!(fixture.service.inner.projection.native_reads(), 1);
        Ok::<_, anyhow::Error>(())
    })
    .await;
    drop(release);
    drop(a_observer);
    drop(b_observer);
    let shutdown = fixture.close().await;
    result.context("B did not advance independently of the held A read")??;
    shutdown
}

#[tokio::test]
async fn ledger_commits_while_statistics_read_connections_are_occupied() -> Result<()> {
    use crate::studio::storage::calls::{CallIdentity, native_call_fixture};
    use any_agent::thread::ApiCallEventSink;

    let a = member("read-session-a", "agent-a", "read-thread-a", "root-a");
    let b = member("read-session-b", "agent-b", "read-thread-b", "root-b");
    let fixture = fixture(&[a.clone(), b.clone()]).await?;
    let resume = CancellationToken::new();
    let release = resume.clone().drop_guard();
    let mut entered = Vec::new();
    let mut observers = Vec::new();
    for member in [&a, &b] {
        let read_started = CancellationToken::new();
        fixture.service.set_thread_read_control(
            member.thread_id.as_str(),
            CallReadControl::Pause {
                entered: read_started.clone(),
                resume: resume.clone(),
            },
        );
        entered.push(read_started);
        observers.push(
            fixture
                .service
                .observe_thread(member.thread_id.as_str())?
                .context("Thread statistics observer")?,
        );
    }
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        for started in &entered {
            started.cancelled().await;
        }
        let calls = fixture.store.calls();
        let before = calls.admitted_ticket();
        let sink = calls.native_call_sink_for_agent(
            a.root_thread_id.as_str(),
            a.thread_id.as_str(),
            None,
            Some(CallIdentity::new(a.storage_key(), "writer-during-read")?),
        );
        sink.publish(native_call_fixture("durable-while-reads-held", 18, 0.5)?);
        settle_native(&fixture.store, before, 1).await?;
        let committed = calls.agent_progress(&a.storage_key()).committed_revision;
        assert!(committed > 0);
        assert!(!resume.is_cancelled());
        resume.cancel();
        loop {
            let frame = observers[0].next().await.context("A observer closed")?;
            if frame.statistics.committed_revision == committed {
                assert_eq!(
                    frame
                        .usage
                        .context("A committed usage")?
                        .totals
                        .inference_count,
                    1
                );
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;
    drop(release);
    drop(observers);
    let shutdown = fixture.close().await;
    result.context("ledger or statistics did not settle across held read transactions")??;
    shutdown
}

#[tokio::test]
async fn foreground_history_and_background_statistics_preserve_the_writers_connections()
-> Result<()> {
    use crate::studio::storage::calls::{CallIdentity, native_call_fixture};
    use any_agent::thread::ApiCallEventSink;

    let background = member("bg-session", "bg-agent", "bg-thread", "bg-root");
    let foreground = member("fg-session", "fg-agent", "fg-thread", "fg-root");
    let fixture = fixture(&[background.clone(), foreground.clone()]).await?;
    let calls = fixture.store.calls();
    let resume = CancellationToken::new();
    let release = resume.clone().drop_guard();
    let background_entered = CancellationToken::new();
    let foreground_entered = CancellationToken::new();
    fixture.service.set_thread_read_control(
        background.thread_id.as_str(),
        CallReadControl::Pause {
            entered: background_entered.clone(),
            resume: resume.clone(),
        },
    );
    calls.set_history_read_control(
        foreground.storage_key(),
        CallReadControl::Pause {
            entered: foreground_entered.clone(),
            resume: resume.clone(),
        },
    );
    let mut observer = fixture
        .service
        .observe_thread(background.thread_id.as_str())?
        .context("background observer")?;
    let query = || HistoryQuery {
        limit: 10,
        cursor: None,
    };
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        background_entered.cancelled().await;
        let read = fixture.service.query_history(foreground.agent.clone(), query());
        tokio::pin!(read);
        tokio::select! {
            result = &mut read => anyhow::bail!("foreground read finished before its SQL barrier: {}", result.is_ok()),
            () = foreground_entered.cancelled() => {}
        }
        let admitted_before = calls.admitted_ticket();
        for member in [&background, &foreground] {
            let sink = calls.native_call_sink_for_agent(
                member.root_thread_id.as_str(),
                member.thread_id.as_str(),
                None,
                Some(CallIdentity::new(member.storage_key(), "write-with-readers")?),
            );
            sink.publish(native_call_fixture(member.thread_id.as_str(), 10, 0.25)?);
        }
        settle_native(&fixture.store, admitted_before, 2).await?;
        let committed = calls.agent_progress(&background.storage_key()).committed_revision;
        assert!(committed > 0);
        assert!(calls.agent_progress(&foreground.storage_key()).committed_revision > 0);
        assert!(!resume.is_cancelled());
        resume.cancel();
        assert!(read.await?.items.is_empty(), "the held foreground cut stays unchanged");
        assert_eq!(fixture.service.query_history(foreground.agent.clone(), query()).await?.items.len(), 1);
        loop {
            let frame = observer.next().await.context("background observation closed")?;
            if frame.statistics.committed_revision == committed {
                assert_eq!(frame.usage.context("committed background usage")?.totals.inference_count, 1);
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    }).await;
    drop(release);
    drop(observer);
    let shutdown = fixture.close().await;
    result.context("foreground history, background statistics, and writer did not settle")??;
    shutdown
}

#[tokio::test]
async fn thread_usage_demand_ends_with_its_last_handle_and_rejects_retired_read() -> Result<()> {
    use crate::studio::storage::calls::{CallIdentity, native_call_fixture};
    use any_agent::thread::ApiCallEventSink;

    let target = member("scope-session", "scope-agent", "scope-thread", "scope-root");
    let fixture = fixture(std::slice::from_ref(&target)).await?;
    let id = target.thread_id.as_str();
    let projection = &fixture.service.inner.projection;
    let mut ordinary = fixture
        .service
        .subscribe_agent(target.agent.clone())
        .await?;
    let entered = CancellationToken::new();
    let resume = CancellationToken::new();
    let release = resume.clone().drop_guard();
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let mut first = fixture
            .service
            .observe_thread(id)?
            .context("initial Thread observer")?;
        while first
            .next()
            .await
            .context("initial Thread observer closed")?
            .usage
            .is_none()
        {}
        drop(first);
        let reads_before = projection.native_reads();
        let calls = fixture.store.calls().native_call_sink_for_agent(
            target.root_thread_id.as_str(),
            id,
            None,
            Some(CallIdentity::new(target.storage_key(), "scope-demand")?),
        );
        calls.publish(native_call_fixture("ordinary-only", 10, 0.25)?);
        let ordinary_frame = wait_for(&mut ordinary, |frame| frame.committed_revision > 0).await?;
        assert_eq!(projection.native_reads(), reads_before);
        fixture.service.set_thread_read_control(
            id,
            CallReadControl::Pause {
                entered: entered.clone(),
                resume: resume.clone(),
            },
        );
        let old = fixture
            .service
            .observe_thread(id)?
            .context("retiring Thread observer")?;
        entered.cancelled().await;
        drop(old);
        let mut reopened = fixture
            .service
            .observe_thread(id)?
            .context("reopened Thread observer")?;
        assert!(
            reopened
                .next()
                .await
                .context("reopened Thread baseline")?
                .usage
                .is_none()
        );
        resume.cancel();
        loop {
            let frame = reopened
                .next()
                .await
                .context("reopened Thread observer closed")?;
            if let Some(usage) = frame.usage {
                assert_eq!(usage.totals.inference_count, 1);
                assert_eq!(
                    frame.statistics.committed_revision,
                    ordinary_frame.committed_revision
                );
                break;
            }
        }
        assert_eq!(projection.native_reads(), reads_before + 2);
        Ok::<_, anyhow::Error>(())
    })
    .await;
    drop(release);
    drop(ordinary);
    let shutdown = fixture.close().await;
    result.context("Thread statistics demand lifecycle did not settle")??;
    shutdown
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

/// 校验原生回执同步受理的条数，并等待唯一 writer 处理完。
async fn settle_native(store: &StudioStore, admitted_before: u64, expected: u64) -> Result<()> {
    assert_eq!(store.calls().admitted_ticket(), admitted_before + expected);
    settle(store).await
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

/// 等低层转发任务与投影把 Live 状态推进到满足条件；只读内存投影，不建立任何订阅者。
async fn wait_live(
    fixture: &Fixture,
    agent: &AgentKey,
    ready: impl Fn(&pl_studio_statistics::ActiveStatistics) -> bool,
) -> Result<pl_studio_statistics::ActiveStatistics> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(active) = fixture.service.inner.projection.live_active(agent)
                && ready(&active)
            {
                return active;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .context("live state did not reach the expected sample")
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
        costs: UsageCosts::default(),
        acp_cost_scope: None,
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

fn cost(instance: &str, sequence: u64, amount: &str, first_report: bool) -> AcpCostObservation {
    AcpCostObservation {
        session: AcpRemoteSession {
            account_id: "agy".into(),
            external_session_id: "remote-1".into(),
        },
        currency: Currency::new("USD").unwrap(),
        reported_amount: Decimal::from_str_exact(amount).unwrap(),
        kind: ReportedCostKind::Actual,
        classification: AcpCostClassification {
            source: "verified fixture billing report".into(),
            basis: Some("account usage statement".into()),
            evidence: CostEvidence::ProviderConfirmed,
        },
        coverage_scope: AcpCostCoverageScope::LocalInterval(AcpCostInterval {
            start: 1,
            end: if first_report { 1 } else { 2 },
        }),
        origin: AcpCostSessionOrigin::Adopted,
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
        usage: UsageCounters {
            output_tokens: Some(output_tokens),
            ..UsageCounters::default()
        },
        response_millis: 1_000,
        calls: 3,
        reported_model: Some("gemini-4-neon".into()),
        costs: None,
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
async fn context_readings_survive_prompt_completion_and_ignore_old_executions() -> Result<()> {
    let member = member("session-a", "agent-a", "thread-a", "thread-a");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let old = fixture.service.bind(member.execution("old"));
    let reading = |source_sequence, used_tokens| {
        StatisticsInput::Context(pl_studio_statistics::ContextObservation {
            source_sequence,
            used_tokens,
            size_tokens: 200_000,
            observed_at: 1_700_000_000,
        })
    };
    old.try_submit(reading(1, 40_000))?;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert!(snapshot.active.is_none());
    assert_eq!(snapshot.context.as_ref().unwrap().used_tokens, "40000");
    assert_eq!(snapshot.totals, AgentUsageTotals::default());
    let mut feed = fixture
        .service
        .subscribe_agent(member.agent.clone())
        .await?;
    assert_eq!(next_snapshot(&mut feed).await?.context, snapshot.context);
    old.try_submit(reading(3, 50_000))?;
    old.try_submit(reading(2, 1))?;
    let snapshot = wait_for(&mut feed, |value| {
        value
            .context
            .as_ref()
            .is_some_and(|context| context.used_tokens == "50000")
    })
    .await?;
    assert_eq!(
        snapshot
            .context
            .as_ref()
            .unwrap()
            .previous_used_tokens
            .as_deref(),
        Some("40000")
    );
    old.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:old:1",
        1,
        1,
    ))))?;
    let settled = wait_for(&mut feed, |value| value.last_completed.is_some()).await?;
    assert_eq!(settled.context, snapshot.context);
    assert!(settled.active.is_none());
    let current = fixture.service.bind(member.execution("current"));
    wait_for(&mut feed, |value| value.context.is_none()).await?;
    current.try_submit(reading(1, u64::MAX))?;
    old.try_submit(reading(4, 999))?;
    let snapshot = wait_for(&mut feed, |value| value.context.is_some()).await?;
    let context = snapshot.context.as_ref().unwrap();
    assert_eq!(context.used_tokens, u64::MAX.to_string());
    assert_eq!(context.previous_used_tokens, None);
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn lag_from_a_replaced_execution_does_not_clear_the_current_baseline() -> Result<()> {
    let member = member("session-a", "parent", "thread-parent", "thread-parent");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let old = fixture.service.bind(member.execution("old"));
    let current = fixture.service.bind(member.execution("current"));
    let mut feed = fixture
        .service
        .subscribe_agent(member.agent.clone())
        .await?;
    current.try_submit(StatisticsInput::Live(live_at("current", 1, 1_000, 15, 1)))?;
    wait_for(&mut feed, |snapshot| {
        snapshot
            .active
            .as_ref()
            .is_some_and(|active| active.source_sequence == 1)
    })
    .await?;
    old.mark_gap(StatisticsGapKind::LiveGap);
    current.try_submit(StatisticsInput::Live(live_at("current", 2, 2_000, 45, 1)))?;
    let frame = wait_for(&mut feed, |snapshot| {
        snapshot
            .active
            .as_ref()
            .is_some_and(|active| active.source_sequence == 2)
    })
    .await?;
    assert!(!frame.health.live_gap);
    assert!(rate_is(frame.active.as_ref().unwrap(), 30, 1_000));
    current.try_submit(StatisticsInput::ExecutionEnded)?;
    wait_for(&mut feed, |snapshot| snapshot.active.is_none()).await?;
    old.mark_gap(StatisticsGapKind::LiveGap);
    assert!(
        !fixture
            .service
            .query_agent(member.agent.clone())
            .await?
            .health
            .live_gap
    );
    current.mark_gap(StatisticsGapKind::LiveGap);
    wait_for(&mut feed, |snapshot| snapshot.health.live_gap).await?;

    fixture.close().await?;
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
    assert!(empty.costs.actual.amounts.is_empty());
    assert_eq!(empty.costs.actual.coverage.unknown_records, 0);
    assert!(empty.last_completed.is_none());

    // 受理只入队：提交由唯一 writer 完成，读端在提交后看到材料。
    let mut settled_prompt = terminal("acp:gen:1", 80, 2_000);
    settled_prompt.acp_cost_scope = Some(pl_studio_statistics::AcpPromptCostScope {
        session: AcpRemoteSession {
            account_id: "agy".into(),
            external_session_id: "remote-1".into(),
        },
        interval: Some(AcpCostInterval { start: 1, end: 2 }),
    });
    sink.try_submit(StatisticsInput::Terminal(Box::new(settled_prompt.clone())))?;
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
        snapshot.costs.actual.coverage.unknown_records, 1,
        "an ACP prompt without a session report has no cost"
    );
    assert!(snapshot.costs.actual.amounts.is_empty());
    let completed = snapshot.last_completed.as_ref().expect("last completed");
    assert_eq!(completed.record_id, "acp:gen:1");
    assert_eq!(completed.response_millis, Some(2_000));
    assert!((completed.tokens_per_second.unwrap() - 40.0).abs() < 1e-9);
    assert_eq!(completed.evidence, Evidence::Estimated);
    let committed_revision = snapshot.revision;

    // 对端累计费用：接管会话的首个报告是 baseline，之后的报告按累计差归属。
    sink.try_submit(StatisticsInput::AcpCost(cost("instance-1", 1, "1.5", true)))?;
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert!(
        snapshot.revision > committed_revision,
        "committed cost advances the revision"
    );
    assert!(snapshot.costs.standard.amounts.is_empty());
    let actual = &snapshot.costs.actual;
    assert!(
        actual
            .amounts
            .iter()
            .all(|amount| amount.known_amount.is_zero())
    );
    assert!(actual.coverage.has_unresolved_reports);
    assert_eq!(
        fixture.service.query_cost(member.agent.clone()).await?,
        snapshot.costs
    );
    sink.try_submit(StatisticsInput::AcpCost(cost(
        "instance-1",
        2,
        "2.5",
        false,
    )))?;
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    let usd = &snapshot.costs.actual.amounts[0];
    assert_eq!(usd.currency.as_str(), "USD");
    assert_eq!(usd.confirmed_amount, Some(Decimal::ONE));
    assert_eq!(usd.known_amount, Decimal::ONE);
    assert_eq!(
        snapshot.costs.actual.completeness,
        CostCompleteness::Partial
    );
    let before_replay = snapshot.clone();

    // 同一事实重放：金额与材料不变，revision 只随可见状态（pending 往返）前进。
    sink.try_submit(StatisticsInput::Terminal(Box::new(settled_prompt)))?;
    sink.try_submit(StatisticsInput::AcpCost(cost(
        "instance-1",
        3,
        "2.5",
        false,
    )))?;
    settle(&fixture.store).await?;
    let replayed = fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(replayed.totals, before_replay.totals);
    assert_eq!(replayed.costs, before_replay.costs);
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
async fn same_second_acp_terminals_follow_numeric_run_order() -> Result<()> {
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let instance = "acp-instance";
    let agent = &member.agent;
    let sink = fixture.service.bind(member.execution(instance));
    let projection = &fixture.service.inner.projection;
    let submit_terminal = |sequence: u64| {
        let record_id = format!("acp:{instance}:{sequence}");
        let mut observation = terminal(&record_id, sequence, 1_000);
        observation.correlation.run_id = Some(format!("7:{sequence}"));
        sink.try_submit(StatisticsInput::Terminal(Box::new(observation)))
    };
    let observe = |sequence: u64, run: u64| {
        let mut sample = live_at(instance, sequence, 1_000, 20, 1);
        sample.run_id = format!("7:{run}");
        projection.observe_live(agent, &sample)
    };

    assert_eq!(observe(1, 10), LiveSampleOutcome::Accepted);
    submit_terminal(9)?;
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(agent.clone()).await?;
    assert_eq!(
        snapshot
            .active
            .as_ref()
            .map(|active| active.run_id.as_str()),
        Some("7:10")
    );

    // A 已经读到 9，停在发布前。写入器提交 10 后启动订阅 B；B 只能在 A 发布后读库。
    let snapshot = {
        let mut subscribing = Box::pin(fixture.service.subscribe_agent(agent.clone()));
        let read_nine = async {
            let material = projection.read_material(agent).await?;
            assert_eq!(
                material.completed.as_ref().unwrap().observation.record_id,
                "acp:acp-instance:9"
            );
            submit_terminal(10)?;
            settle(&fixture.store).await?;
            let reads = projection.reads();
            assert!(futures::poll!(&mut subscribing).is_pending());
            assert_eq!(
                projection.reads(),
                reads,
                "subscription started a second read before publication"
            );
            Ok(material)
        };
        projection.refresh_with(agent, read_nine).await?;
        let mut subscription = subscribing.await?;
        next_snapshot(&mut subscription).await?
    };
    assert_eq!(snapshot.totals.acp_prompts.succeeded, 2);
    assert_eq!(snapshot.totals.estimated.output_tokens.known, 19);
    assert_eq!(
        snapshot.last_completed.as_ref().unwrap().record_id,
        "acp:acp-instance:10"
    );
    assert!(snapshot.active.is_none());
    assert_eq!(
        observe(2, 9),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::ExecutionEnded)
    );
    assert_eq!(
        observe(3, 10),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::ExecutionEnded)
    );
    assert_eq!(observe(4, 11), LiveSampleOutcome::Accepted);

    let mut older_measurement = measurement(agent, "acp:acp-instance:9", 120);
    older_measurement.run_id = "7:9".into();
    sink.try_submit(StatisticsInput::AcpMeasurement(older_measurement))?;
    settle(&fixture.store).await?;
    let snapshot = fixture.service.query_agent(agent.clone()).await?;
    assert_eq!(
        snapshot.last_completed.as_ref().unwrap().record_id,
        "acp:acp-instance:10"
    );
    assert_eq!(
        snapshot
            .active
            .as_ref()
            .map(|active| active.run_id.as_str()),
        Some("7:11")
    );

    let history = fixture
        .service
        .query_history(agent.clone(), HistoryQuery::default())
        .await?;
    assert_eq!(history.items.len(), 2);
    assert_eq!(history.items[0].recorded_at, history.items[1].recorded_at);
    assert_eq!(history.items[0].observation.record_id, "acp:acp-instance:9");
    assert_eq!(history.items[0].observation.evidence, Evidence::Measured);
    assert_eq!(
        history.items[1].observation.record_id,
        "acp:acp-instance:10"
    );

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
        page.items[0].observation.reported_model.as_deref(),
        Some("gemini-4-neon")
    );
    assert_eq!(page.items[0].observation.sent_model, None);
    fixture.service.global().initialize_projection().await;
    let global = fixture.service.global().snapshot().await;
    let [sample] = global.history.as_slice() else {
        panic!(
            "expected one global history record, got {:?}",
            global.history
        );
    };
    assert_eq!(sample.reported_model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(sample.model_id, None);
    assert_eq!(sample.sent_model, None);
    let [summary] = global.summaries.as_slice() else {
        panic!("expected measured AGY summary, got {:?}", global.summaries);
    };
    assert_eq!(
        (&*summary.account_id, &*summary.model_id),
        ("agy", "gemini-4-neon")
    );
    assert_eq!(summary.sample_count, 1);
    assert_eq!(summary.completion_tokens, 120);
    assert_eq!(summary.total_response_millis, 1_000);
    assert_eq!(summary.tokens_per_second, 120.0);
    assert!(
        fixture
            .service
            .global()
            .model_summary("agy", "gemini-4-neon")
            .await
            .is_none()
    );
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
        sink.try_submit(StatisticsInput::AcpCost(cost(
            "instance-2",
            9,
            "1.0",
            false
        ))),
        Err(StatisticsAdmissionError::Invalid { .. })
    ));
    // Native 终态不能伪装成 ACP prompt 行。
    let mut native = terminal("native:1", 1, 1);
    native.unit = ObservationUnit::ApiAttempt;
    assert!(matches!(
        sink.try_submit(StatisticsInput::Terminal(Box::new(native))),
        Err(StatisticsAdmissionError::Invalid { .. })
    ));
    // A cancelled prompt is not retained for measurement and never becomes a speed sample.
    let mut cancelled = terminal("acp:cancelled", 90, 2_000);
    cancelled.outcome = Outcome::Cancelled;
    sink.try_submit(StatisticsInput::Terminal(Box::new(cancelled)))?;
    settle(&fixture.store).await?;
    let mut cancelled_measurement = measurement(&member.agent, "acp:cancelled", 500);
    cancelled_measurement.prompt_index = 2;
    assert!(matches!(
        sink.try_submit(StatisticsInput::AcpMeasurement(cancelled_measurement)),
        Err(StatisticsAdmissionError::Conflict { .. })
    ));
    settle(&fixture.store).await?;
    fixture.service.global().initialize_projection().await;
    let after_cancel = fixture.service.global().snapshot().await;
    assert_eq!(after_cancel.history.len(), 1);
    assert_eq!(after_cancel.summaries[0].sample_count, 1);
    assert_eq!(after_cancel.summaries[0].completion_tokens, 120);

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
    use any_agent::thread::ApiCallEventSink as _;
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;

    // 永久删除：先撤销租约，再删除账本；已受理未提交的事实被墓碑丢弃，迟到写入不复活。
    let sink = fixture.service.bind(member.execution("instance-1"));
    sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:gen:1",
        80,
        2_000,
    ))))?;
    // 删除前已交付的原生入口在删除后同样被墓碑拒绝：迟到回执不落账、不复活数据。
    let native = sink.native_call_sink(Some("run-late".into()))?;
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
    let admitted = fixture.store.calls().admitted_ticket();
    native.publish(native_event("attempt-late", 5, "0.5")?);
    assert_eq!(fixture.store.calls().admitted_ticket(), admitted);
    for input in [
        StatisticsInput::Terminal(Box::new(terminal("acp:gen:2", 1, 1))),
        StatisticsInput::Live(live_at("instance-1", 1, 1, 1, 1)),
        StatisticsInput::AcpCost(cost("instance-1", 1, "1.0", false)),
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
        "neither the admitted terminal nor the late native receipt landed"
    );
    assert_eq!(
        fixture
            .store
            .calls()
            .read_page(
                member.thread_id.as_str(),
                "run-late",
                None,
                &mut Default::default()
            )
            .await?
            .len(),
        0,
        "the late native receipt of a deleted thread never reaches the ledger"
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

/// 永久删除入口使用的屏障：按目录把 thread 解析成 Agent，撤销其全部租约并向订阅者发布
/// `Deleted`，返回的归属键去重后交给 `CallsStore::delete_threads_and_agents`；目录不认识的
/// thread 不产生 Agent，只随 thread 删除。
#[tokio::test]
async fn revoke_threads_resolves_each_agent_once_and_publishes_deleted() -> Result<()> {
    let first = member("session-a", "agent-1", "thread-1", "root-1");
    let sibling = member("session-a", "agent-1", "thread-2", "root-1");
    let unrelated = member("session-a", "agent-2", "thread-3", "root-1");
    let fixture = fixture(&[first.clone(), sibling.clone(), unrelated.clone()]).await?;
    let revoked = fixture.service.bind(first.execution("instance-1"));
    let sibling_revoked = fixture.service.bind(sibling.execution("instance-2"));
    let kept = fixture.service.bind(unrelated.execution("instance-3"));
    let mut subscription = fixture.service.subscribe_agent(first.agent.clone()).await?;
    let mut sibling_subscription = fixture.service.subscribe_agent(first.agent.clone()).await?;
    next_snapshot(&mut subscription).await?;
    next_snapshot(&mut sibling_subscription).await?;
    let mut kept_subscription = fixture
        .service
        .subscribe_agent(unrelated.agent.clone())
        .await?;
    next_snapshot(&mut kept_subscription).await?;

    let keys = fixture.service.revoke_threads(&[
        first.thread_id.as_str().to_owned(),
        sibling.thread_id.as_str().to_owned(),
        "unknown-thread".to_owned(),
        first.thread_id.as_str().to_owned(),
    ]);
    assert_eq!(keys, vec![first.storage_key()], "one storage key per agent");
    for subscription in [&mut subscription, &mut sibling_subscription] {
        assert!(matches!(
            subscription.next().await?,
            Some(AgentStatisticsEvent::Deleted { ref agent, revision }) if *agent == first.agent && revision > 0
        ));
        assert!(
            subscription.next().await?.is_none(),
            "Deleted ends the stream"
        );
    }
    let live = || StatisticsInput::Live(live_at("instance-1", 1, 1, 1, 1));
    assert_eq!(
        revoked.try_submit(live()),
        Err(StatisticsAdmissionError::Closed),
        "every lease of the revoked agent rejects input"
    );
    assert_eq!(
        sibling_revoked.try_submit(live()),
        Err(StatisticsAdmissionError::Closed)
    );
    // 调用方契约：revoke 在前，再由唯一 writer 登记墓碑并删除账本行；两步之后的新绑定
    // 同样被拒绝，迟到写入不复活数据。
    fixture
        .store
        .calls()
        .delete_threads_and_agents(
            &[
                first.thread_id.as_str().to_owned(),
                sibling.thread_id.as_str().to_owned(),
            ],
            &keys,
        )
        .await?;
    assert_eq!(
        fixture
            .service
            .bind(first.execution("instance-4"))
            .try_submit(StatisticsInput::Live(live_at("instance-4", 1, 1, 1, 1))),
        Err(StatisticsAdmissionError::Closed),
        "a late rebind cannot revive the deleted agent"
    );
    kept.try_submit(StatisticsInput::Live(live_at("instance-3", 1, 1, 1, 1)))
        .expect("the unrelated agent keeps its lease");
    drop((revoked, sibling_revoked, kept, kept_subscription));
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
    let mut other = fixture
        .service
        .subscribe_agent(unwatched.agent.clone())
        .await?;
    let _ = next_snapshot(&mut other).await?;
    assert_eq!(reads(), 3);
    watched_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
        "acp:w:2", 20, 1_000,
    ))))?;
    let updated = wait_for(&mut subscription, |snapshot| {
        snapshot.totals.acp_prompts.succeeded == 2 && !snapshot.health.statistics_pending
    })
    .await?;
    assert_eq!(updated.totals.estimated.output_tokens.known, 30);
    assert_eq!(
        fixture
            .service
            .query_agent(unwatched.agent.clone())
            .await?
            .totals
            .acp_prompts
            .succeeded,
        1
    );
    assert_eq!(reads(), 4, "only the changed Agent's material is read");

    let other_baseline = fixture.service.query_agent(unwatched.agent.clone()).await?;
    let mut current = updated;
    let mut output = 30;
    // Keep both receivers registered while publishing separately committed updates.
    // Vary the values deterministically, including a reported zero.
    for index in 0..100 {
        let tokens = (index * 31 + 25) % 121;
        output += tokens;
        watched_sink.try_submit(StatisticsInput::Terminal(Box::new(terminal(
            &format!("acp:watched:{index}"),
            tokens,
            1_000,
        ))))?;
        let next = wait_for(&mut subscription, |snapshot| {
            snapshot.totals.acp_prompts.succeeded == index + 3
                && !snapshot.health.statistics_pending
        })
        .await?;
        assert!(next.committed_revision > current.committed_revision);
        assert_eq!(next.totals.estimated.output_tokens.known, output);
        current = next;
    }
    assert_eq!(
        reads(),
        104,
        "each relevant commit used one existing observation"
    );
    assert_eq!(
        fixture.service.query_agent(unwatched.agent.clone()).await?,
        other_baseline,
        "unrelated consumers keep exactly the same material and revision"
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
fn native_event(
    attempt: &str,
    output: u64,
    amount: &str,
) -> Result<any_agent::model::ApiCallEvent> {
    native_generation_event(attempt, 0, output, amount)
}

/// 同一 domain 请求的第 `generation` 次传输尝试的结算；账本身份是 `attempt + generation`。
fn native_generation_event(
    attempt: &str,
    generation: u32,
    output: u64,
    amount: &str,
) -> Result<any_agent::model::ApiCallEvent> {
    use pl_model::completion::{InferenceAttemptMetadata, InferenceAttemptOutcome};
    let receipt = pl_model::runtime::ModelSubAttemptReceipt {
        turn_id: None,
        attempt_id: attempt.into(),
        logical_request_id: attempt.into(),
        generation,
        retry: 0,
        provider_failure: None,
        message: None,
        billing: InferenceBillingRecord {
            attempt: Some(InferenceAttemptMetadata {
                logical_request_id: attempt.into(),
                core_attempt_id: attempt.into(),
                generation,
                stage: pl_protocol::ProviderFailureStage::Stream,
                outcome: InferenceAttemptOutcome::Succeeded,
                usage_is_terminal: true,
            }),
            inference_id: pl_model::runtime::model_sub_attempt_id(attempt, generation),
            purpose: Some("turn".into()),
            account_id: "account".into(),
            account_display_name: Some("Account".into()),
            model_id: Some("model".into()),
            model_observation: None,
            effort: None,
            requested_service_tier: None,
            context_window: None,
            billing_context: None,
            legacy_accounting: None,
            accounting: InferenceAccounting {
                usage: UsageReport {
                    input_tokens: Some(2),
                    output_tokens: Some(output),
                    cache_read_tokens: Some(0),
                    cache_write_tokens: Some(0),
                    reasoning_tokens: Some(0),
                    total_tokens: Some(output + 2),
                },
                costs: crate::test_support::estimated_usd(amount),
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
        generation,
        payload: any_agent::context::OpaquePayload::new(
            "pl.model.sub-attempt-settlement",
            pl_model::runtime::SETTLEMENT_VERSION,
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
    native.publish(native_event("attempt-1", 40, "0.4")?);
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
    let usd = &snapshot.costs.standard.amounts[0];
    assert_eq!(usd.currency.as_str(), "USD");
    assert_eq!(usd.estimated_amount, Some(Decimal::from_str_exact("0.4")?));
    assert_eq!(usd.known_amount, Decimal::from_str_exact("0.4")?);
    assert_eq!(
        snapshot.costs.standard.completeness,
        CostCompleteness::Complete
    );
    assert_eq!(snapshot.costs.standard.coverage.unknown_records, 0);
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
        page.items[0].observation.costs.standard,
        crate::test_support::estimated_usd("0.4").standard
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

/// 同一 domain 请求的两次传输尝试是两条独立账本行，身份列随绑定进入账本；相同回执重放只
/// 结算一次，内容冲突的回执标记统计缺口且不覆盖已落库的金额。
#[tokio::test]
async fn native_transport_attempts_have_independent_rows_and_settle_once() -> Result<()> {
    use any_agent::thread::ApiCallEventSink as _;
    use pl_studio_statistics::StatisticsRecordKind;
    let stranger = member("session-a", "agent-2", "thread-2", "root-1");
    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let sink = fixture.service.bind(member.execution("instance-1"));
    let native = sink.native_call_sink(Some("run-1".into()))?;
    let admitted = fixture.store.calls().admitted_ticket();
    native.publish(native_generation_event("attempt-1", 0, 40, "0.4")?);
    native.publish(native_generation_event("attempt-1", 1, 48, "0.5")?);
    for _ in 0..100 {
        native.publish(native_generation_event("attempt-1", 0, 40, "0.4")?);
    }
    native.publish(native_generation_event("attempt-1", 1, 48, "9.9")?);
    settle_native(&fixture.store, admitted, 103).await?;
    assert_eq!(
        fixture.store.calls().admitted_ticket(),
        admitted + 103,
        "every receipt and replay is admitted; the writer deduplicates by inference identity"
    );

    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert_eq!(snapshot.totals.native_api_attempts.succeeded, 2);
    assert_eq!(snapshot.totals.measured.output_tokens.known, 88);
    assert_eq!(
        snapshot.totals.measured.output_tokens.completeness,
        Completeness::Complete
    );
    let usd = &snapshot.costs.standard.amounts[0];
    assert_eq!(usd.estimated_amount, Some(Decimal::from_str_exact("0.9")?));
    assert_eq!(usd.known_amount, Decimal::from_str_exact("0.9")?);
    assert_eq!(
        snapshot.costs.standard.completeness,
        CostCompleteness::Complete
    );
    // 账本级缺口也归属发生冲突的 Agent，并保留原先结算的金额。
    assert!(
        fixture.store.calls().statistics_gap(),
        "a conflicting receipt is a gap, never a silent overwrite"
    );
    assert!(snapshot.health.statistics_gap);
    let completed = snapshot.last_completed.as_ref().expect("native terminal");
    assert_eq!(
        completed.record_id,
        pl_model::runtime::model_sub_attempt_id("attempt-1", 1)
    );

    let material = fixture
        .store
        .calls()
        .read_agent_material(&member.storage_key())
        .await?;
    assert!(material.exists);
    let latest = material.completed.as_ref().expect("ledger row");
    assert_eq!(latest.kind, StatisticsRecordKind::Native);
    assert_eq!(latest.instance_id.as_deref(), Some("instance-1"));
    let rows = fixture
        .store
        .calls()
        .read_agent_history(&member.storage_key(), None, 10)
        .await?;
    let mut record_ids = rows
        .iter()
        .map(|row| row.observation.record_id.clone())
        .collect::<Vec<_>>();
    record_ids.sort();
    assert_eq!(
        record_ids,
        [
            pl_model::runtime::model_sub_attempt_id("attempt-1", 0),
            pl_model::runtime::model_sub_attempt_id("attempt-1", 1),
        ],
        "two transport attempts are two ledger rows and replays add none"
    );
    assert!(rows.iter().all(|row| {
        row.kind == StatisticsRecordKind::Native
            && row.observation.correlation.run_id.as_deref() == Some("run-1")
    }));
    let samples = fixture.store.calls().recent_performance_samples(10).await?;
    assert_eq!(samples.len(), 2);
    assert!(samples.iter().all(|sample| {
        sample.session_id.as_deref() == Some("session-a")
            && sample.agent_id.as_deref() == Some("agent-1")
    }));
    assert!(
        !fixture
            .store
            .calls()
            .read_agent_material(&stranger.storage_key())
            .await?
            .exists
    );
    drop(sink);
    fixture.close().await
}

/// 脚本化模型：经 `progress.api_telemetry()` 发布传输层用量样本，每条样本等到测试放行后才
/// 发下一条，差分序列对投影任务因此是确定的；模型本身不产生原生回执。
struct TelemetryScript {
    release: Option<tokio::sync::mpsc::Receiver<()>>,
    attempt_id: Arc<Mutex<String>>,
    /// `(transport_attempt, elapsed_ms, output_tokens)`；输入恒为 100 tokens。
    samples: Vec<(u32, u64, u64)>,
}

fn live_usage(output_tokens: u64) -> any_agent::model::ModelUsage {
    any_agent::model::ModelUsage {
        input_tokens: Some(100),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        output_tokens: Some(output_tokens),
        reasoning_tokens: Some(0),
        total_tokens: Some(100 + output_tokens),
    }
}

impl any_agent::model::ModelSession for TelemetryScript {
    async fn prepare(
        &mut self,
        request: any_agent::model::ModelRequest,
    ) -> Result<any_agent::model::PreparedModelCall, any_agent::model::ModelError> {
        use any_agent::model::{ApiStatsObservation, ModelStepOutput};
        let telemetry = request
            .progress
            .as_ref()
            .and_then(|progress| progress.api_telemetry().cloned());
        *self
            .attempt_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = request.attempt_id.clone();
        let attempt_id = request.attempt_id.clone();
        let revision = request.context.revision;
        let mut release = self.release.take();
        let samples = std::mem::take(&mut self.samples);
        Ok(any_agent::model::PreparedModelCall::new(async move {
            for (transport_attempt, elapsed_ms, output_tokens) in samples {
                if let Some(telemetry) = &telemetry {
                    telemetry.publish(
                        transport_attempt,
                        elapsed_ms,
                        ApiStatsObservation::Usage {
                            totals: live_usage(output_tokens),
                            terminal: false,
                        },
                    );
                }
                if let Some(release) = release.as_mut() {
                    let _ = release.recv().await;
                }
            }
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id,
                base_context_revision: revision,
                content: vec![any_agent::context::ContextContent::Text {
                    text: "telemetry fixture".into(),
                }],
                tool_calls: Vec::new(),
                private_context: None,
                usage: live_usage(36),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        Ok(())
    }
}

/// 真实 Core 路径：`bind_native_execution` 先订阅再执行，模型经 Core 的遥测总线发布的样本由
/// 统计适配器的转发任务转为 Live；没有任何订阅者或 GUI 也在采集。差分 12@1000ms → 36@2000ms
/// 得 24 t/s，换传输尝试后基线不沿用；执行结束时前台状态清除，迟到回执不复活。
#[tokio::test]
async fn native_live_forwarder_collects_without_observers_and_ends_with_the_execution() -> Result<()>
{
    use any_agent::context::ContextContent;
    use any_agent::model::DynModelSession;
    use any_agent::thread::{AgentHost, ModelStepLimit, TurnInput};
    use tokio_util::sync::CancellationToken;

    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let execution = member.execution("instance-1");
    let (release, release_rx) = tokio::sync::mpsc::channel(4);
    let attempt_id = Arc::new(Mutex::new(String::new()));
    let script = TelemetryScript {
        release: Some(release_rx),
        attempt_id: attempt_id.clone(),
        samples: vec![(0, 1_000, 12), (0, 2_000, 36), (1, 100, 8), (1, 200, 16)],
    };
    let thread = AgentHost::start_current(
        member.thread_id.as_str().into(),
        Some(DynModelSession::new(script)),
    )?;
    // 真实 Native 目录要求每次模型请求都带三件内置控制工具：复用测试夹具的主线装配。
    thread
        .register_tools(crate::test_fixture_binding_host::native_tools(
            pl_tool::lua::LuaTool::new(),
            [],
        ))
        .await?;
    let native =
        fixture
            .service
            .bind_native_execution(execution.clone(), &thread, Some("run-1".into()))?;
    thread.install_api_call_sink(Arc::new(native));
    let run = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .run_turn(TurnInput {
                    turn_id: "turn-1".into(),
                    attempt_prefix: "turn-1".into(),
                    content: vec![ContextContent::Text {
                        text: "hello".into(),
                    }],
                    max_model_steps: ModelStepLimit::Limited(1_u32.try_into().unwrap()),
                    cancellation: CancellationToken::new(),
                })
                .await
        }
    });

    let agent = &member.agent;
    // 模型一启动就发布第一条样本；之后每放行一次才发布下一条，投影因此逐条处理、不合并。
    let first = wait_live(&fixture, agent, |active| active.elapsed_ms == 1_000).await?;
    assert_eq!(
        first.run_id,
        *attempt_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    );
    assert_eq!(first.transport_attempt, 0);
    assert!(first.live_rate.is_none());
    assert_eq!(first.context_used_tokens, Some(112));
    release.send(()).await?;
    let second = wait_live(&fixture, agent, |active| active.elapsed_ms == 2_000).await?;
    assert!(rate_is(&second, 24, 1_000));
    assert_eq!(second.context_used_tokens, Some(136));
    assert!(second.source_sequence > first.source_sequence);
    release.send(()).await?;
    let third = wait_live(&fixture, agent, |active| {
        active.transport_attempt == 1 && active.elapsed_ms == 100
    })
    .await?;
    assert!(
        third.live_rate.is_none(),
        "a new transport attempt starts without the previous baseline"
    );
    release.send(()).await?;
    let fourth = wait_live(&fixture, agent, |active| {
        active.transport_attempt == 1 && active.elapsed_ms == 200
    })
    .await?;
    assert!(rate_is(&fourth, 8, 100));
    release.send(()).await?;
    tokio::time::timeout(Duration::from_secs(10), run)
        .await?
        .expect("turn task")?;

    // Live 只在内存：没有订阅者、没有 GUI，也没有任何账本写入。无观察者时读端不发布 Live
    // 快照，但 reducer 已持有最新前台状态（订阅一建立即作为基线交付）。
    assert!(
        !fixture
            .store
            .calls()
            .read_agent_material(&member.storage_key())
            .await?
            .exists
    );
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert!(
        snapshot.active.is_none(),
        "Live is published to observers only"
    );
    assert!(snapshot.last_completed.is_none());
    assert!(!snapshot.health.live_gap);
    let collected = fixture
        .service
        .inner
        .projection
        .live_active(agent)
        .expect("collected without observers");
    assert!(rate_is(&collected, 8, 100));
    assert_eq!(collected.context_used_tokens, Some(116));

    // 目录是 thread → Agent 的权威解析：按 thread 订阅得到同一前台状态；未知 thread 不伪造订阅。
    assert!(fixture.service.observe_thread("thread-unknown")?.is_none());
    let mut subscription = fixture
        .service
        .observe_thread(member.thread_id.as_str())?
        .expect("directory member");
    let observed = subscription
        .next()
        .await
        .context("thread baseline")?
        .statistics;
    let active = observed.active.as_ref().expect("foreground state");
    assert!(rate_is(active, 8, 100));
    assert_eq!(active.context_used_tokens, Some(116));

    // 执行实例关闭：转发任务停止、前台状态清除；租约结束后 Live 输入被拒绝且不复活前台。
    let sink = StatisticsSink::new(
        fixture
            .service
            .inner
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&execution)
            .cloned()
            .expect("registered lease"),
    );
    fixture.service.end_native_execution(&execution).await;
    let snapshot = fixture.service.query_agent(member.agent.clone()).await?;
    assert!(snapshot.active.is_none());
    let cleared = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let frame = subscription
                .next()
                .await
                .context("thread statistics ended")?;
            if frame.statistics.active.is_none() {
                break Ok::<_, anyhow::Error>(frame.statistics);
            }
        }
    })
    .await??;
    assert!(cleared.active.is_none());
    assert!(!cleared.health.live_gap);
    assert!(
        !fixture
            .store
            .calls()
            .read_agent_material(&member.storage_key())
            .await?
            .exists
    );
    assert_eq!(
        sink.try_submit(StatisticsInput::Live(live_at(
            "instance-1",
            300,
            3_000,
            60,
            1
        ))),
        Err(StatisticsAdmissionError::Closed)
    );
    thread.close().await?;
    fixture.close().await
}

/// 结束动作的撤销段不跨等待：`end_native_execution` 在首次 poll 内就停止转发、结束租约并移除
/// 登记，只有等待转发真实退出会 Pending。关闭流程在该等待期间被取消时，租约已经结束：
/// 迟到 Live 输入被拒绝且不复活前台状态，重试是幂等 no-op，不需要任何一方补做 join。
/// 夹具只做正常绑定（真实 Core 总线上的转发任务随之安装），不发送模型请求。
#[tokio::test]
async fn native_execution_end_revokes_the_lease_before_the_cancellable_join() -> Result<()> {
    use std::future::Future as _;

    use any_agent::thread::AgentHost;

    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let execution = member.execution("instance-1");
    // 正常绑定即在真实 Core 的遥测总线上安装 Live 转发任务；本例不发送模型请求，
    // 前台状态经官方 Live 输入直接建立，只为让"结束"有可观察的撤销对象。
    let thread = AgentHost::start_current(member.thread_id.as_str().into(), None)?;
    let native = fixture
        .service
        .bind_native_execution(execution.clone(), &thread, None)?;
    thread.install_api_call_sink(Arc::new(native));
    let agent = &member.agent;
    let sink = StatisticsSink::new(
        fixture
            .service
            .inner
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&execution)
            .cloned()
            .expect("registered lease"),
    );
    sink.try_submit(StatisticsInput::Live(live_at(
        "instance-1",
        1,
        1_000,
        12,
        0,
    )))?;
    wait_live(&fixture, agent, |active| active.source_sequence == 1).await?;
    {
        let registered = || {
            fixture
                .service
                .inner
                .leases
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&execution)
        };
        let live = || {
            fixture
                .service
                .inner
                .projection
                .live_active(agent)
                .is_some()
        };
        assert!(
            registered() && live(),
            "the execution is registered and live before it ends"
        );

        // 单次 poll、不让出执行器：转发任务收到取消令牌后还没有机会被重新 poll，等待因此一定
        // Pending（`#[tokio::test]` 的 current_thread 运行时）；此时租约必须已经结束。
        let waker = futures::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        let mut end = Box::pin(fixture.service.end_native_execution(&execution));
        assert!(
            end.as_mut().poll(&mut cx).is_pending(),
            "only the forwarder join is awaited"
        );
        assert!(
            !registered(),
            "the lease is revoked before the join completes"
        );
        assert!(!live(), "the foreground state ended with the lease");
        drop(end);

        // 等待期间被取消：转发任务已带取消令牌脱离等待、自行退出；重试是幂等 no-op。
        fixture.service.end_native_execution(&execution).await;
        assert!(
            !registered() && !live(),
            "a retry neither re-registers nor revives the execution"
        );
        assert_eq!(
            sink.try_submit(StatisticsInput::Live(live_at(
                "instance-1",
                2,
                2_000,
                24,
                0
            ))),
            Err(StatisticsAdmissionError::Closed),
            "late live input of the ended execution is rejected"
        );
        assert!(
            !live(),
            "rejected input does not revive the foreground state"
        );
    }
    thread.close().await?;
    fixture.close().await
}

/// 转发任务对 Core 遥测总线的 `Lagged` 作废本实例的差分基线并标记 live gap：被跳过样本之后
/// 首条样本只重建基线，再下一条重新差分；Core owner 关闭总线后任务自行结束租约并退出。
#[tokio::test]
async fn native_forwarder_drops_the_baseline_on_lag_and_ends_when_the_bus_closes() -> Result<()> {
    use any_agent::thread::current::RuntimeEpoch;
    use any_agent::thread::{ApiStatsBatch, ApiStatsObservation, ApiStatsSubscription};
    use tokio::sync::broadcast;
    use tokio_util::sync::CancellationToken;

    let member = member("session-a", "agent-1", "thread-1", "root-1");
    let fixture = fixture(std::slice::from_ref(&member)).await?;
    let sink = fixture.service.bind(member.execution("instance-1"));
    let (telemetry, receiver) = broadcast::channel::<Arc<ApiStatsBatch>>(1);
    let forwarder = tokio::spawn(native::forward(
        Arc::downgrade(sink.lease()),
        Arc::downgrade(&fixture.service.inner),
        ApiStatsSubscription {
            runtime_epoch: RuntimeEpoch::new(),
            last_api_seq: 0,
            receiver,
        },
        CancellationToken::new(),
    ));
    let publish = |api_seq: u64, elapsed_ms: u64, output_tokens: u64| {
        let _ = telemetry.send(Arc::new(ApiStatsBatch {
            thread_id: member.thread_id.as_str().into(),
            runtime_epoch: RuntimeEpoch::new(),
            turn_id: "turn-1".into(),
            request_id: "attempt-1".into(),
            transport_attempt: 0,
            api_seq,
            elapsed_ms,
            observation: ApiStatsObservation::Usage {
                totals: live_usage(output_tokens),
                terminal: false,
            },
        }));
    };
    let health = || {
        fixture
            .service
            .inner
            .projection
            .current(&member.agent)
            .map(|(snapshot, _)| snapshot.health)
            .expect("bound slot")
    };
    let agent = &member.agent;

    publish(1, 1_000, 1_000);
    let first = wait_live(&fixture, agent, |active| active.elapsed_ms == 1_000).await?;
    assert!(first.live_rate.is_none());
    assert!(!health().live_gap);

    // 转发任务停在 recv 上时一次灌满并溢出容量 1 的总线：它先收到 Lagged，再只拿到最新一条。
    for api_seq in 2..=201 {
        publish(api_seq, 2_000, 40);
    }
    let retained = wait_live(&fixture, agent, |active| active.elapsed_ms == 2_000).await?;
    assert!(
        retained.live_rate.is_none(),
        "the sample after a lag only rebuilds the baseline"
    );
    assert!(health().live_gap);
    publish(202, 2_100, 50);
    let recomputed = wait_live(&fixture, agent, |active| active.elapsed_ms == 2_100).await?;
    assert!(rate_is(&recomputed, 10, 100));
    assert_eq!(recomputed.source_sequence, 202);

    drop(telemetry);
    tokio::time::timeout(Duration::from_secs(10), async {
        while sink.try_submit(StatisticsInput::Live(live_at(
            "instance-1",
            300,
            3_000,
            60,
            0,
        ))) != Err(StatisticsAdmissionError::Closed)
        {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await?;
    assert!(
        fixture
            .service
            .inner
            .projection
            .live_active(&member.agent)
            .is_none(),
        "a closed bus ends the execution's live state"
    );
    tokio::time::timeout(Duration::from_secs(10), forwarder)
        .await?
        .expect("forwarding task");
    drop(sink);
    fixture.close().await
}

/// 独立宿主成员：由持久化 id 显式构造的 session/agent/thread 三种身份字节互不相同，也不冒充
/// Studio 目录成员；两个宿主的账本互不污染。
#[tokio::test]
async fn isolated_executions_have_typed_distinct_identities_and_never_share_material() -> Result<()>
{
    use any_agent::thread::ApiCallEventSink as _;
    let fixture = fixture(&[]).await?;
    let first = fixture.service.isolated_execution("connector-session-a")?;
    let second = fixture.service.isolated_execution("connector-session-b")?;
    for (execution, persisted) in [
        (&first, "connector-session-a"),
        (&second, "connector-session-b"),
    ] {
        let session = execution.agent.session_id.as_str();
        let agent = execution.agent.agent_id.as_str();
        let thread = execution.thread_id.as_str();
        assert_eq!(session, format!("isolated-session:{persisted}"));
        assert_eq!(agent, format!("isolated-agent:{persisted}"));
        assert_eq!(thread, persisted);
        assert_ne!(session, agent);
        assert_ne!(session, thread);
        assert_ne!(agent, thread);
        assert!(!execution.instance_id.is_empty());
    }
    assert_ne!(first.agent, second.agent);
    assert_ne!(first.thread_id, second.thread_id);
    assert_ne!(first.instance_id, second.instance_id);
    assert!(
        fixture
            ._directory
            .resolve(first.thread_id.as_str())?
            .is_none(),
        "an isolated host never becomes a directory member"
    );

    let native_first = fixture
        .service
        .bind(first.clone())
        .native_call_sink(Some("run-a".into()))?;
    let native_second = fixture
        .service
        .bind(second.clone())
        .native_call_sink(Some("run-b".into()))?;
    let admitted = fixture.store.calls().admitted_ticket();
    native_first.publish(native_event("attempt-a", 10, "0.1")?);
    native_second.publish(native_event("attempt-b-1", 20, "0.2")?);
    native_second.publish(native_event("attempt-b-2", 30, "0.3")?);
    settle_native(&fixture.store, admitted, 3).await?;

    let first_key = CallAgentKey::new(
        first.agent.session_id.as_str(),
        first.agent.agent_id.as_str(),
    )?;
    let second_key = CallAgentKey::new(
        second.agent.session_id.as_str(),
        second.agent.agent_id.as_str(),
    )?;
    let snapshot = fixture.service.query_agent(first.agent.clone()).await?;
    assert_eq!(snapshot.totals.native_api_attempts.succeeded, 1);
    assert_eq!(snapshot.totals.measured.output_tokens.known, 10);
    assert_eq!(
        snapshot.costs.standard.amounts[0].estimated_amount,
        Some(Decimal::from_str_exact("0.1")?)
    );
    let snapshot = fixture.service.query_agent(second.agent.clone()).await?;
    assert_eq!(snapshot.totals.native_api_attempts.succeeded, 2);
    assert_eq!(snapshot.totals.measured.output_tokens.known, 50);
    assert_eq!(
        snapshot.costs.standard.amounts[0].estimated_amount,
        Some(Decimal::from_str_exact("0.5")?)
    );
    let calls = fixture.store.calls();
    assert_eq!(
        calls
            .read_page(
                first.thread_id.as_str(),
                "run-a",
                None,
                &mut Default::default()
            )
            .await?
            .len(),
        1
    );
    assert_eq!(
        calls
            .read_page(
                second.thread_id.as_str(),
                "run-b",
                None,
                &mut Default::default()
            )
            .await?
            .len(),
        2
    );
    assert!(
        calls
            .read_page(
                first.thread_id.as_str(),
                "run-b",
                None,
                &mut Default::default()
            )
            .await?
            .is_empty()
    );
    let first_material = calls.read_agent_material(&first_key).await?;
    let second_material = calls.read_agent_material(&second_key).await?;
    assert!(first_material.exists && second_material.exists);
    assert_eq!(
        first_material
            .completed
            .as_ref()
            .map(|row| row.instance_id.as_deref()),
        Some(Some(first.instance_id.as_str()))
    );
    assert_eq!(
        second_material
            .completed
            .as_ref()
            .map(|row| row.instance_id.as_deref()),
        Some(Some(second.instance_id.as_str()))
    );
    let samples = calls.recent_performance_samples(10).await?;
    assert_eq!(samples.len(), 3);
    assert_eq!(
        samples
            .iter()
            .filter(|sample| sample.session_id.as_deref() == Some(first.agent.session_id.as_str()))
            .count(),
        1
    );
    fixture.close().await
}
