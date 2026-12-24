//! `calls.sqlite` 的保源迁移与启动维护。
//!
//! 早于 schema 13 的旧调用库（含旧 `model_calls` 导出链）已退役；遇到 `< 13` 版本时
//! fail-closed 拒绝并完整保留磁盘原件。

use super::*;
use sea_orm_migration::{DbErr, MigrationName, MigrationTrait, MigratorTraitSelf, SchemaManager};

mod compact_facts;

const LEGACY_BLOBS_DIR_NAME: &str = "blobs";
const SCHEMA_13_MIGRATION: &str = "m20261202_000011_calls_agent_ledger";

const RETIRED_MIGRATIONS: &[&str] = &[
    "m20261026_000001_calls_schema",
    "m20261026_000002_calls_legacy_summary",
    "m20261026_000003_calls_export_log",
    "m20261026_000004_calls_finalize_legacy",
    "m20261026_000005_calls_throughput_epoch",
    "m20261026_000006_calls_material_provenance",
    "m20261026_000007_calls_legacy_fences",
    "m20261026_000008_calls_requested_service_tier",
    "m20261026_000009_calls_history_summary_position",
    "m20261130_000010_calls_api_ledger",
];

/// Validate an existing file before opening a writer or touching its companion logs.
pub(super) async fn inspect_existing(path: &Path) -> Result<()> {
    if !tokio::fs::try_exists(path).await? {
        return Ok(());
    }
    let options = pl_studio_db_support::sqlite_file::sqlite_file_options(
        path,
        pl_studio_db_support::sqlite_file::SqliteFileMode::ReadOnly,
        |options| options,
    )
    .await?;
    let db = Database::connect(options).await?;
    let result = async {
        let version = preflight(&db).await.map_err(|error| {
            pl_studio_db_support::migration_policy::migration_error("calls", "preflight", error)
        })?;
        if let Some(version) = version
            && version < CALLS_SCHEMA_VERSION
        {
            backup_before_upgrade(&db, path, version)
                .await
                .map_err(|error| {
                    pl_studio_db_support::migration_policy::migration_error(
                        "calls", "backup", error,
                    )
                })?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let close = db.close().await;
    result?;
    close?;
    Ok(())
}

async fn backup_before_upgrade(db: &DatabaseConnection, path: &Path, version: i64) -> Result<()> {
    let directory = tokio::fs::canonicalize(
        path.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )
    .await?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("invalid SQLite file name")?;
    let candidate = tempfile::NamedTempFile::new_in(&directory)?.into_temp_path();
    let sqlite_target = candidate.to_str().context("invalid SQLite backup path")?;
    db.execute_raw(statement("VACUUM INTO ?", vec![sqlite_target.into()]))
        .await?;
    tokio::fs::OpenOptions::new()
        .write(true)
        .open(&candidate)
        .await?
        .sync_all()
        .await?;
    let backup = directory.join(format!(
        "{name}.v{version}.{}.bak",
        uuid::Uuid::new_v4().simple()
    ));
    candidate.persist_noclobber(&backup)?;
    #[cfg(unix)]
    tokio::fs::File::open(&directory).await?.sync_all().await?;
    Ok(())
}

/// Build the published schema 14 / maintenance 3 layout with the original migration steps.
#[cfg(test)]
pub(super) async fn prepare_schema_14_v3(db: &DatabaseConnection, _root_dir: &Path) -> Result<()> {
    Migrator::Fresh.up(db, Some(2)).await?;
    // Frozen bookkeeping from the published schema 14, independent of the current registry.
    db.execute_unprepared(
        "INSERT INTO seaql_migrations(version, applied_at) VALUES
            ('m20261026_000001_calls_schema',1),
            ('m20261026_000002_calls_legacy_summary',2),
            ('m20261026_000003_calls_export_log',3),
            ('m20261026_000004_calls_finalize_legacy',4),
            ('m20261026_000005_calls_throughput_epoch',5),
            ('m20261026_000006_calls_material_provenance',6),
            ('m20261026_000007_calls_legacy_fences',7),
            ('m20261026_000008_calls_requested_service_tier',8),
            ('m20261026_000009_calls_history_summary_position',9),
            ('m20261130_000010_calls_api_ledger',10)",
    )
    .await?;
    backfill_requested_service_tier(db).await?;
    dual_costs::introduce_session_rollups(db).await?;
    db.execute_unprepared("PRAGMA user_version=3").await?;
    Ok(())
}

#[cfg(test)]
pub(super) async fn prepare_schema_15_for_test(
    db: &DatabaseConnection,
    _root_dir: &Path,
) -> Result<()> {
    let migrator = admit(db).await?;
    let pending = migrator.get_pending_migrations_read_only(db).await?;
    let count = u32::try_from(
        pending
            .len()
            .checked_sub(1)
            .context("missing compact migration")?,
    )?;
    if count != 0 {
        migrator.up(db, Some(count)).await?;
    }
    finish_summary_maintenance(db).await
}

pub(super) async fn initialize(db: &DatabaseConnection, root_dir: &Path) -> Result<()> {
    let migrator = admit(db).await.map_err(|error| {
        pl_studio_db_support::migration_policy::migration_error("calls", "preflight", error)
    })?;
    let result = async {
        let pending = migrator.get_pending_migrations_read_only(db).await?;
        if !pending.is_empty() {
            // Maintenance 1–6 is part of the published schema 15 input, not a
            // runtime fallback for schema 16. Complete it before converting it.
            let count = u32::try_from(pending.len() - 1)?;
            if count != 0 {
                migrator.up(db, Some(count)).await?;
            }
            finish_summary_maintenance(db).await?;
            migrator.up(db, Some(1)).await?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = result {
        let pending = migrator
            .get_pending_migrations_read_only(db)
            .await
            .unwrap_or_default();
        let step = pending
            .first()
            .map_or("migration bookkeeping", |migration| migration.name());
        return Err(pl_studio_db_support::migration_policy::migration_error(
            "calls", step, error,
        ));
    }
    retry_pending_cleanup(db, root_dir).await.map_err(|error| {
        pl_studio_db_support::migration_policy::migration_error(
            "calls",
            "legacy blob cleanup",
            error,
        )
    })?;
    Ok(())
}

async fn preflight(db: &DatabaseConnection) -> Result<Option<i64>> {
    let version = admitted_version(db).await?;
    pl_studio_db_support::sqlite_file::preflight_sqlite(
        db,
        "calls database integrity check failed",
    )
    .await?;
    checked_migrator(db, version).await?;
    Ok(version)
}

async fn admit(db: &DatabaseConnection) -> Result<Migrator> {
    let version = admitted_version(db).await?;
    checked_migrator(db, version).await
}

async fn admitted_version(db: &DatabaseConnection) -> Result<Option<i64>> {
    let manager = SchemaManager::new(db);
    if manager.has_table("calls_meta").await? {
        let version = format_version(db).await?;
        if version < 13 {
            anyhow::bail!(
                "calls schema {version} requires upgrading through an earlier release; existing data preserved"
            );
        }
        ensure!(
            (13..=CALLS_SCHEMA_VERSION).contains(&version),
            "unsupported calls schema {version}; existing data preserved"
        );
        if version == CALLS_SCHEMA_VERSION {
            compact_facts::validate_current(db).await?;
            return Ok(Some(version));
        }
        let legacy_summary = if version >= 14 {
            "legacy_call_usage_summary"
        } else {
            "call_usage_summary"
        };
        for table in [
            "legacy_call_fences",
            "call_log_index",
            legacy_summary,
            "performance_samples",
            "api_call_ledger",
        ] {
            ensure!(
                manager.has_table(table).await?,
                "current calls table {table} is missing; existing data preserved"
            );
        }
        ensure!(
            !manager.has_table("call_watermarks").await?,
            "retired calls table call_watermarks is present; existing data preserved"
        );
        ensure!(
            table_columns(db, "legacy_call_fences").await?
                == ["thread_id", "admitted_write_seq", "durable_write_seq"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            "legacy calls fence shape is invalid; existing data preserved"
        );
        ensure!(
            table_columns(db, "performance_samples")
                .await?
                .contains("requested_service_tier"),
            "current performance request tier column is missing; existing data preserved"
        );
        let summary_cols = table_columns(db, legacy_summary).await?;
        ensure!(
            summary_cols.contains("has_incomplete_usage")
                && summary_cols.contains("legacy_import_eligible"),
            "current summary columns are missing; existing data preserved"
        );
        if version == 13 || summary_maintenance_revision(db).await? < 4 {
            ensure!(
                manager.has_table("acp_cost_state").await?,
                "ACP cost state required for migration is missing; existing data preserved"
            );
        }
        let ledger = table_columns(db, "api_call_ledger").await?;
        ensure!(
            [
                "kind",
                "session_id",
                "agent_id",
                "observation_json",
                "agy_prompt_index"
            ]
            .into_iter()
            .all(|column| ledger.contains(column)),
            "current ledger identity columns are missing; existing data preserved"
        );
        for (table, column) in [
            (legacy_summary, "session_id"),
            ("call_usage_totals", "agent_id"),
            ("performance_samples", "source"),
        ] {
            ensure!(
                table_columns(db, table).await?.contains(column),
                "current {table} identity column is missing; existing data preserved"
            );
        }
        if version >= 14 {
            let maintenance = summary_maintenance_revision(db).await?;
            for table in dual_costs::TABLES {
                if *table == dual_costs::SESSION_ROLLUPS_TABLE && maintenance < 2 {
                    continue;
                }
                ensure!(
                    manager.has_table(table).await?,
                    "current billing table {table} is missing; existing data preserved"
                );
            }
            ensure!(
                table_columns(db, "api_call_ledger")
                    .await?
                    .contains("effective_observation_json"),
                "current ACP evidence column is missing; existing data preserved"
            );
            ensure!(
                table_columns(db, "calls_meta")
                    .await?
                    .contains("cost_projection_revision"),
                "current cost revision column is missing; existing data preserved"
            );
            ensure!(
                maintenance < 3
                    || manager
                        .has_column(dual_costs::SESSION_ROLLUPS_TABLE, "committed_revision")
                        .await?,
                "current session cost stamp is missing; existing data preserved"
            );
            if maintenance >= 5 {
                let ledger = table_columns(db, "api_call_ledger").await?;
                ensure!(
                    ledger.contains("agy_generation_index")
                        && ledger.contains("acp_parent_record_id"),
                    "current ACP generation columns are missing; existing data preserved"
                );
            }
            if maintenance >= 4 {
                ensure!(
                    manager.has_table("agent_statistics").await?,
                    "current Agent statistics table is missing; existing data preserved"
                );
                let columns = table_columns(db, "agent_statistics").await?;
                ensure!(
                    [
                        "session_id",
                        "agent_id",
                        "usage_json",
                        "cost_json",
                        "committed_revision"
                    ]
                    .iter()
                    .all(|column| columns.contains(*column)),
                    "current Agent statistics columns are missing; existing data preserved"
                );
                ensure!(
                    manager
                        .has_column(dual_costs::SESSION_ROLLUPS_TABLE, "aggregate_json")
                        .await?,
                    "current Session aggregate column is missing; existing data preserved"
                );
                ensure!(
                    manager
                        .has_column("acp_cost_reports", "lease_current")
                        .await?
                        && manager
                            .has_column("acp_cost_owners", "report_head_json")
                            .await?
                        && manager.has_table("acp_cost_selections").await?,
                    "current ACP report or selection state is missing; existing data preserved"
                );
            }
        }
        if version >= 15 {
            ensure!(
                manager.has_table("statistics_admission_gaps").await?,
                "current statistics_admission_gaps table is missing; existing data preserved"
            );
        }
        Ok(Some(version))
    } else {
        ensure!(
            db.query_one_raw(statement(
                "SELECT 1 FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name<>'seaql_migrations' LIMIT 1",
                vec![]
            ))
            .await?
            .is_none(),
            "unversioned nonempty calls database; existing data preserved"
        );
        ensure!(
            Migrator::Fresh
                .get_applied_migrations_read_only(db)
                .await?
                .is_empty(),
            "calls schema is missing; existing data preserved"
        );
        Ok(None)
    }
}

async fn checked_migrator(db: &DatabaseConnection, version: Option<i64>) -> Result<Migrator> {
    let migrator = if version.is_some() {
        let applied_rows = db
            .query_all_raw(statement(
                "SELECT version FROM seaql_migrations ORDER BY version",
                vec![],
            ))
            .await?;
        let mut retired = Vec::new();
        for row in applied_rows {
            let applied = row.try_get::<String>("", "version")?;
            if let Some(name) = RETIRED_MIGRATIONS
                .iter()
                .copied()
                .find(|name| *name == applied.as_str())
            {
                retired.push(name);
            } else {
                ensure!(
                    applied == SCHEMA_13_MIGRATION
                        || applied == DualCostLedger.name()
                        || applied == FieldCoverageLedger.name()
                        || applied == compact_facts::CompactFacts.name(),
                    "calls format conflicts with migration bookkeeping; existing data preserved"
                );
            }
        }
        // Recognize the retired names recorded by prior releases. A database created from
        // the schema 13 baseline has no such records and must not acquire them on reopen.
        Migrator::Existing { retired }
    } else {
        Migrator::Fresh
    };
    let pending = migrator.get_pending_migrations_read_only(db).await?;
    let names: Vec<_> = pending.iter().map(|step| step.name()).collect();
    let matches = match version {
        Some(CALLS_SCHEMA_VERSION) => names.is_empty(),
        Some(15) => names == [compact_facts::CompactFacts.name()],
        Some(14) => {
            names
                == [
                    FieldCoverageLedger.name(),
                    compact_facts::CompactFacts.name(),
                ]
        }
        Some(13) => {
            names
                == [
                    DualCostLedger.name(),
                    FieldCoverageLedger.name(),
                    compact_facts::CompactFacts.name(),
                ]
        }
        None => !names.is_empty(),
        _ => false,
    };
    ensure!(
        matches,
        "calls format conflicts with migration bookkeeping; existing data preserved"
    );
    Ok(migrator)
}

async fn format_version(db: &impl ConnectionTrait) -> Result<i64, DbErr> {
    db.query_one_raw(statement(
        "SELECT schema_version FROM calls_meta WHERE id=1",
        vec![],
    ))
    .await?
    .ok_or_else(|| DbErr::Migration("missing calls format; existing data preserved".into()))?
    .try_get("", "schema_version")
}

fn conversion(error: anyhow::Error) -> DbErr {
    match error.downcast::<DbErr>() {
        Ok(error) => error,
        Err(error) => DbErr::Migration(format!("{error:#}")),
    }
}

enum Migrator {
    Fresh,
    Existing { retired: Vec<&'static str> },
}

impl MigratorTraitSelf for Migrator {
    fn migrations(&self) -> Vec<Box<dyn MigrationTrait>> {
        let mut migrations: Vec<Box<dyn MigrationTrait>> = match self {
            Self::Fresh => vec![Box::new(FreshCallsSchema13)],
            Self::Existing { retired } => retired
                .iter()
                .copied()
                .chain([SCHEMA_13_MIGRATION])
                .map(|name| Box::new(AppliedCallsPlaceholder { name }) as Box<dyn MigrationTrait>)
                .collect(),
        };
        migrations.push(Box::new(DualCostLedger));
        migrations.push(Box::new(FieldCoverageLedger));
        migrations.push(Box::new(compact_facts::CompactFacts));
        migrations
    }
}

struct AppliedCallsPlaceholder {
    name: &'static str,
}

impl MigrationName for AppliedCallsPlaceholder {
    fn name(&self) -> &str {
        self.name
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for AppliedCallsPlaceholder {
    async fn up(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Migration(format!(
            "calls migration {} must already be applied",
            self.name
        )))
    }
}

struct FreshCallsSchema13;

impl MigrationName for FreshCallsSchema13 {
    fn name(&self) -> &str {
        SCHEMA_13_MIGRATION
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for FreshCallsSchema13 {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let unknown_evidence = performance::EVIDENCE_UNKNOWN;
        let unknown_unit = performance::UNIT_UNKNOWN;
        let db_id = crate::new_id("calls-db");
        db.execute_unprepared(&format!(
            "CREATE TABLE calls_meta (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                schema_version INTEGER NOT NULL,
                database_id TEXT NOT NULL,
                pending_cleanup INTEGER NOT NULL DEFAULT 0,
                throughput_epoch INTEGER NOT NULL DEFAULT 1
            );
            INSERT INTO calls_meta(id,schema_version,database_id,pending_cleanup,throughput_epoch)
                VALUES(1,13,'{db_id}',0,1);
            CREATE TABLE legacy_auxiliary_usage (thread_id TEXT PRIMARY KEY, payload TEXT NOT NULL);
            CREATE TABLE legacy_call_fences (
                thread_id TEXT PRIMARY KEY,
                admitted_write_seq INTEGER NOT NULL,
                durable_write_seq INTEGER NOT NULL
            );
            CREATE TABLE call_log_index (
                thread_id TEXT NOT NULL,
                call_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                revision INTEGER NOT NULL,
                content_hash TEXT,
                segment TEXT NOT NULL,
                offset INTEGER NOT NULL,
                length INTEGER NOT NULL,
                truncated INTEGER NOT NULL DEFAULT 0,
                recorded_at INTEGER NOT NULL,
                PRIMARY KEY(thread_id, call_id, kind)
            );
            CREATE INDEX call_log_index_by_segment ON call_log_index(segment);
            CREATE TABLE call_usage_summary (
                root_thread_id TEXT NOT NULL,
                thread_id TEXT NOT NULL,
                purpose TEXT NOT NULL DEFAULT '',
                cost_currency TEXT NOT NULL DEFAULT '',
                amount REAL NOT NULL DEFAULT 0,
                has_unpriced_usage INTEGER NOT NULL DEFAULT 0,
                revision INTEGER NOT NULL DEFAULT 0,
                content_hash TEXT,
                has_incomplete_usage INTEGER NOT NULL DEFAULT 1 CHECK(has_incomplete_usage IN (0,1)),
                legacy_import_eligible INTEGER NOT NULL DEFAULT 0,
                session_id TEXT,
                agent_id TEXT,
                PRIMARY KEY(root_thread_id, thread_id, purpose, cost_currency)
            );
            CREATE INDEX call_usage_summary_by_root ON call_usage_summary(root_thread_id);
            CREATE INDEX call_usage_summary_by_thread ON call_usage_summary(thread_id,revision DESC);
            CREATE INDEX call_usage_summary_by_agent ON call_usage_summary(session_id, agent_id);
            CREATE TABLE performance_samples (
                thread_id TEXT NOT NULL,
                call_id TEXT NOT NULL,
                completed_at INTEGER NOT NULL,
                account_id TEXT,
                account_display_name TEXT,
                model_id TEXT,
                sent_model TEXT,
                reported_model TEXT,
                effort TEXT,
                output_tokens INTEGER,
                ttft_millis INTEGER,
                decode_millis INTEGER,
                response_millis INTEGER,
                purpose TEXT,
                usage_status TEXT NOT NULL DEFAULT 'legacyUnknown',
                first_output_source TEXT NOT NULL DEFAULT 'legacyUnknown',
                throughput_valid INTEGER NOT NULL DEFAULT 0,
                requested_service_tier TEXT,
                session_id TEXT,
                agent_id TEXT,
                source TEXT NOT NULL DEFAULT 'legacyUnknown',
                evidence TEXT NOT NULL DEFAULT '{unknown_evidence}',
                unit TEXT NOT NULL DEFAULT '{unknown_unit}',
                call_count INTEGER,
                PRIMARY KEY(thread_id,call_id)
            );
            CREATE INDEX performance_samples_by_completion
                ON performance_samples(completed_at DESC,thread_id DESC,call_id DESC);
            CREATE INDEX performance_samples_by_agent
                ON performance_samples(session_id, agent_id, completed_at DESC, call_id DESC);
            CREATE TABLE api_call_ledger (
                kind TEXT NOT NULL CHECK(kind IN ('native','acp')),
                inference_id TEXT NOT NULL,
                root_thread_id TEXT NOT NULL,
                thread_id TEXT NOT NULL,
                run_id TEXT,
                recorded_at INTEGER NOT NULL,
                content_hash TEXT NOT NULL,
                billing_json TEXT CHECK((kind='acp')=(billing_json IS NULL)),
                session_id TEXT,
                agent_id TEXT,
                instance_id TEXT,
                observation_json TEXT CHECK(kind='acp' OR observation_json IS NULL),
                agy_conversation_id TEXT,
                agy_prompt_index INTEGER,
                agy_account_id TEXT,
                PRIMARY KEY(kind,inference_id),
                CHECK((session_id IS NULL)=(agent_id IS NULL))
            );
            CREATE INDEX api_call_ledger_by_thread
                ON api_call_ledger(thread_id, recorded_at, inference_id);
            CREATE INDEX api_call_ledger_by_root
                ON api_call_ledger(root_thread_id, recorded_at, inference_id);
            CREATE INDEX api_call_ledger_by_run
                ON api_call_ledger(thread_id, run_id, recorded_at, inference_id);
            CREATE INDEX api_call_ledger_by_agent
                ON api_call_ledger(session_id, agent_id, recorded_at DESC, kind, inference_id DESC);
            CREATE UNIQUE INDEX api_call_ledger_by_agy_evidence
                ON api_call_ledger(agy_account_id, agy_conversation_id, agy_prompt_index)
                WHERE agy_account_id IS NOT NULL AND agy_conversation_id IS NOT NULL
                    AND agy_prompt_index IS NOT NULL;
            CREATE TABLE call_usage_totals (
                thread_id TEXT PRIMARY KEY NOT NULL,
                summary_json TEXT NOT NULL,
                session_id TEXT,
                agent_id TEXT
            );
            CREATE INDEX call_usage_totals_by_agent ON call_usage_totals(session_id, agent_id);
            CREATE TABLE acp_cost_state (
                session_id TEXT NOT NULL, agent_id TEXT NOT NULL,
                account_id TEXT NOT NULL, external_session_id TEXT NOT NULL,
                currency TEXT NOT NULL,
                baseline_amount REAL, reported_amount REAL NOT NULL,
                attributed_amount REAL NOT NULL DEFAULT 0,
                incomplete INTEGER NOT NULL CHECK(incomplete IN (0,1)),
                instance_id TEXT NOT NULL, source_sequence INTEGER NOT NULL,
                observed_at INTEGER NOT NULL,
                PRIMARY KEY(session_id,agent_id,account_id,external_session_id,currency),
                UNIQUE(account_id,external_session_id,currency)
            );"
        ))
        .await?;
        Ok(())
    }
}

struct DualCostLedger;

impl MigrationName for DualCostLedger {
    fn name(&self) -> &str {
        "m20261204_000012_calls_dual_cost_ledger"
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for DualCostLedger {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        dual_costs::introduce(db).await.map_err(conversion)?;
        db.execute_unprepared("UPDATE calls_meta SET schema_version=14 WHERE id=1;")
            .await?;
        Ok(())
    }
}

struct FieldCoverageLedger;

impl MigrationName for FieldCoverageLedger {
    fn name(&self) -> &str {
        "m20261221_000013_calls_field_coverage"
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for FieldCoverageLedger {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(gaps::CREATE_TABLE_SQL).await?;
        db.execute_unprepared(gaps::CREATE_RECEIPTS_TABLE_SQL)
            .await?;
        db.execute_unprepared("UPDATE calls_meta SET schema_version=15 WHERE id=1;")
            .await?;
        Ok(())
    }
}

async fn backfill_requested_service_tier(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_raw(statement(
        "UPDATE performance_samples SET requested_service_tier='notApplicable' WHERE purpose=? AND requested_service_tier IS NULL",
        vec![ACP_TEXT_ESTIMATE.to_owned().into()],
    ))
    .await?;
    Ok(())
}

async fn finish_summary_maintenance(db: &DatabaseConnection) -> Result<()> {
    let tx = db
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    let revision = summary_maintenance_revision(&tx).await?;
    if revision == 0 {
        backfill_requested_service_tier(&tx).await?;
    }
    if revision < 3 {
        let schema = SchemaManager::new(&tx);
        if !schema.has_table(dual_costs::SESSION_ROLLUPS_TABLE).await? {
            dual_costs::introduce_session_rollups(&tx).await?;
        } else if !schema
            .has_column(dual_costs::SESSION_ROLLUPS_TABLE, "committed_revision")
            .await?
        {
            tx.execute_unprepared(
                "ALTER TABLE session_cost_rollups ADD COLUMN committed_revision INTEGER NOT NULL
                     DEFAULT 0 CHECK(committed_revision >= 0);
                 UPDATE session_cost_rollups SET committed_revision =
                     (SELECT cost_projection_revision FROM calls_meta WHERE id=1);",
            )
            .await?;
        }
        tx.execute_unprepared("PRAGMA user_version=3").await?;
    }
    if revision < 4 {
        acp::migrate_report_leases(&tx).await?;
        agent_read::migrate_cost_accounts(&tx).await?;
        if tx
            .query_one_raw(statement(
                "SELECT 1 FROM api_call_ledger UNION ALL SELECT 1 FROM call_usage_totals
             UNION ALL SELECT 1 FROM acp_cost_reports LIMIT 1",
                vec![],
            ))
            .await?
            .is_some()
        {
            summary::advance_projection_revision(&tx).await?;
        }
        usage::migrate(&tx).await?;
        cost_material::migrate(&tx).await?;
        tx.execute_unprepared("DROP TABLE acp_cost_state").await?;
        tx.execute_unprepared("PRAGMA user_version=4").await?;
    }
    if revision < 5 {
        // 生成明细与 prompt 终态共用账本：按 (account, conversation, generation_index) 唯一，
        // 并记录所属 prompt 的 record id；旧的整轮实测列与索引原样保留。
        // 旧库可能已带这些列（例如从已升级结构重建），因此逐列检查后再加，索引用 IF NOT EXISTS。
        let schema = SchemaManager::new(&tx);
        if !schema
            .has_column("api_call_ledger", "agy_generation_index")
            .await?
        {
            tx.execute_unprepared(
                "ALTER TABLE api_call_ledger ADD COLUMN agy_generation_index INTEGER",
            )
            .await?;
        }
        if !schema
            .has_column("api_call_ledger", "acp_parent_record_id")
            .await?
        {
            tx.execute_unprepared(
                "ALTER TABLE api_call_ledger ADD COLUMN acp_parent_record_id TEXT",
            )
            .await?;
        }
        tx.execute_unprepared(
            "CREATE UNIQUE INDEX IF NOT EXISTS api_call_ledger_by_agy_generation
                 ON api_call_ledger(agy_account_id, agy_conversation_id, agy_generation_index)
                 WHERE agy_account_id IS NOT NULL AND agy_conversation_id IS NOT NULL
                   AND agy_generation_index IS NOT NULL;
             CREATE INDEX IF NOT EXISTS api_call_ledger_by_parent
                 ON api_call_ledger(acp_parent_record_id)
                 WHERE acp_parent_record_id IS NOT NULL;
             PRAGMA user_version=5",
        )
        .await?;
    }
    if revision < 6 {
        // Schema 15 / maintenance 6: keyset-batched rebuild of `call_usage_totals` and
        // `agent_statistics.usage_json` from raw `api_call_ledger` JSON, preserving explicit
        // per-thread `legacy_usage_carry` provenance and adding durable `gap_flush_watermark`.
        let schema = SchemaManager::new(&tx);
        if !schema
            .has_column("calls_meta", "gap_flush_watermark")
            .await?
        {
            tx.execute_unprepared(
                "ALTER TABLE calls_meta ADD COLUMN gap_flush_watermark INTEGER NOT NULL DEFAULT 0;",
            )
            .await?;
        }
        tx.execute_unprepared(gaps::CREATE_TABLE_SQL).await?;
        tx.execute_unprepared(gaps::CREATE_RECEIPTS_TABLE_SQL)
            .await?;
        tx.execute_unprepared(usage::CREATE_LEGACY_CARRY_TABLE_SQL)
            .await?;
        if usage::rebuild_from_ledger(&tx).await? {
            summary::advance_projection_revision(&tx).await?;
        }
        tx.execute_unprepared("PRAGMA user_version=6").await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn summary_maintenance_revision(db: &impl ConnectionTrait) -> Result<i64> {
    let revision: i64 = db
        .query_one_raw(statement("PRAGMA user_version", vec![]))
        .await?
        .context("calls maintenance revision missing")?
        .try_get("", "user_version")?;
    ensure!(
        (0..=6).contains(&revision),
        "unsupported calls maintenance revision {revision}"
    );
    Ok(revision)
}

/// 重试迁移遗留的 blobs 目录清理；失败保留标记，下次打开或周期维护再试。
pub(super) async fn retry_pending_cleanup(db: &DatabaseConnection, root_dir: &Path) -> Result<()> {
    let row = db
        .query_one_raw(statement(
            "SELECT pending_cleanup FROM calls_meta WHERE id=1",
            vec![],
        ))
        .await?;
    let pending = row
        .map(|row| row.try_get::<i64>("", "pending_cleanup"))
        .transpose()?
        .unwrap_or(0)
        != 0;
    if !pending {
        return Ok(());
    }
    let blobs_dir = root_dir.join(LEGACY_BLOBS_DIR_NAME);
    match tokio::fs::remove_dir_all(&blobs_dir).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(error = %error, path = %blobs_dir.display(), "调用库正文目录清理失败，稍后重试");
            return Ok(());
        }
    }
    db.execute_raw(statement(
        "UPDATE calls_meta SET pending_cleanup=0 WHERE id=1",
        vec![],
    ))
    .await?;
    Ok(())
}

async fn table_columns(db: &impl ConnectionTrait, table: &str) -> Result<BTreeSet<String>> {
    let rows = db
        .query_all_raw(statement(&format!("PRAGMA table_info({table})"), vec![]))
        .await?;
    rows.iter()
        .map(|row| row.try_get::<String>("", "name").map_err(Into::into))
        .collect()
}

#[cfg(test)]
pub(super) async fn seed_version_for_test(
    path: &Path,
    schema_version: i64,
    seed_sql: &str,
) -> Result<()> {
    let mut options = pl_studio_db_support::sqlite_file::sqlite_file_options(
        path,
        pl_studio_db_support::sqlite_file::SqliteFileMode::Create,
        |options| options,
    )
    .await?;
    options.sqlx_logging(false);
    let db = Database::connect(options).await?;
    if schema_version == 13 {
        Migrator::Fresh.up(&db, Some(1)).await?;
        db.execute_unprepared(seed_sql).await?;
        db.close().await?;
        return Ok(());
    }
    db.execute_unprepared(
        "CREATE TABLE calls_meta (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            schema_version INTEGER NOT NULL,
            database_id TEXT NOT NULL,
            pending_cleanup INTEGER NOT NULL DEFAULT 0,
            throughput_epoch INTEGER NOT NULL DEFAULT 0
        );",
    )
    .await?;
    db.execute_unprepared(&format!(
        "INSERT INTO calls_meta(id,schema_version,database_id,pending_cleanup) VALUES(1,{schema_version},'test',0);"
    ))
    .await?;
    db.execute_unprepared(seed_sql).await?;
    Ok(())
}
