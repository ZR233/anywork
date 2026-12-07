//! `calls.sqlite` 的当前 schema、启动清理与 旧调用结构 → 当前结构 的保源迁移。
//!
//! 迁移只做加法并保持可重入：先把旧 `model_calls` 的累计费用保全为摘要，再把保留期内的正文按批
//! 转换成 JSONL 日志记录（按 `(thread_id, call_id, kind)` 幂等去重），最后才删除旧表并清理无引用的
//! blobs 目录。旧结构的耗时列不构成当前统计口径的样本，因此旧性能统计直接丢弃、不迁移；原始日志、
//! 账单与费用保留。导出失败保留旧格式及源表；最终事务提交后，blobs 清理失败保留待清理标记，
//! 下次打开继续。旧版本（v1）的数据根不在本模块触碰范围内。

use super::*;
use sea_orm_migration::{DbErr, MigrationName, MigrationTrait, MigratorTraitSelf, SchemaManager};

/// 旧格式可能写入的内联/引用列；迁移前补齐，读取端只按固定列名访问。
const LEGACY_MODEL_COLUMNS: &[(&str, &str)] = &[
    ("body_ref", "TEXT"),
    ("billing_ref", "TEXT"),
    ("root_thread_id", "TEXT"),
    ("turn_id", "TEXT"),
    ("attempt_id", "TEXT"),
    ("retry_of", "TEXT"),
    ("retention", "TEXT"),
    ("revision", "INTEGER NOT NULL DEFAULT 0"),
    ("admitted_at", "INTEGER NOT NULL DEFAULT 0"),
    ("started_at", "INTEGER NOT NULL DEFAULT 0"),
    ("finished_at", "INTEGER"),
    ("status", "TEXT"),
    ("terminal", "INTEGER NOT NULL DEFAULT 0"),
    ("purpose", "TEXT"),
    ("provider_instance_id", "TEXT"),
    ("provider_display_name", "TEXT"),
    ("configured_model", "TEXT"),
    ("sent_model", "TEXT"),
    ("reported_model", "TEXT"),
    ("reasoning_effort", "TEXT"),
    ("input_tokens", "INTEGER"),
    ("output_tokens", "INTEGER"),
    ("cache_read_tokens", "INTEGER"),
    ("cache_write_tokens", "INTEGER"),
    ("reasoning_tokens", "INTEGER"),
    ("total_tokens", "INTEGER"),
    ("ttft_millis", "INTEGER"),
    ("decode_millis", "INTEGER"),
    ("response_millis", "INTEGER"),
    ("cost_currency", "TEXT"),
    ("cost_amount", "REAL"),
    ("has_unpriced_usage", "INTEGER NOT NULL DEFAULT 0"),
];

/// 每批迁移读取的旧行数。
const LEGACY_MIGRATION_BATCH: i64 = 256;
/// 迁移后待清理的 blobs 目录名。
const LEGACY_BLOBS_DIR_NAME: &str = "blobs";

