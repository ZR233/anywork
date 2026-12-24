use super::storage_fault_tests::apply_batch;

use super::test_support::{native_call_fixture as native_event, native_receipt, receipt_event};

use super::*;

use crate::test_support::TraceCollector;

use crate::{Evidence, ObservationUnit};

use any_agent::thread::ApiCallEventSink;

use pl_model::completion::InferenceAttemptOutcome;

async fn raw_database(path: &Path) -> Result<DatabaseConnection> {
    Ok(Database::connect(
        pl_studio_db_support::sqlite_file::sqlite_file_options(
            path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?,
    )
    .await?)
}

async fn cells(
    db: &impl ConnectionTrait,
    sql: &str,
    columns: usize,
) -> Result<Vec<Vec<Option<String>>>> {
    let rows = db.query_all_raw(statement(sql, vec![])).await?;
    let mut material = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut line = Vec::with_capacity(columns);
        for index in 0..columns {
            line.push(row.try_get_by_index::<Option<String>>(index)?);
        }
        material.push(line);
    }
    Ok(material)
}

fn expected<const N: usize>(rows: &[&[&str; N]]) -> Vec<Vec<Option<String>>> {
    rows.iter()
        .map(|row| row.iter().map(|cell| Some((*cell).to_owned())).collect())
        .collect()
}

async fn scalar(db: &impl ConnectionTrait, sql: &str) -> Result<Option<String>> {
    Ok(cells(db, sql, 1)
        .await?
        .pop()
        .and_then(|row| row.into_iter().next()?))
}

fn agent(session: &str, id: &str) -> Result<CallAgentKey> {
    CallAgentKey::new(session, id)
}

async fn flush(store: &CallsStore) -> Result<(usize, Vec<String>, Option<BatchFailure>)> {
    let pending = drain_batch(&store.writer).into();
    apply_batch(&store.writer, &pending).await
}

async fn prepare_error(path: &Path) -> Result<anyhow::Error> {
    match CallsStore::prepare(path).await {
        Ok(_) => bail!("an invalid calls database was accepted"),
        Err(error) => Ok(error),
    }
}

async fn settle(store: &CallsStore) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), async {
        let target = store.admitted_ticket();
        loop {
            let admitted = store.admitted_ticket();
            if admitted >= target && store.processed_ticket() >= admitted {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn pre_cutoff_schema_is_rejected_before_any_byte_changes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    schema::seed_version_for_test(&path, 12, "").await?;
    let bytes = tokio::fs::read(&path).await?;
    let error = prepare_error(&path).await?;
    assert!(format!("{error:#}").contains("requires upgrading through an earlier release"));
    assert_eq!(tokio::fs::read(&path).await?, bytes);
    Ok(())
}

#[tokio::test]
async fn future_schema_is_rejected_before_any_byte_changes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    CallsStore::prepare(&path).await?.close().await?;
    let db = raw_database(&path).await?;
    db.execute_raw(statement(
        "UPDATE calls_meta SET schema_version=? WHERE id=1",
        vec![(CALLS_SCHEMA_VERSION + 1).into()],
    ))
    .await?;
    db.close().await?;
    let bytes = tokio::fs::read(&path).await?;
    let error = prepare_error(&path).await?;
    assert!(format!("{error:#}").contains("unsupported calls schema"));
    assert_eq!(tokio::fs::read(&path).await?, bytes);
    Ok(())
}

#[tokio::test]
async fn identity_backfill_fills_only_unattributed_rows_and_refuses_reassignment() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.start().await;
    // 未绑定身份的 Native 写入：账本/摘要/用量/样本都落库，身份列留空。
    for thread in ["thread-a", "thread-b"] {
        let _ = store
            .native_call_sink(thread, thread, None)
            .try_admit_receipt(native_event(&format!("{thread}-call"), 10, 1.0)?);
    }
    settle(&store).await?;
    // 新 ACP 终态在受理时就绑定 Agent 身份：账本行与文本估算样本一同归属，不再产生
    // 可被后续回填的未归属 ACP 样本；`NULL` 身份只属于迁移保全的旧记录。
    store.admit_acp_terminal(AcpTerminalFact {
        agent: agent("session-1", "agent-3")?,
        instance_id: "instance-3".into(),
        root_thread_id: "root-c".into(),
        thread_id: "thread-c".into(),
        run_id: None,
        record_id: "acp:gen:1".into(),
        completed_at: 1_700_000_000,
        observation_json: crate::test_support::acp_observation_json("acp:gen:1", None, 80, 2_000),
        estimate: Some(AcpEstimateSample {
            account_id: "agy".into(),
            account_display_name: "Agy".into(),
            model_id: None,
            effort: None,
            output_tokens: 80,
            response_millis: 2_000,
        }),
    })?;
    settle(&store).await?;
    let db = &store.writer.db;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    let owners = || async {
        cells(
            db,
            "SELECT 'ledger',quote(thread_id),quote(session_id),quote(agent_id) FROM api_call_ledger
             UNION ALL SELECT 'summary',quote(thread_id),quote(session_id),quote(agent_id) FROM legacy_call_usage_summary
             UNION ALL SELECT 'samples',quote(thread_id),quote(session_id),quote(agent_id) FROM call_performance_facts
             ORDER BY 1,2",
            4,
        )
        .await
    };
    assert_eq!(
        owners().await?,
        expected(&[
            &["ledger", "'thread-a'", "NULL", "NULL"],
            &["ledger", "'thread-b'", "NULL", "NULL"],
            &["ledger", "'thread-c'", "'session-1'", "'agent-3'"],
            &["samples", "'thread-a'", "NULL", "NULL"],
            &["samples", "'thread-b'", "NULL", "NULL"],
            &["samples", "'thread-c'", "'session-1'", "'agent-3'"],
        ]),
        "native writes without a bound identity stay unattributed; ACP terminals carry theirs"
    );
    let unbound = summary::read_material(db, None).await?;
    for root in ["thread-a", "thread-b"] {
        assert!(unbound.contains_key(&(root.into(), "".into(), "".into())));
    }
    let mappings = [
        ThreadAgentMapping::new("thread-a", agent("session-1", "agent-1")?)?,
        ThreadAgentMapping::new("thread-b", agent("session-1", "agent-2")?)?,
    ];
    assert_eq!(store.backfill_agent_identity(&mappings).await?, 2);
    assert_eq!(
        owners().await?,
        expected(&[
            &["ledger", "'thread-a'", "'session-1'", "'agent-1'"],
            &["ledger", "'thread-b'", "'session-1'", "'agent-2'"],
            &["ledger", "'thread-c'", "'session-1'", "'agent-3'"],
            &["samples", "'thread-a'", "'session-1'", "'agent-1'"],
            &["samples", "'thread-b'", "'session-1'", "'agent-2'"],
            &["samples", "'thread-c'", "'session-1'", "'agent-3'"],
        ]),
        "every identity table of a mapped thread is filled; rows admitted with an identity keep it"
    );
    let bound = summary::read_material(db, None).await?;
    for (root, agent) in [("thread-a", "agent-1"), ("thread-b", "agent-2")] {
        let old = (root.into(), "".into(), "".into());
        let new = ("session-1".into(), agent.into(), "".into());
        assert!(!bound.contains_key(&old));
        assert_eq!(
            bound.get(&new),
            unbound.get(&old),
            "backfill moves rather than duplicates contributions"
        );
    }
    assert_eq!(
        store.backfill_agent_identity(&mappings).await?,
        0,
        "backfill is idempotent"
    );
    for mapping in &mappings {
        let current = store.read_agent_material(&mapping.agent).await?;
        assert_eq!(current.totals.measured.output_tokens.known, 10);
        assert_eq!(current.totals.native_api_attempts.succeeded, 1);
    }
    let reassigned = [ThreadAgentMapping::new(
        "thread-a",
        agent("session-1", "agent-9")?,
    )?];
    let error = store
        .backfill_agent_identity(&reassigned)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("already attributed"));
    let ambiguous = [
        ThreadAgentMapping::new("thread-c", agent("session-1", "agent-1")?)?,
        ThreadAgentMapping::new("thread-c", agent("session-1", "agent-2")?)?,
    ];
    assert!(store.backfill_agent_identity(&ambiguous).await.is_err());
    assert!(
        store
            .backfill_agent_identity(&[ThreadAgentMapping::new(
                "thread-c",
                agent("session-1", "agent-1")?
            )?])
            .await
            .unwrap_err()
            .to_string()
            .contains("already attributed"),
        "an ACP terminal attributed at admission cannot be reassigned by backfill"
    );
    let owners = owners().await?;
    assert_eq!(
        owners[2..6].to_vec(),
        expected(&[
            &["ledger", "'thread-c'", "'session-1'", "'agent-3'"],
            &["samples", "'thread-a'", "'session-1'", "'agent-1'"],
            &["samples", "'thread-b'", "'session-1'", "'agent-2'"],
            &["samples", "'thread-c'", "'session-1'", "'agent-3'"],
        ]),
        "the refused reassignment left every attributed row unchanged"
    );
    let before_delete = store.read_agent_material(&mappings[0].agent).await?;
    store
        .delete_threads(&["thread-a".into(), "thread-c".into()])
        .await?;
    for id in ["agent-1", "agent-3"] {
        let material = store.read_agent_material(&agent("session-1", id)?).await?;
        assert!(!material.exists);
        assert_eq!(material.totals, crate::AgentUsageTotals::default());
    }
    let after_delete = store.read_agent_material(&mappings[0].agent).await?;
    assert!(after_delete.committed_revision > before_delete.committed_revision);
    let remaining = store
        .read_agent_material(&agent("session-1", "agent-2")?)
        .await?;
    assert_eq!(remaining.totals.measured.output_tokens.known, 10);
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn native_terminal_replay_settles_once_and_conflicting_facts_never_overwrite() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
    let identity = CallIdentity::new(agent("session-1", "agent-1")?, "instance-1")?;
    let sink = store.native_call_sink_for_agent(
        "root",
        "thread",
        Some(Arc::from("run-1")),
        Some(identity),
    );
    let replay = native_event("attempt-a", 12, 0.25)?;
    for _ in 0..100 {
        let _ = sink.try_admit_receipt(replay.clone());
    }
    let _ = sink.try_admit_receipt(native_event("attempt-b", 30, 0.5)?);
    settle(&store).await?;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    let db = &store.writer.db;
    let settled_amount = || async {
        Ok::<_, anyhow::Error>(
            store
                .read_agent_material(&agent("session-1", "agent-1")?)
                .await?
                .cost
                .standard
                .amounts
                .iter()
                .find(|total| total.currency.as_str() == "USD")
                .map(|total| total.known_amount.normalize().to_string()),
        )
    };
    assert_eq!(
        cells(
            db,
            "SELECT quote(kind),quote(session_id),quote(agent_id),quote(instance_id),quote(run_id)
             FROM api_call_ledger ORDER BY inference_id",
            5,
        )
        .await?,
        expected(
            &[&[
                "'native'",
                "'session-1'",
                "'agent-1'",
                "'instance-1'",
                "'run-1'"
            ]; 2]
        )
    );
    assert_eq!(
        settled_amount().await?,
        Some("0.75".to_owned()),
        "100 replays settle exactly once"
    );
    assert_eq!(
        store.thread_usage("thread").await?.totals.inference_count,
        2
    );
    let samples = store.recent_performance_samples(10).await?;
    assert_eq!(samples.len(), 2);
    assert!(samples.iter().all(|sample| {
        sample.session_id.as_deref() == Some("session-1")
            && sample.agent_id.as_deref() == Some("agent-1")
            && sample.source == Source::NativeApi
            && sample.evidence == Evidence::Measured
            && sample.unit == Some(ObservationUnit::ApiAttempt)
    }));

    // 同 record 不同事实：冲突并标记缺口，已结算账本与金额不变。
    let _ = sink.try_admit_receipt(native_event("attempt-a", 99, 9.0)?);
    settle(&store).await?;
    assert!(store.statistics_gap());
    assert!(
        store
            .last_error()
            .unwrap()
            .contains("conflicts with the durable call record")
    );
    // 同一 thread 换 Agent：归属冲突显式拒绝。
    let other = store.native_call_sink_for_agent(
        "root",
        "thread",
        None,
        Some(CallIdentity::new(
            agent("session-1", "agent-2")?,
            "instance-2",
        )?),
    );
    let _ = other.try_admit_receipt(native_event("attempt-c", 5, 1.0)?);
    settle(&store).await?;
    assert!(store.last_error().unwrap().contains("already attributed"));
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM api_call_ledger").await?,
        Some("2".to_owned())
    );
    assert_eq!(settled_amount().await?, Some("0.75".to_owned()));
    store.close().await?;
    Ok(())
}

fn acp_terminal(record: &str, estimate: bool) -> Result<AcpTerminalFact> {
    Ok(AcpTerminalFact {
        agent: agent("session-1", "agent-1")?,
        instance_id: "instance-1".into(),
        root_thread_id: "root".into(),
        thread_id: "acp-thread".into(),
        run_id: Some("run-1".into()),
        record_id: record.into(),
        completed_at: 1_700_000_000,
        observation_json: crate::test_support::acp_observation_json(
            record,
            Some("run-1"),
            80,
            2_000,
        ),
        estimate: estimate.then(|| AcpEstimateSample {
            account_id: "agy".into(),
            account_display_name: "Agy".into(),
            model_id: Some("gemini".into()),
            effort: None,
            output_tokens: 80,
            response_millis: 2_000,
        }),
    })
}

fn generation_observation(
    record: &str,
    run: &str,
    output: u64,
    with_input: bool,
) -> Result<crate::TerminalObservation> {
    Ok(crate::TerminalObservation {
        record_id: record.into(),
        unit: crate::ObservationUnit::AcpGeneration,
        source: crate::Source::AgYLog,
        outcome: crate::Outcome::Succeeded,
        completed_at: 1_700_000_000,
        purpose: None,
        account_id: Some("agy".into()),
        account_name: Some("Agy".into()),
        configured_model: Some("gemini".into()),
        sent_model: None,
        reported_model: Some("verified-model".into()),
        effort: None,
        requested_service_tier: None,
        correlation: crate::RunCorrelation {
            turn_id: None,
            run_id: Some(run.into()),
        },
        call_count: None,
        usage: crate::UsageCounters {
            input_tokens: with_input.then_some(100),
            output_tokens: Some(output),
            cache_read_tokens: with_input.then_some(10),
            cache_write_tokens: with_input.then_some(0),
            reasoning_tokens: Some(5),
            total_tokens: with_input.then(|| 110 + output),
        },
        timing: crate::TimingObservation {
            ttft_millis: Some(100),
            decode_millis: Some(900),
            response_millis: Some(1_000),
            first_output_source: crate::FirstOutputSource::Unobserved,
        },
        usage_status: crate::UsageReportStatus::Reported,
        evidence: crate::Evidence::Measured,
        costs: crate::UsageCosts::default(),
        acp_cost_scope: None,
        field_issues: Vec::new(),
    })
}

/// 一条已归属的生成明细；`parent` 是所属 prompt 的 record id。
fn acp_generation(
    parent: &str,
    index: u64,
    output_tokens: u64,
    with_input: bool,
) -> Result<AcpGenerationFact> {
    acp_generation_for("agy", parent, index, output_tokens, with_input)
}

/// 指定账号的生成明细：证据、派生 record id 与 observation 的账号必须与所属 prompt 同步，
/// 否则父 prompt 的账号核对会拒绝（生产校验不放宽）。
fn acp_generation_for(
    account: &str,
    parent: &str,
    index: u64,
    output_tokens: u64,
    with_input: bool,
) -> Result<AcpGenerationFact> {
    let record_id = crate::acp_generation_record_id(account, "conversation-uuid", index);
    let mut observation = generation_observation(&record_id, "run-1", output_tokens, with_input)?;
    observation.account_id = Some(account.into());
    let observation_json = serde_json::to_string(&observation)?;
    Ok(AcpGenerationFact {
        agent: agent("session-1", "agent-1")?,
        instance_id: "instance-1".into(),
        root_thread_id: "root".into(),
        thread_id: "acp-thread".into(),
        run_id: Some("run-1".into()),
        record_id,
        parent_record_id: parent.into(),
        completed_at: observation.completed_at,
        observation_json,
        account_id: account.into(),
        conversation_id: "conversation-uuid".into(),
        generation_index: i64::try_from(index)?,
        sample: AcpGenerationSample {
            account_display_name: "Agy".into(),
            reported_model: Some("verified-model".into()),
            configured_model: Some("gemini".into()),
            effort: None,
            output_tokens: i64::try_from(output_tokens)?,
            ttft_millis: Some(100),
            decode_millis: Some(900),
            response_millis: 1_000,
        },
    })
}

async fn reject_generation(fact: AcpGenerationFact, store: &CallsStore) -> Result<Vec<String>> {
    store.admit_acp_generation(fact)?;
    let (_, failures, _) = flush(store).await?;
    Ok(failures)
}

