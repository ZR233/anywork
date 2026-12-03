//! schema 13 的迁移保全、身份回填、Native 幂等/归属冲突与 ACP 终态/测量/费用的存储层回归。

use super::storage_fault_tests::apply_batch;
use super::*;
use crate::{InferenceAccounting, InferenceTiming, PricingOutcome, UsageReport};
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

fn amount(cell: &Option<String>) -> f64 {
    cell.as_deref()
        .and_then(|value| value.parse().ok())
        .unwrap_or(f64::NAN)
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
    Ok(BTreeMap::from([
        ("ledger".to_owned(), cells(db, LEDGER_ORIGINAL_VALUES, 7).await?),
        ("samples".to_owned(), cells(db, SAMPLE_ORIGINAL_VALUES, 12).await?),
        (
            "summary".to_owned(),
            cells(
                db,
                "SELECT quote(root_thread_id),quote(thread_id),quote(purpose),quote(cost_currency),
                        quote(amount),quote(has_unpriced_usage),quote(revision),quote(has_incomplete_usage),
                        quote(legacy_import_eligible),quote(content_hash)
                 FROM call_usage_summary ORDER BY root_thread_id,thread_id,purpose,cost_currency",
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
                pricing: PricingOutcome::Estimated {
                    cost: RuntimeCostAmount {
                        currency: "USD".to_owned(),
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
                first_output_source: crate::FirstOutputSource::Incremental,
                ttft_millis: Some(200),
                decode_millis: Some(800),
                response_millis: 1_000,
            }),
            recorded_at: crate::studio::unix_seconds(),
        },
    })
}

fn native_event(attempt: &str, output: u64, amount: f64) -> Result<any_agent::model::ApiCallEvent> {
    let receipt = native_receipt(attempt, output, amount)?;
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
        Some("13".to_owned())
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
            "SELECT 'summary',quote(session_id IS NULL),quote(agent_id IS NULL) FROM call_usage_summary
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
            &["'api_call_ledger_by_agent'"],
            &["'api_call_ledger_by_agy_evidence'"],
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
        scalar(db, "SELECT quote(COUNT(*)) FROM acp_cost_state").await?,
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
            "SELECT quote(name) FROM sqlite_master WHERE name='acp_cost_state'"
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
        observation_json: r#"{"recordId":"acp:gen:1","outcome":"succeeded"}"#.into(),
        estimate: Some(AcpEstimateSample {
            account_id: "agy".into(),
            account_display_name: "Agy".into(),
            model_id: None,
            effort: None,
            output_tokens: 80,
            response_millis: 2_000,
        }),
    })?;
    flush(&store).await?;
    let db = &store.writer.db;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    let owners = || async {
        cells(
            db,
            "SELECT 'ledger',quote(thread_id),quote(session_id),quote(agent_id) FROM api_call_ledger
             UNION ALL SELECT 'summary',quote(thread_id),quote(session_id),quote(agent_id) FROM call_usage_summary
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
            &["summary", "'thread-a'", "NULL", "NULL"],
            &["summary", "'thread-b'", "NULL", "NULL"],
            &["totals", "'thread-a'", "NULL", "NULL"],
            &["totals", "'thread-b'", "NULL", "NULL"],
        ]),
        "native writes without a bound identity stay unattributed; ACP terminals carry theirs"
    );
    let mappings = [
        ThreadAgentMapping::new("thread-a", agent("session-1", "agent-1")?)?,
        ThreadAgentMapping::new("thread-b", agent("session-1", "agent-2")?)?,
    ];
    assert_eq!(store.backfill_agent_identity(&mappings).await?, 8);
    assert_eq!(
        owners().await?,
        expected(&[
            &["ledger", "'thread-a'", "'session-1'", "'agent-1'"],
            &["ledger", "'thread-b'", "'session-1'", "'agent-2'"],
            &["ledger", "'thread-c'", "'session-1'", "'agent-3'"],
            &["samples", "'thread-a'", "'session-1'", "'agent-1'"],
            &["samples", "'thread-b'", "'session-1'", "'agent-2'"],
            &["samples", "'thread-c'", "'session-1'", "'agent-3'"],
            &["summary", "'thread-a'", "'session-1'", "'agent-1'"],
            &["summary", "'thread-b'", "'session-1'", "'agent-2'"],
            &["totals", "'thread-a'", "'session-1'", "'agent-1'"],
            &["totals", "'thread-b'", "'session-1'", "'agent-2'"],
        ]),
        "every identity table of a mapped thread is filled; rows admitted with an identity keep it"
    );
    assert_eq!(
        store.backfill_agent_identity(&mappings).await?,
        0,
        "backfill is idempotent"
    );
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
        scalar(
            db,
            "SELECT quote(amount) FROM call_usage_summary WHERE thread_id='thread' AND cost_currency='USD'",
        )
        .await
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
        observation_json: format!(r#"{{"recordId":"{record}","outcome":"succeeded"}}"#),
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
        observation_json: format!(
            r#"{{"recordId":"{record}","outcome":"succeeded","agy":{{"outputTokens":{output_tokens}}}}}"#
        ),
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
async fn acp_estimate_is_replaced_in_place_by_agy_measurement() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
    store.admit_acp_terminal(acp_terminal("acp:gen:1", true)?)?;
    let (_, failures, _) = flush(&store).await?;
    assert!(failures.is_empty(), "{failures:?}");
    let db = &store.writer.db;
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

    store.admit_acp_measurement(acp_measurement("acp:gen:1", 120)?)?;
    let (completed, failures, _) = flush(&store).await?;
    assert_eq!(completed, 1);
    assert!(failures.is_empty(), "{failures:?}");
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
    let mut foreign = acp_measurement("acp:gen:2", 50)?;
    foreign.observation_json = r#"{"recordId":"acp:gen:2","agy":{}}"#.into();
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
    Ok(AcpCostFact {
        agent: agent("session-1", "agent-1")?,
        instance_id: "instance-1".into(),
        account_id: "agy".into(),
        external_session_id: external.into(),
        currency: currency.into(),
        reported_amount: amount,
        source_sequence: sequence,
        observed_at: 1_700_000_000 + sequence,
        session_origin: origin,
    })
}

