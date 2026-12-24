//! Integration tests for per-field usage coverage, process-local and historical admission
//! gaps, filtered history, and schema rebuild invariants.

use std::sync::Arc;

use pl_model_types::usage::{CoverageReason, UsageField};
use pl_protocol::{AgentId, FirstOutputSource, SessionId, ThreadId};
use pl_studio_statistics::ledger::calls::{CallAgentKey, CallsStore};
use pl_studio_statistics::service::{AgentDirectory, ResolvedAgent, StatisticsService};
use pl_studio_statistics::{
    AdmissionGapReason, AgentExecutionKey, AgentKey, AgentUsageAccumulator, Completeness, Evidence,
    HistoryQuery, ObservationUnit, Outcome, RunCorrelation, Source, StatisticsFact,
    StatisticsGapKind, TerminalObservation, TimingObservation, UsageContribution, UsageCosts,
    UsageCounters, UsageReportStatus,
};
use sea_orm::{ConnectionTrait, Database};

struct StaticDirectory(AgentKey, ThreadId);

impl AgentDirectory for StaticDirectory {
    fn resolve(&self, thread_id: &str) -> anyhow::Result<Option<ResolvedAgent>> {
        if thread_id == self.1.as_str() {
            Ok(Some(ResolvedAgent {
                agent: self.0.clone(),
                root_thread_id: self.1.clone(),
            }))
        } else {
            Ok(None)
        }
    }

    fn knows(&self, agent: &AgentKey) -> bool {
        *agent == self.0
    }
}

fn native_obs(
    record_id: &str,
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
    total: Option<u64>,
) -> TerminalObservation {
    TerminalObservation {
        record_id: record_id.into(),
        unit: ObservationUnit::ApiAttempt,
        source: Source::NativeApi,
        outcome: Outcome::Succeeded,
        completed_at: 1_700_000_000,
        purpose: Some("turn".into()),
        account_id: Some("acct".into()),
        account_name: Some("Account".into()),
        configured_model: Some("model".into()),
        sent_model: Some("model".into()),
        reported_model: Some("model".into()),
        effort: None,
        requested_service_tier: None,
        correlation: RunCorrelation {
            turn_id: Some("turn-1".into()),
            run_id: Some("run-1".into()),
        },
        call_count: None,
        usage: UsageCounters {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            reasoning_tokens: reasoning,
            total_tokens: total,
        },
        timing: TimingObservation {
            ttft_millis: Some(100),
            decode_millis: Some(200),
            response_millis: Some(300),
            first_output_source: FirstOutputSource::Incremental,
        },
        usage_status: UsageReportStatus::Reported,
        evidence: Evidence::Measured,
        costs: UsageCosts::default(),
        acp_cost_scope: None,
        field_issues: Vec::new(),
    }
}