#[tokio::test]
async fn independent_generation_costs_survive_prompt_and_archive_replay() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("calls.sqlite");
    let store = CallsStore::prepare(&path).await?;
    let parent = acp_terminal("acp:gen:1", true)?;
    let key = parent.agent.clone();
    let initial = acp_generation(&parent.record_id, 42, 120, true)?;
    let mut measured = initial.clone();
    let mut terminal: crate::TerminalObservation = serde_json::from_str(&initial.observation_json)?;
    terminal.costs = super::test_support::estimated_usd("0.0000000000000000000000000001");
    terminal.costs.actual = crate::CostAssessment {
        value: crate::CostValue::Known {
            amount: crate::Money {
                currency: crate::Currency::new("EUR")?,
                amount: crate::Decimal::from_str_exact("0.123456789987654321")?,
            },
            evidence: crate::CostEvidence::ProviderConfirmed,
        },
        ..Default::default()
    };
    measured.observation_json = serde_json::to_string(&terminal)?;

    store.admit_acp_generation(initial.clone())?;
    store.admit_acp_terminal(parent.clone())?;
    store.admit_acp_generation(measured.clone())?;
    let applied = flush_material(&store).await?;
    assert!(
        applied.failures.is_empty(),
        "{applied:?}",
        applied = applied.failures
    );
    let before = store.read_agent_material(&key).await?;
    assert_eq!(before.totals.measured.output_tokens.known, 120);
    assert_eq!(before.totals.estimated.output_tokens.known, 0);
    assert_eq!(before.cost.standard.amounts[0].currency.as_str(), "USD");
    assert_eq!(
        before.cost.standard.amounts[0].known_amount,
        crate::Decimal::from_str_exact("0.0000000000000000000000000001")?
    );
    assert_eq!(before.cost.actual.amounts[0].currency.as_str(), "EUR");
    assert_eq!(
        before.cost.actual.amounts[0].known_amount,
        crate::Decimal::from_str_exact("0.123456789987654321")?
    );
    assert_eq!(
        before
            .cost
            .actual
            .coverage
            .acp_prompts
            .known_nonzero_records,
        0
    );

    store.admit_acp_terminal(parent)?;
    store.admit_acp_generation(initial)?;
    store.admit_acp_generation(measured)?;
    let replay = flush_material(&store).await?;
    assert!(replay.failures.is_empty(), "{:?}", replay.failures);
    assert_eq!(replay.revision, applied.revision);
    store.close().await?;
    let reopened = CallsStore::prepare(&path).await?;
    let after = reopened.read_agent_material(&key).await?;
    assert_eq!(after.cost, before.cost);
    assert_eq!(after.totals, before.totals);
    reopened.close().await
}

#[tokio::test]
async fn invalid_terminal_is_rejected_in_its_savepoint_and_kind_owns_record_identity() -> Result<()>
{
    use crate::{CostGroupBy, CostQuery, TerminalObservation};
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let owner = agent("session-1", "agent-1")?;
    let native = store.native_call_sink_for_agent(
        "root",
        "native-thread",
        None,
        Some(CallIdentity::new(owner.clone(), "native")?),
    );
    let _ = native.try_admit_receipt(native_event("same-id", 10, 0.25)?);
    let mut bad = acp_terminal("invalid", false)?;
    let mut evidence: TerminalObservation = serde_json::from_str(&bad.observation_json)?;
    evidence.record_id = "different".into();
    bad.observation_json = serde_json::to_string(&evidence)?;
    store.admit_acp_terminal(bad)?;
    store.admit_acp_terminal(acp_terminal("same-id", false)?)?;
    let batch = flush_material(&store).await?;
    assert!(
        matches!(batch.failures.as_slice(), [(_, message, _)] if message.contains("durable identity"))
    );
    assert_cold_cost_summary(&store.writer.db, &owner).await?;
    let material = store.read_agent_material(&owner).await?;
    assert_eq!(material.totals.native_api_attempts.succeeded, 1);
    assert_eq!(material.totals.acp_prompts.succeeded, 1);
    let analysis = store
        .read_cost_query(&CostQuery {
            group_by: Some(CostGroupBy::Model),
            ..Default::default()
        })
        .await?;
    assert_eq!(analysis.costs, material.cost);
    Ok(())
}

#[tokio::test]
async fn a_generation_never_changes_the_prompt_cost_selection() -> Result<()> {
    use crate::{CostGroupBy, CostGroupKey, CostQuery, CostScope, TerminalObservation};
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let store = CallsStore::prepare(&path).await?;
    let session = pl_protocol::SessionId::new("session-1")?;
    let query = CostQuery {
        scope: CostScope::Session(&session),
        group_by: Some(CostGroupBy::Model),
        ..Default::default()
    };
    let mut fact = acp_terminal("same-price", false)?;
    let mut original: TerminalObservation = serde_json::from_str(&fact.observation_json)?;
    original.costs = crate::test_support::estimated_usd("0.5");
    fact.observation_json = serde_json::to_string(&original)?;
    store.admit_acp_terminal(fact)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let before = store.read_session_cost_rollup(Some(&session)).await?;
    let initial = store.read_cost_query(&query).await?;
    assert_eq!(initial.groups[0].key, CostGroupKey::Unattributed);

    // 生成明细按自身报告模型入账，但轮次的费用归属不受影响。
    let generation = acp_generation("same-price", 0, 120, true)?;
    store.admit_acp_generation(generation.clone())?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let updated = store.read_session_cost_rollup(Some(&session)).await?;
    assert_eq!(updated.rollup, before.rollup);
    assert_eq!(store.read_cost_query(&query).await?.costs, initial.costs);
    advance_processed(&store.writer, store.admitted_ticket());
    store.close().await?;
    let reopened = CallsStore::prepare(&path).await?;
    // 重放同一证据：no-op，不推进任何修订。
    let stamp = reopened
        .read_session_cost_rollup(Some(&session))
        .await?
        .scope_revision;
    reopened.admit_acp_generation(generation)?;
    assert!(flush_material(&reopened).await?.failures.is_empty());
    assert_eq!(
        reopened
            .read_session_cost_rollup(Some(&session))
            .await?
            .scope_revision,
        stamp
    );
    Ok(())
}

#[tokio::test]
async fn a_late_generation_retracts_the_settled_estimate() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", true)?)?;
    let (_, failures, _) = flush(&store).await?;
    assert!(failures.is_empty(), "{failures:?}");
    let db = &store.writer.db;
    let key = agent("session-1", "agent-1")?;
    let initial = store.read_agent_material(&key).await?;
    assert_eq!(initial.totals.estimated.output_tokens.known, 80);
    assert_eq!(initial.totals.acp_prompts.succeeded, 1);
    let terminal_hash = || async {
        scalar(
            db,
            "SELECT quote(content_hash) FROM api_call_ledger WHERE kind='acp' AND inference_id='acp:gen:1'",
        )
        .await
    };
    let hash_before = terminal_hash().await?;
    assert_eq!(
        store.recent_performance_samples(10).await?[0].source,
        Source::AcpTextEstimate
    );

    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    let (completed, failures, _) = flush(&store).await?;
    assert_eq!(completed, 1);
    assert!(failures.is_empty(), "{failures:?}");
    let updated = store.read_agent_material(&key).await?;
    assert_eq!(
        updated.totals.estimated.output_tokens.known, 0,
        "有明细后不再叠加整轮正文估算"
    );
    assert_eq!(updated.totals.measured.output_tokens.known, 120);
    assert_eq!(
        updated.totals.acp_prompts.succeeded, 1,
        "明细不是新的 prompt"
    );
    assert_eq!(updated.totals.known_internal_api_calls.known, 1);
    assert_eq!(
        terminal_hash().await?,
        hash_before,
        "轮次终态身份与哈希不变"
    );
    assert_eq!(
        scalar(
            db,
            "SELECT agy_conversation_id||'#'||agy_generation_index FROM api_call_ledger
             WHERE kind='acp' AND acp_parent_record_id='acp:gen:1'"
        )
        .await?,
        Some("conversation-uuid#0".to_owned())
    );
    assert_eq!(
        scalar(
            db,
            "SELECT quote(COUNT(*)) FROM call_performance_facts WHERE call_id='acp:gen:1'"
        )
        .await?,
        Some("0".to_owned()),
        "被明细取代的整轮估算样本被撤回"
    );
    let samples = store.recent_performance_samples(10).await?;
    let generation = samples
        .iter()
        .find(|sample| sample.call_id.starts_with("agy:"))
        .context("the generation sample is missing")?;
    assert_eq!(generation.source, Source::AgYLog);
    assert_eq!(generation.evidence, Evidence::Measured);
    assert_eq!(generation.unit, Some(ObservationUnit::AcpGeneration));
    assert_eq!(generation.completion_tokens, Some(120));
    assert_eq!(generation.response_millis, Some(1_000));
    assert_eq!(generation.ttft_millis, Some(100));
    assert_eq!(generation.reported_model.as_deref(), Some("verified-model"));
    Ok(())
}

fn cost(
    amount: f64,
    sequence: i64,
    origin: AcpCostSessionOrigin,
    currency: &str,
    external: &str,
) -> Result<AcpCostFact> {
    use crate::{
        AcpCostClassification, AcpCostCoverageScope, AcpCostObservation, AcpRemoteSession,
        CostEvidence, Currency, ReportedCostKind,
    };
    Ok(AcpCostFact {
        agent: agent("session-1", "agent-1")?,
        thread_id: "thread-1".into(),
        observation: AcpCostObservation {
            instance_id: "instance-1".into(),
            session: AcpRemoteSession {
                account_id: "agy".into(),
                external_session_id: external.into(),
            },
            currency: Currency::new(currency)?,
            reported_amount: pl_model::model::parse_decimal(&amount.to_string())?,
            source_sequence: u64::try_from(sequence)?,
            observed_at: 1_700_000_000 + sequence,
            origin,
            kind: ReportedCostKind::Actual,
            classification: AcpCostClassification {
                source: "fixture protocol".into(),
                basis: Some("fixture actual-charge statement".into()),
                evidence: CostEvidence::ProviderConfirmed,
            },
            coverage_scope: AcpCostCoverageScope::Unspecified,
        },
    })
}

async fn assert_cold_cost_summary(db: &impl ConnectionTrait, agent: &CallAgentKey) -> Result<()> {
    use crate::{CostGroupBy, CostGroupKey, CostQuery, CostScope, CostSummary};
    let (key, reducer) = agent_read::agent_cost_reducer(db, agent).await?;
    let mut projection = reducer.query(&CostQuery {
        scope: CostScope::Agent(&key),
        group_by: Some(CostGroupBy::Purpose),
        ..Default::default()
    });
    for costs in std::iter::once(&mut projection.costs)
        .chain(projection.groups.iter_mut().map(|group| &mut group.costs))
    {
        costs.standard.coverage.session_reports.clear();
        costs.actual.coverage.session_reports.clear();
    }
    let key_for = |purpose| (agent.session_id.clone(), agent.agent_id.clone(), purpose);
    let mut expected = BTreeMap::new();
    if projection.costs != CostSummary::default() || !projection.groups.is_empty() {
        expected.insert(key_for(String::new()), projection.costs);
    }
    for group in projection.groups {
        let purpose = match group.key {
            CostGroupKey::Purpose(purpose) => Some(purpose),
            CostGroupKey::Unattributed => None,
            other => panic!("unexpected grouping: {other:?}"),
        };
        expected.insert(key_for(serde_json::to_string(&purpose)?), group.costs);
    }
    assert_eq!(summary::read_material(db, Some(agent)).await?, expected);
    Ok(())
}

async fn flush_material(store: &CallsStore) -> Result<AppliedBatch> {
    let pending = drain_batch(&store.writer).into();
    apply_material_batch(&store.writer, &pending).await
}

#[tokio::test]
async fn session_rollups_batch_by_effective_root_without_replaying_other_scopes() -> Result<()> {
    use crate::{
        AcpCostCoverageScope, AcpCostGap, AcpCostInterval, CostGroupBy, CostQuery, CostValue,
        Currency, Decimal,
    };

    let trace = TraceCollector::default();
    let _dispatch = tracing::dispatcher::set_default(&trace.dispatch());
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let tiny = Decimal::from_str_exact("0.0000000000000000000000000001")?;
    for number in 1..=8 {
        let root = format!("batch-root-{number:02}");
        let bound = store.native_call_sink_for_agent(
            "execution-root-is-not-the-session",
            &format!("{root}-bound"),
            None,
            Some(CallIdentity::new(agent(&root, "same-member")?, "instance")?),
        );
        for copy in 0..2 {
            let mut receipt = native_receipt(&format!("{root}-bound-{copy}"), 10, 0.0)?;
            receipt.billing.accounting.costs =
                super::test_support::estimated_usd(&Decimal::new(number, 4).to_string());
            bound.try_admit_receipt(receipt_event(receipt)?)?;
        }
        let mut unbound = native_receipt(&format!("{root}-unbound"), 10, 0.0)?;
        unbound.billing.purpose = None;
        unbound.billing.accounting.costs = super::test_support::estimated_usd(&tiny.to_string());
        let CostValue::Known { amount, .. } = &mut unbound.billing.accounting.costs.standard.value
        else {
            unreachable!()
        };
        amount.currency = Currency::new("EUR")?;
        store
            .native_call_sink(&root, &format!("{root}-unbound"), None)
            .try_admit_receipt(receipt_event(unbound)?)?;
    }
    let mut report = cost(0.75, 1, AcpCostSessionOrigin::Fresh, "GBP", "batch-remote")?;
    report.agent = agent("batch-root-02", "same-member")?;
    report.thread_id = "batch-root-02-acp".into();
    report.observation.coverage_scope =
        AcpCostCoverageScope::LocalInterval(AcpCostInterval { start: 0, end: 1 });
    store.admit_acp_cost(report)?;
    let mut unknown = cost(
        9.5,
        1,
        AcpCostSessionOrigin::Fresh,
        "GBP",
        "batch-unknown-coverage",
    )?;
    unknown.agent = agent("batch-root-03", "same-member")?;
    unknown.thread_id = "batch-root-03-acp".into();
    store.admit_acp_cost(unknown)?;
    let applied = flush_material(&store).await?;
    assert!(applied.failures.is_empty(), "{:?}", applied.failures);
    store
        .writer
        .db
        .execute_unprepared("INSERT INTO call_session_revisions VALUES('empty-tombstone',0)")
        .await?;

    trace.take("cost_scope_aggregate");
    let rows = store.session_cost_rollups().await?;
    let reads = trace.take("cost_scope_aggregate");
    assert_eq!(
        reads.len(),
        1,
        "expected one partitioned read, not one per root: {reads:?}"
    );
    assert!(reads[0].contains("partitioned=true"), "{reads:?}");
    assert!(reads[0].contains("remote_selections=2"), "{reads:?}");
    assert_eq!(rows.len(), 8);
    for (index, row) in rows.iter().enumerate() {
        let number = i64::try_from(index + 1)?;
        assert_eq!(row.session_id, format!("batch-root-{number:02}"));
        let expected_usd = Decimal::new(number * 2, 4);
        let amounts = &row.costs.standard.amounts;
        assert_eq!(amounts.len(), 2);
        assert_eq!(
            (amounts[0].currency.as_str(), amounts[0].known_amount),
            ("EUR", tiny)
        );
        assert_eq!(
            (amounts[1].currency.as_str(), amounts[1].known_amount),
            ("USD", expected_usd)
        );
        assert_eq!(
            row.costs
                .standard
                .coverage
                .native_attempts
                .known_nonzero_records,
            3
        );
        assert_eq!(row.purpose_costs.len(), 2);
        assert_eq!(row.purpose_costs[0].purpose, None);
        assert_eq!(
            row.purpose_costs[0].costs.standard.amounts[0].known_amount,
            tiny
        );
        assert_eq!(row.purpose_costs[1].purpose.as_deref(), Some("turn"));
        assert_eq!(
            row.purpose_costs[1].costs.standard.amounts[0].known_amount,
            expected_usd
        );
        if number == 2 {
            let actual = &row.costs.actual.amounts;
            assert_eq!(actual.len(), 1);
            assert_eq!(
                (actual[0].currency.as_str(), actual[0].known_amount),
                ("GBP", Decimal::new(75, 2))
            );
        } else {
            assert!(row.costs.actual.amounts.is_empty());
        }
        assert_eq!(
            row.costs.actual.coverage.has_unresolved_reports,
            number == 3
        );
        let session = pl_protocol::SessionId::new(&row.session_id)?;
        assert_eq!(
            store
                .read_session_cost_rollup(Some(&session))
                .await?
                .rollup
                .as_ref(),
            Some(row)
        );
    }

    let global = store
        .read_cost_query(&CostQuery {
            group_by: Some(CostGroupBy::Purpose),
            include_report_details: true,
            ..Default::default()
        })
        .await?;
    assert_eq!(global.groups.len(), 2);
    assert_eq!(
        global.costs.standard.amounts[0].known_amount,
        tiny * Decimal::from(8)
    );
    assert_eq!(
        global.costs.standard.amounts[1].known_amount,
        Decimal::new(72, 4)
    );
    let actual = &global.costs.actual;
    assert_eq!(actual.amounts.len(), 1);
    assert_eq!(
        (
            actual.amounts[0].currency.as_str(),
            actual.amounts[0].known_amount
        ),
        ("GBP", Decimal::new(75, 2))
    );
    let unknown = actual
        .coverage
        .session_reports
        .iter()
        .find(|scope| scope.session.external_session_id == "batch-unknown-coverage")
        .context("unresolved report evidence is still available")?;
    assert!(unknown.covered_scope.is_none());
    assert!(
        unknown
            .unresolved_scope
            .contains(&AcpCostGap::UnspecifiedCoverage)
    );
    advance_processed(&store.writer, store.admitted_ticket());
    store.close().await
}

