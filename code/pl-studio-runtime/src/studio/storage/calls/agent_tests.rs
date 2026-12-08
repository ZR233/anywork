//! schema 13 的迁移保全、身份回填、Native 幂等/归属冲突与 ACP 终态/测量/费用的存储层回归。

use super::storage_fault_tests::apply_batch;
use super::*;
use crate::{InferenceAccounting, InferenceTiming, UsageReport};
use any_agent::thread::ApiCallEventSink;
use pl_model::completion::{InferenceAttemptMetadata, InferenceAttemptOutcome};

async fn raw_database(path: &Path) -> Result<DatabaseConnection> {
    Ok(Database::connect(
        crate::studio::paths::sqlite_file_options(
            path,
            crate::studio::paths::SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?,
    )
    .await?)
}

/// 每列由 SQL `quote()` 取文本、`NULL` 保持 `None`，便于跨 schema 比较原值。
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

/// 期望表：按 SQL `quote()` 的文本表示逐格比较（文本带单引号，`NULL` 为不带引号的 `NULL`）。
fn expected<const N: usize>(rows: &[&[&str; N]]) -> Vec<Vec<Option<String>>> {
    rows.iter()
        .map(|row| row.iter().map(|cell| Some((*cell).to_owned())).collect())
        .collect()
}

/// SQL `quote()` 对文本的表示，供与 `cells()` 结果比较的单值断言使用。
fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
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

const LEDGER_ORIGINAL_VALUES: &str =
    "SELECT quote(inference_id),quote(root_thread_id),quote(thread_id),
    quote(run_id),quote(recorded_at),quote(content_hash),quote(billing_json)
    FROM api_call_ledger ORDER BY inference_id";
const SAMPLE_ORIGINAL_VALUES: &str = "SELECT quote(thread_id),quote(call_id),quote(completed_at),
    quote(account_id),quote(model_id),quote(output_tokens),quote(response_millis),quote(usage_status),
    quote(first_output_source),quote(throughput_valid),quote(purpose),quote(requested_service_tier)
    FROM performance_samples ORDER BY thread_id,call_id";

async fn material(db: &DatabaseConnection) -> Result<BTreeMap<String, Vec<Vec<Option<String>>>>> {
    let legacy_summary = if scalar(
        db,
        "SELECT quote(name) FROM sqlite_master WHERE name='legacy_call_usage_summary'",
    )
    .await?
    .is_some()
    {
        "legacy_call_usage_summary"
    } else {
        "call_usage_summary"
    };
    Ok(BTreeMap::from([
        ("ledger".to_owned(), cells(db, LEDGER_ORIGINAL_VALUES, 7).await?),
        ("samples".to_owned(), cells(db, SAMPLE_ORIGINAL_VALUES, 12).await?),
        (
            "summary".to_owned(),
            cells(
                db,
                &format!("SELECT quote(root_thread_id),quote(thread_id),quote(purpose),quote(cost_currency),
                        quote(amount),quote(has_unpriced_usage),quote(revision),quote(has_incomplete_usage),
                        quote(legacy_import_eligible),quote(content_hash)
                 FROM {legacy_summary} ORDER BY root_thread_id,thread_id,purpose,cost_currency"),
                10,
            )
            .await?,
        ),
        (
            "totals".to_owned(),
            cells(
                db,
                "SELECT quote(thread_id),quote(summary_json) FROM call_usage_totals ORDER BY thread_id",
                2,
            )
            .await?,
        ),
        (
            "fences".to_owned(),
            cells(
                db,
                "SELECT quote(thread_id),quote(admitted_write_seq),quote(durable_write_seq)
                 FROM legacy_call_fences ORDER BY thread_id",
                3,
            )
            .await?,
        ),
        (
            "log_index".to_owned(),
            cells(
                db,
                "SELECT quote(thread_id),quote(call_id),quote(kind),quote(revision),quote(content_hash),
                        quote(segment),quote(offset),quote(length),quote(truncated),quote(recorded_at)
                 FROM call_log_index ORDER BY thread_id,call_id,kind",
                10,
            )
            .await?,
        ),
        (
            "meta".to_owned(),
            cells(
                db,
                "SELECT quote(database_id),quote(throughput_epoch),quote(pending_cleanup)
                 FROM calls_meta WHERE id=1",
                3,
            )
            .await?,
        ),
    ]))
}

async fn log_snapshot(root: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut snapshot = BTreeMap::new();
    let mut entries = tokio::fs::read_dir(root.join(CALL_LOG_DIR_NAME)).await?;
    while let Some(entry) = entries.next_entry().await? {
        snapshot.insert(
            entry.file_name().into_string().unwrap(),
            tokio::fs::read(entry.path()).await?,
        );
    }
    Ok(snapshot)
}

fn native_receipt(
    attempt: &str,
    output: u64,
    amount: f64,
) -> Result<pl_model::runtime::ModelSubAttemptReceipt> {
    Ok(pl_model::runtime::ModelSubAttemptReceipt {
        turn_id: None,
        attempt_id: attempt.into(),
        logical_request_id: attempt.into(),
        generation: 0,
        retry: 0,
        provider_failure: None,
        message: None,
        billing: InferenceBillingRecord {
            billing_context: None,
            legacy_accounting: None,
            attempt: Some(InferenceAttemptMetadata {
                logical_request_id: attempt.into(),
                core_attempt_id: attempt.into(),
                generation: 0,
                stage: pl_protocol::ProviderFailureStage::Stream,
                outcome: InferenceAttemptOutcome::Succeeded,
                usage_is_terminal: true,
            }),
            inference_id: pl_model::runtime::model_sub_attempt_id(attempt, 0),
            purpose: Some("turn".to_owned()),
            account_id: "account".to_owned(),
            account_display_name: Some("Account".to_owned()),
            model_id: Some("model".to_owned()),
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
                costs: crate::test_support::estimated_usd(&amount.to_string()),
                ..Default::default()
            },
            prompt_generation: None,
            prompt_cache_policy: None,
            prefix_changed_reason: None,
            orchestration: Default::default(),
            timing: Some(InferenceTiming {
                first_output_source: crate::FirstOutputSource::Incremental,
                ttft_millis: Some(200),
                decode_millis: Some(800),
                response_millis: 1_000,
            }),
            recorded_at: crate::studio::unix_seconds(),
        },
    })
}

pub(crate) fn native_event(
    attempt: &str,
    output: u64,
    amount: f64,
) -> Result<any_agent::model::ApiCallEvent> {
    receipt_event(native_receipt(attempt, output, amount)?)
}

fn receipt_event(
    receipt: pl_model::runtime::ModelSubAttemptReceipt,
) -> Result<any_agent::model::ApiCallEvent> {
    Ok(any_agent::model::ApiCallEvent {
        turn_id: None,
        attempt_id: receipt.attempt_id.clone(),
        generation: 0,
        payload: any_agent::context::OpaquePayload::new(
            "pl.model.sub-attempt-settlement",
            pl_model::runtime::SETTLEMENT_VERSION,
            serde_json::to_string(&receipt)?,
        )?,
    })
}

/// 真实 v12 库：经既有迁移建到 v12，再写入账本、摘要、用量、样本、fence 与一段真实日志。
async fn schema_twelve_fixture(path: &Path) -> Result<(String, String)> {
    let receipt = native_receipt("legacy-native", 40, 0.4)?;
    // 与真实 Native 写入一致：账本保存的是 `OpaquePayload` 信封字节，而不是裸回执。
    let billing_json = serde_json::to_string(&native_event("legacy-native", 40, 0.4)?.payload)?;
    let seed = format!(
        "INSERT INTO api_call_ledger(inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,billing_json) VALUES
             ('{}','root','thread','run',100,'hash-a','{billing_json}'),
             ('raw-bytes','root','orphan-thread',NULL,90,'hash-b','{{\"legacy\":\"原始字节，不重写\"}}');
         INSERT INTO call_usage_totals(thread_id,summary_json) VALUES('thread','{{\"totals\":{{\"inferenceCount\":3}}}}');
         INSERT INTO call_usage_summary(root_thread_id,thread_id,purpose,cost_currency,amount,has_unpriced_usage,
             has_incomplete_usage,revision,legacy_import_eligible,content_hash)
         VALUES('root','thread','','USD',4.5,0,1,0,1,'summary-hash'),
               ('root','orphan-thread','review','EUR',2.0,1,1,3,0,'orphan-hash');
         INSERT INTO performance_samples(thread_id,call_id,completed_at,account_id,model_id,output_tokens,
             response_millis,usage_status,first_output_source,throughput_valid,purpose,requested_service_tier)
         VALUES('thread','native-1',10,'account','model',100,1000,'partial','unobserved',1,NULL,NULL),
               ('thread','acp:gen:1',11,'agy','gemini',80,2000,'partial','unobserved',1,'acpTextEstimate','notApplicable'),
               ('thread','legacy-1',12,'old','old-model',50,500,'legacyUnknown','legacyUnknown',0,NULL,NULL);
         INSERT INTO legacy_call_fences VALUES('thread',11,7);",
        receipt.billing.inference_id
    );
    schema::seed_version_for_test(path, 12, &seed).await?;
    let db = raw_database(path).await?;
    let mut log = CallLog::prepare(path.parent().unwrap().join(CALL_LOG_DIR_NAME)).await?;
    let record = PreparedRecord::new(CallLogRecord {
        version: event::CALL_LOG_RECORD_VERSION,
        kind: event::CALL_LOG_KIND_BILLING.into(),
        thread_id: "thread".into(),
        root_thread_id: Some("root".into()),
        call_id: "log-1".into(),
        status: CallStatus::Committed.as_str().into(),
        recorded_at: crate::studio::unix_seconds(),
        throughput_epoch: event::THROUGHPUT_EPOCH,
        ..Default::default()
    })?;
    append_record(&db, &mut log, &record, crate::studio::unix_seconds()).await?;
    log.sync_pending().await?;
    log.close();
    db.close().await?;
    Ok((receipt.billing.inference_id, billing_json))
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

/// 经真实 writer 处理到已受理水位；失败以 `last_error`/`statistics_gap` 暴露。
///
/// 所有入口同步分配 ticket，只需等待处理水位追上。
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
async fn schema_twelve_upgrade_preserves_original_bytes_and_classifies_legacy_samples() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let (legacy_inference_id, legacy_billing) = schema_twelve_fixture(&path).await?;
    let db = raw_database(&path).await?;
    let before = material(&db).await?;
    let logs = log_snapshot(temp.path()).await?;
    assert_eq!(before["ledger"].len(), 2);
    assert_eq!(before["samples"].len(), 3);
    assert_eq!(before["log_index"].len(), 1);
    assert_eq!(
        before["ledger"][0][6],
        Some(quoted(r#"{"legacy":"原始字节，不重写"}"#)),
        "raw legacy bytes are stored verbatim"
    );
    assert_eq!(before["ledger"][1][6], Some(quoted(&legacy_billing)));
    db.close().await?;

    let store = CallsStore::prepare(&path).await?;
    let db = &store.writer.db;
    assert_eq!(
        scalar(
            db,
            "SELECT quote(schema_version) FROM calls_meta WHERE id=1"
        )
        .await?,
        Some("14".to_owned())
    );
    let after = material(db).await?;
    for table in ["ledger", "summary", "totals", "fences", "log_index", "meta"] {
        assert_eq!(
            after[table], before[table],
            "{table} keeps every original value"
        );
    }
    assert_eq!(
        after["samples"], before["samples"],
        "sample measurements are untouched"
    );
    assert_eq!(
        log_snapshot(temp.path()).await?,
        logs,
        "diagnostic segments are untouched"
    );
    assert_eq!(
        cells(
            db,
            "SELECT quote(kind),quote(session_id IS NULL),quote(agent_id IS NULL),quote(instance_id IS NULL),
                    quote(observation_json IS NULL),quote(billing_json IS NULL)
             FROM api_call_ledger ORDER BY inference_id",
            6,
        )
        .await?,
        expected(&[&["'native'", "1", "1", "1", "1", "0"]; 2]),
        "old rows become native with unknown identity; raw bytes stay"
    );
    assert_eq!(
        cells(
            db,
            "SELECT quote(call_id),quote(source),quote(evidence),quote(unit),quote(call_count),
                    quote(session_id IS NULL),quote(agent_id IS NULL)
             FROM performance_samples ORDER BY call_id",
            7,
        )
        .await?,
        expected(&[
            &[
                "'acp:gen:1'",
                "'acpTextEstimate'",
                "'estimated'",
                "'acpPrompt'",
                "NULL",
                "1",
                "1"
            ],
            &[
                "'legacy-1'",
                "'legacyUnknown'",
                "'unknown'",
                "'unknown'",
                "NULL",
                "1",
                "1"
            ],
            &[
                "'native-1'",
                "'nativeApi'",
                "'measured'",
                "'apiAttempt'",
                "NULL",
                "1",
                "1"
            ],
        ]),
        "legacy ACP estimates stay estimates; provable native rows are measured; the rest stay unknown"
    );
    assert_eq!(
        cells(
            db,
            "SELECT 'summary',quote(session_id IS NULL),quote(agent_id IS NULL) FROM legacy_call_usage_summary
             UNION ALL SELECT 'totals',quote(session_id IS NULL),quote(agent_id IS NULL) FROM call_usage_totals",
            3,
        )
        .await?,
        expected(&[
            &["summary", "1", "1"],
            &["summary", "1", "1"],
            &["totals", "1", "1"],
        ])
    );
    assert_eq!(
        cells(
            db,
            "SELECT quote(name) FROM sqlite_master WHERE type='index' AND tbl_name='api_call_ledger'
                AND name NOT LIKE 'sqlite_%' ORDER BY name",
            1,
        )
        .await?,
        expected(&[
            &["'acp_ledger_by_remote'"],
            &["'acp_ledger_unbound_by_account'"],
            &["'api_call_ledger_by_agent'"],
            &["'api_call_ledger_by_agy_evidence'"],
            &["'api_call_ledger_by_cost_account'"],
            &["'api_call_ledger_by_cost_time'"],
            &["'api_call_ledger_by_root'"],
            &["'api_call_ledger_by_run'"],
            &["'api_call_ledger_by_thread'"],
        ])
    );
    for index in [
        "call_usage_summary_by_agent",
        "call_usage_totals_by_agent",
        "performance_samples_by_agent",
    ] {
        assert_eq!(
            scalar(
                db,
                &format!(
                    "SELECT quote(name) FROM sqlite_master WHERE type='index' AND name='{index}'"
                )
            )
            .await?,
            Some(quoted(index))
        );
    }
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM acp_cost_owners").await?,
        Some("0".to_owned())
    );
    // 只读预检同时校验版本与迁移簿记：没有待执行步骤。
    schema::inspect_existing(&path).await?;
    // run export 只读 native kind，原 billing_json/run_id 仍按原方式解码。
    let ledger = store.list_run_ledger("thread", "run", None).await?;
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].receipt.billing.inference_id, legacy_inference_id);
    let migrated = material(db).await?;
    store.close().await?;

    let reopened = CallsStore::prepare(&path).await?;
    assert_eq!(
        material(&reopened.writer.db).await?,
        migrated,
        "reopen is idempotent"
    );
    assert_eq!(log_snapshot(temp.path()).await?, logs);
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn schema_twelve_upgrade_failure_rolls_back_and_retries() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    schema_twelve_fixture(&path).await?;
    let db = raw_database(&path).await?;
    let before = material(&db).await?;
    let logs = log_snapshot(temp.path()).await?;
    let ledger_shape = cells(
        &db,
        "SELECT quote(name) FROM pragma_table_info('api_call_ledger')",
        1,
    )
    .await?;
    db.execute_unprepared(
        "CREATE TRIGGER reject_agent_ledger BEFORE UPDATE OF schema_version ON calls_meta
         WHEN NEW.schema_version=13 BEGIN SELECT RAISE(ABORT,'injected agent ledger failure'); END;",
    )
    .await?;
    db.close().await?;
    let error = prepare_error(&path).await?;
    assert!(format!("{error:#}").contains("injected agent ledger failure"));
    let db = raw_database(&path).await?;
    assert_eq!(
        scalar(
            &db,
            "SELECT quote(schema_version) FROM calls_meta WHERE id=1"
        )
        .await?,
        Some("12".to_owned())
    );
    assert_eq!(
        cells(
            &db,
            "SELECT quote(name) FROM pragma_table_info('api_call_ledger')",
            1
        )
        .await?,
        ledger_shape,
        "the v12 ledger shape is untouched"
    );
    assert!(
        scalar(
            &db,
            "SELECT quote(name) FROM sqlite_master WHERE name='acp_cost_owners'"
        )
        .await?
        .is_none()
    );
    assert_eq!(material(&db).await?, before);
    assert_eq!(log_snapshot(temp.path()).await?, logs);
    db.execute_unprepared("DROP TRIGGER reject_agent_ledger")
        .await?;
    db.close().await?;
    let store = CallsStore::prepare(&path).await?;
    assert_eq!(material(&store.writer.db).await?, before);
    store.close().await?;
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
        store
            .native_call_sink(thread, thread, None)
            .publish(native_event(&format!("{thread}-call"), 10, 1.0)?);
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
             UNION ALL SELECT 'totals',quote(thread_id),quote(session_id),quote(agent_id) FROM call_usage_totals
             UNION ALL SELECT 'samples',quote(thread_id),quote(session_id),quote(agent_id) FROM performance_samples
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
            &["totals", "'thread-a'", "NULL", "NULL"],
            &["totals", "'thread-b'", "NULL", "NULL"],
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
    assert_eq!(store.backfill_agent_identity(&mappings).await?, 6);
    assert_eq!(
        owners().await?,
        expected(&[
            &["ledger", "'thread-a'", "'session-1'", "'agent-1'"],
            &["ledger", "'thread-b'", "'session-1'", "'agent-2'"],
            &["ledger", "'thread-c'", "'session-1'", "'agent-3'"],
            &["samples", "'thread-a'", "'session-1'", "'agent-1'"],
            &["samples", "'thread-b'", "'session-1'", "'agent-2'"],
            &["samples", "'thread-c'", "'session-1'", "'agent-3'"],
            &["totals", "'thread-a'", "'session-1'", "'agent-1'"],
            &["totals", "'thread-b'", "'session-1'", "'agent-2'"],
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
        assert_eq!(
            material.totals,
            pl_studio_statistics::AgentUsageTotals::default()
        );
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
        sink.publish(replay.clone());
    }
    sink.publish(native_event("attempt-b", 30, 0.5)?);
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
    sink.publish(native_event("attempt-a", 99, 9.0)?);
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
    other.publish(native_event("attempt-c", 5, 1.0)?);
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

fn acp_measurement(record: &str, output_tokens: u64) -> Result<AcpMeasurementFact> {
    Ok(AcpMeasurementFact {
        agent: agent("session-1", "agent-1")?,
        thread_id: "acp-thread".into(),
        run_id: Some("run-1".into()),
        record_id: record.into(),
        account_id: "agy".into(),
        conversation_id: "conversation-uuid".into(),
        prompt_index: 3,
        output_tokens,
        response_millis: 1_000,
        call_count: Some(3),
        observation_json: {
            let mut observation: pl_studio_statistics::TerminalObservation =
                serde_json::from_str(&crate::test_support::acp_observation_json(
                    record,
                    Some("run-1"),
                    output_tokens,
                    1_000,
                ))?;
            observation.source = pl_studio_statistics::Source::AgYLog;
            observation.evidence = pl_studio_statistics::Evidence::Measured;
            observation.call_count = Some(3);
            serde_json::to_string(&observation)?
        },
        sample: Some(AcpMeasuredIdentity {
            account_display_name: "Agy".into(),
            reported_model: None,
            effort: None,
        }),
    })
}

async fn reject_measurement(fact: AcpMeasurementFact, store: &CallsStore) -> Result<Vec<String>> {
    store.admit_acp_measurement(fact)?;
    let (_, failures, _) = flush(store).await?;
    Ok(failures)
}

#[tokio::test]
async fn invalid_terminal_is_rejected_in_its_savepoint_and_kind_owns_record_identity() -> Result<()>
{
    use pl_studio_statistics::{CostGroupBy, CostQuery, TerminalObservation};
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let owner = agent("session-1", "agent-1")?;
    let native = store.native_call_sink_for_agent(
        "root",
        "native-thread",
        None,
        Some(CallIdentity::new(owner.clone(), "native")?),
    );
    native.publish(native_event("same-id", 10, 0.25)?);
    let mut bad = acp_terminal("invalid", false)?;
    let mut evidence: TerminalObservation = serde_json::from_str(&bad.observation_json)?;
    evidence.record_id = "different".into();
    bad.observation_json = serde_json::to_string(&evidence)?;
    store.admit_acp_terminal(bad)?;
    store.admit_acp_terminal(acp_terminal("same-id", false)?)?;
    let batch = flush_material(&store).await?;
    assert!(
        matches!(batch.failures.as_slice(), [(_, message)] if message.contains("durable identity"))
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
async fn equal_cost_reported_model_advances_session_stamp_once_and_survives_reopen() -> Result<()> {
    use pl_studio_statistics::{
        CostGroupBy, CostGroupKey, CostQuery, CostScope, TerminalObservation,
    };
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
    assert_eq!(
        store.read_cost_query(&query).await?.groups[0].key,
        CostGroupKey::Unattributed
    );

    let mut measurement = acp_measurement("same-price", 120)?;
    let mut effective: TerminalObservation = serde_json::from_str(&measurement.observation_json)?;
    effective.costs = original.costs;
    effective.reported_model = Some("verified-model".into());
    measurement.observation_json = serde_json::to_string(&effective)?;
    store.admit_acp_measurement(measurement.clone())?;
    assert!(flush_material(&store).await?.failures.is_empty());
    let updated = store.read_session_cost_rollup(Some(&session)).await?;
    assert!(updated.scope_revision > before.scope_revision);
    assert_eq!(updated.rollup, before.rollup);
    advance_processed(&store.writer, store.admitted_ticket());
    store.close().await?;
    let reopened = CallsStore::prepare(&path).await?;
    let analysis = reopened.read_cost_query(&query).await?;
    assert_eq!(
        analysis.groups[0].key,
        CostGroupKey::Model("verified-model".into())
    );
    reopened.admit_acp_measurement(measurement)?;
    assert!(flush_material(&reopened).await?.failures.is_empty());
    assert_eq!(
        reopened
            .read_session_cost_rollup(Some(&session))
            .await?
            .scope_revision,
        updated.scope_revision
    );
    Ok(())
}

#[tokio::test]
async fn acp_estimate_is_replaced_in_place_by_agy_measurement() -> Result<()> {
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
    let original_body = scalar(
        db,
        "SELECT observation_json FROM api_call_ledger WHERE inference_id='acp:gen:1'",
    )
    .await?;

    assert_eq!(
        store.recent_performance_samples(10).await?[0].source,
        Source::AcpTextEstimate
    );

    store.admit_acp_measurement(acp_measurement("acp:gen:1", 120)?)?;
    let (completed, failures, _) = flush(&store).await?;
    assert_eq!(completed, 1);
    assert!(failures.is_empty(), "{failures:?}");
    let updated = store.read_agent_material(&key).await?;
    assert_eq!(updated.totals.estimated.output_tokens.known, 0);
    assert_eq!(updated.totals.measured.output_tokens.known, 120);
    assert_eq!(updated.totals.acp_prompts.succeeded, 1);
    assert_eq!(updated.totals.known_internal_api_calls.known, 3);
    let history = store.recent_performance_samples(10).await?;
    assert_eq!(
        history.len(),
        1,
        "measurement never creates a second sample"
    );
    let sample = &history[0];
    assert_eq!(sample.completion_tokens, Some(120));
    assert_eq!(sample.response_millis, Some(1_000));
    assert_eq!(sample.call_count, Some(3));
    assert_eq!(sample.purpose, None);
    assert_eq!(sample.model_id, None, "AGY does not prove the actual model");
    assert_eq!(sample.source, Source::AgYLog);
    assert_eq!(sample.evidence, Evidence::Measured);
    assert_eq!(sample.unit, Some(ObservationUnit::AcpPrompt));
    assert_eq!(sample.session_id.as_deref(), Some("session-1"));
    assert_eq!(
        terminal_hash().await?,
        hash_before,
        "the terminal hash never changes"
    );
    assert_eq!(
        scalar(
            db,
            "SELECT agy_conversation_id||'#'||agy_prompt_index FROM api_call_ledger WHERE inference_id='acp:gen:1'"
        )
        .await?,
        Some("conversation-uuid#3".to_owned())
    );

    assert_eq!(
        scalar(
            db,
            "SELECT observation_json FROM api_call_ledger WHERE inference_id='acp:gen:1'"
        )
        .await?,
        original_body
    );
    let measured_body = scalar(
        db,
        "SELECT effective_observation_json FROM api_call_ledger WHERE inference_id='acp:gen:1'",
    )
    .await?
    .context("effective measurement observation")?;
    let measured: pl_studio_statistics::TerminalObservation = serde_json::from_str(&measured_body)?;
    assert_eq!(measured.usage.output_tokens, Some(120));
    assert_eq!(measured.usage.input_tokens, None);
    assert_eq!(measured.costs, pl_studio_statistics::UsageCosts::default());
    // 同一证据重放：no-op，不触发材料版本；终态重放也不把实测降回估算。
    let mut materials = store.subscribe_materials();
    let versions = materials.borrow_and_update().clone();
    store.admit_acp_measurement(acp_measurement("acp:gen:1", 120)?)?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", true)?)?;
    let (_, failures, _) = flush(&store).await?;
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(*materials.borrow_and_update(), versions);
    assert_eq!(
        store.recent_performance_samples(10).await?[0].source,
        Source::AgYLog
    );

    // 同证据不同数值、另一终态占用同一证据、缺终态、另一 Agent：全部显式拒绝且不覆盖。
    let failures = reject_measurement(acp_measurement("acp:gen:1", 999)?, &store).await?;
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("conflicts with the durable evidence"));
    store.admit_acp_terminal(acp_terminal("acp:gen:2", false)?)?;
    let foreign = acp_measurement("acp:gen:2", 50)?;
    let failures = reject_measurement(foreign, &store).await?;
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("already attributed to another terminal"));
    let failures = reject_measurement(acp_measurement("acp:missing", 1)?, &store).await?;
    assert!(failures[0].contains("no admitted terminal"));
    let mut stranger = acp_measurement("acp:gen:1", 120)?;
    stranger.agent = agent("session-1", "agent-2")?;
    let failures = reject_measurement(stranger, &store).await?;
    assert!(
        failures[0].contains("already attributed"),
        "thread ownership is checked before the record-level agent/run match"
    );
    assert_eq!(
        store.recent_performance_samples(10).await?[0].completion_tokens,
        Some(120)
    );
    assert_eq!(
        scalar(
            db,
            "SELECT quote(COUNT(*)) FROM api_call_ledger WHERE kind='acp'"
        )
        .await?,
        Some("2".to_owned())
    );
    store.close().await?;
    Ok(())
}

fn cost(
    amount: f64,
    sequence: i64,
    origin: AcpCostSessionOrigin,
    currency: &str,
    external: &str,
) -> Result<AcpCostFact> {
    use pl_studio_statistics::{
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
    use pl_studio_statistics::{CostGroupBy, CostGroupKey, CostQuery, CostScope, CostSummary};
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
async fn global_rollup_narrows_after_merging_at_decimal_capacity() -> Result<()> {
    use pl_studio_statistics::{CostGroupBy, CostQuery, Decimal};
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
        store
            .native_call_sink_for_agent(
                session,
                id,
                None,
                Some(CallIdentity::new(agent(session, id)?, "instance")?),
            )
            .publish(receipt_event(receipt)?);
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
    store
        .native_call_sink_for_agent(
            "a",
            "excess",
            None,
            Some(CallIdentity::new(agent("a", "base")?, "instance")?),
        )
        .publish(receipt_event(receipt)?);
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
    use pl_studio_statistics::Decimal;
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
        sink.publish(receipt_event(receipt)?);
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
    use pl_studio_statistics::{CostGroupBy, CostGroupKey, CostQuery, CostScope};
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
    use pl_studio_statistics::{CostGroupBy, CostQuery, CostScope, Decimal};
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
    sink("alpha-thread", alpha.clone())?.publish(receipt_event(receipt)?);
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
    sink("beta-thread", beta.clone())?.publish(receipt_event(other)?);
    store
        .native_call_sink("unbound", "legacy", None)
        .publish(native_event("legacy", 10, 0.5)?);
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
async fn account_material_change_advances_scope_with_identical_session_rollup() -> Result<()> {
    use pl_studio_statistics::{CostGroupBy, CostQuery, CostScope, TerminalObservation};

    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    let session_id = pl_protocol::SessionId::new("session-1")?;
    let query = CostQuery {
        scope: CostScope::Session(&session_id),
        group_by: Some(CostGroupBy::Account),
        ..Default::default()
    };
    let mut measurements = Vec::new();
    for (account, before, after) in [("alpha", "0.25", "0.75"), ("beta", "0.75", "0.25")] {
        let mut terminal = acp_terminal(account, false)?;
        let mut observation: TerminalObservation =
            serde_json::from_str(&terminal.observation_json)?;
        observation.account_id = Some(account.to_owned());
        observation.purpose = Some("review".to_owned());
        observation.costs = crate::test_support::estimated_usd(before);
        terminal.observation_json = serde_json::to_string(&observation)?;
        store.admit_acp_terminal(terminal)?;

        let mut measurement = acp_measurement(account, 120)?;
        observation.source = pl_studio_statistics::Source::AgYLog;
        observation.evidence = pl_studio_statistics::Evidence::Measured;
        observation.costs = crate::test_support::estimated_usd(after);
        measurement.account_id = account.to_owned();
        measurement.observation_json = serde_json::to_string(&observation)?;
        measurements.push(measurement);
    }
    assert!(flush_material(&store).await?.failures.is_empty());
    advance_processed(&store.writer, store.admitted_ticket());
    let before = store.read_session_cost_rollup(Some(&session_id)).await?;
    let initial_groups = store.read_cost_query(&query).await?;
    let read_json = || {
        scalar(
            &store.writer.db,
            "SELECT aggregate_json FROM session_cost_rollups",
        )
    };
    let initial_json = read_json().await?.context("original session rollup JSON")?;
    let mut signal = store.subscribe_session_costs(&session_id);
    for measurement in &measurements {
        store.admit_acp_measurement(measurement.clone())?;
    }
    signal.mark_current();
    let ticket = store.admitted_ticket();
    let mut processed = store.subscribe_processed_ticket();
    store.start().await;
    tokio::time::timeout(Duration::from_secs(5), signal.changed()).await??;
    tokio::time::timeout(
        Duration::from_secs(5),
        processed.wait_for(|done| *done >= ticket),
    )
    .await??;
    let updated = store.read_session_cost_rollup(Some(&session_id)).await?;
    let updated_groups = store.read_cost_query(&query).await?;
    assert_eq!(updated.rollup, before.rollup);
    assert_eq!(read_json().await?.as_deref(), Some(initial_json.as_str()));
    assert!(updated.scope_revision > before.scope_revision);
    assert_eq!(updated_groups.costs, initial_groups.costs);
    assert_eq!(updated_groups.groups.len(), 2);
    assert_ne!(updated_groups.groups, initial_groups.groups);
    assert_eq!(updated_groups.groups[0].key, initial_groups.groups[0].key);
    assert_eq!(
        updated_groups.groups[0].costs,
        initial_groups.groups[1].costs
    );
    assert_eq!(
        updated_groups.groups[1].costs,
        initial_groups.groups[0].costs
    );
    for measurement in measurements {
        store.admit_acp_measurement(measurement)?;
    }
    let ticket = store.admitted_ticket();
    tokio::time::timeout(
        Duration::from_secs(5),
        processed.wait_for(|done| *done >= ticket),
    )
    .await??;
    assert_eq!(
        store
            .read_session_cost_rollup(Some(&session_id))
            .await?
            .scope_revision,
        updated.scope_revision
    );
    store.close().await?;
    Ok(())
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
    store
        .native_call_sink_for_agent("root", "root", None, Some(id))
        .publish(native_event("view-call", 10, 0.25)?);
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
         CREATE TRIGGER observe_rollup_write AFTER INSERT ON session_cost_rollups BEGIN
             INSERT INTO observed_rollup_writes VALUES (NEW.session_id);
         END;",
    )
    .await?;
    let mut first = store.subscribe_session_costs(&pl_protocol::SessionId::new("first")?);
    let mut second = store.subscribe_session_costs(&pl_protocol::SessionId::new("second")?);
    let mut idle = store.subscribe_session_costs(&pl_protocol::SessionId::new("idle")?);
    for (session, id) in [("first", "alpha"), ("second", "beta"), ("first", "gamma")] {
        let identity = CallIdentity::new(agent(session, id)?, "instance")?;
        store
            .native_call_sink_for_agent(session, id, None, Some(identity))
            .publish(native_event(id, 10, 0.25)?);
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
    db.close().await?;

    let store = CallsStore::prepare(&path).await?;
    let db = &store.writer.db;
    assert_eq!(
        scalar(db, "SELECT quote(schema_version) FROM calls_meta")
            .await?
            .as_deref(),
        Some("14")
    );
    assert_cold_session_rollup(&store, "session").await?;
    assert_cold_session_rollup(&store, "unbound").await?;
    let migrated = store.session_cost_rollups().await?;
    assert_eq!(migrated.len(), 2);
    let summary = summary::read_material(db, None).await?;
    store.close().await?;
    drop(store);

    let db = raw_database(&path).await?;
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
    let reopened = CallsStore::prepare(&path).await?;
    assert_eq!(reopened.session_cost_rollups().await?, migrated);
    assert_eq!(
        summary::read_material(&reopened.writer.db, None).await?,
        summary
    );
    reopened.close().await?;
    drop(reopened);
    let db = raw_database(&path).await?;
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
    let reopened = CallsStore::prepare(&path).await?;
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
         CREATE TRIGGER reject_rollup_commit AFTER UPDATE ON session_cost_rollups BEGIN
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
    use pl_model::model::{CostEvidence, CostValue, Currency, ZeroCostReason};
    use pl_studio_statistics::{AcpCostCoverageScope, AcpCostInterval};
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
    sink.publish(known.clone());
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
    sink.publish(receipt_event(zero)?);
    sink.publish(receipt_event(unknown)?);
    sink.publish(known);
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
        matches!(batch.failures.as_slice(), [(_, message)] if message.contains("out of order"))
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
    let mut observation: pl_studio_statistics::TerminalObservation =
        serde_json::from_str(&terminal.observation_json)?;
    observation.costs = crate::test_support::estimated_usd("0.1");
    terminal.observation_json = serde_json::to_string(&observation)?;
    store.admit_acp_terminal(terminal)?;
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;
    store.admit_acp_measurement(acp_measurement("replaceable", 100)?)?;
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
    sink.publish(native_event("initial", 12, 0.25)?);
    store
        .native_call_sink("root", "legacy", None)
        .publish(native_event("unbound", 12, 0.5)?);
    assert!(flush_material(&store).await?.failures.is_empty());

    assert!(
        store
            .backfill_agent_identity(&[ThreadAgentMapping::new("legacy", agent.clone())?])
            .await?
            > 0
    );
    sink.publish(native_event("after-backfill", 12, 0.1)?);
    assert!(flush_material(&store).await?.failures.is_empty());
    assert_cold_cost_summary(db, &agent).await?;

    // The test drives the material batches itself, so advance the writer's
    // normal drain barrier before using the production deletion operation.
    advance_processed(&store.writer, store.admitted_ticket());
    store.delete_threads(&["legacy".into()]).await?;
    sink.publish(native_event("after-delete", 12, 0.05)?);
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
    use pl_studio_statistics::AcpCostSessionOrigin::Fresh;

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
    store
        .native_call_sink_for_agent(
            "root",
            "native-thread",
            None,
            Some(CallIdentity::new(owner.clone(), "native")?),
        )
        .publish(native_event("independent-native", 10, 0.125)?);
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

/// Persisted baseline, effective reported total and latest accepted order.
async fn cost_state(
    db: &impl ConnectionTrait,
    currency: &str,
    external: &str,
) -> Result<Option<(String, String, i64)>> {
    let remote = pl_studio_statistics::AcpRemoteSession {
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
    let query_agent = pl_studio_statistics::AgentKey {
        session_id: pl_protocol::SessionId::new(owner.session_id)?,
        agent_id: pl_protocol::AgentId::new(owner.agent_id)?,
    };
    let detail = store
        .read_cost_query(&pl_studio_statistics::CostQuery {
            scope: pl_studio_statistics::CostScope::Agent(&query_agent),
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
                    .contains(&pl_studio_statistics::AcpCostGap::CurrencyChanged)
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
        native.publish(receipt.clone());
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
async fn trimming_samples_keeps_the_full_ledger_and_accumulated_costs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
    let sink = store.native_call_sink("root", "thread", None);
    for index in 0..(PERFORMANCE_SAMPLE_LIMIT + 5) {
        sink.publish(native_event(&format!("call-{index:04}"), 10, 0.01)?);
    }
    settle(&store).await?;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    let db = &store.writer.db;
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM api_call_ledger").await?,
        Some("3005".to_owned())
    );
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM performance_samples").await?,
        Some("3000".to_owned())
    );
    assert_eq!(store.recent_performance_samples(5_000).await?.len(), 3_000);
    let rollup = &store.session_cost_rollups().await?[0];
    assert_eq!(rollup.costs.standard.amounts[0].currency.as_str(), "USD");
    assert_eq!(
        rollup.costs.standard.amounts[0].known_amount,
        pl_studio_statistics::Decimal::from_str_exact("30.05")?
    );
    assert_eq!(
        store.thread_usage("thread").await?.totals.inference_count,
        3_005
    );
    store.close().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "explicit storage timing probe with up to 100000 ledger facts"]
async fn native_append_reads_and_writes_bounded_material_at_each_history_size() -> Result<()> {
    const SAMPLES: usize = 20;
    let durations = |mut values: Vec<u128>| {
        values.sort_unstable();
        (values[9], values[18])
    };
    // Seed physical legacy facts without timing their import. The fixture has a real compact
    // aggregate for those facts. Ordinary appends and cold reads use their actual entry points.
    let seed_terminal = agent_read::legacy_unknown_terminal("seed".into(), None, 0);
    let mut fixture_unit = cost_material::GroupedCosts::default();
    fixture_unit.apply_terminal(&seed_terminal, false)?;
    let scaled = |mut count: usize| -> Result<cost_material::GroupedCosts> {
        let mut total = cost_material::GroupedCosts::default();
        let mut power = fixture_unit.clone();
        while count != 0 {
            if count & 1 != 0 {
                total.replace_aggregate(None, Some(&power))?;
            }
            count >>= 1;
            if count != 0 {
                let previous = power.clone();
                power.replace_aggregate(None, Some(&previous))?;
            }
        }
        Ok(total)
    };
    for (history, members) in [
        (10, 1),
        (100, 1),
        (1_000, 1),
        (10_000, 1),
        (100_000, 1),
        (100_000, 10),
        (100_000, 100),
    ] {
        let directory = tempfile::tempdir()?;
        let store = CallsStore::prepare(&directory.path().join("calls.sqlite")).await?;
        let db = &store.writer.db;
        let tx = db.begin().await?;
        tx.execute_raw(statement(
            "WITH RECURSIVE calls(n) AS (
                 SELECT 0 UNION ALL SELECT n+1 FROM calls WHERE n+1<?1
             )
             INSERT INTO api_call_ledger(
                kind,inference_id,root_thread_id,thread_id,recorded_at,content_hash,billing_json,session_id,agent_id
             )
             SELECT 'native','legacy-'||n,'bench','thread-'||(n%?2),0,'legacy','{}','bench','agent-'||(n%?2)
             FROM calls",
            vec![i64::try_from(history)?.into(), i64::try_from(members)?.into()],
        )).await?;
        let per_agent = scaled(history / members)?;
        let usage = serde_json::to_string(&pl_studio_statistics::AgentUsageAccumulator::default())?;
        let costs = serde_json::to_string(&per_agent)?;
        for id in 0..members {
            tx.execute_raw(statement(
                "INSERT INTO agent_statistics(session_id,agent_id,usage_json,cost_json,committed_revision)
                 VALUES('bench',?,?,?,0)",
                vec![format!("agent-{id}").into(), usage.clone().into(), costs.clone().into()],
            )).await?;
        }
        cost_material::write_session_costs(&tx, "bench", &scaled(history)?, 0).await?;
        tx.commit().await?;

        db.execute_unprepared(
            "CREATE TABLE aggregate_writes(scope TEXT NOT NULL);
             CREATE TRIGGER count_agent_writes AFTER UPDATE ON agent_statistics BEGIN
                INSERT INTO aggregate_writes VALUES('agent'); END;
             CREATE TRIGGER count_session_writes AFTER UPDATE ON session_cost_rollups BEGIN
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
        let mut append = Vec::with_capacity(SAMPLES);
        let mut cold = Vec::with_capacity(SAMPLES);
        for id in 0..SAMPLES {
            let record = native_event(&format!("append-{id}"), 10, 0.25)?;
            let start = std::time::Instant::now();
            sink.publish(record);
            assert!(flush_material(&store).await?.failures.is_empty());
            append.push(start.elapsed().as_micros());
            let start = std::time::Instant::now();
            let state = store.read_agent_material(&key).await?;
            cold.push(start.elapsed().as_micros());
            assert_eq!(
                state.totals.native_api_attempts.succeeded,
                u64::try_from(id + 1)?
            );
        }
        assert_eq!(cells(db, "SELECT quote(scope),quote(COUNT(*)) FROM aggregate_writes GROUP BY scope ORDER BY scope", 2).await?, expected(&[&["'agent'", "20"], &["'session'", "20"]]));
        let (append_p50, append_p95) = durations(append);
        let (cold_p50, cold_p95) = durations(cold);
        let start = std::time::Instant::now();
        let (agent, reducer) = agent_read::agent_cost_reducer(db, &key).await?;
        let oracle = reducer.agent_snapshot(&agent);
        let full_fold_us = start.elapsed().as_micros();
        assert_eq!(store.read_agent_material(&key).await?.cost, oracle.costs);
        eprintln!(
            "history={history} members={members} append_us_p50={append_p50} append_us_p95={append_p95} read_us_p50={cold_p50} read_us_p95={cold_p95} independent_fold_us={full_fold_us}"
        );
        store.close().await?;
    }
    Ok(())
}

fn scoped_cost_prompt(id: u64, thread: &str, start: u64, end: u64) -> Result<AcpTerminalFact> {
    use pl_studio_statistics::{
        AcpCostInterval, AcpPromptCostScope, AcpRemoteSession, TerminalObservation,
    };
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
    use pl_studio_statistics::{AcpCostCoverageScope, AcpCostInterval};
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

#[derive(Clone, Default)]
struct CostReadTrace(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CostReadTrace {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl CostReadTrace {
    fn dispatch(&self) -> tracing::Dispatch {
        tracing::Dispatch::new(
            tracing_subscriber::fmt()
                .without_time()
                .with_ansi(false)
                .with_max_level(tracing::Level::DEBUG)
                .with_writer({
                    let writer = self.clone();
                    move || writer.clone()
                })
                .finish(),
        )
    }

    fn take(&self, operation: &str) -> Vec<String> {
        let buffered = std::mem::take(&mut *self.0.lock().unwrap());
        String::from_utf8(buffered)
            .unwrap()
            .lines()
            .filter(|line| line.contains(operation))
            .map(str::to_owned)
            .collect()
    }
}

#[tokio::test]
async fn acp_incremental_selection_respects_coverage_blockers_and_thread_deletion() -> Result<()> {
    use pl_studio_statistics::{CostGroupBy, CostQuery, CostScope};
    let trace = CostReadTrace::default();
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
        report.observation.classification.evidence =
            pl_studio_statistics::CostEvidence::ProviderReported;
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

/// Measures real per-batch writes with authentic scoped ACP facts at each history size.
#[tokio::test]
#[ignore = "SQLite ACP scale probe, run manually and retain emitted measurements"]
async fn acp_scope_io_scales_with_changed_coverage_not_prompt_history() -> Result<()> {
    use pl_studio_statistics::{CostGroupBy, CostQuery, CostScope};
    use std::time::Instant;
    let trace = CostReadTrace::default();
    let dispatch = trace.dispatch();
    let _trace = tracing::dispatcher::set_default(&dispatch);
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let mut store = CallsStore::prepare(&path).await?;
    let owner = agent("session-1", "agent-1")?;
    let session = pl_protocol::SessionId::new("session-1")?;
    let key = pl_studio_statistics::AgentKey {
        session_id: session.clone(),
        agent_id: pl_protocol::AgentId::new("agent-1")?,
    };
    let mut sequence = 0;
    let mut amount = 0.0;
    let mut id = 0;
    let mut baseline = 0;
    for size in [10u64, 100, 1_000, 10_000, 100_000] {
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
             CREATE TRIGGER IF NOT EXISTS acp_probe_agent AFTER UPDATE ON agent_statistics
             BEGIN INSERT INTO acp_probe_writes VALUES('agent'); END;
             CREATE TRIGGER IF NOT EXISTS acp_probe_session AFTER UPDATE ON session_cost_rollups
             BEGIN INSERT INTO acp_probe_writes VALUES('session'); END;
             CREATE TRIGGER IF NOT EXISTS acp_probe_remote AFTER UPDATE ON acp_cost_selections
             BEGIN INSERT INTO acp_probe_writes VALUES('remote'); END;",
        )
        .await?;
        let mut prompt_us = Vec::new();
        let mut stable_report_us = Vec::new();
        let mut advancing_report_us = Vec::new();
        let mut query_us = Vec::new();
        for _ in 0..20 {
            let started = Instant::now();
            store.admit_acp_terminal(scoped_cost_prompt(
                id,
                "outside",
                200_010 + id * 2,
                200_011 + id * 2,
            )?)?;
            let applied = flush_material(&store).await?;
            assert!(applied.failures.is_empty(), "{:?}", applied.failures);
            prompt_us.push(started.elapsed().as_micros());
            id += 1;

            sequence += 1;
            let started = Instant::now();
            store.admit_acp_cost(scoped_cost_report(amount, sequence, end)?)?;
            let applied = flush_material(&store).await?;
            assert!(applied.failures.is_empty(), "{:?}", applied.failures);
            stable_report_us.push(started.elapsed().as_micros());

            // A positive move at the same evidence requires larger covered authority.
            // These 20 suffixes contain no stored prompt.
            sequence += 1;
            end += 1;
            amount += 1.0;
            let started = Instant::now();
            store.admit_acp_cost(scoped_cost_report(amount, sequence, end)?)?;
            let applied = flush_material(&store).await?;
            assert!(applied.failures.is_empty(), "{:?}", applied.failures);
            advancing_report_us.push(started.elapsed().as_micros());

            let started = Instant::now();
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
            query_us.push(started.elapsed().as_micros());
        }
        let observed_queries = trace.take("cost_");
        let reselections: Vec<_> = observed_queries
            .iter()
            .filter(|line| line.contains("acp_cost_reselect"))
            .collect();
        assert_eq!(reselections.len(), 20);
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
        assert_eq!(
            observed_queries
                .iter()
                .filter(|line| line.contains("committed_cost_query")
                    && line.contains("material_rows=1"))
                .count(),
            60
        );

        let writes = cells(db, "SELECT quote(scope),quote(COUNT(*)) FROM acp_probe_writes GROUP BY scope ORDER BY scope", 2).await?;
        assert_eq!(
            writes,
            expected(&[
                &["'agent'", "40"],
                &["'remote'", "40"],
                &["'session'", "40"]
            ])
        );
        let bytes = scalar(
            db,
            "SELECT CAST(length(selection_json) AS TEXT) FROM acp_cost_selections",
        )
        .await?;
        let oracle_started = Instant::now();
        assert_cold_cost_summary(db, &owner).await?;
        let oracle_us = oracle_started.elapsed().as_micros();

        advance_processed(&store.writer, store.admitted_ticket());
        store.close().await?;
        store = CallsStore::prepare(&path).await?;
        let started = Instant::now();
        store.admit_acp_terminal(scoped_cost_prompt(
            id,
            "outside",
            200_010 + id * 2,
            200_011 + id * 2,
        )?)?;
        id += 1;
        let applied = flush_material(&store).await?;
        assert!(applied.failures.is_empty(), "{:?}", applied.failures);
        let resumed_us = started.elapsed().as_micros();
        assert!(trace.take("acp_cost_reselect").is_empty());
        let p50_p95 = |mut values: Vec<u128>| {
            values.sort_unstable();
            (values[9], values[18])
        };
        eprintln!(
            "ACP seeded={size} prompt_us={:?} stable_report_us={:?} advancing_report_us={:?} three_queries_us={:?} reopen_us={resumed_us} oracle_us={oracle_us} selection_bytes={bytes:?} reselection={reselection:?} stable_reselection_returned_rows=0 writes={writes:?}",
            p50_p95(prompt_us),
            p50_p95(stable_report_us),
            p50_p95(advancing_report_us),
            p50_p95(query_us)
        );
    }
    Ok(())
}

#[tokio::test]
async fn schema_14_v3_migrates_remote_history_measurements_and_tombstones_atomically() -> Result<()>
{
    use pl_studio_statistics::{
        AcpCostGap, CostGroupBy, CostQuery, StatisticsGapKind, TerminalObservation,
    };
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("calls.sqlite");
    let db = Database::connect(
        crate::studio::paths::sqlite_file_options(
            &path,
            crate::studio::paths::SqliteFileMode::Create,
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
    effective.source = pl_studio_statistics::Source::AgYLog;
    effective.evidence = pl_studio_statistics::Evidence::Measured;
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
    db.close().await?;
    assert!(CallsStore::prepare(&path).await.is_err());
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
    use pl_studio_statistics::{AcpCostGap, CostQuery};
    let trace = CostReadTrace::default();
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

/// Exercise the production statement against a fixed suffix and a much larger tail of
/// disjoint prompts. The SQLite progress handler measures VM work, including rejected rows.
#[tokio::test]
#[ignore = "SQLite VM-work scale probe, run manually and retain emitted measurements"]
async fn delayed_report_suffix_vm_work_is_bounded_by_both_index_limits() -> Result<()> {
    use sea_orm::sqlx::{self, Row};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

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
    for count in [10, 100, 1_000, 10_000, 100_000] {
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
            let mut timings = Vec::new();
            let mut vm_steps = 0;
            for _ in 0..20 {
                work.store(0, Ordering::Relaxed);
                let started = Instant::now();
                let rows = sqlx::query(agent_read::COVERAGE_SUFFIX_SQL)
                    .bind("session-1")
                    .bind("agent-1")
                    .bind("agy")
                    .bind("scale")
                    .bind(start)
                    .bind(end)
                    .fetch_all(&mut *sqlite)
                    .await?;
                timings.push(started.elapsed().as_micros());
                vm_steps = vm_steps.max(work.load(Ordering::Relaxed));
                assert_eq!(rows.len(), expected);
                if expected == 1 {
                    assert_eq!(rows[0].try_get::<String, _>("inference_id")?, "scale:0");
                }
            }
            timings.sort_unstable();
            assert!(
                (1..=150).contains(&vm_steps),
                "unbounded SQLite work: {vm_steps}, {plan}"
            );
            eprintln!(
                "delayed ACP suffix disjoint_after={count} returned_rows={expected} vm_steps_max={vm_steps} query_us_p50={} query_us_p95={} plan={plan}",
                timings[9], timings[18]
            );
        }
        sqlite.lock_handle().await?.set_progress_handler(0, || true);
    }
    Ok(())
}

#[tokio::test]
async fn historical_cost_report_details_keep_agent_order_across_candidate_indexes() -> Result<()> {
    use pl_studio_statistics::{CostGroupBy, CostQuery, CostScope};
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