#[test]
fn per_field_coverage_isolates_missing_reasoning_from_input_and_cache_rate() {
    // Explicit zero cache_write, missing reasoning: input/output/cache_read/cache_write/cache pair
    // are ALL Complete/trusted; only reasoning is Unknown/ProviderUnreported.
    let obs = native_obs(
        "r1",
        Some(100),
        Some(20),
        Some(40),
        Some(0),
        None,
        Some(120),
    );
    let contrib = UsageContribution::from_terminal(&obs, Some(true));
    let mut acc = AgentUsageAccumulator::default();
    acc.apply_change(None, Some(&contrib)).unwrap();
    let (totals, overflowed) = acc.snapshot();
    assert!(!overflowed);
    assert_eq!(
        totals.measured.input_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(
        totals.measured.output_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(
        totals.measured.cache_read_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(totals.measured.cache_write_tokens.known, 0);
    assert_eq!(
        totals.measured.cache_write_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(totals.measured.cache_write_tokens.covered, 1);
    assert_eq!(
        totals.measured.total_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(
        totals.measured.reasoning_tokens.completeness,
        Completeness::Unknown
    );
    assert!(
        totals
            .measured
            .reasoning_tokens
            .reasons
            .contains(CoverageReason::ProviderUnreported)
    );
    assert_eq!(totals.native_cache_usage.sample_count, 1);
    assert!(!totals.native_cache_usage.incomplete);
    assert_eq!(totals.native_cache_usage.hit_rate(), Some(0.4));

    // Missing cache_write also must NOT contaminate NativeCacheUsage.
    let obs2 = native_obs("r2", Some(100), Some(10), Some(60), None, None, Some(110));
    let contrib2 = UsageContribution::from_terminal(&obs2, Some(true));
    acc.apply_change(None, Some(&contrib2)).unwrap();
    let (totals, _) = acc.snapshot();
    assert_eq!(totals.native_cache_usage.sample_count, 2);
    assert!(!totals.native_cache_usage.incomplete);
    assert_eq!(totals.native_cache_usage.hit_rate(), Some(0.5));
    assert_eq!(
        totals.measured.cache_write_tokens.completeness,
        Completeness::Partial
    );
}

#[test]
fn non_terminal_and_invalid_cache_pairs_are_excluded_from_hit_rate() {
    let valid = UsageContribution::from_terminal(
        &native_obs(
            "ok",
            Some(100),
            Some(10),
            Some(25),
            Some(0),
            Some(0),
            Some(110),
        ),
        Some(true),
    );
    let non_term = UsageContribution::from_terminal(
        &native_obs(
            "nt",
            Some(200),
            Some(10),
            Some(100),
            Some(0),
            Some(0),
            Some(210),
        ),
        Some(false),
    );
    let invalid_pair = UsageContribution::from_terminal(
        &native_obs(
            "bad",
            Some(50),
            Some(10),
            Some(40),
            Some(20),
            Some(0),
            Some(60),
        ),
        Some(true),
    );
    let mut acc = AgentUsageAccumulator::default();
    acc.apply_change(None, Some(&valid)).unwrap();
    acc.apply_change(None, Some(&non_term)).unwrap();
    acc.apply_change(None, Some(&invalid_pair)).unwrap();
    let (totals, overflowed) = acc.snapshot();
    assert!(!overflowed);
    assert_eq!(totals.native_cache_usage.sample_count, 1);
    assert_eq!(totals.native_cache_usage.non_terminal_count, 1);
    assert_eq!(totals.native_cache_usage.invalid_count, 1);
    assert!(totals.native_cache_usage.incomplete);
    assert_eq!(totals.native_cache_usage.hit_rate(), Some(0.25));
    assert!(
        totals
            .native_cache_usage
            .reasons
            .contains(CoverageReason::NonTerminal)
    );
    assert!(
        totals
            .native_cache_usage
            .reasons
            .contains(CoverageReason::Invalid)
    );
}

#[tokio::test]
async fn new_admission_gaps_are_process_local_and_historical_evidence_survives_reopen()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("calls.sqlite");
    let agent = AgentKey {
        session_id: SessionId::new("session-gap")?,
        agent_id: AgentId::new("agent-gap")?,
    };
    let thread_id = ThreadId::new("thread-gap")?;
    let directory = Arc::new(StaticDirectory(agent.clone(), thread_id.clone()));

    let calls = CallsStore::open_with_bus(&db_path, pl_bus::Bus::new()).await?;
    let service = StatisticsService::with_owner(
        calls.clone(),
        "gap-epoch".into(),
        directory.clone(),
        pl_bus::Bus::new(),
    );
    let sink = service.bind(AgentExecutionKey {
        agent: agent.clone(),
        thread_id: thread_id.clone(),
        instance_id: "inst-1".into(),
    });
    // LiveGap must NEVER enter statistics_admission_gaps or set statistics_gap.
    sink.mark_gap(StatisticsGapKind::LiveGap);
    // Admit one valid ACP terminal, then end execution and attempt 20 rejected durable facts.
    let mut valid = native_obs(
        "acp:gen:1",
        Some(10),
        Some(5),
        Some(2),
        Some(0),
        Some(0),
        Some(15),
    );
    valid.unit = ObservationUnit::AcpPrompt;
    valid.source = Source::AcpProtocol;
    let ticket = sink.try_submit_fact(StatisticsFact::AcpTerminal(Box::new(valid)))?;
    assert!(ticket.0 > 0);
    // Freeze only the admitted fact: later intentional post-lease rejections are
    // process-local gaps, not part of this committed-prefix write target.
    let committed_target = calls.freeze_run_write_target("run-1");
    assert_eq!(committed_target.ticket(), ticket.0);
    service
        .end_native_execution(&AgentExecutionKey {
            agent: agent.clone(),
            thread_id: thread_id.clone(),
            instance_id: "inst-1".into(),
        })
        .await;
    for index in 0..20 {
        let mut rejected = native_obs(
            &format!("acp:rej:{index}"),
            Some(1),
            Some(1),
            Some(0),
            Some(0),
            Some(0),
            Some(2),
        );
        rejected.unit = ObservationUnit::AcpPrompt;
        rejected.source = Source::AcpProtocol;
        assert!(
            sink.try_submit_fact(StatisticsFact::AcpTerminal(Box::new(rejected)))
                .is_err()
        );
    }
    calls.flush_write_target(&committed_target).await?;
    let live = service.query_agent(agent.clone()).await?;
    assert!(live.health.statistics_gap);
    let gap = live
        .health
        .admission_gaps
        .iter()
        .find(|gap| gap.reason == AdmissionGapReason::PostLeaseRejected)
        .expect("process-local PostLeaseRejected gap");
    assert_eq!(gap.count, 20);
    assert!(
        gap.recent_record_ids.is_empty(),
        "new gaps contain no diagnostic prose"
    );
    assert_eq!(live.totals.measured.input_tokens.known, 10);
    assert_eq!(
        live.totals.measured.input_tokens.completeness,
        Completeness::Partial
    );
    assert!(
        live.totals
            .measured
            .input_tokens
            .reasons
            .contains(CoverageReason::LedgerAdmissionGap)
    );
    service.close().await?;

    // New gaps never enter the old table. Seed historical evidence to prove it remains readable.
    let db = Database::connect(
        pl_studio_db_support::sqlite_file::sqlite_file_options(
            &db_path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?,
    )
    .await?;
    db.execute_unprepared(
        "INSERT INTO statistics_admission_gaps \
         (session_id, agent_id, reason, gap_count, first_at, last_at) \
         VALUES ('session-gap', 'agent-gap', 'conflict', 3, 10, 20)",
    )
    .await?;
    db.close().await?;

    let reopened_calls = CallsStore::open_with_bus(&db_path, pl_bus::Bus::new()).await?;
    let reopened_service = StatisticsService::with_owner(
        reopened_calls,
        "gap-epoch-2".into(),
        directory,
        pl_bus::Bus::new(),
    );
    let snapshot = reopened_service.query_agent(agent.clone()).await?;
    assert!(!snapshot.health.live_gap);
    assert!(
        snapshot.health.statistics_gap,
        "historical evidence still marks a gap"
    );
    assert!(
        snapshot
            .health
            .admission_gaps
            .iter()
            .all(|gap| gap.reason != AdmissionGapReason::PostLeaseRejected)
    );
    let historical = snapshot
        .health
        .admission_gaps
        .iter()
        .find(|gap| gap.reason == AdmissionGapReason::Conflict)
        .expect("old persisted Conflict gap");
    assert_eq!(historical.count, 3);
    // Existing settled counters remain intact, demoted only by historical evidence.
    assert_eq!(snapshot.totals.measured.input_tokens.known, 10);
    assert_eq!(
        snapshot.totals.measured.input_tokens.completeness,
        Completeness::Partial
    );
    assert!(
        snapshot
            .totals
            .measured
            .input_tokens
            .reasons
            .contains(CoverageReason::LedgerAdmissionGap)
    );
    reopened_service.close().await?;
    Ok(())
}

#[tokio::test]
async fn history_query_filters_missing_only_and_specific_field_via_keyset() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("calls.sqlite");
    let agent = AgentKey {
        session_id: SessionId::new("session-filter")?,
        agent_id: AgentId::new("agent-filter")?,
    };
    let thread_id = ThreadId::new("thread-filter")?;
    let directory = Arc::new(StaticDirectory(agent.clone(), thread_id.clone()));
    let calls = CallsStore::open_with_bus(&db_path, pl_bus::Bus::new()).await?;
    let service =
        StatisticsService::with_owner(calls, "filter-epoch".into(), directory, pl_bus::Bus::new());
    let sink = service.bind(AgentExecutionKey {
        agent: agent.clone(),
        thread_id: thread_id.clone(),
        instance_id: "inst-filter".into(),
    });
    let mut complete = native_obs(
        "acp:f:1",
        Some(10),
        Some(5),
        Some(2),
        Some(0),
        Some(1),
        Some(15),
    );
    complete.unit = ObservationUnit::AcpPrompt;
    complete.source = Source::AcpProtocol;
    complete.completed_at = 100;
    let mut missing_reasoning = native_obs(
        "acp:f:2",
        Some(10),
        Some(5),
        Some(2),
        Some(0),
        None,
        Some(15),
    );
    missing_reasoning.unit = ObservationUnit::AcpPrompt;
    missing_reasoning.source = Source::AcpProtocol;
    missing_reasoning.completed_at = 200;
    let mut missing_input = native_obs("acp:f:3", None, Some(5), Some(2), Some(0), Some(0), None);
    missing_input.unit = ObservationUnit::AcpPrompt;
    missing_input.source = Source::AcpProtocol;
    missing_input.completed_at = 300;
    for obs in [complete, missing_reasoning, missing_input] {
        sink.try_submit_fact(StatisticsFact::AcpTerminal(Box::new(obs)))?;
    }
    service.close().await?;

    // Reopen to query settled history.
    let calls = CallsStore::open_with_bus(&db_path, pl_bus::Bus::new()).await?;
    let directory = Arc::new(StaticDirectory(agent.clone(), thread_id));
    let service =
        StatisticsService::with_owner(calls, "filter-2".into(), directory, pl_bus::Bus::new());
    let missing_page = service
        .query_history(
            agent.clone(),
            HistoryQuery {
                cursor: None,
                limit: 10,
                missing_only: true,
                field: None,
            },
        )
        .await?;
    let ids: Vec<_> = missing_page
        .items
        .iter()
        .map(|item| item.observation.record_id.as_str())
        .collect();
    assert_eq!(ids, ["acp:f:3", "acp:f:2"]);
    assert!(missing_page.next_cursor.is_none());

    let input_page = service
        .query_history(
            agent.clone(),
            HistoryQuery {
                cursor: None,
                limit: 10,
                missing_only: false,
                field: Some(UsageField::Input),
            },
        )
        .await?;
    assert_eq!(input_page.items.len(), 1);
    assert_eq!(input_page.items[0].observation.record_id, "acp:f:3");
    service.close().await?;
    let _ = CallAgentKey::new("session-filter", "agent-filter")?;
    Ok(())
}