#[tokio::test]
async fn global_rollup_narrows_after_merging_at_decimal_capacity() -> Result<()> {
    use crate::{CostGroupBy, CostQuery, Decimal};
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let base = "79228162514264337593543950334";
    for (session, id, amount) in [
        ("a", "base", base),
        ("b", "first", "0.5"),
        ("b", "second", "0.5"),
    ] {
        let mut receipt = native_receipt(id, 10, 0.0)?;
        receipt.billing.accounting.costs = crate::test_support::estimated_usd(amount);
        let _ = store
            .native_call_sink_for_agent(
                session,
                id,
                None,
                Some(CallIdentity::new(agent(session, id)?, "instance")?),
            )
            .try_admit_receipt(receipt_event(receipt)?);
    }
    assert!(flush_material(&store).await?.failures.is_empty());
    let rollups = store.session_cost_rollups().await?;
    assert_eq!(
        rollups[1].costs.standard.amounts[0].known_amount,
        Decimal::ONE
    );
    let expected = Decimal::MAX;
    for group_by in [None, Some(CostGroupBy::Purpose)] {
        let projection = store
            .read_cost_query(&CostQuery {
                group_by,
                ..Default::default()
            })
            .await?;
        assert_eq!(projection.costs.standard.amounts[0].known_amount, expected);
        assert!(!projection.costs.standard.coverage.arithmetic_gap);
        if group_by.is_some() {
            assert_eq!(projection.groups[0].costs, projection.costs);
        }
    }

    let mut receipt = native_receipt("excess", 10, 0.0)?;
    receipt.billing.accounting.costs = crate::test_support::estimated_usd("1");
    let _ = store
        .native_call_sink_for_agent(
            "a",
            "excess",
            None,
            Some(CallIdentity::new(agent("a", "base")?, "instance")?),
        )
        .try_admit_receipt(receipt_event(receipt)?);
    assert!(flush_material(&store).await?.failures.is_empty());
    for group_by in [
        None,
        Some(CostGroupBy::Purpose),
        Some(CostGroupBy::Account),
        Some(CostGroupBy::Model),
    ] {
        let result = store
            .read_cost_query(&CostQuery {
                group_by,
                ..Default::default()
            })
            .await?;
        assert!(result.costs.standard.amounts.is_empty());
        assert!(result.costs.standard.coverage.arithmetic_gap);
        assert_eq!(result.costs.standard.coverage.known_nonzero_records, 4);
    }

    advance_processed(&store.writer, store.admitted_ticket());
    store.delete_threads(&["excess".into()]).await?;
    assert_eq!(
        store
            .read_cost_query(&CostQuery::default())
            .await?
            .costs
            .standard
            .amounts[0]
            .known_amount,
        Decimal::MAX
    );
    Ok(())
}

#[tokio::test]
async fn agent_summary_retains_many_purpose_groups() -> Result<()> {
    use crate::Decimal;
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let agent = agent("session", "agent")?;
    let sink = store.native_call_sink_for_agent(
        "session",
        "thread",
        None,
        Some(CallIdentity::new(agent.clone(), "instance")?),
    );
    // Three material rows per purpose, plus the three ungrouped rows.
    for idx in 0..40 {
        let mut receipt = native_receipt(&format!("call-{idx}"), 10, 0.25)?;
        receipt.billing.purpose = Some(format!("purpose-{idx}"));
        let _ = sink.try_admit_receipt(receipt_event(receipt)?);
    }
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(&store.writer.db, &agent).await?;
    let rows = store.session_cost_rollups().await?;
    assert_eq!(rows[0].purpose_costs.len(), 40);
    assert_eq!(
        rows[0].costs.standard.amounts[0].known_amount,
        Decimal::from(10)
    );
    Ok(())
}

async fn assert_cold_session_rollup(store: &CallsStore, session: &str) -> Result<()> {
    use crate::{CostGroupBy, CostGroupKey, CostQuery, CostScope};
    let session = pl_protocol::SessionId::new(session)?;
    // Force the independent historical path with a time range that includes all test facts.
    let mut cold = store
        .read_cost_query(&CostQuery {
            scope: CostScope::Session(&session),
            time_range: Some(i64::MIN..i64::MAX),
            group_by: Some(CostGroupBy::Purpose),
            ..Default::default()
        })
        .await?;
    for costs in
        std::iter::once(&mut cold.costs).chain(cold.groups.iter_mut().map(|group| &mut group.costs))
    {
        costs.standard.coverage.session_reports.clear();
        costs.actual.coverage.session_reports.clear();
    }
    let rollup = store
        .session_cost_rollups()
        .await?
        .into_iter()
        .find(|row| row.session_id == session.as_str());
    if cold.groups.is_empty() && cold.costs == Default::default() {
        assert!(
            rollup.is_none(),
            "empty session {session} still has a rollup"
        );
    } else {
        let rollup = rollup.context("nonempty session has no materialized rollup")?;
        assert_eq!(rollup.costs, cold.costs);
        let groups = cold
            .groups
            .into_iter()
            .map(|group| {
                let purpose = match group.key {
                    CostGroupKey::Purpose(name) => Some(name),
                    CostGroupKey::Unattributed => None,
                    other => panic!("unexpected grouping: {other:?}"),
                };
                (purpose, group.costs)
            })
            .collect::<BTreeMap<_, _>>();
        assert!(
            rollup
                .purpose_costs
                .windows(2)
                .all(|w| w[0].purpose < w[1].purpose)
        );
        assert_eq!(
            rollup
                .purpose_costs
                .into_iter()
                .map(|row| (row.purpose, row.costs))
                .collect::<BTreeMap<_, _>>(),
            groups
        );
    }
    Ok(())
}

#[tokio::test]
async fn session_rollups_are_exact_through_multiple_agents_backfill_and_deletion() -> Result<()> {
    use crate::{CostGroupBy, CostQuery, CostScope, Decimal};
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let alpha = agent("session", "alpha")?;
    let beta = agent("session", "beta")?;
    let sink = |thread, agent| {
        Ok::<_, anyhow::Error>(store.native_call_sink_for_agent(
            "session",
            thread,
            None,
            Some(CallIdentity::new(agent, "instance")?),
        ))
    };
    let precise = "0.1234567890123456789012345678";
    let mut receipt = native_receipt("precise", 10, 0.125)?;
    receipt.billing.accounting.costs = crate::test_support::estimated_usd(precise);
    let _ = sink("alpha-thread", alpha.clone())?.try_admit_receipt(receipt_event(receipt)?);
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_session_rollup(&store, "session").await?;
    let first = store.session_cost_rollups().await?;
    assert_eq!(first.len(), 1);
    assert_eq!(
        first[0].costs.standard.amounts[0].known_amount,
        Decimal::from_str_exact(precise)?
    );

    let mut other = native_receipt("beta", 10, 0.25)?;
    other.billing.purpose = Some("review".into());
    let _ = sink("beta-thread", beta.clone())?.try_admit_receipt(receipt_event(other)?);
    let _ = store
        .native_call_sink("unbound", "legacy", None)
        .try_admit_receipt(native_event("legacy", 10, 0.5)?);
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_session_rollup(&store, "session").await?;
    assert_cold_session_rollup(&store, "unbound").await?;
    let before = store
        .read_cost_query(&CostQuery {
            scope: CostScope::Global,
            group_by: Some(CostGroupBy::Purpose),
            ..Default::default()
        })
        .await?;
    assert_eq!(
        before.costs.standard.amounts[0].known_amount,
        Decimal::from_str_exact("0.8734567890123456789012345678")?
    );
    assert_eq!(before.groups.len(), 2);

    assert!(
        store
            .backfill_agent_identity(&[ThreadAgentMapping::new("legacy", beta.clone())?])
            .await?
            > 0
    );
    assert_cold_session_rollup(&store, "session").await?;
    assert_cold_session_rollup(&store, "unbound").await?;
    let after = store
        .read_cost_query(&CostQuery {
            scope: CostScope::Global,
            group_by: Some(CostGroupBy::Purpose),
            ..Default::default()
        })
        .await?;
    assert_eq!(after.costs, before.costs);
    assert_eq!(after.groups, before.groups);
    assert_eq!(
        store.read_cost_query(&CostQuery::default()).await?.costs,
        after.costs
    );

    advance_processed(&store.writer, store.admitted_ticket());
    store.delete_threads(&["legacy".into()]).await?;
    assert_cold_session_rollup(&store, "session").await?;
    assert_eq!(
        store.session_cost_rollups().await?[0]
            .costs
            .standard
            .amounts[0]
            .known_amount,
        Decimal::from_str_exact("0.3734567890123456789012345678")?
    );
    store
        .delete_threads_and_agents(&["beta-thread".into()], &[beta])
        .await?;
    assert_eq!(store.session_cost_rollups().await?, first);
    let before_remove = store
        .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("session")?))
        .await?;
    store
        .delete_threads_and_agents(&["alpha-thread".into()], &[alpha])
        .await?;
    assert!(store.session_cost_rollups().await?.is_empty());
    let removed = store
        .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("session")?))
        .await?;
    assert!(removed.rollup.is_none());
    assert!(removed.scope_revision > before_remove.scope_revision);
    assert_eq!(
        store
            .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("never-seen")?))
            .await?
            .scope_revision,
        0
    );
    Ok(())
}

#[tokio::test]
async fn generation_details_never_advance_the_cost_scope_or_change_cost_material() -> Result<()> {
    use crate::{CostGroupBy, CostQuery, CostScope, TerminalObservation};

    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let session_id = pl_protocol::SessionId::new("session-1")?;
    let query = CostQuery {
        scope: CostScope::Session(&session_id),
        group_by: Some(CostGroupBy::Account),
        ..Default::default()
    };
    let mut generations = Vec::new();
    for (account, before) in [("alpha", "0.25"), ("beta", "0.75")] {
        let mut terminal = acp_terminal(account, false)?;
        let mut observation: TerminalObservation =
            serde_json::from_str(&terminal.observation_json)?;
        observation.account_id = Some(account.to_owned());
        observation.purpose = Some("review".to_owned());
        observation.costs = crate::test_support::estimated_usd(before);
        terminal.observation_json = serde_json::to_string(&observation)?;
        store.admit_acp_terminal(terminal)?;
        // 每个账号的生成索引必须不同：同一外部证据不能归属两条记录。
        generations.push(acp_generation_for(
            account,
            account,
            u64::from(account == "beta"),
            120,
            true,
        )?);
    }
    assert!(flush_material(&store).await?.failures.is_empty());
    advance_processed(&store.writer, store.admitted_ticket());
    let before = store.read_session_cost_rollup(Some(&session_id)).await?;
    let initial_groups = store.read_cost_query(&query).await?;

    for generation in &generations {
        store.admit_acp_generation(generation.clone())?;
    }
    assert!(flush_material(&store).await?.failures.is_empty());
    let updated = store.read_session_cost_rollup(Some(&session_id)).await?;
    let updated_groups = store.read_cost_query(&query).await?;
    assert_eq!(updated.rollup, before.rollup, "生成明细不携带费用证据");
    assert_eq!(updated_groups.costs, initial_groups.costs);
    // 与费用无关的变化不推进费用水位（design/17）。
    assert_eq!(
        updated.scope_revision, before.scope_revision,
        "生成明细不得推进费用 scope_revision"
    );
    store.close().await
}

/// 独立反例：真实费用变化必须推进费用水位（保留「金额变化推进水位」的行为覆盖）。
#[tokio::test]
async fn a_real_cost_change_advances_the_cost_scope_revision() -> Result<()> {
    use crate::TerminalObservation;

    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let session_id = pl_protocol::SessionId::new("session-1")?;
    let mut first = acp_terminal("alpha", false)?;
    let mut observation: TerminalObservation = serde_json::from_str(&first.observation_json)?;
    observation.account_id = Some("alpha".to_owned());
    observation.costs = crate::test_support::estimated_usd("0.25");
    first.observation_json = serde_json::to_string(&observation)?;
    store.admit_acp_terminal(first)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    advance_processed(&store.writer, store.admitted_ticket());
    let before = store.read_session_cost_rollup(Some(&session_id)).await?;

    // 另一条真实费用记录：费用材料与水位都必须推进。
    let mut second = acp_terminal("beta", false)?;
    let mut observation: TerminalObservation = serde_json::from_str(&second.observation_json)?;
    observation.account_id = Some("beta".to_owned());
    observation.costs = crate::test_support::estimated_usd("0.75");
    second.observation_json = serde_json::to_string(&observation)?;
    store.admit_acp_terminal(second)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let after = store.read_session_cost_rollup(Some(&session_id)).await?;
    assert!(
        after.scope_revision > before.scope_revision,
        "真实费用变化必须推进费用水位"
    );
    store.close().await
}

#[tokio::test]
async fn session_cost_waits_borrow_registration_and_last_drop_reclaims() -> Result<()> {
    use std::future::Future;
    use std::task::{Context, Waker};

    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let session = pl_protocol::SessionId::new("shared")?;
    let mut first = store.subscribe_session_costs(&session);
    let mut second = store.subscribe_session_costs(&session);
    let generation = first.progress_cut()?.generation;
    assert_eq!(second.progress_cut()?.generation, generation);
    assert!(store.has_session_cost_subscribers(&session));
    {
        // The pending future borrows `first`; dropping it releases the borrow,
        // not the registration. It cannot yield a receiver to keep alive.
        let mut cancelled = std::pin::pin!(first.changed());
        assert!(
            cancelled
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }

    store.writer.wake_cost_sessions([session.as_str()]);
    assert!(matches!(
        futures::poll!(Box::pin(first.changed())),
        std::task::Poll::Ready(Ok(()))
    ));
    second.mark_current();
    assert!(futures::poll!(Box::pin(second.changed())).is_pending());
    drop(first);
    assert_eq!(second.progress_cut()?.generation, generation);
    assert!(store.has_session_cost_subscribers(&session));
    drop(second);
    assert!(!store.has_session_cost_subscribers(&session));
    assert!(store.writer.progress().active_costs.is_empty());

    let reopened = store.subscribe_session_costs(&session);
    assert!(reopened.progress_cut()?.generation > generation);
    drop(store);
    let replacement = CallsStore::prepare(&temp.path().join("replacement.sqlite")).await?;
    let replacement_signal = replacement.subscribe_session_costs(&session);
    let replacement_cut = replacement_signal.progress_cut()?;
    assert!(reopened.progress_cut().is_err());
    drop(reopened);
    assert_eq!(replacement_signal.progress_cut()?, replacement_cut);
    drop(replacement_signal);
    assert!(!replacement.has_session_cost_subscribers(&session));
    Ok(())
}

#[tokio::test]
async fn overflowing_session_cost_registration_cannot_release_another_lease() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let session = pl_protocol::SessionId::new("overflow")?;
    let counted = store.subscribe_session_costs(&session);
    let generation = counted.progress_cut()?.generation;

    // Inject only the count boundary; subscribe/drop still run the real paths.
    store
        .writer
        .progress()
        .active_costs
        .get_mut(session.as_str())
        .unwrap()
        .users = usize::MAX;
    let mut overflow = store.subscribe_session_costs(&session);
    assert_eq!(
        overflow.progress_cut().unwrap_err().to_string(),
        "session costs progress registration limit reached"
    );
    assert_eq!(counted.progress_cut()?.generation, generation);
    {
        let mut progress = store.writer.progress();
        let entry = progress.active_costs.get_mut(session.as_str()).unwrap();
        assert_eq!(entry.users, usize::MAX);
        entry.users = 1;
    }

    store.writer.wake_cost_sessions([session.as_str()]);
    assert!(matches!(
        futures::poll!(Box::pin(overflow.changed())),
        std::task::Poll::Ready(Ok(()))
    ));
    drop(counted);
    assert!(store.writer.progress().active_costs.is_empty());
    assert!(store.has_session_cost_subscribers(&session));
    let reopened = store.subscribe_session_costs(&session);
    let reopened_cut = reopened.progress_cut()?;
    assert!(reopened_cut.generation > generation);
    assert!(overflow.progress_view().progress_cut().is_err());
    drop(overflow);
    assert_eq!(reopened.progress_cut()?, reopened_cut);
    drop(reopened);
    assert!(store.writer.progress().active_costs.is_empty());
    assert!(!store.has_session_cost_subscribers(&session));
    Ok(())
}

#[tokio::test]
async fn session_cost_cut_retains_registration_without_retaining_wake_channel() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let session = pl_protocol::SessionId::new("with-view")?;
    let signal = store.subscribe_session_costs(&session);
    let view = signal.progress_view();
    let initial = view.progress_cut()?;
    let id = CallIdentity::new(agent(session.as_str(), "root")?, "session-cost-view")?;
    let _ = store
        .native_call_sink_for_agent("root", "root", None, Some(id))
        .try_admit_receipt(native_event("view-call", 10, 0.25)?);
    assert!(flush_material(&store).await?.failures.is_empty());
    let committed = store.read_session_cost_rollup(Some(&session)).await?;
    let pending = view.progress_cut()?;
    assert!(committed.rollup.is_some() && committed.scope_revision > 0);
    assert!(pending.pending && pending.generation > initial.generation);

    drop(signal);
    assert!(!store.has_session_cost_subscribers(&session));
    assert_eq!(view.progress_cut()?, pending);
    advance_processed(&store.writer, store.admitted_ticket());
    let settled = view.progress_cut()?;
    assert!(!settled.pending && settled.generation > pending.generation);
    drop(view);
    let reopened = store.subscribe_session_costs(&session);
    assert!(reopened.progress_cut()?.generation > settled.generation);
    drop(reopened);
    assert!(store.writer.progress().active_costs.is_empty());
    assert!(!store.has_session_cost_subscribers(&session));
    Ok(())
}

