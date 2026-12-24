//! Normalized monetary facts in the existing calls writer transaction.

use super::*;
use crate::ledger::terminal::write_cost_assessments;
use crate::{CostAssessment, CostUnknownReason, UsageCosts};

pub(super) const SESSION_ROLLUPS_TABLE: &str = "session_cost_rollups";

pub(super) const TABLES: &[&str] = &[
    "tariff_snapshots",
    "cost_assessments",
    "acp_cost_reports",
    "acp_cost_owners",
    "acp_cost_deltas",
    "legacy_call_usage_summary",
    SESSION_ROLLUPS_TABLE,
];

pub(super) async fn introduce(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "CREATE TABLE tariff_snapshots (
            snapshot_id TEXT PRIMARY KEY NOT NULL,
            snapshot_json TEXT NOT NULL,
            provider_id TEXT NOT NULL,
            model_id TEXT NOT NULL,
            source_reference TEXT NOT NULL,
            verified_at INTEGER NOT NULL,
            service_tier TEXT
        );
        CREATE TABLE cost_assessments (
            ledger_kind TEXT NOT NULL,
            inference_id TEXT NOT NULL,
            cost_kind TEXT NOT NULL CHECK(cost_kind IN ('standard','actual')),
            evidence_revision INTEGER NOT NULL CHECK(evidence_revision>=0),
            value_status TEXT NOT NULL CHECK(value_status IN ('known','zero','unknown')),
            currency TEXT,
            amount_decimal TEXT,
            evidence TEXT,
            reason TEXT,
            tariff_snapshot_id TEXT REFERENCES tariff_snapshots(snapshot_id),
            breakdown_json TEXT,
            assessment_json TEXT NOT NULL,
            PRIMARY KEY(ledger_kind,inference_id,cost_kind,evidence_revision),
            FOREIGN KEY(ledger_kind,inference_id)
                REFERENCES api_call_ledger(kind,inference_id) ON DELETE CASCADE,
            CHECK((value_status='known' AND currency IS NOT NULL AND amount_decimal IS NOT NULL)
                OR (value_status='zero' AND amount_decimal IS NULL AND reason IS NOT NULL)
                OR (value_status='unknown' AND amount_decimal IS NULL AND currency IS NULL AND reason IS NOT NULL))
        );
        ALTER TABLE api_call_ledger ADD COLUMN effective_observation_json TEXT;
        ALTER TABLE calls_meta ADD COLUMN cost_projection_revision INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE acp_cost_state RENAME TO legacy_acp_cost_state;
        CREATE TABLE acp_cost_state (
            session_id TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            account_id TEXT NOT NULL,
            external_session_id TEXT NOT NULL,
            cost_kind TEXT NOT NULL,
            currency TEXT NOT NULL,
            origin TEXT NOT NULL,
            baseline_decimal TEXT NOT NULL,
            reported_decimal TEXT NOT NULL,
            instance_id TEXT NOT NULL,
            source_sequence INTEGER NOT NULL,
            observed_at INTEGER NOT NULL,
            effective_report_json TEXT NOT NULL,
            PRIMARY KEY(account_id,external_session_id,cost_kind,currency)
        );
        CREATE INDEX acp_cost_state_by_agent ON acp_cost_state(session_id,agent_id);
        CREATE TABLE acp_cost_owners (
            account_id TEXT NOT NULL,
            external_session_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            PRIMARY KEY(account_id,external_session_id)
        ) WITHOUT ROWID;
        CREATE INDEX acp_cost_owners_by_agent ON acp_cost_owners(session_id,agent_id);
        CREATE TABLE acp_cost_reports (
            arrival INTEGER PRIMARY KEY,
            session_id TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            thread_id TEXT NOT NULL,
            account_id TEXT NOT NULL,
            external_session_id TEXT NOT NULL,
            instance_id TEXT NOT NULL,
            cost_kind TEXT NOT NULL,
            currency TEXT NOT NULL,
            source_sequence INTEGER NOT NULL,
            body TEXT NOT NULL,
            rejection TEXT,
            UNIQUE(account_id,external_session_id,cost_kind,currency,instance_id,source_sequence,body)
        );
        CREATE INDEX acp_cost_reports_by_remote
            ON acp_cost_reports(account_id,external_session_id,arrival);
        CREATE INDEX acp_cost_reports_by_agent
            ON acp_cost_reports(session_id,agent_id,arrival);
        ALTER TABLE call_usage_summary RENAME TO legacy_call_usage_summary;
        CREATE TABLE acp_cost_deltas (
            arrival INTEGER NOT NULL REFERENCES acp_cost_reports(arrival) ON DELETE CASCADE,
            ordinal INTEGER NOT NULL,
            observed_at INTEGER NOT NULL,
            amount_decimal TEXT NOT NULL,
            PRIMARY KEY(arrival,ordinal)
        );",
    )
    .await?;
    backfill(db).await?;
    Ok(())
}

