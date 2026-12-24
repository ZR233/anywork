//! Published schema 15 / maintenance 6 is the only input to this conversion.

use anyhow::{Context, Result, ensure};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

use super::{conversion, format_version, summary_maintenance_revision};
use crate::ledger::calls::{agent_read, cost_material, native, native_facts, statement, usage};
use crate::ledger::identity::CallAgentKey;

pub(super) struct CompactFacts;

impl MigrationName for CompactFacts {
    fn name(&self) -> &str {
        "m20261222_000014_calls_compact_facts"
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for CompactFacts {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        convert(manager.get_connection()).await.map_err(conversion)
    }
}

async fn convert(db: &impl ConnectionTrait) -> Result<()> {
    ensure!(
        format_version(db).await? == 15 && summary_maintenance_revision(db).await? == 6,
        "compact facts require the complete schema 15 input"
    );
    db.execute_unprepared(include_str!("native_fact_columns.sql"))
        .await?;
    db.execute_unprepared(include_str!("performance_facts.sql"))
        .await?;
    db.execute_unprepared(include_str!("native_receipt_view.sql"))
        .await?;
    db.execute_unprepared(
        "ALTER TABLE api_call_ledger ADD COLUMN legacy_effective_hash INTEGER NOT NULL DEFAULT 0;
         UPDATE api_call_ledger AS p SET legacy_effective_hash=1
         WHERE p.kind='acp' AND p.effective_observation_json IS NULL
           AND json_extract(p.observation_json,'$.evidence')='unknown'
           AND EXISTS (SELECT 1 FROM api_call_ledger AS g
                       WHERE g.kind='acp' AND g.acp_parent_record_id=p.inference_id);",
    )
    .await?;
    convert_native(db).await?;
    db.execute_unprepared(
        "CREATE TABLE call_agent_revisions(
             session_id TEXT NOT NULL,agent_id TEXT NOT NULL,revision INTEGER NOT NULL CHECK(revision>=0),
             PRIMARY KEY(session_id,agent_id)
         ) WITHOUT ROWID;
         INSERT INTO call_agent_revisions
             SELECT session_id,agent_id,committed_revision FROM agent_statistics WHERE agent_id<>'';
         CREATE TABLE call_session_revisions(
             session_id TEXT PRIMARY KEY NOT NULL,revision INTEGER NOT NULL CHECK(revision>=0)
         ) WITHOUT ROWID;
         INSERT INTO call_session_revisions SELECT session_id,committed_revision FROM session_cost_rollups;",
    ).await?;
    // Reconcile every original field (including NULL and provenance), not just
    // the number of rows. The retained legacy rows have no ledger counterpart.
    let difference = db
        .query_one_raw(super::statement(
            "SELECT 1 FROM (
                 SELECT * FROM legacy_performance_evidence
                 EXCEPT SELECT * FROM call_performance_facts
             ) LIMIT 1",
            vec![],
        ))
        .await?;
    ensure!(
        difference.is_none(),
        "performance fact reconciliation failed"
    );
    reconcile(db).await?;
    db.execute_unprepared(
        "DELETE FROM legacy_performance_evidence AS s
         WHERE EXISTS (
             SELECT 1 FROM api_call_ledger AS l
             WHERE l.kind=CASE s.source WHEN 'nativeApi' THEN 'native' ELSE 'acp' END
               AND s.source IN ('nativeApi','agyLog','acpTextEstimate')
               AND l.thread_id=s.thread_id AND l.inference_id=s.call_id
               AND l.perf_source IS NOT NULL
         );
         DROP TABLE statistics_material_gap_tickets;
         ALTER TABLE calls_meta DROP COLUMN gap_flush_watermark;
         DROP TABLE call_usage_totals;
         DROP TABLE agent_statistics;
         DROP TABLE session_cost_rollups;
         ALTER TABLE api_call_ledger DROP COLUMN billing_json;
         UPDATE calls_meta SET schema_version=16 WHERE id=1;",
    )
    .await?;
    Ok(())
}