#[tokio::test]
async fn committed_batch_writes_once_and_notifies_every_affected_session() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let db = &store.writer.db;
    db.execute_unprepared(
        "CREATE TABLE observed_rollup_writes (session_id TEXT NOT NULL);
         CREATE TRIGGER observe_rollup_write AFTER INSERT ON call_session_revisions BEGIN
             INSERT INTO observed_rollup_writes VALUES (NEW.session_id);
         END;",
    )
    .await?;
    let mut first = store.subscribe_session_costs(&pl_protocol::SessionId::new("first")?);
    let mut second = store.subscribe_session_costs(&pl_protocol::SessionId::new("second")?);
    let mut idle = store.subscribe_session_costs(&pl_protocol::SessionId::new("idle")?);
    for (session, id) in [("first", "alpha"), ("second", "beta"), ("first", "gamma")] {
        let identity = CallIdentity::new(agent(session, id)?, "instance")?;
        let _ = store
            .native_call_sink_for_agent(session, id, None, Some(identity))
            .try_admit_receipt(native_event(id, 10, 0.25)?);
    }
    first.mark_current();
    second.mark_current();
    assert!(store.session_costs_pending(
        &pl_protocol::SessionId::new("first")?,
        store.processed_ticket()
    ));
    assert!(!store.session_costs_pending(
        &pl_protocol::SessionId::new("idle")?,
        store.processed_ticket()
    ));
    store.start().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        first.changed().await?;
        second.changed().await
    })
    .await??;
    assert!(futures::poll!(Box::pin(idle.changed())).is_pending());
    assert!(!store.session_costs_pending(
        &pl_protocol::SessionId::new("first")?,
        store.processed_ticket()
    ));
    assert!(!store.statistics_gap());
    assert_eq!(
        cells(
            db,
            "SELECT quote(session_id) FROM observed_rollup_writes ORDER BY session_id",
            1
        )
        .await?,
        expected(&[&["'first'"], &["'second'"]])
    );
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn v13_and_original_v14_materialize_rollups_without_rewriting_agent_summary() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    schema::seed_version_for_test(&path, 13, "").await?;
    let db = raw_database(&path).await?;
    for (id, amount, session, agent) in [
        ("one", 0.25, Some("session"), Some("alpha")),
        ("two", 0.5, Some("session"), Some("beta")),
        ("three", 0.125, None, None),
    ] {
        let receipt = native_receipt(id, 10, amount)?;
        let payload = receipt_event(receipt.clone())?.payload;
        db.execute_raw(statement(
            "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,recorded_at,
                        content_hash,billing_json,session_id,agent_id)
             VALUES('native',?,'unbound',?,100,'hash',?,?,?)",
            vec![
                receipt.billing.inference_id.into(),
                id.into(),
                serde_json::to_string(&payload)?.into(),
                session.into(),
                agent.into(),
            ],
        ))
        .await?;
    }
    let v13 = temp.path().join("v13.sqlite");
    db.execute_raw(statement(
        "VACUUM INTO ?",
        vec![v13.to_str().context("fixture path")?.into()],
    ))
    .await?;
    let earlier = temp.path().join("maintenance-1.sqlite");
    let later = temp.path().join("maintenance-2.sqlite");
    schema::prepare_schema_15_for_test(&db, temp.path()).await?;
    for target in [&earlier, &later] {
        db.execute_raw(statement(
            "VACUUM INTO ?",
            vec![target.to_str().context("fixture path")?.into()],
        ))
        .await?;
    }
    db.close().await?;

    let store = CallsStore::prepare(&v13).await?;
    let db = &store.writer.db;
    assert_eq!(
        scalar(db, "SELECT quote(schema_version) FROM calls_meta")
            .await?
            .as_deref(),
        Some("16")
    );
    assert_cold_session_rollup(&store, "session").await?;
    assert_cold_session_rollup(&store, "unbound").await?;
    let migrated = store.session_cost_rollups().await?;
    assert_eq!(migrated.len(), 2);
    let summary = summary::read_material(db, None).await?;
    store.close().await?;
    drop(store);

    let db = raw_database(&earlier).await?;
    db.execute_unprepared(
        "DROP TABLE session_cost_rollups; DROP TABLE agent_statistics;
         DROP INDEX acp_cost_reports_current; DROP INDEX acp_cost_reports_by_lease;
         DROP TABLE acp_cost_selections;
         DROP INDEX acp_cost_owners_by_account;
         DROP INDEX api_call_ledger_by_cost_account;
         DROP INDEX api_call_ledger_by_cost_time;
         DROP INDEX acp_cost_reports_by_account;
         DROP INDEX acp_cost_reports_by_time;
         DROP INDEX acp_cost_reports_rejected_scopes;
         ALTER TABLE api_call_ledger DROP COLUMN effective_cost_account;
         ALTER TABLE api_call_ledger DROP COLUMN effective_cost_at;
         CREATE TABLE acp_cost_state (session_id TEXT, agent_id TEXT);
         ALTER TABLE acp_cost_owners DROP COLUMN report_head_json;
         DROP INDEX acp_ledger_by_remote; DROP INDEX acp_ledger_unbound_by_account;
         ALTER TABLE api_call_ledger DROP COLUMN acp_remote_account;
         ALTER TABLE api_call_ledger DROP COLUMN acp_remote_id;
         ALTER TABLE api_call_ledger DROP COLUMN acp_prompt_account;
         ALTER TABLE api_call_ledger DROP COLUMN acp_prompt_start;
         ALTER TABLE acp_cost_reports DROP COLUMN lease_current; PRAGMA user_version=1",
    )
    .await?;
    db.close().await?;
    let reopened = CallsStore::prepare(&earlier).await?;
    assert_eq!(reopened.session_cost_rollups().await?, migrated);
    assert_eq!(
        summary::read_material(&reopened.writer.db, None).await?,
        summary
    );
    reopened.close().await?;
    drop(reopened);
    let db = raw_database(&later).await?;
    db.execute_unprepared(
        "ALTER TABLE session_cost_rollups DROP COLUMN committed_revision;
         ALTER TABLE session_cost_rollups DROP COLUMN aggregate_json;
         ALTER TABLE session_cost_rollups ADD COLUMN rollup_json TEXT NOT NULL DEFAULT 'null';
         DROP TABLE agent_statistics;
         DROP INDEX acp_cost_reports_current; DROP INDEX acp_cost_reports_by_lease;
         DROP TABLE acp_cost_selections;
         DROP INDEX acp_cost_owners_by_account;
         DROP INDEX api_call_ledger_by_cost_account;
         DROP INDEX api_call_ledger_by_cost_time;
         DROP INDEX acp_cost_reports_by_account;
         DROP INDEX acp_cost_reports_by_time;
         DROP INDEX acp_cost_reports_rejected_scopes;
         ALTER TABLE api_call_ledger DROP COLUMN effective_cost_account;
         ALTER TABLE api_call_ledger DROP COLUMN effective_cost_at;
         CREATE TABLE acp_cost_state (session_id TEXT, agent_id TEXT);
         ALTER TABLE acp_cost_owners DROP COLUMN report_head_json;
         DROP INDEX acp_ledger_by_remote; DROP INDEX acp_ledger_unbound_by_account;
         ALTER TABLE api_call_ledger DROP COLUMN acp_remote_account;
         ALTER TABLE api_call_ledger DROP COLUMN acp_remote_id;
         ALTER TABLE api_call_ledger DROP COLUMN acp_prompt_account;
         ALTER TABLE api_call_ledger DROP COLUMN acp_prompt_start;
         ALTER TABLE acp_cost_reports DROP COLUMN lease_current; PRAGMA user_version=2",
    )
    .await?;
    db.close().await?;
    let reopened = CallsStore::prepare(&later).await?;
    assert_eq!(reopened.session_cost_rollups().await?, migrated);
    let cut = reopened
        .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("session")?))
        .await?;
    assert!(cut.scope_revision > 0);
    assert_eq!(cut.scope_revision, cut.ledger_clock);
    assert_eq!(
        summary::read_material(&reopened.writer.db, None).await?,
        summary
    );
    Ok(())
}

#[tokio::test]
async fn unbound_billing_retracts_only_committed_facts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let db = &store.writer.db;
    let key = CallAgentKey::unbound("root");
    let admit = |id, thread| -> Result<_> {
        store.admit_billing(
            "root",
            thread,
            &native_receipt(id, 10, 0.25)?.billing,
            CallStatus::Committed,
            CallRetention::Turn,
        )
    };
    admit("first", "remove")?;
    assert!(flush_material(&store).await?.failures.is_empty());
    admit("second", "keep")?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &key).await?;
    assert_cold_session_rollup(&store, "root").await?;
    let committed = store.session_cost_rollups().await?;
    let revision = summary::projection_revision(db).await?;

    db.execute_unprepared(
        "CREATE TABLE parent(id INTEGER PRIMARY KEY);
         CREATE TABLE probe(parent INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_rollup_commit AFTER UPDATE ON call_session_revisions BEGIN
             INSERT INTO probe VALUES(1);
         END;",
    )
    .await?;
    admit("third", "keep")?;
    let error = flush_material(&store)
        .await
        .err()
        .context("expected commit failure")?;
    assert!(format!("{error:#}").contains("FOREIGN KEY constraint failed"));
    assert_eq!(summary::projection_revision(db).await?, revision);
    assert_eq!(store.session_cost_rollups().await?, committed);
    assert_cold_cost_summary(db, &key).await?;

    db.execute_unprepared("DROP TRIGGER reject_rollup_commit")
        .await?;
    admit("third", "keep")?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &key).await?;
    advance_processed(&store.writer, store.admitted_ticket());
    let before_delete = summary::projection_revision(db).await?;
    store.delete_threads(&["remove".into()]).await?;
    assert!(summary::projection_revision(db).await? > before_delete);
    assert_cold_session_rollup(&store, "root").await?;
    admit("fourth", "keep")?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &key).await?;
    assert_cold_session_rollup(&store, "root").await?;
    Ok(())
}

#[tokio::test]
async fn incremental_agent_costs_match_cold_replay_across_batches_and_rollback() -> Result<()> {
    use crate::{AcpCostCoverageScope, AcpCostInterval};
    use pl_model::model::{CostEvidence, CostValue, Currency, ZeroCostReason};
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let db = &store.writer.db;
    let agent = agent("session-1", "agent-1")?;
    let sink = store.native_call_sink_for_agent(
        "root",
        "thread",
        None,
        Some(CallIdentity::new(agent.clone(), "instance-1")?),
    );
    let known = native_event("known", 12, 0.25)?;
    let _ = sink.try_admit_receipt(known.clone());
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;

    let mut zero = native_receipt("zero", 12, 0.0)?;
    zero.billing.accounting.costs.standard.value = CostValue::Zero {
        currency: Some(Currency::new("USD")?),
        reason: ZeroCostReason::NoCharge,
        evidence: CostEvidence::OfficialTariff,
    };
    let mut unknown = native_receipt("unknown", 12, 0.0)?;
    unknown.billing.accounting.costs = Default::default();
    let _ = sink.try_admit_receipt(receipt_event(zero)?);
    let _ = sink.try_admit_receipt(receipt_event(unknown)?);
    let _ = sink.try_admit_receipt(known);
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM api_call_ledger")
            .await?
            .as_deref(),
        Some("3")
    );

    let report = |amount, sequence, end| -> Result<_> {
        let mut fact = cost(
            amount,
            sequence,
            AcpCostSessionOrigin::Fresh,
            "USD",
            "remote",
        )?;
        fact.observation.coverage_scope =
            AcpCostCoverageScope::LocalInterval(AcpCostInterval { start: 0, end });
        Ok(fact)
    };
    store.admit_acp_cost(report(0.2, 1, 1)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;

    // Duplicate reports must not add another delta. Same-value reports still
    // advance ordering; seq 2 must be rejected after successful seq 3.
    store.admit_acp_cost(report(0.2, 1, 1)?)?;
    store.admit_acp_cost(report(0.2, 3, 1)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    store.admit_acp_cost(report(0.3, 2, 2)?)?;
    let batch = flush_material(&store).await?;
    assert!(
        matches!(batch.failures.as_slice(), [(_, message, _)] if message.contains("out of order"))
    );
    assert_cold_cost_summary(db, &agent).await?;

    // A deferred foreign key fails the outer commit, after the reducer and
    // summary have both been updated inside the transaction.
    db.execute_unprepared(
        "CREATE TABLE cost_commit_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE cost_commit_probe(parent INTEGER REFERENCES cost_commit_parent(id)
             DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER reject_cost_commit AFTER INSERT ON acp_cost_reports BEGIN
             INSERT INTO cost_commit_probe VALUES(1);
         END;",
    )
    .await?;
    store.admit_acp_cost(report(0.8, 4, 2)?)?;
    let error = flush_material(&store)
        .await
        .err()
        .context("expected commit failure")?;
    assert!(format!("{error:#}").contains("FOREIGN KEY constraint failed"));
    assert_cold_cost_summary(db, &agent).await?;
    assert_eq!(
        cost_state(db, "USD", "remote")
            .await?
            .map(|(_, amount, _)| amount)
            .as_deref(),
        Some("0.2")
    );

    db.execute_unprepared("DROP TRIGGER reject_cost_commit")
        .await?;
    store.admit_acp_cost(report(0.35, 4, 2)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;
    assert_eq!(
        cost_state(db, "USD", "remote")
            .await?
            .map(|(_, amount, _)| amount)
            .as_deref(),
        Some("0.35")
    );

    let mut terminal = acp_terminal("replaceable", false)?;
    let mut observation: crate::TerminalObservation =
        serde_json::from_str(&terminal.observation_json)?;
    observation.costs = crate::test_support::estimated_usd("0.1");
    terminal.observation_json = serde_json::to_string(&observation)?;
    store.admit_acp_terminal(terminal)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;
    store.admit_acp_generation(acp_generation("replaceable", 0, 100, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;
    Ok(())
}

#[tokio::test]
async fn thread_deletion_and_identity_backfill_move_committed_costs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let db = &store.writer.db;
    let agent = agent("session-1", "agent-1")?;
    let sink = store.native_call_sink_for_agent(
        "root",
        "keep",
        None,
        Some(CallIdentity::new(agent.clone(), "instance-1")?),
    );
    let _ = sink.try_admit_receipt(native_event("initial", 12, 0.25)?);
    let _ = store
        .native_call_sink("root", "legacy", None)
        .try_admit_receipt(native_event("unbound", 12, 0.5)?);
    assert!(flush_material(&store).await?.failures.is_empty());

    assert!(
        store
            .backfill_agent_identity(&[ThreadAgentMapping::new("legacy", agent.clone())?])
            .await?
            > 0
    );
    let _ = sink.try_admit_receipt(native_event("after-backfill", 12, 0.1)?);
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;

    // The test drives the material batches itself, so advance the writer's
    // normal drain barrier before using the production deletion operation.
    advance_processed(&store.writer, store.admitted_ticket());
    store.delete_threads(&["legacy".into()]).await?;
    let _ = sink.try_admit_receipt(native_event("after-delete", 12, 0.05)?);
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;
    assert_eq!(
        scalar(
            db,
            "SELECT quote(COUNT(*)) FROM api_call_ledger WHERE thread_id='legacy'"
        )
        .await?
        .as_deref(),
        Some("0")
    );
    Ok(())
}

#[tokio::test]
async fn appending_native_and_other_remote_costs_ignores_an_unrelated_head() -> Result<()> {
    use crate::AcpCostSessionOrigin::Fresh;

    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let untouched = cost(0.25, 1, Fresh, "USD", "unrelated")?;
    store.admit_acp_cost(untouched.clone())?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let db = &store.writer.db;
    db.execute_unprepared(
        "UPDATE acp_cost_owners SET report_head_json='malformed'
         WHERE external_session_id='unrelated'",
    )
    .await?;
    let owner = untouched.agent.clone();
    let mut different = cost(0.5, 2, Fresh, "USD", "target")?;
    different.observation.session.account_id = "other-account".into();
    store.admit_acp_cost(different)?;
    let _ = store
        .native_call_sink_for_agent(
            "root",
            "native-thread",
            None,
            Some(CallIdentity::new(owner.clone(), "native")?),
        )
        .try_admit_receipt(native_event("independent-native", 10, 0.125)?);
    assert!(flush_material(&store).await?.failures.is_empty());
    let summary = store.read_agent_material(&owner).await?;
    assert_eq!(summary.totals.measured.output_tokens.known, 10);
    assert_eq!(
        summary.cost.standard.amounts[0]
            .known_amount
            .normalize()
            .to_string(),
        "0.125"
    );
    let row = db
        .query_one_raw(statement(
            "SELECT report_head_json FROM acp_cost_owners WHERE external_session_id='unrelated'",
            vec![],
        ))
        .await?
        .context("unrelated owner still exists")?;
    assert_eq!(row.try_get::<String>("", "report_head_json")?, "malformed");
    Ok(())
}

async fn cost_state(
    db: &impl ConnectionTrait,
    currency: &str,
    external: &str,
) -> Result<Option<(String, String, i64)>> {
    let remote = crate::AcpRemoteSession {
        account_id: "agy".into(),
        external_session_id: external.into(),
    };
    let Some(owner) = db.query_one_raw(statement(
        "SELECT session_id,agent_id FROM acp_cost_owners WHERE account_id=? AND external_session_id=?",
        vec![remote.account_id.clone().into(), remote.external_session_id.clone().into()],
    )).await? else {
        return Ok(None);
    };
    let owner = CallAgentKey::new(
        owner.try_get::<String>("", "session_id")?,
        owner.try_get::<String>("", "agent_id")?,
    )?;
    let state = agent_read::AgentCostState::load_remote_reports(db, &owner, &remote).await?;
    state
        .reducer
        .acp_streams(&state.key)
        .find(|stream| stream.report.currency.as_str() == currency)
        .map(|stream| {
            Ok((
                stream.baseline.normalize().to_string(),
                stream.report.reported_amount.normalize().to_string(),
                i64::try_from(
                    state
                        .reducer
                        .report_mutation(&stream.report)
                        .context("accepted stream")?
                        .last_accepted_sequence,
                )?,
            ))
        })
        .transpose()
}

#[tokio::test]
async fn acp_report_head_keeps_the_primary_total_and_quarantined_currency() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
    let db = &store.writer.db;
    let fresh = AcpCostSessionOrigin::Fresh;
    let adopted = AcpCostSessionOrigin::Adopted;
    let expected = |baseline: &str, reported: &str, sequence| {
        Some((baseline.to_owned(), reported.to_owned(), sequence))
    };

    store.admit_acp_cost(cost(0.20, 1, fresh, "USD", "remote-new")?)?;
    store.admit_acp_cost(cost(0.20, 2, fresh, "USD", "remote-new")?)?;
    settle(&store).await?;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    assert_eq!(
        cost_state(db, "USD", "remote-new").await?,
        expected("0", "0.2", 2)
    );

    store.admit_acp_cost(cost(0.35, 3, fresh, "USD", "remote-new")?)?;
    store.admit_acp_cost(cost(0.30, 4, fresh, "USD", "remote-new")?)?;
    settle(&store).await?;
    assert_eq!(
        cost_state(db, "USD", "remote-new").await?,
        expected("0", "0.35", 3)
    );
    assert!(store.statistics_gap());
    assert!(store.last_error().unwrap().contains("regressed"));
    assert!(
        store
            .admit_acp_cost(cost(-0.01, 5, fresh, "USD", "remote-new")?)
            .is_err()
    );
    assert_eq!(store.admitted_ticket(), 4);

    // A second currency retains its diagnostic head and rejection without contributing an amount.
    store.admit_acp_cost(cost(1.0, 1, fresh, "EUR", "remote-new")?)?;
    settle(&store).await?;
    assert_eq!(
        cost_state(db, "EUR", "remote-new").await?,
        expected("0", "1", 1)
    );
    let rejected = db.query_one_raw(statement(
        "SELECT rejection FROM acp_cost_reports WHERE currency='EUR' AND external_session_id='remote-new'",
        vec![],
    )).await?.context("quarantined EUR evidence")?;
    assert!(
        rejected
            .try_get::<String>("", "rejection")?
            .contains("changed currency")
    );

    store.admit_acp_cost(cost(0.20, 1, adopted, "USD", "remote-adopted")?)?;
    store.admit_acp_cost(cost(0.35, 2, adopted, "USD", "remote-adopted")?)?;
    settle(&store).await?;
    assert_eq!(
        cost_state(db, "USD", "remote-adopted").await?,
        expected("0.2", "0.35", 2)
    );
    store.admit_acp_cost(cost(0.40, 1, fresh, "USD", "remote-adopted")?)?;
    settle(&store).await?;
    assert!(store.last_error().unwrap().contains("out of order"));
    let mut resumed = cost(0.50, 1, adopted, "USD", "remote-adopted")?;
    resumed.observation.instance_id = "reconnected".into();
    resumed.observation.observed_at = cost(0.35, 2, adopted, "USD", "remote-adopted")?
        .observation
        .observed_at;
    store.admit_acp_cost(resumed)?;
    settle(&store).await?;
    assert_eq!(
        cost_state(db, "USD", "remote-adopted").await?,
        expected("0.2", "0.5", 1)
    );
    // The compact material records an unresolved report without enumerating remote diagnostics.
    let owner = agent("session-1", "agent-1")?;
    let material = store.read_agent_material(&owner).await?;
    assert!(material.cost.standard.amounts.is_empty() && material.cost.actual.amounts.is_empty());
    assert!(material.cost.actual.coverage.has_unresolved_reports);
    let query_agent = crate::AgentKey {
        session_id: pl_protocol::SessionId::new(owner.session_id)?,
        agent_id: pl_protocol::AgentId::new(owner.agent_id)?,
    };
    let detail = store
        .read_cost_query(&crate::CostQuery {
            scope: crate::CostScope::Agent(&query_agent),
            include_report_details: true,
            ..Default::default()
        })
        .await?;
    assert!(
        detail
            .costs
            .actual
            .coverage
            .session_reports
            .iter()
            .any(|entry| {
                entry
                    .unresolved_scope
                    .contains(&crate::AcpCostGap::CurrencyChanged)
            })
    );

    let mut stranger = cost(1.0, 9, fresh, "GBP", "remote-new")?;
    stranger.agent = agent("session-1", "agent-2")?;
    stranger.thread_id = "stranger-thread".into();
    store.admit_acp_cost(stranger)?;
    settle(&store).await?;
    assert!(
        store
            .last_error()
            .unwrap()
            .contains("already belongs to another agent")
    );
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM acp_cost_owners").await?,
        Some("2".into())
    );

    let mut other = cost(5.0, 1, fresh, "USD", "remote-other")?;
    other.agent = agent("session-2", "agent-1")?;
    other.thread_id = "other-thread".into();
    store.admit_acp_cost(other)?;
    settle(&store).await?;
    store
        .delete_threads_and_agents(&[], &[agent("session-1", "agent-1")?])
        .await?;
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM acp_cost_owners").await?,
        Some("1".into())
    );
    let before = store.admitted_ticket();
    assert!(
        store
            .admit_acp_cost(cost(9.0, 9, fresh, "USD", "remote-new")?)
            .is_err()
    );
    assert_eq!(store.admitted_ticket(), before);
    assert_eq!(
        store.last_error(),
        None,
        "late submission to a tombstoned agent is not a writer failure"
    );
    assert_eq!(
        cost_state(db, "USD", "remote-other").await?,
        expected("0", "5", 1)
    );
    store.close().await
}