/// `(baseline, reported, attributed, incomplete, instance, sequence)`。
async fn cost_state(
    db: &impl ConnectionTrait,
    currency: &str,
    external: &str,
) -> Result<Vec<Option<String>>> {
    Ok(cells(
        db,
        &format!(
            "SELECT quote(baseline_amount),quote(reported_amount),quote(attributed_amount),quote(incomplete),
                    quote(instance_id),quote(source_sequence)
             FROM acp_cost_state
             WHERE account_id='agy' AND external_session_id='{external}' AND currency='{currency}'"
        ),
        6,
    )
    .await?
    .pop()
    .expect("cost state row"))
}

fn assert_cost(row: &[Option<String>], baseline: f64, reported: f64, incomplete: i64) {
    assert!((amount(&row[0]) - baseline).abs() < 1e-9, "{row:?}");
    assert!((amount(&row[1]) - reported).abs() < 1e-9, "{row:?}");
    assert!(
        (amount(&row[2]) - (reported - baseline)).abs() < 1e-9,
        "{row:?}"
    );
    assert_eq!(
        row[3].as_deref(),
        Some(if incomplete == 0 { "0" } else { "1" })
    );
}

#[tokio::test]
async fn acp_cost_state_tracks_reported_accumulation_per_currency() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
    let db = &store.writer.db;
    // 新会话 baseline=0；重复不增加；累计增长按 reported-baseline 归属。
    store.admit_acp_cost(cost(
        0.20,
        1,
        AcpCostSessionOrigin::Fresh,
        "USD",
        "remote-new",
    )?)?;
    store.admit_acp_cost(cost(
        0.20,
        2,
        AcpCostSessionOrigin::Fresh,
        "USD",
        "remote-new",
    )?)?;
    settle(&store).await?;
    assert!(!store.statistics_gap(), "{:?}", store.last_error());
    assert_cost(&cost_state(db, "USD", "remote-new").await?, 0.0, 0.2, 0);
    store.admit_acp_cost(cost(
        0.35,
        3,
        AcpCostSessionOrigin::Fresh,
        "USD",
        "remote-new",
    )?)?;
    settle(&store).await?;
    assert_cost(&cost_state(db, "USD", "remote-new").await?, 0.0, 0.35, 0);
    // 同源金额倒退：保留上次有效归属并标记不完整，不猜测重置。
    store.admit_acp_cost(cost(
        0.30,
        4,
        AcpCostSessionOrigin::Fresh,
        "USD",
        "remote-new",
    )?)?;
    settle(&store).await?;
    assert_cost(&cost_state(db, "USD", "remote-new").await?, 0.0, 0.35, 1);
    // 负数与非有限金额在受理前拒绝，不进入队列。
    for invalid in [-0.01, f64::NAN, f64::INFINITY] {
        assert!(
            store
                .admit_acp_cost(cost(
                    invalid,
                    5,
                    AcpCostSessionOrigin::Fresh,
                    "USD",
                    "remote-new"
                )?)
                .is_err()
        );
    }
    assert_eq!(store.admitted_ticket(), 4);
    // 不同币种独立记录；与已有币种无法判断是否重叠，标记不完整。
    store.admit_acp_cost(cost(
        1.0,
        1,
        AcpCostSessionOrigin::Fresh,
        "EUR",
        "remote-new",
    )?)?;
    settle(&store).await?;
    assert_cost(&cost_state(db, "EUR", "remote-new").await?, 0.0, 1.0, 1);
    assert_cost(&cost_state(db, "USD", "remote-new").await?, 0.0, 0.35, 1);
    // 接管已有远端会话：首个报告作 baseline，之后的增量归本 Agent，历史不完整。
    store.admit_acp_cost(cost(
        0.20,
        1,
        AcpCostSessionOrigin::Adopted,
        "USD",
        "remote-adopted",
    )?)?;
    store.admit_acp_cost(cost(
        0.35,
        2,
        AcpCostSessionOrigin::Adopted,
        "USD",
        "remote-adopted",
    )?)?;
    settle(&store).await?;
    assert_cost(
        &cost_state(db, "USD", "remote-adopted").await?,
        0.2,
        0.35,
        1,
    );
    // 迟到的旧报告（观察时间早于已存状态）拒绝。
    store.admit_acp_cost(cost(
        0.40,
        1,
        AcpCostSessionOrigin::Fresh,
        "USD",
        "remote-adopted",
    )?)?;
    settle(&store).await?;
    assert!(store.last_error().unwrap().contains("out of order"));
    assert_cost(
        &cost_state(db, "USD", "remote-adopted").await?,
        0.2,
        0.35,
        1,
    );
    // Reconnects can reset their local sequence within the same observed second.
    let mut resumed = cost(
        0.50,
        1,
        AcpCostSessionOrigin::Adopted,
        "USD",
        "remote-adopted",
    )?;
    resumed.instance_id = "reconnected".into();
    resumed.observed_at = cost(
        0.35,
        2,
        AcpCostSessionOrigin::Adopted,
        "USD",
        "remote-adopted",
    )?
    .observed_at;
    store.admit_acp_cost(resumed)?;
    settle(&store).await?;
    assert_cost(
        &cost_state(db, "USD", "remote-adopted").await?,
        0.2,
        0.50,
        1,
    );

    // 远端会话已绑定另一 Agent：拒绝重复归属。
    let mut stranger = cost(1.0, 9, AcpCostSessionOrigin::Fresh, "GBP", "remote-new")?;
    stranger.agent = agent("session-1", "agent-2")?;
    store.admit_acp_cost(stranger)?;
    settle(&store).await?;
    assert!(
        store
            .last_error()
            .unwrap()
            .contains("already attributed to another agent")
    );
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM acp_cost_state").await?,
        Some("3".to_owned())
    );
    // 永久删除只移除该 Agent 的费用状态，并封锁迟到写入；另一 Session 的 Agent 保留。
    let mut other = cost(5.0, 1, AcpCostSessionOrigin::Fresh, "USD", "remote-other")?;
    other.agent = agent("session-2", "agent-1")?;
    store.admit_acp_cost(other)?;
    settle(&store).await?;
    store
        .delete_threads_and_agents(&[], &[agent("session-1", "agent-1")?])
        .await?;
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM acp_cost_state").await?,
        Some("1".to_owned())
    );
    let before = store.admitted_ticket();
    let late = cost(9.0, 9, AcpCostSessionOrigin::Fresh, "USD", "remote-new")?;
    assert!(store.admit_acp_cost(late).is_err());
    assert_eq!(store.admitted_ticket(), before);
    assert_eq!(
        store.last_error(),
        None,
        "a dropped late report is not a writer failure"
    );
    assert_eq!(
        scalar(db, "SELECT quote(COUNT(*)) FROM acp_cost_state").await?,
        Some("1".to_owned())
    );
    store.close().await?;
    Ok(())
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
    assert_eq!(rollup.estimated_costs[0].currency, "USD");
    assert!((rollup.estimated_costs[0].amount - 30.05).abs() < 1e-9);
    assert_eq!(
        store.thread_usage("thread").await?.totals.inference_count,
        3_005
    );
    store.close().await?;
    Ok(())
}