async fn convert_native(db: &impl ConnectionTrait) -> Result<()> {
    // Separate statements let SQLite seek (kind, inference_id) on every
    // continuation; an optional OR predicate scans the processed prefix.
    const FIRST_PAGE: &str = "SELECT inference_id,run_id,recorded_at,billing_json
         FROM api_call_ledger WHERE kind='native' ORDER BY inference_id LIMIT 256";
    const NEXT_PAGE: &str = "SELECT inference_id,run_id,recorded_at,billing_json
         FROM api_call_ledger WHERE kind='native' AND inference_id>?1
         ORDER BY inference_id LIMIT 256";
    let mut after: Option<String> = None;
    loop {
        let page = match after.as_deref() {
            Some(id) => statement(NEXT_PAGE, vec![id.into()]),
            None => statement(FIRST_PAGE, vec![]),
        };
        let rows = db.query_all_raw(page).await?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in &rows {
            let id: String = row.try_get("", "inference_id")?;
            let (terminal, _, receipt) = agent_read::native_row_decoded(row)?;
            if let Some(receipt) = receipt {
                let mut frozen = crate::UsageCosts::default();
                let assessments = db
                    .query_all_raw(statement(
                        "SELECT cost_kind,assessment_json FROM cost_assessments
                     WHERE ledger_kind='native' AND inference_id=? AND evidence_revision=0",
                        vec![id.clone().into()],
                    ))
                    .await?;
                ensure!(
                    assessments.len() == 2,
                    "incomplete Native assessments for {id}"
                );
                for revision in assessments {
                    let assessment =
                        serde_json::from_str(&revision.try_get::<String>("", "assessment_json")?)?;
                    match revision.try_get::<String>("", "cost_kind")?.as_str() {
                        "standard" => frozen.standard = assessment,
                        "actual" => frozen.actual = assessment,
                        _ => unreachable!("cost kind CHECK"),
                    }
                }
                ensure!(
                    frozen == terminal.costs,
                    "frozen Native assessments disagree for {id}"
                );
                native_facts::write(db, &receipt, &frozen).await?;
                let rebuilt = db
                    .query_one_raw(statement(
                        "SELECT inference_id,run_id,recorded_at,billing_json,compact_receipt
                     FROM native_call_receipts WHERE inference_id=?",
                        vec![id.clone().into()],
                    ))
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("converted Native call is missing: {id}"))?;
                let (_, _, rebuilt) = agent_read::current_native_row_decoded(&rebuilt)
                    .with_context(|| format!("cannot reconstruct the Native receipt for {id}"))?;
                ensure!(
                    rebuilt.as_ref().map(serde_json::to_value).transpose()?
                        == Some(serde_json::to_value(&receipt)?),
                    "Native receipt fields do not reconcile for {id}"
                );
            } else {
                // Unrecognized old material is not transformed into a fake receipt.
                db.execute_raw(statement(
                    "UPDATE api_call_ledger SET legacy_billing_evidence=billing_json
                     WHERE kind='native' AND inference_id=?",
                    vec![id.clone().into()],
                ))
                .await?;
            }
            after = Some(id);
        }
    }
}

async fn reconcile(db: &impl ConnectionTrait) -> Result<()> {
    for row in db
        .query_all_raw(statement(
            "SELECT session_id,agent_id,usage_json,cost_json FROM agent_statistics",
            vec![],
        ))
        .await?
    {
        let agent = CallAgentKey {
            session_id: row.try_get("", "session_id")?,
            agent_id: row.try_get("", "agent_id")?,
        };
        let expected = serde_json::from_str::<crate::ledger::GroupedCosts>(
            &row.try_get::<String>("", "cost_json")?,
        )?;
        ensure!(
            cost_material::read_agent_costs(db, &agent).await? == expected,
            "frozen costs do not reconcile for {}/{}",
            agent.session_id,
            agent.agent_id
        );
        if !agent.agent_id.is_empty() {
            let expected = serde_json::from_str::<crate::AgentUsageAccumulator>(
                &row.try_get::<String>("", "usage_json")?,
            )?;
            ensure!(
                usage::read_agent(db, &agent).await? == expected,
                "usage does not reconcile for {}/{}",
                agent.session_id,
                agent.agent_id
            );
        }
    }
    let mut sessions = cost_material::read_committed_session_costs(db).await?;
    for row in db
        .query_all_raw(statement(
            "SELECT session_id,aggregate_json FROM session_cost_rollups",
            vec![],
        ))
        .await?
    {
        let session: String = row.try_get("", "session_id")?;
        let expected = serde_json::from_str::<crate::ledger::GroupedCosts>(
            &row.try_get::<String>("", "aggregate_json")?,
        )?;
        ensure!(
            sessions.remove(&session).unwrap_or_default() == expected,
            "frozen session costs do not reconcile for {session}",
        );
    }
    ensure!(sessions.is_empty(), "unreconciled session cost scopes");
    for row in db
        .query_all_raw(statement(
            "SELECT thread_id,summary_json FROM call_usage_totals",
            vec![],
        ))
        .await?
    {
        let thread: String = row.try_get("", "thread_id")?;
        let expected: any_agent::thread::UsageSummary =
            serde_json::from_str(&row.try_get::<String>("", "summary_json")?)?;
        let actual = native::read_thread_usage(db, &thread).await?;
        ensure!(
            actual.totals.inference_count >= expected.totals.inference_count
                && actual.totals.prompt_tokens >= expected.totals.prompt_tokens
                && actual.totals.completion_tokens >= expected.totals.completion_tokens
                && actual.totals.cached_prompt_tokens >= expected.totals.cached_prompt_tokens
                && actual.totals.cache_write_tokens >= expected.totals.cache_write_tokens
                && actual.totals.reasoning_tokens >= expected.totals.reasoning_tokens
                && actual.totals.total_tokens >= expected.totals.total_tokens,
            "thread usage lower bound does not reconcile for {thread}",
        );
    }
    Ok(())
}