#[tokio::test]
async fn native_and_acp_share_admission_capacity_including_the_in_flight_batch() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let native_agent = agent("session", "native")?;
    let native = store.native_call_sink_for_agent(
        "root",
        "native-thread",
        None,
        Some(CallIdentity::new(native_agent.clone(), "native-instance")?),
    );
    let receipt = native_event("replayed", 10, 1.0)?;
    for _ in 0..MAX_QUEUE_MUTATIONS {
        let _ = native.try_admit_receipt(receipt.clone());
    }
    let before = store.admitted_ticket();
    assert_eq!(before, MAX_QUEUE_MUTATIONS as u64);
    let pending = take_batch(&store.writer, true);
    assert!(!pending.is_empty());
    let acp = acp_terminal("acp:gen:1", true)?;
    let acp_agent = acp.agent.clone();
    assert!(store.admit_acp_terminal(acp).is_err());
    assert_eq!(store.admitted_ticket(), before);
    assert!(store.agent_progress(&acp_agent).gap);
    assert!(!store.agent_progress(&native_agent).gap);
    clear_reservation(&store.writer);
    assert_eq!(
        store.admit_acp_terminal(acp_terminal("acp:gen:1", true)?)?,
        before + 1
    );
    store.close().await
}

#[tokio::test]
async fn recent_performance_window_keeps_the_full_ledger_and_accumulated_costs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
    let mut old = native_receipt("old-thread-call", 25, 0.0)?;
    old.turn_id = Some("old-turn".into());
    old.billing.recorded_at = 100;
    let old_id = old.billing.inference_id.clone();
    let mut old_event = receipt_event(old)?;
    old_event.turn_id = Some("old-turn".into());
    store
        .native_call_sink("root", "old-thread", None)
        .try_admit_receipt(old_event)?;
    let sink = store.native_call_sink("root", "thread", None);
    for index in 0..(PERFORMANCE_SAMPLE_LIMIT + 5) {
        let _ = sink.try_admit_receipt(native_event(&format!("call-{index:04}"), 10, 0.01)?);
    }
    settle(&store).await?;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    let db = &store.writer.db;
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM api_call_ledger").await?,
        Some("3006".to_owned())
    );
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM call_performance_facts").await?,
        Some("3006".to_owned())
    );
    let recent = store.recent_performance_samples(5_000).await?;
    assert_eq!(recent.len(), 3_000);
    assert!(!recent.iter().any(|sample| sample.call_id == old_id));
    let speed = store.thread_usage("old-thread").await?.throughput;
    assert_eq!(speed.turn_id, "old-turn");
    assert_eq!(speed.completion_tokens, 25);
    assert_eq!(speed.response_millis, 1_000);
    let rollup = &store.session_cost_rollups().await?[0];
    assert_eq!(rollup.costs.standard.amounts[0].currency.as_str(), "USD");
    assert_eq!(
        rollup.costs.standard.amounts[0].known_amount,
        crate::Decimal::from_str_exact("30.05")?
    );
    assert_eq!(
        store.thread_usage("thread").await?.totals.inference_count,
        3_005
    );
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn native_append_reads_and_writes_bounded_material_at_each_history_size() -> Result<()> {
    const SAMPLES: usize = 2;
    // Seed actual older calls; writer decisions must not depend on an accumulated
    // usage or cost payload. The triggers below count only scope revision changes.
    for (history, members) in [(10, 1), (12, 3)] {
        let directory = tempfile::tempdir()?;
        let store = CallsStore::prepare(&directory.path().join("calls.sqlite")).await?;
        let db = &store.writer.db;
        let tx = db.begin().await?;
        tx.execute_raw(statement(
            "WITH RECURSIVE calls(n) AS (
                 SELECT 0 UNION ALL SELECT n+1 FROM calls WHERE n+1<?1
             )
             INSERT INTO api_call_ledger(
                kind,inference_id,root_thread_id,thread_id,recorded_at,content_hash,legacy_billing_evidence,session_id,agent_id
             )
             SELECT 'native','legacy-'||n,'bench','thread-'||(n%?2),0,'legacy','{}','bench','agent-'||(n%?2)
             FROM calls",
            vec![i64::from(history).into(), i64::from(members).into()],
        )).await?;
        for id in 0..members {
            tx.execute_raw(statement(
                "INSERT INTO call_agent_revisions(session_id,agent_id,revision) VALUES('bench',?,0)",
                vec![format!("agent-{id}").into()],
            )).await?;
        }
        tx.execute_unprepared("INSERT INTO call_session_revisions VALUES('bench',0)")
            .await?;
        tx.commit().await?;

        db.execute_unprepared(
            "CREATE TABLE aggregate_writes(scope TEXT NOT NULL);
             CREATE TRIGGER count_agent_writes AFTER UPDATE ON call_agent_revisions BEGIN
                INSERT INTO aggregate_writes VALUES('agent'); END;
             CREATE TRIGGER count_session_writes AFTER UPDATE ON call_session_revisions BEGIN
                INSERT INTO aggregate_writes VALUES('session'); END",
        )
        .await?;
        let key = agent("bench", "agent-0")?;
        let sink = store.native_call_sink_for_agent(
            "bench",
            "thread-0",
            None,
            Some(CallIdentity::new(key.clone(), "bench")?),
        );
        for id in 0..SAMPLES {
            let record = native_event(&format!("append-{id}"), 10, 0.25)?;
            let _ = sink.try_admit_receipt(record);
            assert!(flush_material(&store).await?.failures.is_empty());
            let state = store.read_agent_material(&key).await?;
            assert_eq!(
                state.totals.native_api_attempts.succeeded,
                u64::try_from(id + 1)?
            );
        }
        assert_eq!(cells(db, "SELECT quote(scope),quote(COUNT(*)) FROM aggregate_writes GROUP BY scope ORDER BY scope", 2).await?, expected(&[&["'agent'", "2"], &["'session'", "2"]]));
        let (agent, reducer) = agent_read::agent_cost_reducer(db, &key).await?;
        let oracle = reducer.agent_snapshot(&agent);
        assert_eq!(store.read_agent_material(&key).await?.cost, oracle.costs);
        store.close().await?;
    }
    Ok(())
}

fn scoped_cost_prompt(id: u64, thread: &str, start: u64, end: u64) -> Result<AcpTerminalFact> {
    use crate::{AcpCostInterval, AcpPromptCostScope, AcpRemoteSession, TerminalObservation};
    let mut fact = acp_terminal(&format!("scale:{id}"), false)?;
    fact.thread_id = thread.into();
    let mut terminal: TerminalObservation = serde_json::from_str(&fact.observation_json)?;
    terminal.acp_cost_scope = Some(AcpPromptCostScope {
        session: AcpRemoteSession {
            account_id: "agy".into(),
            external_session_id: "scale".into(),
        },
        interval: Some(AcpCostInterval { start, end }),
    });
    if id.is_multiple_of(4) {
        terminal.costs = crate::test_support::estimated_usd("0.125");
        terminal.costs.actual = terminal.costs.standard.clone();
    }
    fact.observation_json = serde_json::to_string(&terminal)?;
    Ok(fact)
}

fn scoped_cost_report(amount: f64, sequence: i64, end: u64) -> Result<AcpCostFact> {
    use crate::{AcpCostCoverageScope, AcpCostInterval};
    let mut report = cost(
        amount,
        sequence,
        AcpCostSessionOrigin::Fresh,
        "USD",
        "scale",
    )?;
    report.observation.coverage_scope =
        AcpCostCoverageScope::LocalInterval(AcpCostInterval { start: 0, end });
    Ok(report)
}