/// Initialize a pre-aggregate rollup outline during schema maintenance.
pub(super) async fn introduce_session_rollups(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "CREATE TABLE session_cost_rollups (
            session_id TEXT PRIMARY KEY NOT NULL,
            rollup_json TEXT NOT NULL,
            committed_revision INTEGER NOT NULL DEFAULT 0 CHECK(committed_revision >= 0)
        ) WITHOUT ROWID;",
    )
    .await?;
    Ok(())
}

fn legacy_unknown() -> UsageCosts {
    UsageCosts {
        standard: CostAssessment::unknown(CostUnknownReason::LegacyUnknown),
        actual: CostAssessment::unknown(CostUnknownReason::LegacyUnknown),
    }
}

fn unpack_legacy(
    kind: &str,
    id: &str,
    run_id: Option<String>,
    recorded_at: i64,
    json: &str,
) -> UsageCosts {
    match kind {
        "native" => serde_json::from_str::<any_agent::context::OpaquePayload>(json)
            .ok()
            .and_then(|payload| {
                super::agent_read::native_terminal(&payload, id, run_id, recorded_at).ok()
            })
            .map_or_else(legacy_unknown, |terminal| terminal.costs),
        "acp" => serde_json::from_str::<crate::TerminalObservation>(json)
            .ok()
            .filter(|terminal| terminal.record_id == id)
            .map_or_else(legacy_unknown, |terminal| terminal.costs),
        _ => legacy_unknown(),
    }
}