pub(super) async fn validate_current(db: &DatabaseConnection) -> Result<()> {
    let schema = SchemaManager::new(db);
    for table in [
        "api_call_ledger",
        "legacy_performance_evidence",
        "cost_assessments",
        "tariff_snapshots",
        "legacy_usage_carry",
        "legacy_call_usage_summary",
        "legacy_call_fences",
        "call_log_index",
        "acp_cost_owners",
        "acp_cost_reports",
        "acp_cost_deltas",
        "acp_cost_selections",
        "statistics_admission_gaps",
        "call_agent_revisions",
        "call_session_revisions",
    ] {
        ensure!(
            schema.has_table(table).await?,
            "current calls table {table} is missing; existing data preserved"
        );
    }
    for table in [
        "call_usage_totals",
        "agent_statistics",
        "session_cost_rollups",
        "performance_samples",
        "statistics_material_gap_tickets",
        "call_watermarks",
    ] {
        ensure!(
            !schema.has_table(table).await?,
            "retired calls table {table} is present; existing data preserved"
        );
    }
    ensure!(
        summary_maintenance_revision(db).await? == 6
            && schema.has_column("api_call_ledger", "perf_source").await?
            && schema
                .has_column("api_call_ledger", "native_supplement_json")
                .await?
            && !schema.has_column("api_call_ledger", "billing_json").await?
            && !schema
                .has_column("calls_meta", "gap_flush_watermark")
                .await?,
        "invalid compact calls schema; existing data preserved"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};
    use sea_orm::{ConnectionTrait, Database};

    use super::super::super::{CallsStore, schema, test_support};
    use super::statement;

    #[tokio::test]
    async fn compact_migration_rollback_retains_receipt_costs_samples_and_gap_evidence()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("calls.sqlite");
        schema::seed_version_for_test(&path, 13, "").await?;
        let options = pl_studio_db_support::sqlite_file::sqlite_file_options(
            &path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?;
        let db = Database::connect(options).await?;
        let mut receipt = test_support::native_receipt("wide-call", 50, 0.125)?;
        receipt.billing.accounting.usage.input_tokens = Some(u64::MAX);
        receipt.billing.accounting.usage.total_tokens = None;
        receipt.billing.requested_service_tier = Some("tier:priority".to_owned());
        receipt.billing.model_observation = Some(crate::InferenceModelObservation {
            configured_model: "model".into(),
            sent_model: "provider-alias".into(),
            reported_model: Some("provider-revision".into()),
            reported_service_tier: Some("tier:observed".into()),
        });
        let id = receipt.billing.inference_id.clone();
        let original =
            serde_json::to_string(&test_support::receipt_event(receipt.clone())?.payload)?;
        db.execute_raw(statement(
            "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,run_id,
                 recorded_at,content_hash,billing_json,session_id,agent_id,instance_id)
             VALUES('native',?,'root','thread','run',100,'hash',?,'s','a','instance')",
            vec![id.clone().into(), original.clone().into()],
        ))
        .await?;
        db.execute_raw(statement(
            "INSERT INTO performance_samples(thread_id,call_id,completed_at,output_tokens,source,
                 session_id,agent_id,requested_service_tier)
             VALUES('thread',?,100,50,'nativeApi','s','a','tier:priority')",
            vec![id.clone().into()],
        ))
        .await?;
        schema::prepare_schema_15_for_test(&db, dir.path()).await?;
        db.execute_unprepared(
            "INSERT INTO statistics_admission_gaps(session_id,agent_id,reason,gap_count,first_at,last_at)
                 VALUES('s','a','queueFull',7,10,15);
             INSERT INTO statistics_material_gap_tickets VALUES(10,1);
             CREATE TRIGGER fail_compact_at_publication BEFORE UPDATE OF schema_version ON calls_meta
                 WHEN NEW.schema_version=16 BEGIN SELECT RAISE(ABORT,'withhold publication'); END;",
        ).await?;
        db.close().await?;

        let error = CallsStore::prepare(&path)
            .await
            .err()
            .context("schema 16 must roll back")?;
        assert!(
            format!("{error:#}").contains("withhold publication"),
            "{error:#}"
        );
        let db = Database::connect(
            pl_studio_db_support::sqlite_file::sqlite_file_options(
                &path,
                pl_studio_db_support::sqlite_file::SqliteFileMode::ReadWrite,
                |options| options,
            )
            .await?,
        )
        .await?;
        let row = db.query_one_raw(statement(
            "SELECT schema_version,(SELECT billing_json FROM api_call_ledger) AS receipt,
                    (SELECT COUNT(*) FROM statistics_material_gap_tickets) AS tickets,
                    (SELECT COUNT(*) FROM performance_samples) AS samples,
                    (SELECT COUNT(*) FROM seaql_migrations WHERE version LIKE '%calls_compact_facts') AS applied
             FROM calls_meta WHERE id=1", vec![],
        )).await?.context("rolled back schema")?;
        assert_eq!(row.try_get::<i64>("", "schema_version")?, 15);
        assert_eq!(row.try_get::<String>("", "receipt")?, original);
        assert_eq!(row.try_get::<i64>("", "tickets")?, 1);
        assert_eq!(row.try_get::<i64>("", "samples")?, 1);
        assert_eq!(row.try_get::<i64>("", "applied")?, 0);
        db.execute_unprepared("DROP TRIGGER fail_compact_at_publication")
            .await?;
        db.close().await?;

        let calls = CallsStore::prepare(&path).await?;
        let db = &calls.writer.db;
        let names = db
            .query_all_raw(statement(
                "SELECT name FROM sqlite_schema WHERE type='table' AND name IN
                ('call_usage_totals','agent_statistics','session_cost_rollups',
                 'performance_samples','statistics_material_gap_tickets')",
                vec![],
            ))
            .await?;
        assert!(names.is_empty());
        let row = db
            .query_one_raw(statement(
                "SELECT (SELECT COUNT(*) FROM call_performance_facts) AS samples,
                    (SELECT COUNT(*) FROM legacy_performance_evidence) AS legacy_samples,
                    (SELECT gap_count FROM statistics_admission_gaps) AS gaps,
                    (SELECT COUNT(*) FROM cost_assessments) AS assessments",
                vec![],
            ))
            .await?
            .context("committed facts")?;
        assert_eq!(row.try_get::<i64>("", "samples")?, 1);
        assert_eq!(row.try_get::<i64>("", "legacy_samples")?, 0);
        assert_eq!(row.try_get::<i64>("", "gaps")?, 7);
        assert_eq!(row.try_get::<i64>("", "assessments")?, 2);
        let row = db
            .query_one_raw(statement(
                "SELECT billing_json, json_type(billing_json,'$.content') AS content_type
                 FROM native_call_receipts WHERE inference_id=?",
                vec![id.into()],
            ))
            .await?
            .context("exportable receipt")?;
        assert_eq!(row.try_get::<String>("", "content_type")?, "text");
        let envelope = serde_json::from_str(&row.try_get::<String>("", "billing_json")?)?;
        let exported = pl_model::runtime::model_saved_sub_attempt_receipt(&envelope)?;
        assert_eq!(
            serde_json::to_value(exported)?,
            serde_json::to_value(receipt)?
        );
        assert!(
            std::fs::read_dir(dir.path())?
                .filter_map(Result::ok)
                .any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("calls.sqlite.v15.")
                })
        );
        calls.close().await
    }
}