#[tokio::test]
async fn acp_incremental_selection_respects_coverage_blockers_and_thread_deletion() -> Result<()> {
    use crate::{CostGroupBy, CostQuery, CostScope};
    let trace = TraceCollector::default();
    let dispatch = trace.dispatch();
    let _trace = tracing::dispatcher::set_default(&dispatch);
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let store = CallsStore::prepare(&path).await?;
    let owner = agent("session-1", "agent-1")?;
    let db = &store.writer.db;

    store.admit_acp_terminal(scoped_cost_prompt(0, "keep", 0, 1)?)?;
    store.admit_acp_terminal(scoped_cost_prompt(4, "keep", 2, 3)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert!(trace.take("acp_cost_reselect").is_empty());
    let estimated_report = |amount, sequence, end| -> Result<_> {
        let mut report = scoped_cost_report(amount, sequence, end)?;
        report.observation.classification.evidence = crate::CostEvidence::ProviderReported;
        Ok(report)
    };
    store.admit_acp_cost(estimated_report(0.5, 1, 2)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let events = trace.take("acp_cost_reselect");
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(events[0].contains("returned_rows=2"), "{events:?}");

    store.admit_acp_cost(estimated_report(0.75, 2, 3)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let events = trace.take("acp_cost_reselect");
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(
        events[0].contains("extended coverage") && events[0].contains("returned_rows=1"),
        "{events:?}"
    );
    assert_cold_cost_summary(db, &owner).await?;
    store.admit_acp_terminal(scoped_cost_prompt(16, "keep", 0, 1)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert!(trace.take("acp_cost_reselect").is_empty());
    assert_cold_cost_summary(db, &owner).await?;

    store.admit_acp_terminal(scoped_cost_prompt(8, "blocker-one", 2, 5)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_eq!(trace.take("acp_cost_reselect").len(), 1);
    store.admit_acp_terminal(scoped_cost_prompt(12, "blocker-two", 1, 4)?)?;
    store.admit_acp_cost(scoped_cost_report(1.0, 3, 3)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert!(trace.take("acp_cost_reselect").is_empty());
    let blocked = store.read_agent_material(&owner).await?;
    assert!(blocked.cost.actual.coverage.has_unresolved_reports);
    assert_eq!(
        blocked
            .cost
            .actual
            .coverage
            .acp_prompts
            .covered_by_session_report,
        0
    );
    assert_cold_cost_summary(db, &owner).await?;
    advance_processed(&store.writer, store.admitted_ticket());
    store
        .delete_threads(&["blocker-one".into(), "blocker-two".into()])
        .await?;
    assert_cold_cost_summary(db, &owner).await?;
    let session = pl_protocol::SessionId::new("session-1")?;
    let settled = store
        .read_cost_query(&CostQuery {
            scope: CostScope::Session(&session),
            group_by: Some(CostGroupBy::Purpose),
            include_report_details: true,
            ..Default::default()
        })
        .await?;
    assert!(!settled.costs.actual.coverage.has_unresolved_reports);
    assert_eq!(
        settled
            .costs
            .actual
            .coverage
            .acp_prompts
            .covered_by_session_report,
        3
    );
    assert_eq!(
        settled.costs.actual.amounts[0].known_amount.to_string(),
        "1"
    );
    assert_eq!(
        settled.costs.actual.coverage.session_reports[0].confirmed_reports,
        3
    );
    assert_eq!(
        settled.costs.standard.amounts[0].known_amount.to_string(),
        "0.375"
    );
    Ok(())
}

#[tokio::test]
async fn acp_scope_io_scales_with_changed_coverage_not_prompt_history() -> Result<()> {
    use crate::{CostGroupBy, CostQuery, CostScope};
    let trace = TraceCollector::default();
    let dispatch = trace.dispatch();
    let _trace = tracing::dispatcher::set_default(&dispatch);
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let mut store = CallsStore::prepare(&path).await?;
    let owner = agent("session-1", "agent-1")?;
    let session = pl_protocol::SessionId::new("session-1")?;
    let key = crate::AgentKey {
        session_id: session.clone(),
        agent_id: pl_protocol::AgentId::new("agent-1")?,
    };
    let mut sequence = 0;
    let mut amount = 0.0;
    let mut id = 0;
    let mut baseline = 0;
    for size in [10u64, 20] {
        while baseline < size {
            let start = baseline;
            let end = size.min(start + u64::try_from(MAX_BATCH_MUTATIONS)?);
            while baseline < end {
                store.admit_acp_terminal(scoped_cost_prompt(
                    id,
                    "scale-prompts",
                    baseline * 2,
                    baseline * 2 + 1,
                )?)?;
                id += 1;
                baseline += 1;
            }
            let applied = flush_material(&store).await?;
            assert!(applied.failures.is_empty(), "{:?}", applied.failures);
            assert_eq!(u64::try_from(applied.completed)?, end - start);
        }
        let mut end = size * 2;
        sequence += 1;
        amount += 1.0;
        store.admit_acp_cost(scoped_cost_report(amount, sequence, end)?)?;
        let applied = flush_material(&store).await?;
        assert!(applied.failures.is_empty(), "{:?}", applied.failures);
        let reselection = trace.take("acp_cost_reselect");
        assert_eq!(reselection.len(), 1, "{reselection:?}");

        let db = &store.writer.db;
        db.execute_unprepared(
            "CREATE TABLE IF NOT EXISTS acp_probe_writes(scope TEXT);
             DELETE FROM acp_probe_writes;
             CREATE TRIGGER IF NOT EXISTS acp_probe_agent AFTER UPDATE ON call_agent_revisions
             BEGIN INSERT INTO acp_probe_writes VALUES('agent'); END;
             CREATE TRIGGER IF NOT EXISTS acp_probe_session AFTER UPDATE ON call_session_revisions
             BEGIN INSERT INTO acp_probe_writes VALUES('session'); END;
             CREATE TRIGGER IF NOT EXISTS acp_probe_remote AFTER UPDATE ON acp_cost_selections
             BEGIN INSERT INTO acp_probe_writes VALUES('remote'); END;",
        )
        .await?;
        for _ in 0..2 {
            store.admit_acp_terminal(scoped_cost_prompt(
                id,
                "outside",
                200_010 + id * 2,
                200_011 + id * 2,
            )?)?;
            let applied = flush_material(&store).await?;
            assert!(applied.failures.is_empty(), "{:?}", applied.failures);
            id += 1;

            sequence += 1;
            store.admit_acp_cost(scoped_cost_report(amount, sequence, end)?)?;
            let applied = flush_material(&store).await?;
            assert!(applied.failures.is_empty(), "{:?}", applied.failures);

            // A positive move at the same evidence requires larger covered authority.
            // These 20 suffixes contain no stored prompt.
            sequence += 1;
            end += 1;
            amount += 1.0;
            store.admit_acp_cost(scoped_cost_report(amount, sequence, end)?)?;
            let applied = flush_material(&store).await?;
            assert!(applied.failures.is_empty(), "{:?}", applied.failures);

            for scope in [
                CostScope::Agent(&key),
                CostScope::Session(&session),
                CostScope::Global,
            ] {
                let part = store
                    .read_cost_query(&CostQuery {
                        scope,
                        group_by: Some(CostGroupBy::Purpose),
                        ..Default::default()
                    })
                    .await?;
                assert!(!part.costs.actual.coverage.arithmetic_gap);
            }
        }
        let observed_queries = trace.take("cost_");
        let reselections: Vec<_> = observed_queries
            .iter()
            .filter(|line| line.contains("acp_cost_reselect"))
            .collect();
        assert_eq!(reselections.len(), 2);
        assert!(
            reselections
                .iter()
                .all(|line| line.contains("extended coverage") && line.contains("returned_rows=0"))
        );
        assert!(
            !observed_queries
                .iter()
                .any(|line| line.contains("cost_query_ledger"))
        );
        let scoped_reads: Vec<_> = observed_queries
            .iter()
            .filter(|line| line.contains("cost_scope_aggregate"))
            .collect();
        assert_eq!(scoped_reads.len(), 6, "{scoped_reads:?}");
        assert!(
            scoped_reads.iter().all(|line| {
                line.contains("direct_groups=0") && line.contains("remote_selections=1")
            }),
            "{scoped_reads:?}"
        );

        let writes = cells(db, "SELECT quote(scope),quote(COUNT(*)) FROM acp_probe_writes GROUP BY scope ORDER BY scope", 2).await?;
        assert_eq!(
            writes,
            expected(&[&["'agent'", "4"], &["'remote'", "4"], &["'session'", "4"]])
        );
        assert_cold_cost_summary(db, &owner).await?;

        advance_processed(&store.writer, store.admitted_ticket());
        store.close().await?;
        store = CallsStore::prepare(&path).await?;
        store.admit_acp_terminal(scoped_cost_prompt(
            id,
            "outside",
            200_010 + id * 2,
            200_011 + id * 2,
        )?)?;
        id += 1;
        let applied = flush_material(&store).await?;
        assert!(applied.failures.is_empty(), "{:?}", applied.failures);
        assert!(trace.take("acp_cost_reselect").is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn schema_14_v3_migrates_remote_history_measurements_and_tombstones_atomically() -> Result<()>
{
    use crate::{AcpCostGap, CostGroupBy, CostQuery, StatisticsGapKind, TerminalObservation};
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let db = Database::connect(
        pl_studio_db_support::sqlite_file::sqlite_file_options(
            &path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::Create,
            |opts| opts,
        )
        .await?,
    )
    .await?;
    schema::prepare_schema_14_v3(&db, temp.path()).await?;
    db.execute_unprepared(
        "UPDATE calls_meta SET cost_projection_revision=17;
         INSERT INTO session_cost_rollups VALUES('tombstone','null',17);
         INSERT INTO acp_cost_owners VALUES
             ('agy','scale','session-1','agent-1'),('agy','adopted','session-1','agent-1');
         INSERT INTO legacy_acp_cost_state VALUES
             ('legacy','legacy-agent','old-account','old-remote','USD',1.25,1.50,0.25,1,'old',3,14);",
    ).await?;
    let first = scoped_cost_report(0.5, 1, 3)?;
    let same = scoped_cost_report(0.5, 3, 3)?;
    let outdated = scoped_cost_report(0.75, 2, 3)?;
    let mut adopted = cost(3.0, 1, AcpCostSessionOrigin::Adopted, "EUR", "adopted")?;
    adopted.observation.instance_id = "new-instance".into();
    adopted.observation.observed_at += 9;
    let mut retired = scoped_cost_report(0.8, 4, 3)?;
    retired.observation.observed_at += 10;
    let facts = [
        (first, None),
        (same.clone(), None),
        (outdated, Some("out of order")),
        (adopted, None),
        (retired, Some("retired")),
    ];
    for (fact, rejection) in facts {
        let report = fact.observation;
        db.execute_raw(statement(
            "INSERT INTO acp_cost_reports(session_id,agent_id,thread_id,account_id,external_session_id,
                 instance_id,cost_kind,currency,source_sequence,body,rejection)
             VALUES('session-1','agent-1',?,?,?,?,'actual',?,?,?,?)",
            vec![
                fact.thread_id.into(), report.session.account_id.clone().into(),
                report.session.external_session_id.clone().into(), report.instance_id.clone().into(),
                report.currency.as_str().into(), i64::try_from(report.source_sequence)?.into(),
                serde_json::to_string(&report)?.into(), rejection.into(),
            ],
        )).await?;
    }
    db.execute_unprepared("INSERT INTO acp_cost_deltas VALUES(1,0,1700000001,'0.5')")
        .await?;

    let scoped = scoped_cost_prompt(0, "persisted", 0, 1)?;
    let mut effective: TerminalObservation = serde_json::from_str(&scoped.observation_json)?;
    effective.reported_model = Some("verified-model".into());
    effective.source = crate::Source::AgYLog;
    effective.evidence = crate::Evidence::Measured;
    effective.usage.output_tokens = Some(120);
    let effective = serde_json::to_string(&effective)?;
    let original = scoped.observation_json;
    db.execute_raw(statement(
        "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,
              session_id,agent_id,instance_id,observation_json,effective_observation_json,
              agy_account_id,agy_conversation_id,agy_prompt_index)
         VALUES('acp','scale:0','root','persisted','run-1',1700000000,'frozen',
              'session-1','agent-1','instance-1',?1,?2,'agy','old-generation',3)",
        vec![original.clone().into(), effective.clone().into()],
    )).await?;

    // Fail after report and account schema changes, while the maintenance transaction is open.
    db.execute_unprepared(
        "CREATE TRIGGER reject_cost_migration BEFORE UPDATE OF cost_projection_revision ON calls_meta
             BEGIN SELECT RAISE(ABORT,'fixture migration failure'); END;",
    ).await?;
    let applied_sql = "SELECT group_concat(done, ',') FROM
            (SELECT version || '@' || applied_at AS done FROM seaql_migrations ORDER BY version)";
    let applied_before = scalar(&db, applied_sql).await?;
    db.close().await?;
    let error = CallsStore::prepare(&path)
        .await
        .err()
        .context("injected migration failure must stop startup")?;
    assert!(
        format!("{error:#}").contains("fixture migration failure"),
        "{error:#}"
    );
    let db = raw_database(&path).await?;
    let version = db
        .query_one_raw(statement("PRAGMA user_version", vec![]))
        .await?
        .context("version")?;
    assert_eq!(version.try_get::<i64>("", "user_version")?, 3);
    assert_eq!(
        scalar(
            &db,
            "SELECT name FROM sqlite_schema WHERE name='agent_statistics'"
        )
        .await?,
        None
    );
    assert_eq!(
        scalar(
            &db,
            "SELECT name FROM sqlite_schema WHERE name='acp_cost_state'"
        )
        .await?
        .as_deref(),
        Some("acp_cost_state")
    );
    db.execute_unprepared("DROP TRIGGER reject_cost_migration")
        .await?;
    db.close().await?;

    let store = CallsStore::prepare(&path).await?;
    let db = &store.writer.db;
    let applied_after = scalar(db, applied_sql).await?.context("applied versions")?;
    let applied_before = applied_before.context("fixture versions")?;
    assert!(applied_after.starts_with(&applied_before));
    assert!(applied_after.contains("m20261222_000014_calls_compact_facts@"));
    let owner = agent("session-1", "agent-1")?;
    let cut = store.read_agent_material(&owner).await?;
    assert_eq!(cut.totals.measured.output_tokens.known, 120);
    assert_eq!(cut.cost.actual.amounts[0].known_amount.to_string(), "0.5");
    assert_eq!(
        cut.cost
            .actual
            .coverage
            .acp_prompts
            .covered_by_session_report,
        1
    );
    assert_eq!(
        scalar(db, "SELECT observation_json FROM api_call_ledger").await?,
        Some(original)
    );
    assert_eq!(
        scalar(db, "SELECT effective_observation_json FROM api_call_ledger").await?,
        Some(effective)
    );
    assert_eq!(
        scalar(db, "SELECT amount_decimal FROM acp_cost_deltas")
            .await?
            .as_deref(),
        Some("0.5")
    );
    assert_eq!(
        scalar(
            db,
            "SELECT quote(attributed_amount) FROM legacy_acp_cost_state"
        )
        .await?
        .as_deref(),
        Some("0.25")
    );
    let tombstone = store
        .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("tombstone")?))
        .await?;
    assert!(tombstone.rollup.is_none());
    assert_eq!(tombstone.scope_revision, 17);
    assert_eq!(
        cost_state(db, "USD", "scale")
            .await?
            .map(|(_, _, sequence)| sequence),
        Some(3)
    );
    let committed = store
        .read_cost_query(&CostQuery {
            include_report_details: true,
            ..Default::default()
        })
        .await?;
    assert!(committed.health.is_marked(StatisticsGapKind::StatisticsGap));
    assert!(
        committed
            .costs
            .actual
            .coverage
            .session_reports
            .iter()
            .any(|scope| scope.unresolved_scope.contains(&AcpCostGap::StaleExecution))
    );
    let analysis = store
        .read_cost_query(&CostQuery {
            group_by: Some(CostGroupBy::Model),
            ..Default::default()
        })
        .await?;
    assert_eq!(analysis.costs, committed.costs);
    assert_cold_cost_summary(db, &owner).await?;
    store.close().await?;
    let reopened = CallsStore::prepare(&path).await?;
    assert_eq!(reopened.read_agent_material(&owner).await?.cost, cut.cost);
    Ok(())
}

#[tokio::test]
async fn report_expansion_reselects_when_a_prompt_crosses_the_new_right_boundary() -> Result<()> {
    use crate::{AcpCostGap, CostQuery};
    let trace = TraceCollector::default();
    let dispatch = trace.dispatch();
    let _trace = tracing::dispatcher::set_default(&dispatch);
    let directory = tempfile::tempdir()?;
    let store = CallsStore::prepare(&directory.path().join("calls.sqlite")).await?;
    store.admit_acp_terminal(scoped_cost_prompt(0, "old-prefix", 0, 1)?)?;
    store.admit_acp_terminal(scoped_cost_prompt(4, "crossing", 4, 6)?)?;
    store.admit_acp_cost(scoped_cost_report(0.5, 1, 3)?)?;
    let batch = flush_material(&store).await?;
    assert!(batch.failures.is_empty(), "{:?}", batch.failures);
    trace.take("acp_cost_reselect");

    store.admit_acp_cost(scoped_cost_report(0.75, 2, 5)?)?;
    let batch = flush_material(&store).await?;
    assert!(batch.failures.is_empty(), "{:?}", batch.failures);
    let events = trace.take("acp_cost_reselect");
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(
        events[0].contains("extended coverage") && events[0].contains("returned_rows=1"),
        "{events:?}"
    );
    assert!(
        events[1].contains("report coverage") && events[1].contains("returned_rows=2"),
        "{events:?}"
    );

    let cost = store
        .read_cost_query(&CostQuery {
            include_report_details: true,
            ..Default::default()
        })
        .await?
        .costs
        .actual;
    assert_eq!(cost.amounts[0].known_amount.to_string(), "0.25");
    assert_eq!(cost.coverage.acp_prompts.covered_by_session_report, 0);
    assert_eq!(
        cost.coverage.session_reports[0].unresolved_scope,
        [AcpCostGap::AmbiguousOverlap]
    );
    assert_cold_cost_summary(&store.writer.db, &agent("session-1", "agent-1")?).await
}

#[tokio::test]
async fn delayed_report_suffix_vm_work_is_bounded_by_both_index_limits() -> Result<()> {
    use sea_orm::sqlx::{self, Row};
    use std::sync::atomic::{AtomicU64, Ordering};

    let directory = tempfile::tempdir()?;
    let store = CallsStore::prepare(&directory.path().join("calls.sqlite")).await?;
    let db = &store.writer.db;
    let crossing = scoped_cost_prompt(0, "scale-prompts", 150, 170)?;
    let observation = crossing.observation_json;
    db.execute_raw(statement(
        "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,
          content_hash,session_id,agent_id,instance_id,observation_json,effective_cost_account,effective_cost_at)
         VALUES('acp','scale:0','root','scale-prompts','run-1',1700000000,'fixture',
          'session-1','agent-1','instance-1',?,'agy',1700000000)",
        vec![observation.clone().into()],
    )).await?;
    let mut seeded = 0;
    for count in [10, 64] {
        db.execute_raw(statement(
            "WITH RECURSIVE prompts(n) AS (
                 SELECT ?1+1 UNION ALL SELECT n+1 FROM prompts WHERE n<?2
             )
             INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,
                 content_hash,session_id,agent_id,instance_id,observation_json,effective_cost_account,effective_cost_at)
             SELECT 'acp','tail:'||n,'root','scale-prompts','run-1',1700000000,'fixture',
                 'session-1','agent-1','instance-1',
                 json_set(?3,'$.recordId','tail:'||n,'$.acpCostScope.interval.start',1000+n*2,
                      '$.acpCostScope.interval.end',1001+n*2),'agy',1700000000
             FROM prompts",
            vec![seeded.into(), count.into(), observation.clone().into()],
        )).await?;
        seeded = count;

        let plan_sql = format!("EXPLAIN QUERY PLAN {}", agent_read::COVERAGE_SUFFIX_SQL);
        let plan: String = db
            .query_one_raw(statement(
                &plan_sql,
                vec![
                    "session-1".into(),
                    "agent-1".into(),
                    "agy".into(),
                    "scale".into(),
                    140_i64.into(),
                    150_i64.into(),
                ],
            ))
            .await?
            .context("coverage suffix query plan")?
            .try_get("", "detail")?;
        assert!(plan.contains("USING INDEX acp_ledger_by_remote"), "{plan}");
        assert!(
            plan.contains("acp_prompt_start>? AND acp_prompt_start<?"),
            "{plan}"
        );

        let mut sqlite = db.get_sqlite_connection_pool().acquire().await?;
        let work = Arc::new(AtomicU64::new(0));
        let observed = work.clone();
        sqlite
            .lock_handle()
            .await?
            .set_progress_handler(1, move || {
                observed.fetch_add(1, Ordering::Relaxed);
                true
            });
        for (start, end, expected) in [(140_i64, 150_i64, 0), (150, 155, 1)] {
            work.store(0, Ordering::Relaxed);
            let rows = sqlx::query(agent_read::COVERAGE_SUFFIX_SQL)
                .bind("session-1")
                .bind("agent-1")
                .bind("agy")
                .bind("scale")
                .bind(start)
                .bind(end)
                .fetch_all(&mut *sqlite)
                .await?;
            let vm_steps = work.load(Ordering::Relaxed);
            assert_eq!(rows.len(), expected);
            if expected == 1 {
                assert_eq!(rows[0].try_get::<String, _>("inference_id")?, "scale:0");
            }
            assert!(
                (1..=150).contains(&vm_steps),
                "unbounded SQLite work: {vm_steps}, {plan}"
            );
        }
        sqlite.lock_handle().await?.set_progress_handler(0, || true);
    }
    Ok(())
}

#[tokio::test]
async fn historical_cost_report_details_keep_agent_order_across_candidate_indexes() -> Result<()> {
    use crate::{CostGroupBy, CostQuery, CostScope};
    for reverse_insertion in [false, true] {
        let directory = tempfile::tempdir()?;
        let store = CallsStore::prepare(&directory.path().join("calls.sqlite")).await?;
        let mut fixtures = [("alpha", "remote-z"), ("beta", "remote-a")];
        if reverse_insertion {
            fixtures.reverse();
        }
        for (session, remote) in fixtures {
            let mut report = cost(0.5, 1, AcpCostSessionOrigin::Fresh, "USD", remote)?;
            report.agent = agent(session, "agent-1")?;
            report.thread_id = format!("thread-{session}");
            store.admit_acp_cost(report)?;
        }
        let batch = flush_material(&store).await?;
        assert!(batch.failures.is_empty(), "{:?}", batch.failures);
        for query in [
            CostQuery {
                group_by: Some(CostGroupBy::Model),
                ..Default::default()
            },
            CostQuery {
                scope: CostScope::Global,
                time_range: Some(1_700_000_000..1_700_000_003),
                ..Default::default()
            },
            CostQuery {
                scope: CostScope::Account("agy"),
                ..Default::default()
            },
        ] {
            let projection = store.read_cost_query(&query).await?;
            let reports = projection.costs.actual.coverage.session_reports;
            let ids: Vec<_> = reports
                .iter()
                .map(|entry| entry.session.external_session_id.as_str())
                .collect();
            assert_eq!(ids, ["remote-z", "remote-a"]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn run_ledger_isolates_run_and_folds_committed_retry_receipts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
    let sink = store.native_call_sink("root", "thread", Some(Arc::from("run")));
    let other_run = store.native_call_sink("root", "thread", Some(Arc::from("other")));
    let other_thread = store.native_call_sink("root", "other-thread", Some(Arc::from("run")));

    let mut failed = native_receipt("failed", 2, 0.02)?;
    failed.billing.attempt.as_mut().unwrap().outcome = InferenceAttemptOutcome::Failed;
    let failed = receipt_event(failed)?;
    let _ = sink.try_admit_receipt(failed.clone());
    let _ = sink.try_admit_receipt(failed);
    let _ = sink.try_admit_receipt(native_event("success", 3, 0.03)?);
    let _ = other_run.try_admit_receipt(native_event("other-run", 100, 1.0)?);
    let _ = other_thread.try_admit_receipt(native_event("other-thread", 200, 2.0)?);

    store.stop_best_effort();
    store.join_stopped_writer().await?;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    let mut summary = any_agent::thread::UsageSummary::default();
    let page = store
        .read_capture_page("thread", "run", None, &mut summary)
        .await?;
    assert_eq!(page.len(), 2);
    assert!(page.iter().any(|row| row.status == "failed"));
    assert!(page.iter().any(|row| row.status == "committed"));
    assert_eq!(summary.totals.completion_tokens, 5);
    let cursor = page
        .last()
        .map(|row| (row.recorded_at, row.inference_id.clone()));
    let next = store
        .read_capture_page("thread", "run", cursor.as_ref(), &mut summary)
        .await?;
    assert!(next.is_empty());
    assert_eq!(summary.totals.completion_tokens, 5);
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn a_generation_may_precede_its_prompt_terminal_and_suppresses_the_estimate() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let key = agent("session-1", "agent-1")?;
    // 明细先于终态提交：生成完成即可入账，不等待成功终态。
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let early = store.read_agent_material(&key).await?;
    assert_eq!(early.totals.measured.output_tokens.known, 120);
    assert_eq!(early.totals.acp_prompts.succeeded, 0);

    store.admit_acp_terminal(acp_terminal("acp:gen:1", true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let settled = store.read_agent_material(&key).await?;
    assert_eq!(settled.totals.acp_prompts.succeeded, 1);
    assert_eq!(
        settled.totals.estimated.output_tokens.known, 0,
        "已有明细的轮次不再写整轮正文估算"
    );
    assert_eq!(settled.totals.measured.output_tokens.known, 120);
    assert_eq!(
        scalar(
            &store.writer.db,
            "SELECT quote(COUNT(*)) FROM call_performance_facts WHERE call_id='acp:gen:1'"
        )
        .await?,
        Some("0".to_owned())
    );
    store.close().await
}

#[tokio::test]
async fn generation_replay_is_a_no_op_and_a_settled_field_change_conflicts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", true)?)?;
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let key = agent("session-1", "agent-1")?;
    let settled = store.read_agent_material(&key).await?;

    // 同一证据重放：no-op。
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    let (completed, failures, _) = flush(&store).await?;
    assert_eq!(completed, 1);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(
        store.read_agent_material(&key).await?.totals,
        settled.totals
    );

    // 已结算字段变化：冲突且不覆盖。
    let failures = reject_generation(acp_generation("acp:gen:1", 0, 130, true)?, &store).await?;
    assert!(
        failures
            .iter()
            .any(|message| message.contains("conflicts with settled evidence")),
        "{failures:?}"
    );
    let after_conflict = store.read_agent_material(&key).await?;
    assert_eq!(
        after_conflict.totals.measured.input_tokens.known,
        settled.totals.measured.input_tokens.known
    );
    assert_eq!(
        after_conflict.totals.measured.output_tokens.known,
        settled.totals.measured.output_tokens.known
    );
    // This test drives the transaction helper directly, not the writer's loss publisher.
    // Rejected material cannot change the already committed measurement.
    assert_eq!(
        after_conflict.totals.measured.output_tokens,
        settled.totals.measured.output_tokens
    );
    store.close().await
}

#[tokio::test]
async fn a_late_revision_completes_unknown_counters_only() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", false)?)?;
    // 首次只有输出证据：输入与缓存保持未知，不宣称零。
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, false)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let key = agent("session-1", "agent-1")?;
    let partial = store.read_agent_material(&key).await?;
    assert_eq!(
        partial.totals.measured.input_tokens.completeness,
        crate::Completeness::Unknown
    );

    // 迟到的同源字段补齐未知值：允许，且不新建第二条记录。
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let completed = store.read_agent_material(&key).await?;
    assert_eq!(completed.totals.measured.input_tokens.known, 100);
    assert_eq!(completed.totals.measured.output_tokens.known, 120);
    assert_eq!(
        scalar(
            &store.writer.db,
            "SELECT quote(COUNT(*)) FROM api_call_ledger WHERE kind='acp' AND acp_parent_record_id='acp:gen:1'"
        )
        .await?,
        Some("1".to_owned())
    );
    store.close().await
}

#[tokio::test]
async fn generation_evidence_cannot_be_attributed_to_two_records() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());

    // 同一外部证据换一个 record id 归属：拒绝。
    let mut foreign = acp_generation("acp:gen:2", 0, 120, true)?;
    // 另一条记录身份，但外部证据（账号、会话、生成索引）完全相同。
    foreign.record_id = "agy:agy:conversation-uuid:0-foreign".into();
    let mut observation: crate::TerminalObservation =
        serde_json::from_str(&foreign.observation_json)?;
    observation.record_id = foreign.record_id.clone();
    foreign.observation_json = serde_json::to_string(&observation)?;
    let failures = reject_generation(foreign, &store).await?;
    assert!(
        failures
            .iter()
            .any(|message| message.contains("already attributed to another record")),
        "{failures:?}"
    );
    store.close().await
}

#[tokio::test]
async fn a_prompt_with_turn_level_evidence_rejects_new_generations() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", false)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    // 旧轮次实测原样保留：给它补明细会重复计量，必须拒绝。
    store
        .writer
        .db
        .execute_unprepared(
            "UPDATE api_call_ledger SET agy_account_id='agy',agy_conversation_id='legacy',
                 agy_prompt_index=7 WHERE kind='acp' AND inference_id='acp:gen:1'",
        )
        .await?;
    let failures = reject_generation(acp_generation("acp:gen:1", 0, 120, true)?, &store).await?;
    assert!(
        failures
            .iter()
            .any(|message| message.contains("turn-level evidence")),
        "{failures:?}"
    );
    store.close().await
}

#[tokio::test]
async fn terminal_usage_is_never_added_to_generation_details() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let key = agent("session-1", "agent-1")?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", true)?)?;
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    store.admit_acp_generation(acp_generation("acp:gen:1", 1, 60, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let material = store.read_agent_material(&key).await?;
    // 两条明细各自贡献；轮次自身的估算与累计 usage 都不再叠加。
    assert_eq!(material.totals.measured.output_tokens.known, 180);
    assert_eq!(material.totals.estimated.output_tokens.known, 0);
    assert_eq!(material.totals.known_internal_api_calls.known, 2);
    assert_eq!(material.totals.acp_prompts.succeeded, 1);
    let history = store.read_agent_history(&key, None, 16).await?;
    let prompt = history
        .iter()
        .find(|row| row.observation.record_id == "acp:gen:1")
        .context("the prompt row is missing")?;
    assert_eq!(prompt.observation.usage.output_tokens, None);
    assert_eq!(prompt.observation.evidence, crate::Evidence::Unknown);
    store.close().await
}

/// 指定成对时长的生成明细；账本 observation 与性能样本保持同一组分子与分母。
fn acp_generation_with_timing(
    parent: &str,
    index: u64,
    output_tokens: u64,
    response_millis: u64,
) -> Result<AcpGenerationFact> {
    let mut fact = acp_generation(parent, index, output_tokens, true)?;
    let ttft = response_millis / 10;
    let mut observation: crate::TerminalObservation = serde_json::from_str(&fact.observation_json)?;
    observation.timing = crate::TimingObservation {
        ttft_millis: Some(ttft),
        decode_millis: Some(response_millis - ttft),
        response_millis: Some(response_millis),
        first_output_source: crate::FirstOutputSource::Unobserved,
    };
    fact.observation_json = serde_json::to_string(&observation)?;
    fact.sample.ttft_millis = Some(i64::try_from(ttft)?);
    fact.sample.decode_millis = Some(i64::try_from(response_millis - ttft)?);
    fact.sample.response_millis = i64::try_from(response_millis)?;
    Ok(fact)
}

/// 最近完成轮次展示该轮最新有效生成明细的实测速度；明细先到或后到结果一致。
#[tokio::test]
async fn last_completed_shows_the_measured_generation_of_its_own_round() -> Result<()> {
    for generation_first in [true, false] {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        let key = agent("session-1", "agent-1")?;
        let round = "acp:gen:1";
        if generation_first {
            store.admit_acp_generation(acp_generation(round, 0, 120, true)?)?;
            store.admit_acp_terminal(acp_terminal(round, true)?)?;
        } else {
            store.admit_acp_terminal(acp_terminal(round, true)?)?;
            store.admit_acp_generation(acp_generation(round, 0, 120, true)?)?;
        }
        assert!(flush_material(&store).await?.failures.is_empty());

        let material = store.read_agent_material(&key).await?;
        let latest = material.completed.context("latest terminal")?;
        // 轮次身份、run、时间与结果保持不变；只有源、证据与速率来自明细。
        assert_eq!(latest.observation.record_id, round);
        assert_eq!(latest.observation.unit, ObservationUnit::AcpPrompt);
        assert_eq!(latest.observation.outcome, crate::Outcome::Succeeded);
        assert_eq!(latest.observation.completed_at, 1_700_000_000);
        assert_eq!(
            latest.observation.correlation.run_id.as_deref(),
            Some("run-1")
        );
        let completed = crate::CompletedStatistics::from_terminal(&latest.observation);
        assert_eq!(completed.source, Source::AgYLog);
        assert_eq!(completed.evidence, Evidence::Measured);
        assert_eq!(completed.usage.output_tokens, Some(120));
        assert_eq!(completed.response_millis, Some(1_000));
        assert_eq!(completed.ttft_millis, Some(100));
        assert!(
            (completed.tokens_per_second.expect("measured rate") - 120.0).abs() < 1e-9,
            "generation first: {generation_first}"
        );
        // 只读投影：累计用量与费用归属不受影响。
        assert_eq!(material.totals.measured.output_tokens.known, 120);
        assert_eq!(material.totals.estimated.output_tokens.known, 0);
        assert_eq!(material.totals.acp_prompts.succeeded, 1);
        store.close().await?;
    }
    Ok(())
}

/// 同一轮次多条明细：按生成索引取最新，分子与分母来自同一条明细。
#[tokio::test]
async fn last_completed_pairs_the_latest_generation_index() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let key = agent("session-1", "agent-1")?;
    let round = "acp:gen:1";
    store.admit_acp_terminal(acp_terminal(round, true)?)?;
    // 索引较新的明细先入库，索引较旧的明细后到：入库顺序不决定展示。
    store.admit_acp_generation(acp_generation_with_timing(round, 1, 60, 250)?)?;
    store.admit_acp_generation(acp_generation_with_timing(round, 0, 120, 1_000)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());

    let material = store.read_agent_material(&key).await?;
    let completed = crate::CompletedStatistics::from_terminal(
        &material.completed.context("latest terminal")?.observation,
    );
    assert_eq!(completed.record_id, round);
    assert_eq!(completed.usage.output_tokens, Some(60));
    assert_eq!(completed.response_millis, Some(250));
    // 跨明细配对会得到 480 或 60；成组取最新索引才得到 240。
    assert!((completed.tokens_per_second.expect("rate") - 240.0).abs() < 1e-9);
    // 两条明细各自入账，展示投影不改变累计。
    assert_eq!(material.totals.measured.output_tokens.known, 180);
    assert_eq!(material.totals.known_internal_api_calls.known, 2);
    store.close().await
}

/// 旧轮次迟到写入的明细只属于旧轮次：不回退最近完成轮次的展示。
#[tokio::test]
async fn a_late_generation_of_an_older_round_never_rolls_the_last_completed_back() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let key = agent("session-1", "agent-1")?;
    let older = "acp:instance-1:9";
    let newer = "acp:instance-1:10";
    store.admit_acp_terminal(acp_terminal(older, true)?)?;
    store.admit_acp_terminal(acp_terminal(newer, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let before = store.read_agent_material(&key).await?;
    assert_eq!(
        before
            .completed
            .as_ref()
            .context("latest terminal")?
            .observation
            .record_id,
        newer
    );

    store.admit_acp_generation(acp_generation_with_timing(older, 0, 500, 1_000)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let after = store.read_agent_material(&key).await?;
    let completed = crate::CompletedStatistics::from_terminal(
        &after.completed.context("latest terminal")?.observation,
    );
    assert_eq!(completed.record_id, newer);
    assert_eq!(completed.source, Source::AcpTextEstimate);
    assert_eq!(completed.evidence, Evidence::Estimated);
    assert_eq!(completed.usage.output_tokens, Some(80));
    assert_eq!(completed.response_millis, Some(2_000));
    assert_eq!(after.totals.measured.output_tokens.known, 500);
    store.close().await
}

/// 同秒轮次按数值序号取最新；该轮最新明细无效时退回上一条有效明细，旧轮次迟到写入的明细
/// 仍只属于旧轮次。
#[tokio::test]
async fn same_second_rounds_resolve_the_newest_sequence() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let db = &store.writer.db;
    let key = agent("session-1", "agent-1")?;
    let older = "acp:instance-1:9";
    let newer = "acp:instance-1:10";
    // 物理账本行直接写入以固定同一秒；写入器会在同一事务内构造同样的材料。
    for record in [older, newer] {
        db.execute_raw(statement(
            "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,
                content_hash,session_id,agent_id,instance_id,observation_json)
             VALUES('acp',?,'root','acp-thread','run-1',100,?,'session-1','agent-1','instance-1',?)",
            vec![
                record.into(),
                format!("hash-{record}").into(),
                crate::test_support::acp_observation_json(record, Some("run-1"), 80, 2_000).into(),
            ],
        ))
        .await?;
    }
    async fn insert_generation(
        db: &DatabaseConnection,
        record: &str,
        recorded_at: i64,
        index: i64,
        parent: &str,
        observation: &crate::TerminalObservation,
    ) -> Result<()> {
        db.execute_raw(statement(
            "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,
                content_hash,session_id,agent_id,instance_id,observation_json,
                agy_account_id,agy_conversation_id,agy_generation_index,acp_parent_record_id)
             VALUES('acp',?,'root','acp-thread','run-1',?,?,'session-1','agent-1','instance-1',?,
                'agy','conversation-uuid',?,?)",
            vec![
                record.into(),
                recorded_at.into(),
                format!("hash-{record}").into(),
                serde_json::to_string(observation)?.into(),
                index.into(),
                parent.into(),
            ],
        ))
        .await?;
        Ok(())
    }
    // 旧轮次的明细迟到写入（recorded_at 更大）：不得进入最近完成轮次的展示。
    let late = generation_observation("agy:agy:conversation-uuid:0", "run-1", 500, true)?;
    insert_generation(db, "agy:agy:conversation-uuid:0", 300, 0, older, &late).await?;
    // 新轮次：索引 2 的明细没有响应时长（无效），索引 1 的明细成对有效。
    let mut invalid = generation_observation("agy:agy:conversation-uuid:2", "run-1", 90, true)?;
    invalid.timing.response_millis = None;
    insert_generation(db, "agy:agy:conversation-uuid:2", 200, 2, newer, &invalid).await?;
    let mut valid = generation_observation("agy:agy:conversation-uuid:1", "run-1", 60, true)?;
    valid.timing = crate::TimingObservation {
        ttft_millis: Some(50),
        decode_millis: Some(200),
        response_millis: Some(250),
        first_output_source: crate::FirstOutputSource::Unobserved,
    };
    insert_generation(db, "agy:agy:conversation-uuid:1", 150, 1, newer, &valid).await?;

    let material = store.read_agent_material(&key).await?;
    let latest = material.completed.context("latest terminal")?;
    // 同秒按数值序号取最大：字典序会选到 9。
    assert_eq!(latest.observation.record_id, newer);
    assert_eq!(latest.observation.completed_at, 1_700_000_000);
    assert_eq!(
        latest.observation.correlation.run_id.as_deref(),
        Some("run-1")
    );
    let completed = crate::CompletedStatistics::from_terminal(&latest.observation);
    assert_eq!(completed.source, Source::AgYLog);
    assert_eq!(completed.evidence, Evidence::Measured);
    assert_eq!(completed.usage.output_tokens, Some(60));
    assert_eq!(completed.response_millis, Some(250));
    assert!((completed.tokens_per_second.expect("rate") - 240.0).abs() < 1e-9);
    store.close().await
}