/// Validate an existing file before opening a writer or touching its companion logs.
pub(super) async fn inspect_existing(path: &Path) -> Result<()> {
    if !tokio::fs::try_exists(path).await? {
        return Ok(());
    }
    let options = crate::studio::paths::sqlite_file_options(
        path,
        crate::studio::paths::SqliteFileMode::ReadOnly,
        |options| options,
    )
    .await?;
    let db = Database::connect(options).await?;
    let result = async {
        preflight(&db).await.map_err(|error| {
            crate::studio::startup::migration_error("calls", "preflight", error)
        })?;
        if let Some(version) = admitted_version(&db).await?
            && version < CALLS_SCHEMA_VERSION
        {
            backup_before_upgrade(&db, path, version)
                .await
                .map_err(|error| {
                    crate::studio::startup::migration_error("calls", "backup", error)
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
    // SQLite itself reads a consistent snapshot, including committed pages still in the WAL.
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
pub(super) async fn prepare_schema_14_v3(db: &DatabaseConnection, root_dir: &Path) -> Result<()> {
    Migrator {
        log_dir: root_dir.join(super::CALL_LOG_DIR_NAME),
    }
    .up(db, None)
    .await?;
    backfill_requested_service_tier(db).await?;
    dual_costs::introduce_session_rollups(db).await?;
    db.execute_unprepared("PRAGMA user_version=3").await?;
    Ok(())
}

pub(super) async fn initialize(db: &DatabaseConnection, root_dir: &Path) -> Result<()> {
    admit(db)
        .await
        .map_err(|error| crate::studio::startup::migration_error("calls", "preflight", error))?;
    let migrator = Migrator {
        log_dir: root_dir.join(super::CALL_LOG_DIR_NAME),
    };
    if let Err(error) = migrator.up(db, None).await {
        let pending = migrator
            .get_pending_migrations_read_only(db)
            .await
            .unwrap_or_default();
        let step = pending
            .first()
            .map_or("migration bookkeeping", |migration| migration.name());
        return Err(crate::studio::startup::migration_error(
            "calls", step, error,
        ));
    }
    finish_summary_maintenance(db).await.map_err(|error| {
        crate::studio::startup::migration_error("calls", "summary maintenance", error)
    })?;
    retry_pending_cleanup(db, root_dir).await.map_err(|error| {
        crate::studio::startup::migration_error("calls", "legacy blob cleanup", error)
    })?;
    Ok(())
}
async fn preflight(db: &DatabaseConnection) -> Result<()> {
    let version = admitted_version(db).await?;
    crate::studio::storage::sqlite_util::preflight_sqlite(
        db,
        "calls database integrity check failed",
    )
    .await?;
    pending_matches(db, version).await
}

async fn admit(db: &DatabaseConnection) -> Result<()> {
    let version = admitted_version(db).await?;
    pending_matches(db, version).await
}

async fn admitted_version(db: &DatabaseConnection) -> Result<Option<i64>> {
    let manager = SchemaManager::new(db);
    if manager.has_table("calls_meta").await? {
        let version = format_version(db).await?;
        ensure!(
            (1..=CALLS_SCHEMA_VERSION).contains(&version),
            "unsupported calls schema {version}; existing data preserved"
        );
        let legacy_summary = if version >= 14 {
            "legacy_call_usage_summary"
        } else {
            "call_usage_summary"
        };
        if version >= 7 {
            for table in [
                if version >= 9 {
                    "legacy_call_fences"
                } else {
                    "call_watermarks"
                },
                "call_log_index",
                legacy_summary,
                "performance_samples",
            ] {
                ensure!(
                    manager.has_table(table).await?,
                    "current calls table {table} is missing; existing data preserved"
                );
            }
            if version >= 9 {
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
            }
            if version >= 10 {
                ensure!(
                    table_columns(db, "performance_samples")
                        .await?
                        .contains("requested_service_tier"),
                    "current performance request tier column is missing; existing data preserved"
                );
            }
            if version >= 11 {
                let columns = table_columns(db, legacy_summary).await?;
                ensure!(
                    columns.contains("has_incomplete_usage")
                        && columns.contains("legacy_import_eligible"),
                    "current summary columns are missing; existing data preserved"
                );
            }
        }
        if version >= 12 {
            ensure!(
                manager.has_table("api_call_ledger").await?,
                "current calls ledger is missing; existing data preserved"
            );
        }
        if version >= 13 {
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
        }
        if version >= 14 {
            let maintenance = summary_maintenance_revision(db).await?;
            for table in dual_costs::TABLES {
                if *table == dual_costs::SESSION_ROLLUPS_TABLE && maintenance < 2 {
                    // The original v14 layout did not yet contain this derived table.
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
        Ok(Some(version))
    } else {
        ensure!(db.query_one_raw(statement("SELECT 1 FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name<>'seaql_migrations' LIMIT 1", vec![])).await?.is_none(), "unversioned nonempty calls database; existing data preserved");
        ensure!(
            Migrator {
                log_dir: PathBuf::new()
            }
            .get_applied_migrations_read_only(db)
            .await?
            .is_empty(),
            "calls schema is missing; existing data preserved"
        );
        Ok(None)
    }
}

async fn pending_matches(db: &DatabaseConnection, version: Option<i64>) -> Result<()> {
    let pending = Migrator {
        log_dir: PathBuf::new(),
    }
    .get_pending_migrations_read_only(db)
    .await?;
    let names: Vec<_> = pending.iter().map(|step| step.name()).collect();
    let matches = match version {
        Some(CALLS_SCHEMA_VERSION) => names.is_empty(),
        Some(13) => names == [DualCostLedger.name()],
        Some(12) => names == [AgentLedger.name(), DualCostLedger.name()],
        Some(11) => {
            names
                == [
                    ApiCallLedger.name(),
                    AgentLedger.name(),
                    DualCostLedger.name(),
                ]
        }
        Some(10) => {
            names
                == [
                    HistorySummaryPosition.name(),
                    ApiCallLedger.name(),
                    AgentLedger.name(),
                    DualCostLedger.name(),
                ]
        }
        Some(9) => {
            names
                == [
                    RequestedServiceTier.name(),
                    HistorySummaryPosition.name(),
                    ApiCallLedger.name(),
                    AgentLedger.name(),
                    DualCostLedger.name(),
                ]
        }
        _ => !names.is_empty(),
    };
    ensure!(
        matches,
        "calls format conflicts with migration bookkeeping; existing data preserved"
    );
    Ok(())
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
struct Migrator {
    log_dir: PathBuf,
}
impl MigratorTraitSelf for Migrator {
    fn migrations(&self) -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(CallsSchema),
            Box::new(LegacySummary),
            Box::new(ExportLog {
                log_dir: self.log_dir.clone(),
            }),
            Box::new(FinalizeLegacy),
            Box::new(ThroughputEpoch),
            Box::new(MaterialProvenance),
            Box::new(LegacyCallFences),
            Box::new(RequestedServiceTier),
            Box::new(HistorySummaryPosition),
            Box::new(ApiCallLedger),
            Box::new(AgentLedger),
            Box::new(DualCostLedger),
        ]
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

struct CallsSchema;
impl MigrationName for CallsSchema {
    fn name(&self) -> &str {
        "m20261026_000001_calls_schema"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for CallsSchema {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        rename_performance_identity_columns(db)
            .await
            .map_err(conversion)?;
        ensure_schema(db).await.map_err(conversion)?;
        db.execute_raw(statement("INSERT OR IGNORE INTO calls_meta(id,schema_version,database_id,pending_cleanup,throughput_epoch) VALUES(1,?,?,0,?)",
            vec![7i64.into(), crate::studio::new_id("calls-db").into(), 1i64.into()])).await?;
        db.execute_raw(statement("UPDATE calls_meta SET database_id=? WHERE id=1 AND (database_id IS NULL OR database_id='')", vec![crate::studio::new_id("calls-db").into()])).await?;
        if format_version(db).await? < 5
            && table_exists(db, "model_calls").await.map_err(conversion)?
        {
            ensure_columns(db, "model_calls", LEGACY_MODEL_COLUMNS)
                .await
                .map_err(conversion)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod summary_hash_tests {
    use super::*;

    fn row(purpose: &str, currency: &str, amount: f64) -> SummaryHashSource {
        SummaryHashSource {
            root_thread_id: "root".into(),
            purpose: purpose.into(),
            currency: currency.into(),
            amount,
            has_unpriced_usage: 0,
            revision: 0,
            content_hash: None,
        }
    }

    #[test]
    fn placeholder_row_hashes_as_an_empty_projection() {
        let projection = projection_for_summary_rows("thread", &[row("", "", 0.0)]).unwrap();
        assert!(projection.purpose_costs.is_empty());
        let encoded = serde_json::to_vec(&SessionUsageProjection {
            root_thread_id: "root".into(),
            thread_id: "thread".into(),
            revision: 0,
            has_unpriced_usage: false,
            has_incomplete_usage: true,
            purpose_costs: vec![],
        })
        .unwrap();
        assert_eq!(
            summary_content_hash(&projection).unwrap(),
            any_agent::context::content_hash(&encoded)
        );
    }

    #[test]
    fn purpose_order_follows_btree_and_currency_order_follows_insertion() {
        let projection = projection_for_summary_rows(
            "legacy",
            &[
                row("review", "EUR", 1.0),
                row("", "USD", 4.5),
                row("review", "USD", 2.0),
            ],
        )
        .unwrap();
        assert!(projection.purpose_costs[0].purpose.is_none());
        assert_eq!(
            projection.purpose_costs[0].estimated_costs[0].currency,
            "USD"
        );
        assert_eq!(
            projection.purpose_costs[1].purpose.as_deref(),
            Some("review")
        );
        assert_eq!(
            projection.purpose_costs[1].estimated_costs[0].currency,
            "EUR"
        );
        assert_eq!(
            projection.purpose_costs[1].estimated_costs[1].currency,
            "USD"
        );
    }

    #[test]
    fn conflicting_roots_are_not_hashed() {
        let mut other = row("", "USD", 1.0);
        other.root_thread_id = "other".into();
        assert!(projection_for_summary_rows("thread", &[row("", "USD", 1.0), other]).is_err());
    }
}

struct LegacySummary;
impl MigrationName for LegacySummary {
    fn name(&self) -> &str {
        "m20261026_000002_calls_legacy_summary"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for LegacySummary {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if format_version(db).await? < 5
            && table_exists(db, "model_calls").await.map_err(conversion)?
        {
            summary::migrate_from_legacy(db).await.map_err(conversion)?;
            db.execute_unprepared("INSERT OR REPLACE INTO legacy_auxiliary_usage(thread_id,payload)
                SELECT thread_id,json_object('inferenceCount',COUNT(*),'promptTokens',COALESCE(SUM(input_tokens),0),
                'completionTokens',COALESCE(SUM(output_tokens),0),'cachedPromptTokens',COALESCE(SUM(cache_read_tokens),0),
                'cacheWriteTokens',COALESCE(SUM(cache_write_tokens),0),'reasoningTokens',COALESCE(SUM(reasoning_tokens),0),
                'totalTokens',COALESCE(SUM(total_tokens),0),'hasIncompleteUsage',json('true'),'cacheIncomplete',json('true'),
                'hasUnpricedUsage',json(CASE WHEN MAX(has_unpriced_usage)>0 THEN 'true' ELSE 'false' END))
                FROM model_calls WHERE terminal=1 AND purpose IN ('title','review') GROUP BY thread_id").await?;
        }
        Ok(())
    }
}

struct ExportLog {
    log_dir: PathBuf,
}
impl MigrationName for ExportLog {
    fn name(&self) -> &str {
        "m20261026_000003_calls_export_log"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for ExportLog {
    // JSONL durability and the bounded SQLite index batches are separate resources.
    fn use_transaction(&self) -> Option<bool> {
        Some(false)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let sea_orm_migration::SchemaManagerConnection::Connection(db) = manager.get_connection()
        else {
            return Err(DbErr::Migration(
                "call log export requires its owning connection outside a transaction".into(),
            ));
        };
        if format_version(*db).await? >= 5 {
            return Ok(());
        }
        let mut log = CallLog::prepare(self.log_dir.clone())
            .await
            .map_err(conversion)?;
        // A durable append may precede a failed index commit; recover it before any retry.
        log.rebuild_index(db).await.map_err(conversion)?;
        if table_exists(*db, "model_calls").await.map_err(conversion)? {
            convert_legacy_rows(db, &mut log)
                .await
                .map_err(conversion)?;
        }
        if table_exists(*db, "tool_calls").await.map_err(conversion)? {
            convert_legacy_tools(db, &mut log)
                .await
                .map_err(conversion)?;
        }
        Ok(())
    }
}

struct FinalizeLegacy;
impl MigrationName for FinalizeLegacy {
    fn name(&self) -> &str {
        "m20261026_000004_calls_finalize_legacy"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for FinalizeLegacy {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let version = format_version(db).await?;
        if version < 7 {
            detach_legacy_performance(db).await.map_err(conversion)?;
            if version < 5 {
                db.execute_unprepared("DROP TABLE IF EXISTS model_calls; DROP TABLE IF EXISTS tool_calls; DROP TABLE IF EXISTS call_bodies; UPDATE calls_meta SET pending_cleanup=1 WHERE id=1;").await?;
            }
            db.execute_unprepared("UPDATE calls_meta SET schema_version=7 WHERE id=1")
                .await?;
        }
        Ok(())
    }
}

struct ThroughputEpoch;
impl MigrationName for ThroughputEpoch {
    fn name(&self) -> &str {
        "m20261026_000005_calls_throughput_epoch"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for ThroughputEpoch {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        reset_legacy_throughput_samples(manager.get_connection())
            .await
            .map_err(conversion)
    }
}

struct MaterialProvenance;
impl MigrationName for MaterialProvenance {
    fn name(&self) -> &str {
        "m20261026_000006_calls_material_provenance"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for MaterialProvenance {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        ensure_columns(
            db,
            "performance_samples",
            &[
                ("purpose", "TEXT"),
                ("usage_status", "TEXT NOT NULL DEFAULT 'legacyUnknown'"),
                (
                    "first_output_source",
                    "TEXT NOT NULL DEFAULT 'legacyUnknown'",
                ),
                ("throughput_valid", "INTEGER NOT NULL DEFAULT 0"),
            ],
        )
        .await
        .map_err(conversion)?;
        ensure_columns(db, "call_usage_summary", &[("content_hash", "TEXT")])
            .await
            .map_err(conversion)?;
        upgrade_auxiliary_usage(db).await.map_err(conversion)?;
        write_summary_identities(db, SummaryIdentity::Legacy)
            .await
            .map_err(conversion)?;
        db.execute_unprepared(
            "CREATE INDEX IF NOT EXISTS call_usage_summary_by_thread ON call_usage_summary(thread_id,revision DESC);
             UPDATE calls_meta SET schema_version=8 WHERE id=1;"
        ).await?;
        Ok(())
    }
}

struct LegacyCallFences;
impl MigrationName for LegacyCallFences {
    fn name(&self) -> &str {
        "m20261026_000007_calls_legacy_fences"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for LegacyCallFences {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(
            "ALTER TABLE call_watermarks RENAME TO legacy_call_fences;
             UPDATE calls_meta SET schema_version=9 WHERE id=1;",
        )
        .await?;
        Ok(())
    }
}

struct ApiCallLedger;
impl MigrationName for ApiCallLedger {
    fn name(&self) -> &str {
        "m20261130_000010_calls_api_ledger"
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for ApiCallLedger {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE TABLE api_call_ledger (
                    inference_id TEXT PRIMARY KEY NOT NULL,
                    root_thread_id TEXT NOT NULL,
                    thread_id TEXT NOT NULL,
                    run_id TEXT,
                    recorded_at INTEGER NOT NULL,
                    content_hash TEXT NOT NULL,
                    billing_json TEXT NOT NULL
                );
                CREATE INDEX api_call_ledger_by_thread
                    ON api_call_ledger(thread_id, recorded_at, inference_id);
                CREATE INDEX api_call_ledger_by_root
                    ON api_call_ledger(root_thread_id, recorded_at, inference_id);
                CREATE INDEX api_call_ledger_by_run
                    ON api_call_ledger(thread_id, run_id, recorded_at, inference_id);
                CREATE TABLE call_usage_totals (
                    thread_id TEXT PRIMARY KEY NOT NULL,
                    summary_json TEXT NOT NULL
                );
                UPDATE calls_meta SET schema_version=12 WHERE id=1;",
            )
            .await?;
        Ok(())
    }
}

/// schema 13：广义终态账本、Agent 身份列、样本来源分类与对端累计费用状态。
///
/// 全部结构在一个事务内完成，`schema_version` 最后推进；中途失败时旧结构与数据原样保留，
/// 重试从同一版本继续。旧账本不重放、历史费用不重算、样本不清空，未知旧用量不升级为实测。
struct AgentLedger;
impl MigrationName for AgentLedger {
    fn name(&self) -> &str {
        "m20261202_000011_calls_agent_ledger"
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for AgentLedger {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        rebuild_terminal_ledger(db).await.map_err(conversion)?;
        add_agent_identity_columns(db).await.map_err(conversion)?;
        classify_legacy_samples(db).await.map_err(conversion)?;
        create_acp_cost_state(db).await.map_err(conversion)?;
        db.execute_unprepared("UPDATE calls_meta SET schema_version=13 WHERE id=1;")
            .await?;
        Ok(())
    }
}

/// 原地重建账本：旧 native 行逐列保留原值（含 `billing_json` 原字节），新列以 `NULL` 起步。
///
/// 主键改为 `(kind,inference_id)`；Native 的 `billing_json` 必填而 ACP 为 `NULL`，ACP 的
/// `observation_json` 必填而 Native 不重复持久化回执，两者都由 CHECK 约束表达。
async fn rebuild_terminal_ledger(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "CREATE TABLE api_call_ledger_agent (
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
        INSERT INTO api_call_ledger_agent
            SELECT 'native',inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,
                   billing_json,NULL,NULL,NULL,NULL,NULL,NULL,NULL
            FROM api_call_ledger;
        DROP TABLE api_call_ledger;
        ALTER TABLE api_call_ledger_agent RENAME TO api_call_ledger;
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
                AND agy_prompt_index IS NOT NULL;",
    )
    .await?;
    Ok(())
}

/// 为累计摘要、线程用量与性能样本增加可空身份列；列已存在时跳过，保证重试幂等。
async fn add_agent_identity_columns(db: &impl ConnectionTrait) -> Result<()> {
    for table in ["call_usage_summary", "call_usage_totals"] {
        ensure_columns(db, table, &[("session_id", "TEXT"), ("agent_id", "TEXT")]).await?;
        db.execute_unprepared(&format!(
            "CREATE INDEX IF NOT EXISTS {table}_by_agent ON {table}(session_id, agent_id);"
        ))
        .await?;
    }
    let unknown_evidence = format!("TEXT NOT NULL DEFAULT '{}'", performance::EVIDENCE_UNKNOWN);
    let unknown_unit = format!("TEXT NOT NULL DEFAULT '{}'", performance::UNIT_UNKNOWN);
    ensure_columns(
        db,
        "performance_samples",
        &[
            ("session_id", "TEXT"),
            ("agent_id", "TEXT"),
            ("source", "TEXT NOT NULL DEFAULT 'legacyUnknown'"),
            ("evidence", unknown_evidence.as_str()),
            ("unit", unknown_unit.as_str()),
            ("call_count", "INTEGER"),
        ],
    )
    .await?;
    db.execute_unprepared(
        "CREATE INDEX IF NOT EXISTS performance_samples_by_agent
            ON performance_samples(session_id, agent_id, completed_at DESC, call_id DESC);",
    )
    .await?;
    Ok(())
}

/// 一次性写出旧样本的来源分类；只更新尚未分类的行，重试不会改写已分类结果。
///
/// `purpose='acpTextEstimate'` 是旧 ACP 文本估算的唯一写入痕迹；其余样本只有当前 Native
/// 终态路径能写出已分析的使用状态与首次内容来源。两者都不满足时来源无法判定，保持未知。
async fn classify_legacy_samples(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_raw(statement(
        "UPDATE performance_samples
         SET source=?,evidence=?,unit=?
         WHERE source=? AND purpose=?",
        vec![
            performance::SOURCE_ACP_TEXT_ESTIMATE.into(),
            performance::EVIDENCE_ESTIMATED.into(),
            performance::UNIT_ACP_PROMPT.into(),
            performance::SOURCE_LEGACY_UNKNOWN.into(),
            ACP_TEXT_ESTIMATE.into(),
        ],
    ))
    .await?;
    db.execute_raw(statement(
        "UPDATE performance_samples
         SET source=?,evidence=?,unit=?
         WHERE source=? AND usage_status<>? AND first_output_source<>?",
        vec![
            performance::SOURCE_NATIVE_API.into(),
            performance::EVIDENCE_MEASURED.into(),
            performance::UNIT_API_ATTEMPT.into(),
            performance::SOURCE_LEGACY_UNKNOWN.into(),
            "legacyUnknown".into(),
            "legacyUnknown".into(),
        ],
    ))
    .await?;
    Ok(())
}

/// 对端累计费用的最新状态；不是每次调用账单，重复通知不相加。
async fn create_acp_cost_state(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "CREATE TABLE IF NOT EXISTS acp_cost_state (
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
        );",
    )
    .await?;
    Ok(())
}

struct RequestedServiceTier;
impl MigrationName for RequestedServiceTier {
    fn name(&self) -> &str {
        "m20261026_000008_calls_requested_service_tier"
    }
}

struct HistorySummaryPosition;
impl MigrationName for HistorySummaryPosition {
    fn name(&self) -> &str {
        "m20261026_000009_calls_history_summary_position"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for HistorySummaryPosition {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        // Old rows have no evidence about usage completeness. Keep their money and
        // reserve position zero until a committed History summary supersedes them.
        // Preserve the original position-zero rows' eligibility for v2 History import.
        db.execute_unprepared(
            "ALTER TABLE call_usage_summary ADD COLUMN has_incomplete_usage INTEGER NOT NULL
                DEFAULT 1 CHECK(has_incomplete_usage IN (0,1));
             ALTER TABLE call_usage_summary ADD COLUMN legacy_import_eligible INTEGER NOT NULL DEFAULT 0;
             UPDATE call_usage_summary SET legacy_import_eligible=1 WHERE revision=0;",
        )
        .await?;
        write_summary_identities(db, SummaryIdentity::HistoryPosition)
            .await
            .map_err(conversion)?;
        db.execute_unprepared("UPDATE calls_meta SET schema_version=11 WHERE id=1;")
            .await?;
        Ok(())
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for RequestedServiceTier {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(
            "ALTER TABLE performance_samples ADD COLUMN requested_service_tier TEXT;",
        )
        .await?;
        backfill_requested_service_tier(db)
            .await
            .map_err(conversion)?;
        db.execute_unprepared("UPDATE calls_meta SET schema_version=10 WHERE id=1;")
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
    // Calls schema versions are tracked in calls_meta. The SQLite header marks
    // one-time maintenance for files that already committed the numbered migration.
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
        (0..=4).contains(&revision),
        "unsupported calls maintenance revision {revision}"
    );
    Ok(revision)
}

struct SummaryHashSource {
    root_thread_id: String,
    purpose: String,
    currency: String,
    amount: f64,
    has_unpriced_usage: i64,
    revision: i64,
    content_hash: Option<String>,
}

#[derive(Clone, Copy)]
enum SummaryIdentity {
    Legacy,
    HistoryPosition,
}

/// Reconstruct identities from the stored rows, preserving purpose and currency order.
async fn write_summary_identities(
    db: &impl ConnectionTrait,
    identity: SummaryIdentity,
) -> Result<()> {
    let rebase = matches!(identity, SummaryIdentity::HistoryPosition);
    let rows = db
        .query_all_raw(statement(
            "SELECT thread_id,root_thread_id,purpose,cost_currency,amount,has_unpriced_usage,revision,content_hash
             FROM call_usage_summary
             WHERE ? OR thread_id IN (SELECT thread_id FROM call_usage_summary WHERE content_hash IS NULL)
             ORDER BY thread_id, rowid",
            vec![rebase.into()],
        ))
        .await?;
    let mut groups: Vec<(String, Vec<SummaryHashSource>)> = Vec::new();
    for row in rows {
        let thread_id = row.try_get::<String>("", "thread_id")?;
        if groups
            .last()
            .is_none_or(|(current, _)| current != &thread_id)
        {
            groups.push((thread_id.clone(), Vec::new()));
        }
        groups
            .last_mut()
            .expect("summary hash group started")
            .1
            .push(SummaryHashSource {
                root_thread_id: row.try_get("", "root_thread_id")?,
                purpose: row.try_get("", "purpose")?,
                currency: row.try_get("", "cost_currency")?,
                amount: row.try_get("", "amount")?,
                has_unpriced_usage: row.try_get("", "has_unpriced_usage")?,
                revision: row.try_get("", "revision")?,
                content_hash: row.try_get("", "content_hash")?,
            });
    }
    for (thread_id, group) in groups {
        let mut projection = projection_for_summary_rows(&thread_id, &group)?;
        let known_hash = consistent_existing_hash(&group)?;
        if rebase {
            projection.revision = 0;
            db.execute_raw(statement(
                "UPDATE call_usage_summary SET revision=0,content_hash=? WHERE thread_id=?",
                vec![summary_content_hash(&projection)?.into(), thread_id.into()],
            ))
            .await?;
        } else {
            let hash = known_hash.unwrap_or(legacy_summary_content_hash(&projection)?);
            db.execute_raw(statement(
                "UPDATE call_usage_summary SET content_hash=? WHERE thread_id=? AND content_hash IS NULL",
                vec![hash.into(), thread_id.into()],
            ))
            .await?;
        }
    }
    Ok(())
}

fn consistent_existing_hash(rows: &[SummaryHashSource]) -> Result<Option<String>> {
    let mut known = None;
    for row in rows {
        let Some(hash) = &row.content_hash else {
            continue;
        };
        if let Some(existing) = &known {
            ensure!(
                existing == hash,
                "conflicting call summary content hash; existing data preserved"
            );
        } else {
            known = Some(hash.clone());
        }
    }
    Ok(known)
}

fn summary_content_hash(projection: &SessionUsageProjection) -> Result<String> {
    Ok(any_agent::context::content_hash(&serde_json::to_vec(
        projection,
    )?))
}

fn legacy_summary_content_hash(projection: &SessionUsageProjection) -> Result<String> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacySummary<'a> {
        root_thread_id: &'a str,
        thread_id: &'a str,
        revision: u64,
        has_unpriced_usage: bool,
        purpose_costs: &'a [PurposeUsageProjection],
    }

    Ok(any_agent::context::content_hash(&serde_json::to_vec(
        &LegacySummary {
            root_thread_id: &projection.root_thread_id,
            thread_id: &projection.thread_id,
            revision: projection.revision,
            has_unpriced_usage: projection.has_unpriced_usage,
            purpose_costs: &projection.purpose_costs,
        },
    )?))
}

fn projection_for_summary_rows(
    thread_id: &str,
    rows: &[SummaryHashSource],
) -> Result<SessionUsageProjection> {
    let first = rows
        .first()
        .context("calls summary content hash cannot be recovered; existing data preserved")?;
    ensure!(
        rows.iter().all(|row| {
            row.root_thread_id == first.root_thread_id
                && row.revision == first.revision
                && row.has_unpriced_usage == first.has_unpriced_usage
        }),
        "conflicting call summary revision; existing data preserved"
    );
    ensure!(
        matches!(first.has_unpriced_usage, 0 | 1),
        "calls summary content hash cannot be recovered; existing data preserved"
    );
    let purpose_costs = if rows.len() == 1
        && rows[0].purpose.is_empty()
        && rows[0].currency.is_empty()
        && rows[0].amount == 0.0
    {
        Vec::new()
    } else {
        let mut grouped = BTreeMap::<Option<String>, Vec<LegacyCostAmount>>::new();
        for row in rows {
            grouped
                .entry((!row.purpose.is_empty()).then(|| row.purpose.clone()))
                .or_default()
                .push(LegacyCostAmount {
                    currency: row.currency.clone(),
                    amount: row.amount,
                });
        }
        grouped
            .into_iter()
            .map(|(purpose, costs)| PurposeUsageProjection {
                purpose,
                estimated_costs: if costs.len() == 1
                    && costs[0].currency.is_empty()
                    && costs[0].amount == 0.0
                {
                    Vec::new()
                } else {
                    costs
                },
            })
            .collect()
    };
    Ok(SessionUsageProjection {
        root_thread_id: first.root_thread_id.clone(),
        thread_id: thread_id.to_owned(),
        revision: u64::try_from(first.revision)
            .context("calls summary content hash cannot be recovered; existing data preserved")?,
        has_unpriced_usage: first.has_unpriced_usage != 0,
        has_incomplete_usage: true,
        purpose_costs,
    })
}

/// Exact flat payload emitted by the retired calls aggregation migration. It is
/// deliberately not accepted by the normal UsageSummary reader, nor default-filled.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyAuxiliaryUsage {
    inference_count: u64,
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_prompt_tokens: u64,
    cache_write_tokens: u64,
    reasoning_tokens: u64,
    total_tokens: u64,
    has_incomplete_usage: bool,
    cache_incomplete: bool,
    has_unpriced_usage: bool,
}

async fn upgrade_auxiliary_usage(db: &impl ConnectionTrait) -> Result<()> {
    for row in db
        .query_all_raw(statement(
            "SELECT thread_id,payload FROM legacy_auxiliary_usage",
            vec![],
        ))
        .await?
    {
        let old: LegacyAuxiliaryUsage =
            serde_json::from_str(&row.try_get::<String>("", "payload")?)?;
        let current = any_agent::thread::UsageSummary {
            totals: any_agent::usage::UsageTotals {
                inference_count: old.inference_count,
                prompt_tokens: old.prompt_tokens,
                completion_tokens: old.completion_tokens,
                cached_prompt_tokens: old.cached_prompt_tokens,
                cache_write_tokens: old.cache_write_tokens,
                reasoning_tokens: old.reasoning_tokens,
                total_tokens: old.total_tokens,
            },
            cache: any_agent::usage::UsageCacheSummary {
                incomplete: old.cache_incomplete,
                ..Default::default()
            },
            diagnostics: any_agent::usage::UsageDiagnostics {
                legacy_unknown: true,
                legacy_incomplete: old.has_incomplete_usage,
                ..Default::default()
            },
            pricing: any_agent::thread::UsagePricingSummary {
                standard: any_agent::thread::UsageCostSummary {
                    incomplete: old.has_unpriced_usage,
                    ..Default::default()
                },
                actual: any_agent::thread::UsageCostSummary {
                    incomplete: old.has_unpriced_usage,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        db.execute_raw(statement(
            "UPDATE legacy_auxiliary_usage SET payload=? WHERE thread_id=?",
            vec![
                serde_json::to_string(&current)?.into(),
                row.try_get::<String>("", "thread_id")?.into(),
            ],
        ))
        .await?;
    }
    Ok(())
}

/// 一次性丢弃旧统计口径的性能样本，不换算、不回填。
///
/// 口径切换只作废派生的速度投影：累计费用、执行幂等身份、原始调用日志与会话历史都保持原样。
/// 标记存在 `calls_meta.throughput_epoch`，因此重启、日志重建和后续升级都不会重复清空，
/// 也不会把旧 JSONL 重新投影成旧口径样本。
async fn reset_legacy_throughput_samples(db: &impl ConnectionTrait) -> Result<()> {
    let row = db
        .query_one_raw(statement(
            "SELECT throughput_epoch FROM calls_meta WHERE id=1",
            vec![],
        ))
        .await?;
    let epoch = row
        .map(|row| row.try_get::<i64>("", "throughput_epoch"))
        .transpose()?
        .unwrap_or(0);
    if epoch >= 1 {
        return Ok(());
    }
    db.execute_unprepared("DELETE FROM performance_samples")
        .await?;
    db.execute_raw(statement(
        "UPDATE calls_meta SET throughput_epoch=? WHERE id=1",
        vec![1i64.into()],
    ))
    .await?;
    tracing::info!(
        epoch = 1,
        "discarded previous throughput samples after the statistics epoch change"
    );
    Ok(())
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

async fn ensure_schema(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "CREATE TABLE IF NOT EXISTS calls_meta (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            schema_version INTEGER NOT NULL,
            database_id TEXT NOT NULL,
            pending_cleanup INTEGER NOT NULL DEFAULT 0,
            throughput_epoch INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS legacy_auxiliary_usage (thread_id TEXT PRIMARY KEY, payload TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS call_watermarks (
            thread_id TEXT PRIMARY KEY,
            admitted_write_seq INTEGER NOT NULL,
            durable_write_seq INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS call_log_index (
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
        CREATE INDEX IF NOT EXISTS call_log_index_by_segment
            ON call_log_index(segment);
        CREATE TABLE IF NOT EXISTS call_usage_summary (
            root_thread_id TEXT NOT NULL,
            thread_id TEXT NOT NULL,
            purpose TEXT NOT NULL DEFAULT '',
            cost_currency TEXT NOT NULL DEFAULT '',
            amount REAL NOT NULL DEFAULT 0,
            has_unpriced_usage INTEGER NOT NULL DEFAULT 0,
            revision INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(root_thread_id, thread_id, purpose, cost_currency)
        );
        CREATE INDEX IF NOT EXISTS call_usage_summary_by_root
            ON call_usage_summary(root_thread_id);
        CREATE TABLE IF NOT EXISTS performance_samples (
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
            PRIMARY KEY(thread_id,call_id)
        );
        CREATE INDEX IF NOT EXISTS performance_samples_by_completion
            ON performance_samples(completed_at DESC,thread_id DESC,call_id DESC);",
    )
    .await?;
    ensure_columns(
        db,
        "calls_meta",
        &[
            ("schema_version", "INTEGER NOT NULL DEFAULT 0"),
            ("database_id", "TEXT"),
            ("pending_cleanup", "INTEGER NOT NULL DEFAULT 0"),
            ("throughput_epoch", "INTEGER NOT NULL DEFAULT 0"),
        ],
    )
    .await?;
    ensure_columns(
        db,
        "performance_samples",
        &[
            ("account_id", "TEXT"),
            ("account_display_name", "TEXT"),
            ("model_id", "TEXT"),
            ("sent_model", "TEXT"),
            ("reported_model", "TEXT"),
            ("effort", "TEXT"),
            ("output_tokens", "INTEGER"),
            ("ttft_millis", "INTEGER"),
            ("decode_millis", "INTEGER"),
            ("response_millis", "INTEGER"),
        ],
    )
    .await?;
    Ok(())
}

/// Keep the performance projection independent of retired source tables. This also
/// repairs schema 5 databases whose parent was already dropped; log replay refills
/// any samples erased by the old cascading delete, without touching billing totals.
async fn detach_legacy_performance(tx: &impl ConnectionTrait) -> Result<()> {
    let foreign_keys = tx
        .query_all_raw(statement(
            "PRAGMA foreign_key_list(performance_samples)",
            vec![],
        ))
        .await?;
    if foreign_keys.is_empty() {
        return Ok(());
    }
    ensure!(
        foreign_keys.iter().all(|row| row
            .try_get::<String>("", "table")
            .is_ok_and(|table| table == "model_calls")),
        "unexpected performance sample foreign key; existing data preserved"
    );
    tx.execute_unprepared(
        "CREATE TABLE performance_samples_detached (
            thread_id TEXT NOT NULL, call_id TEXT NOT NULL, completed_at INTEGER NOT NULL,
            account_id TEXT, account_display_name TEXT, model_id TEXT,
            sent_model TEXT, reported_model TEXT, effort TEXT, output_tokens INTEGER,
            ttft_millis INTEGER, decode_millis INTEGER, response_millis INTEGER,
            PRIMARY KEY(thread_id,call_id));
         INSERT INTO performance_samples_detached
            SELECT thread_id,call_id,completed_at,account_id,account_display_name,
                   model_id,sent_model,reported_model,effort,output_tokens,
                   ttft_millis,decode_millis,response_millis FROM performance_samples;
         DROP TABLE performance_samples;
         ALTER TABLE performance_samples_detached RENAME TO performance_samples;
         CREATE INDEX performance_samples_by_completion
            ON performance_samples(completed_at DESC,thread_id DESC,call_id DESC);",
    )
    .await?;
    Ok(())
}

/// 按 rowid 分批把保留期内的旧调用转换进日志。
async fn convert_legacy_rows(db: &DatabaseConnection, log: &mut CallLog) -> Result<()> {
    let now = crate::studio::unix_seconds();
    let mut last_rowid = 0i64;
    let columns = migration_columns(db, "model_calls").await?;
    loop {
        let rows = db
            .query_all_raw(statement(
                &format!("SELECT rowid AS row_id,{columns} FROM model_calls WHERE rowid > ? ORDER BY rowid LIMIT ?"),
                vec![last_rowid.into(), LEGACY_MIGRATION_BATCH.into()],
            ))
            .await?;
        if rows.is_empty() {
            break;
        }
        let tx = db.begin().await?;
        for row in &rows {
            last_rowid = row.try_get("", "row_id")?;
            let mut record = legacy_record(row)?;
            if !is_retained(record.recorded_at, now) {
                continue;
            }
            if indexed(&tx, &record).await? {
                continue;
            }
            if let Some(body) = legacy_payload(
                db,
                &log.root_dir(),
                row,
                "body_ref",
                &["body", "body_text", "body_json"],
            )
            .await?
            {
                let attempt: AttemptUpdate = serde_json::from_slice(&body)?;
                ensure!(
                    attempt.attempt_id == record.call_id
                        && attempt.turn_id.as_str()
                            == record.turn_id.as_deref().unwrap_or_default(),
                    "legacy call body identity mismatch"
                );
                let (diagnostic, truncated) = event::diagnostic(&attempt.outcome);
                record.diagnostic = Some(diagnostic);
                record.truncated = truncated;
                record.input_revision = Some(attempt.input_revision);
            }
            if let Some(body) = legacy_payload(
                db,
                &log.root_dir(),
                row,
                "billing_ref",
                &["billing_body", "billing_json"],
            )
            .await?
            {
                validate_legacy_billing(&body)?;
            }
            append_record(&tx, log, &PreparedRecord::new(record)?, now).await?;
        }
        log.sync_pending().await?;
        tx.commit().await?;
    }
    Ok(())
}

fn is_retained(recorded_at: i64, now: i64) -> bool {
    now.saturating_sub(recorded_at) <= log::LOG_RETENTION_SECONDS
}

/// Only the retired blob boundary accepts timing without a first-content provenance.
/// This validates in memory; neither historical blob bytes nor JSONL records are rewritten.
fn validate_legacy_billing(body: &[u8]) -> Result<()> {
    let mut value: serde_json::Value = serde_json::from_slice(body)?;
    if let Some(timing) = value
        .get_mut("timing")
        .and_then(serde_json::Value::as_object_mut)
    {
        timing
            .entry("firstOutputSource")
            .or_insert_with(|| serde_json::json!("legacyUnknown"));
    }
    let _: InferenceBillingRecord = serde_json::from_value(value)?;
    Ok(())
}

async fn indexed(db: &impl ConnectionTrait, record: &CallLogRecord) -> Result<bool> {
    let row = db
        .query_one_raw(statement(
            "SELECT 1 AS present FROM call_log_index WHERE thread_id=? AND call_id=? AND kind=?",
            vec![
                record.thread_id.clone().into(),
                record.call_id.clone().into(),
                record.kind.clone().into(),
            ],
        ))
        .await?;
    Ok(row.is_some())
}

pub(super) fn legacy_record(row: &QueryResult) -> Result<CallLogRecord> {
    let started_at: i64 = row.try_get("", "started_at")?;
    let finished_at: Option<i64> = row.try_get("", "finished_at")?;
    let admitted_at: i64 = row.try_get("", "admitted_at")?;
    let recorded_at = finished_at.unwrap_or(started_at).max(admitted_at).max(0);
    let status: Option<String> = row.try_get("", "status")?;
    let terminal: i64 = row.try_get("", "terminal")?;
    let revision: i64 = row.try_get("", "revision")?;
    let cost = match (
        row.try_get::<Option<String>>("", "cost_currency")?,
        row.try_get::<Option<f64>>("", "cost_amount")?,
    ) {
        (Some(currency), Some(amount)) if !currency.is_empty() => {
            Some(LegacyCostAmount { currency, amount })
        }
        _ => None,
    };
    let timing = match (
        row.try_get::<Option<i64>>("", "ttft_millis")?,
        row.try_get::<Option<i64>>("", "decode_millis")?,
        row.try_get::<Option<i64>>("", "response_millis")?,
    ) {
        (None, None, None) => None,
        // 旧结构的耗时列不可证明属于当前统计口径，因此只保留为诊断事实。
        (ttft, decode, response) => Some(event::CallTimingRecord::legacy(
            ttft.and_then(non_negative),
            decode.and_then(non_negative),
            response.and_then(non_negative),
        )),
    };
    Ok(CallLogRecord {
        version: event::CALL_LOG_RECORD_VERSION,
        kind: event::CALL_LOG_KIND_MIGRATED.to_owned(),
        thread_id: row.try_get("", "thread_id")?,
        call_id: row.try_get("", "call_id")?,
        root_thread_id: row.try_get("", "root_thread_id")?,
        turn_id: row.try_get("", "turn_id")?,
        retry_of: row.try_get("", "retry_of")?,
        status: status.unwrap_or_else(|| CallStatus::Committed.as_str().to_owned()),
        terminal: terminal != 0,
        revision,
        recorded_at,
        retention: row.try_get("", "retention")?,
        purpose: row.try_get("", "purpose")?,
        // 旧调用库的 provider 实例列即当前账号身份；缺失时保持未知。
        account_id: row.try_get("", "provider_instance_id")?,
        account_display_name: row.try_get("", "provider_display_name")?,
        // 旧库的 configured_model 才是冻结的目录配置模型；不用发送模型冒充。
        model_id: row.try_get("", "configured_model")?,
        sent_model: row.try_get("", "sent_model")?,
        reported_model: row.try_get("", "reported_model")?,
        effort: row.try_get("", "reasoning_effort")?,
        requested_service_tier: None,
        usage: Some(event::CallUsageRecord {
            input_tokens: opt_u64(row, "input_tokens")?,
            output_tokens: opt_u64(row, "output_tokens")?,
            cache_read_tokens: opt_u64(row, "cache_read_tokens")?,
            cache_write_tokens: opt_u64(row, "cache_write_tokens")?,
            reasoning_tokens: opt_u64(row, "reasoning_tokens")?,
            total_tokens: opt_u64(row, "total_tokens")?,
        }),
        usage_status: Some(any_agent::usage::UsageStatus::LegacyUnknown),
        usage_is_terminal: None,
        cost,
        costs: None,
        has_unpriced_usage: row.try_get::<i64>("", "has_unpriced_usage")? != 0,
        timing,
        // 旧调用结构没有当前口径的计时事实，不能成为速度样本。
        throughput_epoch: 0,
        truncated: false,
        input_revision: None,
        diagnostic: None,
    })
}

fn non_negative(value: i64) -> Option<u64> {
    u64::try_from(value).ok()
}

fn opt_u64(row: &QueryResult, column: &str) -> Result<Option<u64>> {
    Ok(row
        .try_get::<Option<i64>>("", column)?
        .and_then(non_negative))
}

async fn table_exists(db: &impl ConnectionTrait, table: &str) -> Result<bool> {
    let row = db
        .query_one_raw(statement(
            "SELECT name FROM sqlite_master WHERE type='table' AND name=?",
            vec![table.into()],
        ))
        .await?;
    Ok(row.is_some())
}

/// 把 v6 的性能样本身份列改名为账号/配置模型/推理强度语义。
///
/// 改名在 `ensure_schema` 之前完成，因此不会出现"先按新列名补齐空列、再与旧列并存"的
/// 半迁移状态；旧值与主键、完成时间、用量和时延一律保留。已改名的库上是幂等空操作。
async fn rename_performance_identity_columns(db: &impl ConnectionTrait) -> Result<()> {
    if !table_exists(db, "performance_samples").await? {
        return Ok(());
    }
    let mut columns = table_columns(db, "performance_samples").await?;
    for (old, new) in [
        ("provider_instance_id", "account_id"),
        ("provider_display_name", "account_display_name"),
        ("configured_model", "model_id"),
        ("reasoning_effort", "effort"),
    ] {
        if !columns.contains(old) || columns.contains(new) {
            continue;
        }
        db.execute_raw(statement(
            &format!("ALTER TABLE performance_samples RENAME COLUMN {old} TO {new}"),
            vec![],
        ))
        .await?;
        columns.remove(old);
        columns.insert(new.to_string());
    }
    Ok(())
}

/// 补齐缺失的列并返回迁移后的列集合；列/表名都是编译期常量，不做动态 SQL 拼接注入面。
async fn ensure_columns(
    db: &impl ConnectionTrait,
    table: &str,
    specs: &[(&str, &str)],
) -> Result<BTreeSet<String>> {
    let mut columns = table_columns(db, table).await?;
    for (column, declaration) in specs {
        if !columns.contains(*column) {
            db.execute_unprepared(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {declaration}"
            ))
            .await?;
            columns.insert((*column).to_string());
        }
    }
    Ok(columns)
}

// Explicit columns keep statement result metadata stable across schema refreshes on pooled
// SQLite connections. SELECT * may be automatically re-prepared after ALTER with a new width.
async fn migration_columns(db: &DatabaseConnection, table: &str) -> Result<String> {
    Ok(table_columns(db, table)
        .await?
        .iter()
        .map(|column| format!("\"{}\"", column.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(","))
}

async fn table_columns(db: &impl ConnectionTrait, table: &str) -> Result<BTreeSet<String>> {
    let rows = db
        .query_all_raw(statement(&format!("PRAGMA table_info({table})"), vec![]))
        .await?;
    rows.iter()
        .map(|row| row.try_get::<String>("", "name").map_err(Into::into))
        .collect()
}

/// 测试用：在目标路径上建立一个旧 schema（v4 表结构）数据库。
#[cfg(test)]
pub(super) async fn seed_legacy_for_test(path: &Path, seed_sql: &str) -> Result<()> {
    let mut options = crate::studio::paths::sqlite_file_options(
        path,
        crate::studio::paths::SqliteFileMode::Create,
        |options| options,
    )
    .await?;
    options.sqlx_logging(false);
    let db = Database::connect(options).await?;
    db.execute_unprepared(LEGACY_SCHEMA_SQL).await?;
    db.execute_unprepared(seed_sql).await?;
    Ok(())
}

/// 测试用：旧版本使用指定结构，当前版本补齐其余规范表。
#[cfg(test)]
pub(super) async fn seed_version_for_test(
    path: &Path,
    schema_version: i64,
    seed_sql: &str,
) -> Result<()> {
    let mut options = crate::studio::paths::sqlite_file_options(
        path,
        crate::studio::paths::SqliteFileMode::Create,
        |options| options,
    )
    .await?;
    options.sqlx_logging(false);
    let db = Database::connect(options).await?;
    if (8..CALLS_SCHEMA_VERSION).contains(&schema_version) {
        // Build the published schema through its real migrations, including bookkeeping.
        // This keeps current auxiliary payloads out of the historical v7 conversion.
        // Each published version since v8 maps to one migration step (v8 -> step 6).
        Migrator {
            log_dir: path.parent().unwrap().join(CALL_LOG_DIR_NAME),
        }
        .up(&db, Some((schema_version - 2) as u32))
        .await?;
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
    if schema_version >= 7 {
        ensure_schema(&db).await?;
    }
    Ok(())
}

#[cfg(test)]
const LEGACY_SCHEMA_SQL: &str = "
CREATE TABLE calls_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    schema_version INTEGER NOT NULL,
    database_id TEXT NOT NULL
);
INSERT INTO calls_meta(id,schema_version,database_id) VALUES(1,3,'legacy');
CREATE TABLE call_watermarks (
    thread_id TEXT PRIMARY KEY,
    admitted_write_seq INTEGER NOT NULL,
    durable_write_seq INTEGER NOT NULL
);
CREATE TABLE model_calls (
    thread_id TEXT NOT NULL,
    call_id TEXT NOT NULL,
    root_thread_id TEXT,
    turn_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    retry_of TEXT,
    revision INTEGER NOT NULL,
    admitted_at INTEGER NOT NULL,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    status TEXT NOT NULL,
    terminal INTEGER NOT NULL,
    retention TEXT,
    purpose TEXT,
    provider_instance_id TEXT,
    provider_display_name TEXT,
    configured_model TEXT,
    sent_model TEXT,
    reported_model TEXT,
    reasoning_effort TEXT,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cache_read_tokens INTEGER,
    cache_write_tokens INTEGER,
    reasoning_tokens INTEGER,
    total_tokens INTEGER,
    ttft_millis INTEGER,
    decode_millis INTEGER,
    response_millis INTEGER,
    cost_currency TEXT,
    cost_amount REAL,
    has_unpriced_usage INTEGER NOT NULL DEFAULT 0,
    body_ref TEXT,
    billing_ref TEXT,
    PRIMARY KEY(thread_id, call_id)
);
CREATE TABLE tool_calls (
    thread_id TEXT NOT NULL,
    call_id TEXT NOT NULL,
    body_ref TEXT,
    PRIMARY KEY(thread_id, call_id)
);
CREATE TABLE performance_samples (
    thread_id TEXT NOT NULL,
    call_id TEXT NOT NULL,
    completed_at INTEGER NOT NULL,
    PRIMARY KEY(thread_id,call_id),
    FOREIGN KEY(thread_id,call_id) REFERENCES model_calls(thread_id,call_id) ON DELETE CASCADE
);
CREATE TABLE call_bodies (
    body_ref TEXT PRIMARY KEY,
    byte_length INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
";

async fn legacy_body(root: &Path, reference: &str) -> Result<Vec<u8>> {
    let name = reference
        .strip_prefix("sha256:")
        .filter(|name| name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| anyhow::anyhow!("invalid legacy call body reference"))?;
    let bytes = tokio::fs::read(root.join("blobs").join(name)).await?;
    ensure!(
        any_agent::context::content_hash(&bytes) == reference,
        "legacy call body checksum mismatch"
    );
    Ok(bytes)
}

async fn legacy_payload(
    db: &DatabaseConnection,
    root: &Path,
    row: &QueryResult,
    reference_column: &str,
    inline_columns: &[&str],
) -> Result<Option<Vec<u8>>> {
    let reference = row
        .try_get::<Option<String>>("", reference_column)
        .ok()
        .flatten();
    let inline = inline_columns
        .iter()
        .find_map(|column| row.try_get::<Option<String>>("", column).ok().flatten());
    if let Some(reference) = reference {
        if let Some(inline) = inline {
            ensure!(
                any_agent::context::content_hash(inline.as_bytes()) == reference,
                "legacy inline body checksum mismatch"
            );
            return Ok(Some(inline.into_bytes()));
        }
        match legacy_body(root, &reference).await {
            Ok(body) => return Ok(Some(body)),
            Err(original) => {
                if table_exists(db, "call_bodies").await?
                    && let Some(body_row) = db
                        .query_one_raw(statement(
                            "SELECT * FROM call_bodies WHERE body_ref=?",
                            vec![reference.clone().into()],
                        ))
                        .await?
                {
                    for column in ["body", "body_text", "body_json"] {
                        if let Some(body) = body_row
                            .try_get::<Option<String>>("", column)
                            .ok()
                            .flatten()
                        {
                            ensure!(
                                any_agent::context::content_hash(body.as_bytes()) == reference,
                                "legacy body checksum mismatch"
                            );
                            return Ok(Some(body.into_bytes()));
                        }
                    }
                }
                if original
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                {
                    return Err(crate::studio::startup::data_error(anyhow::anyhow!(
                        "referenced legacy call body is missing"
                    )));
                }
                return Err(original);
            }
        }
    }
    Ok(inline.map(String::into_bytes))
}

async fn convert_legacy_tools(db: &DatabaseConnection, log: &mut CallLog) -> Result<()> {
    ensure_columns(
        db,
        "tool_calls",
        &[
            ("body_ref", "TEXT"),
            ("turn_id", "TEXT"),
            ("revision", "INTEGER NOT NULL DEFAULT 0"),
            ("started_at", "INTEGER NOT NULL DEFAULT 0"),
            ("finished_at", "INTEGER"),
        ],
    )
    .await?;
    let now = crate::studio::unix_seconds();
    let mut cursor = 0_i64;
    let columns = migration_columns(db, "tool_calls").await?;
    loop {
        let rows = db
            .query_all_raw(statement(
                &format!("SELECT rowid AS row_id,{columns} FROM tool_calls WHERE rowid>? ORDER BY rowid LIMIT ?"),
                vec![cursor.into(), LEGACY_MIGRATION_BATCH.into()],
            ))
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            cursor = row.try_get("", "row_id")?;
            let at = row
                .try_get::<Option<i64>>("", "finished_at")?
                .unwrap_or(row.try_get("", "started_at")?);
            if !is_retained(at, now) {
                continue;
            }
            if let Some(body) = legacy_payload(
                db,
                &log.root_dir(),
                &row,
                "body_ref",
                &["body", "body_text", "body_json"],
            )
            .await?
            {
                // Older running rows contained arguments; terminal rows contained a delivery.
                #[derive(serde::Deserialize)]
                #[serde(untagged)]
                enum LegacyToolBody {
                    Delivery(Box<any_agent::thread::ToolDelivery>),
                    Arguments(any_agent::context::OpaquePayload),
                }
                let thread: String = row.try_get("", "thread_id")?;
                let call_id: String = row.try_get("", "call_id")?;
                let record = match serde_json::from_slice::<LegacyToolBody>(&body)? {
                    LegacyToolBody::Delivery(delivery) => {
                        ensure!(delivery.call_id == call_id, "legacy tool identity mismatch");
                        event::tool_record(
                            &thread,
                            row.try_get("", "turn_id")?,
                            row.try_get("", "revision")?,
                            at,
                            &delivery,
                        )
                    }
                    LegacyToolBody::Arguments(arguments) => {
                        ensure!(
                            row.try_get::<Option<i64>>("", "finished_at")?.is_none(),
                            "terminal legacy tool has only arguments"
                        );
                        let (diagnostic, truncated) = event::diagnostic(&arguments);
                        CallLogRecord {
                            version: event::CALL_LOG_RECORD_VERSION,
                            kind: "tool".into(),
                            thread_id: thread,
                            call_id,
                            turn_id: row.try_get("", "turn_id")?,
                            revision: row.try_get("", "revision")?,
                            status: "running".into(),
                            recorded_at: at,
                            diagnostic: Some(diagnostic),
                            truncated,
                            ..Default::default()
                        }
                    }
                };
                if !indexed(db, &record).await? {
                    let tx = db.begin().await?;
                    append_record(&tx, log, &PreparedRecord::new(record)?, now).await?;
                    log.sync_pending().await?;
                    tx.commit().await?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod storage_fault_tests {
    use super::*;

    async fn legacy_summary_name(db: &DatabaseConnection) -> Result<&'static str> {
        Ok(if table_exists(db, "legacy_call_usage_summary").await? {
            "legacy_call_usage_summary"
        } else {
            "call_usage_summary"
        })
    }

    async fn assert_legacy_costs_not_reclassified(store: &CallsStore, expected: f64) -> Result<()> {
        assert!(
            store
                .session_cost_rollups()
                .await?
                .iter()
                .all(|rollup| rollup.costs.standard.amounts.is_empty()
                    && rollup.costs.actual.amounts.is_empty())
        );
        let rows = store
            .writer
            .db
            .query_all_raw(statement(
                "SELECT amount FROM legacy_call_usage_summary WHERE cost_currency='USD'",
                vec![],
            ))
            .await?;
        assert!(
            rows.iter()
                .map(|row| row.try_get::<f64>("", "amount"))
                .collect::<std::result::Result<Vec<_>, _>>()?
                .contains(&expected),
            "original USD diagnostic amount was not preserved: {expected}"
        );
        Ok(())
    }

    async fn connect_fixture(path: &Path) -> Result<DatabaseConnection> {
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

    async fn schema_eight_fixture(path: &Path, populated: bool) -> Result<DatabaseConnection> {
        seed_version_for_test(path, 8, "").await?;
        let db = connect_fixture(path).await?;
        assert_eq!(format_version(&db).await?, 8);
        if populated {
            db.execute_unprepared(
                "INSERT INTO call_watermarks VALUES('legacy',11,7),('other',0,0);
                 INSERT INTO call_usage_summary
                     (root_thread_id,thread_id,purpose,cost_currency,amount,revision)
                 VALUES('root','legacy','','USD',4.5,0);",
            )
            .await?;
            let usage = any_agent::thread::UsageSummary {
                totals: any_agent::usage::UsageTotals {
                    inference_count: 3,
                    completion_tokens: 25,
                    ..Default::default()
                },
                ..Default::default()
            };
            db.execute_raw(statement(
                "INSERT INTO legacy_auxiliary_usage VALUES('legacy',?)",
                vec![serde_json::to_string(&usage)?.into()],
            ))
            .await?;
            let mut log = CallLog::prepare(path.parent().unwrap().join(CALL_LOG_DIR_NAME)).await?;
            let tx = db.begin().await?;
            let billing = PreparedRecord::new(CallLogRecord {
                version: event::CALL_LOG_RECORD_VERSION,
                kind: "billing".into(),
                thread_id: "current".into(),
                call_id: "call".into(),
                status: "committed".into(),
                recorded_at: crate::studio::unix_seconds(),
                account_id: Some("account".into()),
                model_id: Some("model".into()),
                usage: Some(event::CallUsageRecord {
                    output_tokens: Some(25),
                    ..Default::default()
                }),
                usage_status: Some(any_agent::usage::UsageStatus::Partial),
                timing: Some(event::CallTimingRecord {
                    response_millis: Some(100),
                    ..Default::default()
                }),
                throughput_epoch: event::THROUGHPUT_EPOCH,
                ..Default::default()
            })?;
            // Write the historical v8 shape explicitly: the current sample writer
            // requires the v10 column that this migration fixture must not have yet.
            append_record(&tx, &mut log, &billing, billing.recorded_at).await?;
            tx.execute_raw(statement(
                "INSERT INTO performance_samples(thread_id,call_id,completed_at,account_id,
                    model_id,output_tokens,response_millis,usage_status,first_output_source,throughput_valid)
                 VALUES('current','call',?,'account','model',25,100,'partial','unobserved',1)",
                vec![billing.recorded_at.into()],
            )).await?;
            apply_attempt(
                &tx,
                &mut log,
                &PreparedRecord::new(CallLogRecord {
                    version: event::CALL_LOG_RECORD_VERSION,
                    kind: "attempt".into(),
                    thread_id: "current".into(),
                    call_id: "call".into(),
                    revision: 3,
                    recorded_at: crate::studio::unix_seconds(),
                    ..Default::default()
                })?,
            )
            .await?;
            let projection = SessionUsageProjection {
                root_thread_id: "root".into(),
                thread_id: "current".into(),
                revision: 9,
                has_unpriced_usage: false,
                has_incomplete_usage: false,
                purpose_costs: vec![PurposeUsageProjection {
                    purpose: Some("review".into()),
                    estimated_costs: vec![LegacyCostAmount {
                        currency: "USD".into(),
                        amount: 2.0,
                    }],
                }],
            };
            tx.execute_raw(statement(
                "INSERT INTO call_usage_summary(root_thread_id,thread_id,purpose,cost_currency,amount,revision,content_hash)
                 VALUES('root','current','review','USD',2.0,9,?)",
                vec![legacy_summary_content_hash(&projection)?.into()],
            )).await?;
            log.sync_pending().await?;
            tx.commit().await?;
            log.close();
        }
        Ok(db)
    }

    /// 后续迁移新增的列不参与跨版本材料对比，由各自的迁移回归测试覆盖
    /// （请求服务层级/不完整用量/遗留导入资格，以及 schema 13 的 Agent 身份与样本来源列）。
    fn compared_column(column: &str) -> bool {
        !matches!(
            column,
            "requested_service_tier"
                | "has_incomplete_usage"
                | "legacy_import_eligible"
                | "session_id"
                | "agent_id"
                | "source"
                | "evidence"
                | "unit"
                | "call_count"
        )
    }

    // Compare stored material, including hashes, locators, raw sample provenance,
    // legacy payloads and fences. New columns are checked in their migration regressions.
    async fn material_snapshot(
        db: &DatabaseConnection,
    ) -> Result<BTreeMap<String, Vec<Vec<String>>>> {
        let mut snapshot = BTreeMap::new();
        let fences = if table_exists(db, "legacy_call_fences").await? {
            "legacy_call_fences"
        } else {
            "call_watermarks"
        };
        let legacy_summary = legacy_summary_name(db).await?;
        for table in [
            fences,
            "call_log_index",
            "performance_samples",
            legacy_summary,
            "legacy_auxiliary_usage",
        ] {
            let columns: Vec<_> = table_columns(db, table)
                .await?
                .into_iter()
                .filter(|column| compared_column(column))
                .collect();
            let selection = columns
                .iter()
                .map(|column| format!("quote(\"{column}\")"))
                .collect::<Vec<_>>()
                .join(",");
            let mut rows = Vec::new();
            for row in db
                .query_all_raw(statement(
                    &format!("SELECT {selection} FROM {table} ORDER BY rowid"),
                    vec![],
                ))
                .await?
            {
                rows.push(
                    (0..columns.len())
                        .map(|index| row.try_get_by_index::<String>(index))
                        .collect::<std::result::Result<Vec<_>, _>>()?,
                );
            }
            snapshot.insert(
                if table == fences {
                    "fences"
                } else if table == legacy_summary {
                    "call_usage_summary"
                } else {
                    table
                }
                .to_owned(),
                rows,
            );
        }
        Ok(snapshot)
    }

    async fn log_snapshot(root: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
        let mut snapshot = BTreeMap::new();
        let log_dir = root.join(CALL_LOG_DIR_NAME);
        if tokio::fs::try_exists(&log_dir).await? {
            let mut entries = tokio::fs::read_dir(log_dir).await?;
            while let Some(entry) = entries.next_entry().await? {
                snapshot.insert(
                    entry.file_name().into_string().unwrap(),
                    tokio::fs::read(entry.path()).await?,
                );
            }
        }
        Ok(snapshot)
    }

    async fn without_summary_identity(
        db: &DatabaseConnection,
        mut snapshot: BTreeMap<String, Vec<Vec<String>>>,
    ) -> Result<BTreeMap<String, Vec<Vec<String>>>> {
        let Some(rows) = snapshot.get_mut("call_usage_summary") else {
            return Ok(snapshot);
        };
        let columns: Vec<_> = table_columns(db, legacy_summary_name(db).await?)
            .await?
            .into_iter()
            // 与 `material_snapshot` 保持同一列集合，下标才能对上行数据。
            .filter(|column| compared_column(column))
            .collect();
        for (index, column) in columns.iter().enumerate() {
            if matches!(column.as_str(), "content_hash" | "revision") {
                for row in &mut *rows {
                    row[index].clear();
                }
            }
        }
        Ok(snapshot)
    }

    async fn stored_summary_hash(
        db: &DatabaseConnection,
        thread_id: &str,
    ) -> Result<Option<String>> {
        let Some(row) = db
            .query_one_raw(statement(
                &format!(
                    "SELECT content_hash FROM {} WHERE thread_id=? ORDER BY rowid LIMIT 1",
                    legacy_summary_name(db).await?
                ),
                vec![thread_id.into()],
            ))
            .await?
        else {
            return Ok(None);
        };
        row.try_get("", "content_hash").map_err(Into::into)
    }

    fn expected_legacy_summary_hash(thread_id: &str) -> Result<String> {
        let projection = SessionUsageProjection {
            root_thread_id: "root".into(),
            thread_id: thread_id.into(),
            revision: 0,
            has_unpriced_usage: false,
            has_incomplete_usage: true,
            purpose_costs: vec![PurposeUsageProjection {
                purpose: None,
                estimated_costs: vec![LegacyCostAmount {
                    currency: "USD".into(),
                    amount: 4.5,
                }],
            }],
        };
        Ok(any_agent::context::content_hash(&serde_json::to_vec(
            &projection,
        )?))
    }

    #[tokio::test]
    async fn schema_eight_fences_and_materials_survive_retirement_and_reopen() -> Result<()> {
        for populated in [false, true] {
            let temp = tempfile::tempdir()?;
            let path = temp.path().join("calls.sqlite");
            let db = schema_eight_fixture(&path, populated).await?;
            let before = material_snapshot(&db).await?;
            let logs = log_snapshot(temp.path()).await?;
            let current_hash = if populated {
                stored_summary_hash(&db, "current").await?
            } else {
                None
            };
            initialize(&db, temp.path()).await?;
            preflight(&db).await?;
            assert_eq!(format_version(&db).await?, CALLS_SCHEMA_VERSION);
            assert!(!table_exists(&db, "call_watermarks").await?);
            assert!(table_exists(&db, "legacy_call_fences").await?);
            let migrated = material_snapshot(&db).await?;
            assert_eq!(
                without_summary_identity(&db, migrated.clone()).await?,
                without_summary_identity(&db, before).await?
            );
            if populated {
                assert_ne!(stored_summary_hash(&db, "current").await?, current_hash);
                assert_eq!(
                    stored_summary_hash(&db, "legacy").await?.as_deref(),
                    Some(expected_legacy_summary_hash("legacy")?.as_str())
                );
            }
            assert_eq!(log_snapshot(temp.path()).await?, logs);
            let migrator = Migrator {
                log_dir: PathBuf::new(),
            };
            assert!(
                migrator
                    .get_pending_migrations_read_only(&db)
                    .await?
                    .is_empty()
            );
            db.close().await?;
            let store = CallsStore::prepare(&path).await?;
            assert_eq!(material_snapshot(&store.writer.db).await?, migrated);
            assert_eq!(log_snapshot(temp.path()).await?, logs);
            assert_eq!(store.admitted_ticket(), 0);
            assert_eq!(store.processed_ticket(), 0);
            if populated {
                let costs = store.legacy_session_costs("legacy", 7).await?;
                assert_eq!(costs.len(), 1);
                assert_eq!(costs[0].estimated_costs[0].amount, 4.5);
                assert_legacy_costs_not_reclassified(&store, 4.5).await?;
                assert!(store.legacy_session_costs("legacy", 6).await.is_err());
                assert!(store.legacy_session_costs("current", 0).await?.is_empty());
                assert_eq!(
                    store
                        .legacy_auxiliary_usage("legacy")
                        .await?
                        .totals
                        .completion_tokens,
                    25,
                );
                assert_eq!(store.recent_performance_samples(100).await?.len(), 1);
            }
            assert!(store.legacy_session_costs("absent", 0).await?.is_empty());
            store.close().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn schema_nine_preserves_statistics_and_diagnostic_logs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        seed_version_for_test(&path, 9,
            "INSERT INTO performance_samples(thread_id,call_id,completed_at,account_id,model_id,
                effort,output_tokens,response_millis,usage_status,throughput_valid,purpose)
             VALUES('thread','native',1,'account','model','high',25,100,'partial',1,NULL),
                   ('thread','acp',2,'account','model','high',9999,1,'partial',1,'acpTextEstimate'),
                   ('thread','new-log',3,'account','model','high',10,100,'partial',1,NULL);
             INSERT INTO call_usage_summary(root_thread_id,thread_id,purpose,cost_currency,amount,revision)
             VALUES('root','thread','','USD',4.5,0);"
        ).await?;
        let db = connect_fixture(&path).await?;
        let columns = table_columns(&db, "performance_samples").await?;
        let before = material_snapshot(&db).await?;
        let now = crate::studio::unix_seconds();
        let mut log = CallLog::prepare(temp.path().join(CALL_LOG_DIR_NAME)).await?;
        for (id, at, tier) in [
            ("old-log", now - 86_400, None),
            ("new-log", now, Some("tier:ultrafast")),
        ] {
            let record = CallLogRecord {
                version: event::CALL_LOG_RECORD_VERSION,
                kind: "billing".into(),
                thread_id: "thread".into(),
                call_id: id.into(),
                status: "committed".into(),
                recorded_at: at,
                account_id: Some("account".into()),
                model_id: Some("model".into()),
                effort: Some("high".into()),
                requested_service_tier: tier.map(str::to_owned),
                usage: Some(event::CallUsageRecord {
                    output_tokens: Some(10),
                    ..Default::default()
                }),
                usage_status: Some(any_agent::usage::UsageStatus::Partial),
                timing: Some(event::CallTimingRecord {
                    response_millis: Some(100),
                    ..Default::default()
                }),
                throughput_epoch: event::THROUGHPUT_EPOCH,
                ..Default::default()
            };
            let (line, _) = event::encode_record(&record)?;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&line)?
                    .get("requestedServiceTier")
                    .and_then(|value| value.as_str()),
                tier
            );
            log.append(event::record_day(at), at, &line).await?;
        }
        log.sync_pending().await?;
        log.close();
        let logs = log_snapshot(temp.path()).await?;
        assert_eq!(logs.len(), 2, "the fixture spans two daily segments");
        initialize(&db, temp.path()).await?;
        assert_eq!(format_version(&db).await?, CALLS_SCHEMA_VERSION);
        let migrated = material_snapshot(&db).await?;
        assert_eq!(
            without_summary_identity(&db, migrated).await?,
            without_summary_identity(&db, before).await?
        );
        assert_eq!(
            stored_summary_hash(&db, "thread").await?.as_deref(),
            Some(expected_legacy_summary_hash("thread")?.as_str())
        );
        let mut expected_columns = columns;
        expected_columns.insert("requested_service_tier".into());
        // schema 13 的身份与来源列；取值由 agent_tests 的迁移回归覆盖。
        for column in [
            "session_id",
            "agent_id",
            "source",
            "evidence",
            "unit",
            "call_count",
        ] {
            expected_columns.insert(column.into());
        }
        assert_eq!(
            table_columns(&db, "performance_samples").await?,
            expected_columns
        );
        assert_eq!(
            db.query_one_raw(statement(
                "SELECT requested_service_tier FROM performance_samples WHERE call_id='acp'",
                vec![],
            ))
            .await?
            .context("acp sample missing")?
            .try_get::<String>("", "requested_service_tier")?,
            "notApplicable"
        );
        assert!(
            db.query_one_raw(statement(
                "SELECT 1 FROM performance_samples WHERE call_id<>'acp' AND requested_service_tier IS NOT NULL",
                vec![],
            ))
            .await?
            .is_none()
        );
        assert_eq!(log_snapshot(temp.path()).await?, logs);
        db.close().await?;

        for _ in 0..2 {
            let store = CallsStore::open(&path).await?;
            let samples = store.recent_performance_samples(100).await?;
            assert_eq!(samples.len(), 3);
            for (id, tier) in [
                ("native", None),
                ("acp", Some("notApplicable")),
                ("new-log", None),
            ] {
                assert_eq!(
                    samples
                        .iter()
                        .find(|sample| sample.call_id == id)
                        .unwrap()
                        .requested_service_tier
                        .as_deref(),
                    tier,
                    "{id}"
                );
            }
            let summary = store.read_performance_statistics().await?.summary;
            assert_eq!(summary.len(), 1);
            assert_eq!(summary[0].requested_service_tier, None);
            assert_eq!(summary[0].sample_count, 2);
            assert_eq!(summary[0].completion_tokens, 35);
            assert_legacy_costs_not_reclassified(&store, 4.5).await?;
            assert_eq!(log_snapshot(temp.path()).await?, logs);
            store.close().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn request_tier_migration_failure_preserves_v9_rows_and_can_retry() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        seed_version_for_test(&path, 9,
            "INSERT INTO performance_samples(thread_id,call_id,completed_at) VALUES('thread','call',1);
             CREATE TRIGGER reject_request_tier BEFORE UPDATE OF schema_version ON calls_meta
             WHEN NEW.schema_version=10 BEGIN SELECT RAISE(ABORT,'injected tier migration failure'); END;"
        ).await?;
        let db = connect_fixture(&path).await?;
        let before = material_snapshot(&db).await?;
        let columns = table_columns(&db, "performance_samples").await?;
        let error = initialize(&db, temp.path()).await.unwrap_err();
        assert!(format!("{error:#}").contains("injected tier migration failure"));
        assert_eq!(format_version(&db).await?, 9);
        assert_eq!(table_columns(&db, "performance_samples").await?, columns);
        assert_eq!(material_snapshot(&db).await?, before);
        preflight(&db).await?;
        db.execute_unprepared("DROP TRIGGER reject_request_tier")
            .await?;
        initialize(&db, temp.path()).await?;
        assert_eq!(format_version(&db).await?, CALLS_SCHEMA_VERSION);
        assert_eq!(material_snapshot(&db).await?, before);
        db.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn schema_ten_preserves_costs_until_committed_history_supersedes_incomplete_legacy_usage()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        seed_version_for_test(
            &path,
            10,
            "INSERT INTO call_usage_summary(root_thread_id,thread_id,purpose,cost_currency,amount,
                 has_unpriced_usage,revision,content_hash)
             VALUES('root','child','turn','USD',4.5,1,1780000000000,'old-hash'),
                   ('root','child','compaction','EUR',2.0,1,1780000000000,'old-hash');
             CREATE TRIGGER reject_history_position BEFORE UPDATE OF schema_version ON calls_meta
             WHEN NEW.schema_version=11 BEGIN SELECT RAISE(ABORT,'injected summary migration failure'); END;",
        ).await?;
        let db = connect_fixture(&path).await?;
        let before = material_snapshot(&db).await?;
        let error = initialize(&db, temp.path()).await.unwrap_err();
        assert!(format!("{error:#}").contains("injected summary migration failure"));
        assert_eq!(format_version(&db).await?, 10);
        assert!(
            !table_columns(&db, "call_usage_summary")
                .await?
                .contains("has_incomplete_usage")
        );
        assert_eq!(material_snapshot(&db).await?, before);
        db.execute_unprepared("DROP TRIGGER reject_history_position")
            .await?;
        db.close().await?;

        for _ in 0..2 {
            let store = CallsStore::prepare(&path).await?;
            assert_legacy_costs_not_reclassified(&store, 4.5).await?;
            assert!(store.legacy_session_costs("child", 0).await?.is_empty());
            store.close().await?;
        }

        let store = CallsStore::open(&path).await?;
        let mut processed = store.subscribe_processed_ticket();
        store.seed_fixture_usage(SessionUsageProjection {
            root_thread_id: "root".into(),
            thread_id: "child".into(),
            revision: 2,
            has_unpriced_usage: false,
            has_incomplete_usage: false,
            purpose_costs: vec![PurposeUsageProjection {
                purpose: Some("turn".into()),
                estimated_costs: vec![LegacyCostAmount {
                    currency: "USD".into(),
                    amount: 8.0,
                }],
            }],
        })?;
        let ticket = store.admitted_ticket();
        tokio::time::timeout(
            Duration::from_secs(5),
            processed.wait_for(|done| *done >= ticket),
        )
        .await??;
        let rollup = &store.session_cost_rollups().await?[0];
        assert_eq!(
            rollup
                .costs
                .standard
                .amounts
                .iter()
                .map(|cost| (
                    cost.currency.as_str(),
                    cost.known_amount.normalize().to_string()
                ))
                .collect::<Vec<_>>(),
            [("USD", "8".into())],
        );
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn fence_retirement_failure_rolls_back_table_version_and_bookkeeping() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        let db = schema_eight_fixture(&path, true).await?;
        let before = material_snapshot(&db).await?;
        let current_hash = stored_summary_hash(&db, "current").await?;
        let logs = log_snapshot(temp.path()).await?;
        db.execute_unprepared(
            "CREATE TRIGGER reject_retirement BEFORE UPDATE OF schema_version ON calls_meta
             WHEN NEW.schema_version=9 BEGIN
                 SELECT RAISE(ABORT,'injected fence retirement failure');
             END;",
        )
        .await?;
        let error = initialize(&db, temp.path()).await.unwrap_err();
        assert!(format!("{error:#}").contains("injected fence retirement failure"));
        assert_eq!(format_version(&db).await?, 8);
        assert!(table_exists(&db, "call_watermarks").await?);
        assert!(!table_exists(&db, "legacy_call_fences").await?);
        assert_eq!(material_snapshot(&db).await?, before);
        assert_eq!(log_snapshot(temp.path()).await?, logs);
        assert_eq!(
            Migrator {
                log_dir: PathBuf::new()
            }
            .get_applied_migrations_read_only(&db)
            .await?
            .len(),
            6,
        );
        db.close().await?;
        inspect_existing(&path).await?;
        let db = connect_fixture(&path).await?;
        preflight(&db).await?;
        db.execute_unprepared("DROP TRIGGER reject_retirement")
            .await?;
        initialize(&db, temp.path()).await?;
        assert_eq!(format_version(&db).await?, CALLS_SCHEMA_VERSION);
        assert_eq!(
            without_summary_identity(&db, material_snapshot(&db).await?).await?,
            without_summary_identity(&db, before).await?
        );
        assert_ne!(stored_summary_hash(&db, "current").await?, current_hash);
        assert_eq!(
            stored_summary_hash(&db, "legacy").await?,
            Some(expected_legacy_summary_hash("legacy")?)
        );
        assert_eq!(log_snapshot(temp.path()).await?, logs);
        db.close().await?;
        let store = CallsStore::prepare(&path).await?;
        assert_eq!(
            store.legacy_session_costs("legacy", 7).await?[0].estimated_costs[0].amount,
            4.5
        );
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn schema_nine_with_missing_retirement_bookkeeping_is_rejected_before_conversion()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        let db = schema_eight_fixture(&path, true).await?;
        Migrator {
            log_dir: temp.path().join(CALL_LOG_DIR_NAME),
        }
        .up(&db, Some(1))
        .await?;
        let before = material_snapshot(&db).await?;
        let logs = log_snapshot(temp.path()).await?;
        db.execute_raw(statement(
            "DELETE FROM seaql_migrations WHERE version=?",
            vec![LegacyCallFences.name().into()],
        ))
        .await?;
        db.close().await?;
        assert!(CallsStore::prepare(&path).await.is_err());
        let db = connect_fixture(&path).await?;
        assert_eq!(format_version(&db).await?, 9);
        assert!(!table_exists(&db, "call_watermarks").await?);
        assert_eq!(material_snapshot(&db).await?, before);
        assert_eq!(log_snapshot(temp.path()).await?, logs);
        db.close().await?;
        Ok(())
    }

    #[test]
    fn legacy_billing_timing_is_adapted_only_at_the_retired_blob_boundary() -> Result<()> {
        let body = serde_json::to_vec(&serde_json::json!({
            "inferenceId": "legacy", "accounting": crate::InferenceAccounting::default(),
            "recordedAt": 10, "timing": {
                "ttftMillis": 5, "decodeMillis": 95, "responseMillis": 100
            },
        }))?;
        assert!(
            serde_json::from_slice::<InferenceBillingRecord>(&body).is_err(),
            "normal runtime decoding still requires an explicit source"
        );
        validate_legacy_billing(&body)?;
        assert!(
            !serde_json::from_slice::<serde_json::Value>(&body)?["timing"]
                .as_object()
                .unwrap()
                .contains_key("firstOutputSource")
        );
        Ok(())
    }

    #[tokio::test]
    async fn published_v5_repairs_foreign_key_and_keeps_summary_without_rebilling_logs()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        seed_legacy_for_test(
            &path,
            "UPDATE calls_meta SET schema_version=5; DROP TABLE model_calls;",
        )
        .await?;
        let db = Database::connect(
            crate::studio::paths::sqlite_file_options(
                &path,
                crate::studio::paths::SqliteFileMode::Create,
                |options| options,
            )
            .await?,
        )
        .await?;
        ensure_schema(&db).await?;
        ensure_columns(&db, "call_usage_summary", &[("content_hash", "TEXT")]).await?;
        db.execute_unprepared(
            "INSERT INTO call_usage_summary(root_thread_id,thread_id,purpose,cost_currency,amount,revision,content_hash)
             VALUES('thread','thread','','USD',3.0,7,'test-summary');",
        ).await?;
        db.close().await?;
        let mut log = CallLog::open(temp.path().join("logs")).await?;
        let record = CallLogRecord {
            version: event::CALL_LOG_RECORD_VERSION,
            kind: "billing".into(),
            thread_id: "thread".into(),
            call_id: "lost-sample".into(),
            status: "committed".into(),
            terminal: true,
            recorded_at: crate::studio::unix_seconds(),
            account_id: Some("provider".into()),
            // 冻结的目录配置模型：性能汇总的顶层身份需要它，发送模型不能替代。
            model_id: Some("model".into()),
            sent_model: Some("model".into()),
            usage: Some(event::CallUsageRecord {
                output_tokens: Some(41),
                ..Default::default()
            }),
            timing: Some(event::CallTimingRecord {
                first_output_source: crate::FirstOutputSource::Incremental,
                ttft_millis: Some(2_700),
                decode_millis: Some(278),
                response_millis: Some(2_978),
            }),
            usage_status: Some(any_agent::usage::UsageStatus::Partial),
            throughput_epoch: event::THROUGHPUT_EPOCH,
            ..Default::default()
        };
        let (line, _) = event::encode_record(&record)?;
        log.append(
            event::record_day(record.recorded_at),
            record.recorded_at,
            &line,
        )
        .await?;
        log.sync_pending().await?;
        drop(log);
        let store = CallsStore::open(&path).await?;
        assert!(!store.statistics_gap());
        assert!(store.recent_performance_samples(10).await?.is_empty());
        // A fresh successful call must also insert into the repaired table.
        let mut next = record;
        next.root_thread_id = Some(next.thread_id.clone());
        next.call_id = "new-sample".into();
        let mut processed = store.subscribe_processed_ticket();
        let ticket = store.admit_billing_record(next)?;
        tokio::time::timeout(
            Duration::from_secs(5),
            processed.wait_for(|done| *done >= ticket),
        )
        .await??;
        assert_eq!(
            store.read_performance_statistics().await?.summary[0].sample_count,
            1
        );
        assert_legacy_costs_not_reclassified(&store, 3.0).await?;
        store.stop_best_effort();
        let reopened = CallsStore::open(&path).await?;
        assert!(!reopened.statistics_gap());
        assert_eq!(
            reopened.read_performance_statistics().await?.summary[0].sample_count,
            1
        );
        assert_legacy_costs_not_reclassified(&reopened, 3.0).await?;
        reopened.stop_best_effort();
        Ok(())
    }

    #[tokio::test]
    async fn legacy_running_tool_arguments_and_review_billing_survive_migration() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        let now = crate::studio::unix_seconds();
        let body = serde_json::to_vec(&any_agent::context::OpaquePayload::text("tool arguments"))?;
        let hash = any_agent::context::content_hash(&body);
        seed_legacy_for_test(&path, &format!("ALTER TABLE tool_calls ADD COLUMN started_at INTEGER;
            INSERT INTO tool_calls(thread_id,call_id,body_ref,started_at) VALUES('thread','tool','{hash}',{now});
            INSERT INTO model_calls(thread_id,call_id,turn_id,attempt_id,revision,admitted_at,started_at,status,terminal,purpose,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,total_tokens,has_unpriced_usage,cost_currency,cost_amount,root_thread_id)
            VALUES('thread','review','turn','review',1,{now},{now},'committed',1,'review',10,5,2,1,3,15,1,'USD',4.0,'thread');")).await?;
        tokio::fs::create_dir_all(temp.path().join("blobs")).await?;
        tokio::fs::write(
            temp.path()
                .join("blobs")
                .join(hash.strip_prefix("sha256:").unwrap()),
            body,
        )
        .await?;
        let store = CallsStore::open(&path).await?;
        let usage = store.legacy_auxiliary_usage("thread").await?;
        assert_eq!(
            usage.totals,
            any_agent::usage::UsageTotals {
                inference_count: 1,
                prompt_tokens: 10,
                completion_tokens: 5,
                cached_prompt_tokens: 2,
                cache_write_tokens: 1,
                reasoning_tokens: 3,
                total_tokens: 15,
            }
        );
        assert!(usage.cache.incomplete);
        assert!(usage.diagnostics.legacy_unknown);
        assert!(usage.diagnostics.legacy_incomplete);
        assert!(usage.pricing.standard.incomplete && usage.pricing.actual.incomplete);
        assert_eq!(
            usage.diagnostics.incomplete_calls, 0,
            "legacy flags do not prove per-call diagnostic counts"
        );
        assert_eq!(
            usage.cache.sample_count, 0,
            "legacy totals do not prove cache sample counts"
        );
        assert_legacy_costs_not_reclassified(&store, 4.0).await?;
        // 旧结构的调用只进入原始日志；它没有当前口径的计时事实，因此不产生速度样本。
        assert!(store.recent_performance_samples(100).await?.is_empty());
        let rows = store
            .writer
            .db
            .query_all_raw(statement("SELECT call_id FROM call_log_index", vec![]))
            .await?;
        assert_eq!(rows.len(), 2);
        store.stop_best_effort();
        let reopened = CallsStore::open(&path).await?;
        assert_eq!(reopened.legacy_auxiliary_usage("thread").await?, usage);
        assert!(reopened.recent_performance_samples(100).await?.is_empty());
        reopened.stop_best_effort();
        Ok(())
    }

    #[tokio::test]
    async fn legacy_body_missing_preserves_source_then_retries_and_reclaims_orphans() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        let attempt = AttemptUpdate {
            request_metadata: None,
            usage_binding: None,
            tool_projection: None,
            turn_id: "turn".into(),
            attempt_id: "call".into(),
            retry_of: None,
            input_revision: 7,
            tools: Default::default(),
            outcome: AttemptOutcome::Running,
            input_estimate: None,
        };
        let body = serde_json::to_vec(&attempt)?;
        let hash = any_agent::context::content_hash(&body);
        let now = crate::studio::unix_seconds();
        seed_legacy_for_test(&path, &format!("INSERT INTO model_calls(thread_id,call_id,turn_id,attempt_id,revision,admitted_at,started_at,status,terminal,body_ref) VALUES('thread','call','turn','call',1,{now},{now},'running',0,'{hash}');")).await?;
        assert!(CallsStore::open(&path).await.is_err());
        let db = Database::connect(
            crate::studio::paths::sqlite_file_options(
                &path,
                crate::studio::paths::SqliteFileMode::Create,
                |options| options,
            )
            .await?,
        )
        .await?;
        assert!(table_exists(&db, "model_calls").await?);
        assert_eq!(
            db.query_one_raw(statement("SELECT schema_version FROM calls_meta", vec![]))
                .await?
                .unwrap()
                .try_get::<i64>("", "schema_version")?,
            3
        );
        tokio::fs::create_dir_all(temp.path().join("blobs")).await?;
        tokio::fs::write(
            temp.path()
                .join("blobs")
                .join(hash.strip_prefix("sha256:").unwrap()),
            body,
        )
        .await?;
        tokio::fs::write(temp.path().join("blobs/unregistered-orphan"), b"orphan").await?;
        let store = CallsStore::open(&path).await?;
        assert!(!table_exists(&db, "model_calls").await?);
        assert!(!tokio::fs::try_exists(temp.path().join("blobs")).await?);
        let row = db
            .query_one_raw(statement(
                "SELECT segment,offset,length FROM call_log_index WHERE call_id='call'",
                vec![],
            ))
            .await?
            .unwrap();
        let text = tokio::fs::read_to_string(
            temp.path()
                .join("logs")
                .join(row.try_get::<String>("", "segment")?),
        )
        .await?;
        let record = event::decode_record(text.trim_end())?;
        assert_eq!(record.input_revision, Some(7));
        assert!(record.diagnostic.is_some());
        db.execute_unprepared("DELETE FROM call_log_index").await?;
        store.stop_best_effort();
        let reopened = CallsStore::open(&path).await?;
        assert!(
            db.query_one_raw(statement(
                "SELECT call_id FROM call_log_index WHERE call_id='call'",
                vec![]
            ))
            .await?
            .is_some()
        );
        reopened.stop_best_effort();
        Ok(())
    }
    #[tokio::test]
    async fn durable_export_rebuilds_its_index_before_retry_without_duplicate_logs_or_costs()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        let now = crate::studio::unix_seconds();
        seed_legacy_for_test(&path, &format!("INSERT INTO model_calls(thread_id,call_id,turn_id,attempt_id,root_thread_id,revision,admitted_at,started_at,status,terminal,cost_currency,cost_amount) VALUES('thread','call','turn','call','thread',1,{now},{now},'committed',1,'USD',3.5)")).await?;
        let db = Database::connect(
            crate::studio::paths::sqlite_file_options(
                &path,
                crate::studio::paths::SqliteFileMode::ReadWrite,
                |options| options,
            )
            .await?,
        )
        .await?;
        ensure_schema(&db).await?;
        db.execute_unprepared("CREATE TRIGGER reject_export_index BEFORE INSERT ON call_log_index BEGIN SELECT RAISE(ABORT,'injected export index failure'); END").await?;
        db.close().await?;
        let error = match CallsStore::prepare(&path).await {
            Ok(_) => anyhow::bail!("injected index failure was ignored"),
            Err(error) => error,
        };
        assert!(format!("{error:#}").contains("m20261026_000003_calls_export_log"));
        let db = Database::connect(
            crate::studio::paths::sqlite_file_options(
                &path,
                crate::studio::paths::SqliteFileMode::ReadWrite,
                |options| options,
            )
            .await?,
        )
        .await?;
        assert!(table_exists(&db, "model_calls").await?);
        assert_eq!(
            db.query_all_raw(statement("SELECT call_id FROM call_log_index", vec![]))
                .await?
                .len(),
            0
        );
        assert!(db.query_one_raw(statement("SELECT version FROM seaql_migrations WHERE version='m20261026_000003_calls_export_log'", vec![])).await?.is_none());
        db.execute_unprepared("DROP TRIGGER reject_export_index")
            .await?;
        db.close().await?;
        for _ in 0..2 {
            let store = CallsStore::prepare(&path).await?;
            assert_legacy_costs_not_reclassified(&store, 3.5).await?;
            assert_eq!(
                store
                    .writer
                    .db
                    .query_all_raw(statement("SELECT call_id FROM call_log_index", vec![]))
                    .await?
                    .len(),
                1
            );
            assert!(!table_exists(&store.writer.db, "model_calls").await?);
            store.close().await?;
        }
        let mut entries = tokio::fs::read_dir(temp.path().join("logs")).await?;
        let mut lines = 0;
        while let Some(entry) = entries.next_entry().await? {
            if entry.path().extension().is_some_and(|ext| ext == "jsonl") {
                lines += tokio::fs::read_to_string(entry.path())
                    .await?
                    .lines()
                    .count();
            }
        }
        assert_eq!(
            lines, 1,
            "the durable append must be recovered rather than duplicated"
        );
        Ok(())
    }
}