async fn backfill(db: &impl ConnectionTrait) -> Result<()> {
    let mut after = (String::new(), String::new());
    loop {
        let rows = db.query_all_raw(statement(
            "SELECT kind,inference_id,run_id,recorded_at,COALESCE(billing_json,observation_json) AS body
             FROM api_call_ledger WHERE (kind,inference_id) > (?,?) ORDER BY kind,inference_id LIMIT 256",
            vec![after.0.clone().into(), after.1.clone().into()],
        )).await?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            let kind: String = row.try_get("", "kind")?;
            let id: String = row.try_get("", "inference_id")?;
            let body: String = row.try_get("", "body")?;
            if kind == "acp" {
                let mut value: serde_json::Value = serde_json::from_str(&body)?;
                if value.get("costs").is_none() {
                    value["costs"] = serde_json::to_value(legacy_unknown())?;
                    let validated: crate::TerminalObservation = serde_json::from_value(value)?;
                    ensure!(
                        validated.record_id == id,
                        "historical ACP observation identity differs"
                    );
                    db.execute_raw(statement(
                        "UPDATE api_call_ledger SET effective_observation_json=? WHERE kind='acp' AND inference_id=?",
                        vec![serde_json::to_string(&validated)?.into(), id.clone().into()],
                    )).await?;
                }
            }
            let costs = unpack_legacy(
                &kind,
                &id,
                row.try_get("", "run_id")?,
                row.try_get("", "recorded_at")?,
                &body,
            );
            write_cost_assessments(db, &kind, &id, 0, &costs).await?;
            after = (kind, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AcpCostClassification, AcpCostCoverageScope, AcpCostInterval, AcpCostObservation,
        AcpCostSessionOrigin, AcpRemoteSession, CostEvidence, Currency, ReportedCostKind,
    };

    #[tokio::test]
    async fn v13_upgrades_to_current_and_pre_cutoff_preserves_the_original_file() -> Result<()> {
        for version in [11, 12] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("calls.sqlite");
            schema::seed_version_for_test(&path, version, "").await?;
            let original = tokio::fs::read(&path).await?;
            let error = CallsStore::prepare(&path)
                .await
                .err()
                .context("pre-cutoff schema must fail closed")?;
            assert!(
                format!("{error:#}").contains("requires upgrading through an earlier release"),
                "{error:#}"
            );
            assert_eq!(tokio::fs::read(&path).await?, original);
        }
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("calls.sqlite");
        schema::seed_version_for_test(&path, 13, "").await?;
        let store = CallsStore::prepare(&path).await?;
        let metadata = store
            .writer
            .db
            .query_one_raw(statement(
                "SELECT schema_version FROM calls_meta WHERE id=1",
                vec![],
            ))
            .await?
            .context("calls metadata")?;
        assert_eq!(
            metadata.try_get::<i64>("", "schema_version")?,
            CALLS_SCHEMA_VERSION
        );
        let backup = std::fs::read_dir(directory.path())?
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("calls.sqlite.v13.")
            })
            .context("pre-upgrade backup")?;
        let options = pl_studio_db_support::sqlite_file::sqlite_file_options(
            &backup.path(),
            pl_studio_db_support::sqlite_file::SqliteFileMode::ReadOnly,
            |options| options,
        )
        .await?;
        let original = Database::connect(options).await?;
        let metadata = original
            .query_one_raw(statement(
                "SELECT schema_version FROM calls_meta WHERE id=1",
                vec![],
            ))
            .await?
            .context("backup metadata")?;
        assert_eq!(metadata.try_get::<i64>("", "schema_version")?, 13);
        original.close().await?;
        let manager = sea_orm_migration::SchemaManager::new(&store.writer.db);
        for table in TABLES
            .iter()
            .copied()
            .filter(|table| *table != SESSION_ROLLUPS_TABLE)
        {
            assert!(manager.has_table(table).await?, "{table}");
        }
        for retired in [
            SESSION_ROLLUPS_TABLE,
            "agent_statistics",
            "call_usage_totals",
        ] {
            assert!(!manager.has_table(retired).await?, "{retired}");
        }
        assert!(manager.has_table("call_session_revisions").await?);
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn failed_v14_upgrade_rolls_back_before_retry() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("calls.sqlite");
        schema::seed_version_for_test(
            &path,
            13,
            "CREATE TABLE acp_cost_owners (fixture_fault INTEGER);",
        )
        .await?;
        let error = CallsStore::prepare(&path)
            .await
            .err()
            .context("injected migration conflict")?;
        assert!(format!("{error:#}").contains("acp_cost_owners"));

        let db = Database::connect(
            pl_studio_db_support::sqlite_file::sqlite_file_options(
                &path,
                pl_studio_db_support::sqlite_file::SqliteFileMode::ReadWrite,
                |options| options,
            )
            .await?,
        )
        .await?;
        let row = db
            .query_one_raw(statement("SELECT schema_version FROM calls_meta", vec![]))
            .await?
            .context("rolled-back metadata")?;
        assert_eq!(row.try_get::<i64>("", "schema_version")?, 13);
        let schema = sea_orm_migration::SchemaManager::new(&db);
        assert!(!schema.has_table("tariff_snapshots").await?);
        assert!(!schema.has_table("legacy_acp_cost_state").await?);
        assert!(schema.has_table("acp_cost_owners").await?);
        assert!(schema.has_table("acp_cost_state").await?);
        db.execute_unprepared("DROP TABLE acp_cost_owners").await?;
        db.close().await?;

        let store = CallsStore::prepare(&path).await?;
        let row = store
            .writer
            .db
            .query_one_raw(statement("SELECT schema_version FROM calls_meta", vec![]))
            .await?
            .context("retried metadata")?;
        assert_eq!(
            row.try_get::<i64>("", "schema_version")?,
            CALLS_SCHEMA_VERSION
        );
        store.close().await
    }

    #[tokio::test]
    async fn same_value_report_survives_reopen_but_does_not_duplicate_a_delta() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("calls.sqlite");
        let agent = CallAgentKey::new("session", "agent")?;
        let fact = |sequence: u64, amount: &str, end| -> Result<acp::AcpCostFact> {
            Ok(acp::AcpCostFact {
                agent: agent.clone(),
                thread_id: "thread".into(),
                observation: AcpCostObservation {
                    session: AcpRemoteSession {
                        account_id: "remote-account".into(),
                        external_session_id: "remote-session".into(),
                    },
                    currency: Currency::new("USD")?,
                    reported_amount: pl_model::model::parse_decimal(amount)?,
                    kind: ReportedCostKind::Actual,
                    classification: AcpCostClassification {
                        source: "fixture protocol".into(),
                        basis: Some("fixture provider confirmed actual charge".into()),
                        evidence: CostEvidence::ProviderConfirmed,
                    },
                    coverage_scope: AcpCostCoverageScope::LocalInterval(AcpCostInterval {
                        start: 0,
                        end,
                    }),
                    origin: AcpCostSessionOrigin::Fresh,
                    instance_id: "first-execution".into(),
                    source_sequence: sequence,
                    observed_at: 1_700_000_000,
                },
            })
        };
        let store = CallsStore::prepare(&path).await?;
        let tx = store.writer.db.begin().await?;
        let mut state = None;
        assert!(
            acp::apply_cost(&tx, &fact(1, "0.20", 1)?, &mut state)
                .await?
                .costs
        );
        assert!(
            !acp::apply_cost(&tx, &fact(3, "0.20", 1)?, &mut state)
                .await?
                .costs
        );
        tx.commit().await?;
        store.close().await?;

        let reopened = CallsStore::prepare(&path).await?;
        let tx = reopened.writer.db.begin().await?;
        let mut state = None;
        let rejected = acp::apply_cost(&tx, &fact(2, "0.30", 2)?, &mut state).await?;
        assert!(
            rejected
                .rejection
                .as_deref()
                .is_some_and(|message| message.contains("out of order"))
        );
        assert!(
            acp::apply_cost(&tx, &fact(4, "0.35", 2)?, &mut state)
                .await?
                .costs
        );
        let deltas = tx
            .query_all_raw(statement(
                "SELECT amount_decimal FROM acp_cost_deltas ORDER BY arrival",
                vec![],
            ))
            .await?;
        let amounts = deltas
            .iter()
            .map(|row| row.try_get::<String>("", "amount_decimal"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        assert_eq!(amounts, ["0.2", "0.15"]);
        let remote = fact(4, "0.35", 2)?.observation.session;
        let state = agent_read::AgentCostState::load_remote_reports(&tx, &agent, &remote).await?;
        let stream = state
            .reducer
            .acp_streams(&state.key)
            .next()
            .context("ACP head")?;
        assert_eq!(stream.report.source_sequence, 4);
        assert_eq!(stream.report.reported_amount.to_string(), "0.35");
        let revision = summary::advance_projection_revision(&tx).await?;
        let mut material = cost_material::CostBatch::default();
        material
            .apply_acp(
                &tx,
                &agent,
                cost_material::AcpCostChange::Report(fact(4, "0.35", 2)?.observation.session),
            )
            .await?;
        material.write(&tx, revision).await?;
        tx.commit().await?;
        reopened.close().await?;

        let rebuilt = CallsStore::prepare(&path).await?;
        let (_, summary, _, _) =
            cost_material::read_agent_aggregate(&rebuilt.writer.db, &agent).await?;
        assert!(summary.standard.amounts.is_empty());
        assert_eq!(summary.actual.amounts[0].known_amount.to_string(), "0.35");
        assert!(summary.actual.coverage.has_unresolved_reports);
        let details =
            cost_material::read_report_details(&rebuilt.writer.db, crate::CostScope::Global)
                .await?;
        assert!(
            details[0].1.actual.coverage.session_reports[0]
                .unresolved_scope
                .contains(&crate::AcpCostGap::OutOfOrder)
        );
        rebuilt.close().await
    }
}