/// 生成明细的历史行携带账本实测用量；未经迟到补齐的明细没有 effective 列，也必须读到 usage。
#[tokio::test]
async fn history_reads_generation_usage_without_an_effective_revision() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", true)?)?;
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_eq!(
        scalar(
            &store.writer.db,
            "SELECT quote(effective_observation_json) FROM api_call_ledger
             WHERE kind='acp' AND acp_parent_record_id='acp:gen:1'"
        )
        .await?,
        Some("NULL".to_owned()),
        "未经迟到补齐的明细只有原始 observation"
    );

    let samples = store.recent_performance_samples(10).await?;
    let generation = samples
        .iter()
        .find(|sample| sample.source == Source::AgYLog)
        .context("the generation sample is missing")?;
    let usage = generation
        .usage
        .context("generation history usage is missing")?;
    assert_eq!(usage.input_tokens, Some(100));
    assert_eq!(usage.output_tokens, Some(120));
    assert_eq!(usage.cache_read_tokens, Some(10));
    assert_eq!(usage.cache_write_tokens, Some(0));
    assert_eq!(usage.reasoning_tokens, Some(5));
    assert_eq!(usage.total_tokens, Some(230));
    store.close().await
}

#[tokio::test]
async fn maintenance_five_adds_generation_columns_and_preserves_history() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let db = Database::connect(
        pl_studio_db_support::sqlite_file::sqlite_file_options(
            &path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::Create,
            |options| options,
        )
        .await?,
    )
    .await?;
    schema::prepare_schema_14_v3(&db, temp.path()).await?;
    db.close().await?;
    let store = CallsStore::prepare(&path).await?;
    let version = store
        .writer
        .db
        .query_one_raw(statement("PRAGMA user_version", vec![]))
        .await?
        .context("version")?;
    assert_eq!(version.try_get::<i64>("", "user_version")?, 6);
    let rows = store
        .writer
        .db
        .query_all_raw(statement("PRAGMA table_info(api_call_ledger)", vec![]))
        .await?;
    let names: Vec<String> = rows
        .iter()
        .map(|row| row.try_get::<String>("", "name"))
        .collect::<Result<Vec<_>, _>>()?;
    assert!(
        names.contains(&"agy_generation_index".to_owned()),
        "{names:?}"
    );
    assert!(
        names.contains(&"acp_parent_record_id".to_owned()),
        "{names:?}"
    );
    // 旧整轮实测列与旧行原样保留。
    assert!(names.contains(&"agy_prompt_index".to_owned()), "{names:?}");
    store.close().await
}

#[tokio::test]
async fn a_generation_must_match_the_run_and_account_of_its_prompt() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", false)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());

    // 同一 prompt 的另一个 run：拒绝。
    let mut wrong_run = acp_generation("acp:gen:1", 0, 120, true)?;
    wrong_run.run_id = Some("run-2".into());
    let mut observation: crate::TerminalObservation =
        serde_json::from_str(&wrong_run.observation_json)?;
    observation.correlation.run_id = Some("run-2".into());
    wrong_run.observation_json = serde_json::to_string(&observation)?;
    let failures = reject_generation(wrong_run, &store).await?;
    assert!(
        failures
            .iter()
            .any(|message| message.contains("another run")),
        "{failures:?}"
    );

    // 另一个账号：拒绝。
    let mut wrong_account = acp_generation("acp:gen:1", 1, 120, true)?;
    wrong_account.account_id = "other".into();
    wrong_account.record_id = crate::acp_generation_record_id("other", "conversation-uuid", 1);
    let mut observation: crate::TerminalObservation =
        serde_json::from_str(&wrong_account.observation_json)?;
    observation.record_id = wrong_account.record_id.clone();
    observation.account_id = Some("other".into());
    wrong_account.observation_json = serde_json::to_string(&observation)?;
    let failures = reject_generation(wrong_account, &store).await?;
    assert!(
        failures
            .iter()
            .any(|message| message.contains("account differs from its prompt")),
        "{failures:?}"
    );
    store.close().await
}

#[tokio::test]
async fn a_terminal_arriving_after_details_must_match_their_run() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    // 明细先到（run-1）。
    store.admit_acp_generation(acp_generation("acp:gen:1", 0, 120, true)?)?;
    assert!(flush_material(&store).await?.failures.is_empty());

    // 终态声明另一个 run：错位明细不得静默接受。
    let mut terminal = acp_terminal("acp:gen:1", true)?;
    terminal.run_id = Some("run-2".into());
    let mut observation: crate::TerminalObservation =
        serde_json::from_str(&terminal.observation_json)?;
    observation.correlation.run_id = Some("run-2".into());
    terminal.observation_json = serde_json::to_string(&observation)?;
    store.admit_acp_terminal(terminal)?;
    let (_, failures, _) = flush(&store).await?;
    assert!(
        failures
            .iter()
            .any(|message| message.contains("run of its generation details")),
        "{failures:?}"
    );
    store.close().await
}

#[tokio::test]
async fn legacy_carry_survives_new_receipts_and_reopen_and_retracts_on_thread_delete() -> Result<()>
{
    use any_agent::thread::ApiCallEventSink as _;

    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    // Seed a Schema 14 database with an orphan legacy `call_usage_totals` row on `thread-old`
    // (no raw ledger rows yet) and a normal raw row on sibling `thread-keep` of the same Agent.
    let seed = sea_orm::Database::connect(
        pl_studio_db_support::sqlite_file::sqlite_file_options(
            &path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::Create,
            |o| o,
        )
        .await?,
    )
    .await?;
    schema::prepare_schema_14_v3(&seed, temp.path()).await?;
    let mut legacy_summary = any_agent::thread::UsageSummary::default();
    legacy_summary.totals.prompt_tokens = 200;
    legacy_summary.totals.completion_tokens = 80;
    legacy_summary.totals.inference_count = 2;
    legacy_summary.cache.sample_count = 1;
    legacy_summary.cache.input_tokens = 200;
    legacy_summary.cache.read_tokens = 40;
    legacy_summary.cache.incomplete = true;
    seed.execute_raw(statement(
        "INSERT INTO call_usage_totals(thread_id, summary_json, session_id, agent_id)
         VALUES('thread-old', ?, 's', 'a')",
        vec![serde_json::to_string(&legacy_summary)?.into()],
    ))
    .await?;
    seed.execute_unprepared(
        "UPDATE calls_meta SET schema_version=14 WHERE id=1;
         DELETE FROM seaql_migrations WHERE version='m20261221_000013_calls_field_coverage';",
    )
    .await?;
    seed.close().await?;

    // Upgrade 14 -> 15: creates `legacy_usage_carry` with provenance='legacy_only' and backup.
    let store = CallsStore::prepare(&path).await?;
    let key = CallAgentKey::new("s", "a")?;
    let prov: String = store
        .writer
        .db
        .query_one_raw(statement(
            "SELECT provenance FROM legacy_usage_carry WHERE thread_id='thread-old'",
            vec![],
        ))
        .await?
        .context("legacy_usage_carry row")?
        .try_get("", "provenance")?;
    assert_eq!(prov, "legacy_only");
    let mat = store.read_agent_material(&key).await?;
    assert_eq!(mat.totals.measured.input_tokens.known, 200);
    assert_eq!(mat.totals.measured.output_tokens.known, 80);
    assert_eq!(mat.totals.native_inference_calls.known, 2);
    assert_eq!(
        mat.totals.native_inference_calls.completeness,
        crate::Completeness::Partial
    );
    assert!(
        mat.totals
            .measured
            .input_tokens
            .reasons
            .contains(crate::CoverageReason::LegacyUnknown)
    );
    assert_eq!(mat.totals.native_api_attempts.succeeded, 0);
    // Exact Thread read consistency immediately after migration (no double-count, full field_coverage & cache!).
    let thread_after_mig = native::read_thread_usage(&store.writer.db, "thread-old").await?;
    assert_eq!(thread_after_mig.totals.prompt_tokens, 200);
    assert_eq!(thread_after_mig.totals.completion_tokens, 80);
    assert_eq!(thread_after_mig.totals.inference_count, 2);
    assert!(thread_after_mig.diagnostics.legacy_unknown);
    assert_eq!(
        thread_after_mig
            .diagnostics
            .field_coverage
            .input
            .legacy_unknown,
        1
    );
    assert_eq!(
        thread_after_mig
            .diagnostics
            .field_coverage
            .output
            .legacy_unknown,
        1
    );
    assert_eq!(thread_after_mig.cache.sample_count, 1);
    assert_eq!(thread_after_mig.cache.input_tokens, 200);
    assert_eq!(thread_after_mig.cache.read_tokens, 40);
    assert!(thread_after_mig.cache.incomplete);

    // Add a new native receipt to BOTH `thread-old` and sibling `thread-keep`.
    let old_sink = store.native_call_sink_for_agent(
        "root",
        "thread-old",
        Some(Arc::from("run-new")),
        Some(CallIdentity::new(agent("s", "a")?, "inst")?),
    );
    let keep_sink = store.native_call_sink_for_agent(
        "root",
        "thread-keep",
        Some(Arc::from("run-keep")),
        Some(CallIdentity::new(agent("s", "a")?, "inst")?),
    );
    old_sink
        .try_admit_receipt(native_event("new-on-old", 50, 0.25)?)
        .unwrap();
    keep_sink
        .try_admit_receipt(native_event("on-keep", 30, 0.15)?)
        .unwrap();
    assert!(flush_material(&store).await?.failures.is_empty());

    let thread_after_add = native::read_thread_usage(&store.writer.db, "thread-old").await?;
    let keep_after_add = native::read_thread_usage(&store.writer.db, "thread-keep").await?;
    let combined = store.read_agent_material(&key).await?;
    // Thread totals and Agent totals match EXACTLY (no loose >=!).
    assert_eq!(
        combined.totals.measured.input_tokens.known,
        thread_after_add.totals.prompt_tokens + keep_after_add.totals.prompt_tokens
    );
    assert_eq!(
        combined.totals.measured.output_tokens.known,
        thread_after_add.totals.completion_tokens + keep_after_add.totals.completion_tokens
    );
    assert_eq!(
        combined.totals.native_inference_calls.known,
        thread_after_add.totals.inference_count + keep_after_add.totals.inference_count
    );
    assert_eq!(thread_after_add.totals.inference_count, 3);
    assert!(thread_after_add.diagnostics.legacy_unknown);

    // Current startup must not rebuild or accumulate any derived state.
    // Reopen and compare both consumers and the immutable historical carry.
    let carry_sql = "SELECT carry_json FROM legacy_usage_carry WHERE thread_id='thread-old'";
    let carry_before = scalar(&store.writer.db, carry_sql)
        .await?
        .context("historical carry")?;
    store.close().await?;
    let store = CallsStore::open(&path).await?;
    let carry_after = scalar(&store.writer.db, carry_sql).await?;
    assert_eq!(carry_after.as_deref(), Some(carry_before.as_str()));
    let thread_after_reopen = native::read_thread_usage(&store.writer.db, "thread-old").await?;
    assert_eq!(
        thread_after_reopen.totals.prompt_tokens,
        thread_after_add.totals.prompt_tokens
    );
    assert_eq!(
        thread_after_reopen.totals.completion_tokens,
        thread_after_add.totals.completion_tokens
    );
    assert_eq!(
        thread_after_reopen.totals.inference_count,
        thread_after_add.totals.inference_count
    );
    assert!(thread_after_reopen.diagnostics.legacy_unknown);
    let after_reopen = store.read_agent_material(&key).await?;
    assert_eq!(after_reopen.committed_revision, combined.committed_revision);
    assert_eq!(
        after_reopen.totals.measured.input_tokens.known,
        combined.totals.measured.input_tokens.known
    );
    assert_eq!(
        after_reopen.totals.measured.output_tokens.known,
        combined.totals.measured.output_tokens.known
    );
    // Delete `thread-old`: MUST retract BOTH `new-on-old` AND
    // `legacy_usage_carry`, even though `thread-old` now has raw native ledger rows! Sibling
    // `thread-keep` remains exact!
    store.delete_threads(&["thread-old".to_owned()]).await?;
    let after_delete = store.read_agent_material(&key).await?;
    let carry_left = store
        .writer
        .db
        .query_one_raw(statement(
            "SELECT 1 FROM legacy_usage_carry WHERE thread_id='thread-old'",
            vec![],
        ))
        .await?;
    assert!(carry_left.is_none());
    assert_eq!(
        after_delete.totals.measured.input_tokens.known,
        keep_after_add.totals.prompt_tokens
    );
    assert_eq!(
        after_delete.totals.measured.output_tokens.known,
        keep_after_add.totals.completion_tokens
    );
    assert_eq!(after_delete.totals.native_api_attempts.succeeded, 1);
    assert!(
        !after_delete
            .totals
            .measured
            .input_tokens
            .reasons
            .contains(crate::CoverageReason::LegacyUnknown)
    );
    assert!(
        !after_delete
            .totals
            .measured
            .output_tokens
            .reasons
            .contains(crate::CoverageReason::LegacyUnknown)
    );
    assert_eq!(after_delete.totals.native_inference_calls.known, 1);
    assert_eq!(
        after_delete.totals.native_inference_calls.completeness,
        crate::Completeness::Complete
    );

    // Verify backup file exists from pre-upgrade backup (`backup_before_upgrade`).
    let has_backup = std::fs::read_dir(temp.path())?
        .filter_map(Result::ok)
        .any(|entry| {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            s.ends_with(".bak") && (s.contains(".v13.") || s.contains(".v14."))
        });
    assert!(has_backup, "pre-upgrade migration must retain backup");
    store.close().await
}

#[tokio::test]
async fn new_gap_observations_are_local_and_never_write_legacy_evidence() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let store = CallsStore::prepare(&path).await?;
    let a = agent("s", "gap-only")?;
    {
        let mut progress = store.writer.progress();
        progress
            .gap_records
            .record(Some(&a), crate::AdmissionGapReason::QueueFull);
        progress
            .gap_records
            .record(Some(&a), crate::AdmissionGapReason::QueueFull);
    }
    let live = store.read_agent_material(&a).await?;
    assert_eq!(live.admission_gaps.len(), 1);
    assert_eq!(live.admission_gaps[0].count, 2);
    assert_eq!(
        scalar(
            &store.writer.db,
            "SELECT quote(COUNT(*)) FROM statistics_admission_gaps"
        )
        .await?,
        Some("0".into())
    );
    store.close().await?;

    let reopened = CallsStore::open(&path).await?;
    let mat = reopened.read_agent_material(&a).await?;
    assert!(mat.admission_gaps.is_empty());
    reopened.writer.db.execute_raw(statement(
        "INSERT INTO statistics_admission_gaps(session_id,agent_id,reason,gap_count,first_at,last_at)
         VALUES(?,?,?,?,?,?)",
        vec!["s".into(), "gap-only".into(), "conflict".into(), 3i64.into(), 10i64.into(), 20i64.into()],
    )).await?;
    let historical = reopened.read_agent_material(&a).await?;
    assert_eq!(historical.admission_gaps.len(), 1);
    assert_eq!(
        historical.admission_gaps[0].reason,
        crate::AdmissionGapReason::Conflict
    );
    assert_eq!(historical.admission_gaps[0].count, 3);
    reopened.close().await?;
    Ok(())
}
