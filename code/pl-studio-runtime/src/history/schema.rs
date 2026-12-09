use std::{path::Path, time::Duration};

use sea_orm::{
    ConnectionTrait, Database, DatabaseConnection, SqliteTransactionMode, TransactionOptions,
    TransactionTrait,
};
use sea_orm_migration::{DbErr, MigrationName, MigrationTrait, MigratorTraitSelf, SchemaManager};

use super::{HistoryError, Result, db::statement};

pub(super) const MIGRATION_V25: &str = "m20261116_000001_append_only_history";
pub(super) const MIGRATION_V26: &str = "m20261119_000026_atomic_event_history";
pub(super) const MIGRATION_V27: &str = "m20261125_000027_boundary_role_and_sparse_indexes";
pub(super) const MIGRATION_V28: &str = "m20261126_000028_resource_references";
pub(super) const MIGRATION_V29: &str = "m20261206_000029_resource_uuid";

fn known_legacy_versions() -> &'static std::collections::BTreeSet<String> {
    static VERSIONS: std::sync::OnceLock<std::collections::BTreeSet<String>> =
        std::sync::OnceLock::new();
    VERSIONS.get_or_init(|| {
        let mut versions: std::collections::BTreeSet<String> = FROZEN_V24_MIGRATION_NAMES
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        versions.insert(MIGRATION_V25.to_owned());
        versions.insert(MIGRATION_V26.to_owned());
        versions.insert(MIGRATION_V27.to_owned());
        versions.insert(MIGRATION_V28.to_owned());
        versions
    })
}

/// Names already recorded in `seaql_migrations` for a frozen v1..v24 history
/// that was previously upgraded into v27/v28/v29.
const FROZEN_V24_MIGRATION_NAMES: &[&str] = &[
    "m20261026_000001_history_schema",
    "m20261026_000002_history_input_presentation",
    "m20261026_000003_history_input_bindings",
    "m20261026_000004_history_context_sources",
    "m20261026_000005_history_tool_answers",
    "m20261026_000006_history_checkpoint_v5",
    "m20261027_000001_history_retire_ordinals",
    "m20261028_000001_history_metering_facts",
    "m20261027_000002_history_producer_payloads",
    "m20261027_000003_history_review_receipt",
    "m20261027_000004_history_atomic_timeline",
    "m20261028_000002_history_combined_content",
    "m20261029_000001_history_demand_conversation",
    "m20261101_000010_history_model_route_head",
    "m20261102_000001_history_atom_metadata",
    "m20261107_000001_history_member_read_metadata",
    "m20261104_000001_history_background_results",
    "m20261103_000001_history_timeline_items",
    "m20261108_000001_history_timeline_thinking_summary",
    "m20261108_000001_history_source_classification",
    "m20261109_000001_history_timeline_background_tail",
    "m20261109_000001_history_completion_boundary",
    "m20261110_000001_history_immutable_completion_runs",
    "m20261109_000001_display_snapshots",
    "m20261111_000001_display_observations",
    "m20261112_000001_history_tool_work",
    "m20261112_000001_visible_tail_workgroups",
    "m20261113_000001_work_snapshots",
    "m20261113_000002_display_block_order",
    "m20261114_000001_execution_facts",
    "m20261027_000004_history_project_kind",
    "m20261026_000007_history_model_access",
    "m20261026_000007a_history_workspace_receipt",
    "m20261026_000007b_history_bot_root_relocation",
    "m20261026_000008_history_execution_identity",
];

/// Initializes an empty DB directly into Schema 29.
struct FreshSchema29Migration {
    thread_id: String,
    database_id: String,
}

impl MigrationName for FreshSchema29Migration {
    fn name(&self) -> &str {
        MIGRATION_V29
    }
}

#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for FreshSchema29Migration {
    fn use_transaction(&self) -> Option<bool> {
        Some(false)
    }

    async fn up(&self, manager: &SchemaManager) -> std::result::Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared(include_str!("schema.sql")).await?;
        db.execute_raw(statement(
            "INSERT INTO history_store_meta(singleton,schema_version,database_id,thread_id) VALUES(1,29,?,?)",
            vec![self.database_id.clone().into(), self.thread_id.clone().into()],
        ))
        .await?;
        Ok(())
    }
}

struct Migrator {
    thread_id: String,
}

impl MigratorTraitSelf for Migrator {
    fn migrations(&self) -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(FreshSchema29Migration {
            thread_id: self.thread_id.clone(),
            database_id: uuid::Uuid::new_v4().to_string(),
        })]
    }
}

pub(super) async fn connect(
    path: &Path,
    read_only: bool,
    create: bool,
) -> Result<DatabaseConnection> {
    use crate::studio::paths::{SqliteFileMode, sqlite_file_options};
    use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
    let mode = if read_only {
        SqliteFileMode::ReadOnly
    } else if create {
        SqliteFileMode::Create
    } else {
        SqliteFileMode::ReadWrite
    };
    let mut options = sqlite_file_options(path, mode, move |options| {
        let options = options
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        if read_only {
            options
        } else {
            options
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal)
        }
    })
    .await?;
    options
        .max_connections(if read_only { 4 } else { 1 })
        .min_connections(u32::from(!read_only))
        .connect_lazy(read_only)
        .sqlx_logging(false);
    Ok(Database::connect(options).await?)
}

pub(super) async fn is_empty(db: &impl ConnectionTrait) -> Result<bool> {
    Ok(db
        .query_one_raw(statement(
            "SELECT 1 FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' LIMIT 1",
            vec![],
        ))
        .await?
        .is_none())
}

pub(super) async fn initialize(db: &DatabaseConnection, thread_id: &str) -> Result<()> {
    let migrator = Migrator {
        thread_id: thread_id.into(),
    };
    let tx = db
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    migrator.up(&tx, None).await?;
    match tx.commit().await {
        Ok(()) => Ok(()),
        Err(commit_error) => match require_current(db, thread_id).await {
            Ok(_) => Ok(()),
            Err(_) => Err(commit_error.into()),
        },
    }
}

pub(super) async fn require_current(
    db: &DatabaseConnection,
    thread_id: &str,
) -> Result<(String, u64)> {
    identity(db, thread_id, super::HISTORY_SCHEMA_VERSION, MIGRATION_V29).await
}

pub(super) async fn migration_identity_v28(
    db: &DatabaseConnection,
    thread_id: &str,
) -> Result<(String, u64)> {
    identity(db, thread_id, 28, MIGRATION_V28).await
}

pub(super) async fn migration_identity_v27(
    db: &DatabaseConnection,
    thread_id: &str,
) -> Result<(String, u64)> {
    identity(db, thread_id, 27, MIGRATION_V27).await
}

async fn identity(
    db: &DatabaseConnection,
    thread_id: &str,
    expected: u32,
    required_migration: &str,
) -> Result<(String, u64)> {
    let legacy = expected == 27;
    let tx = db.begin().await?;
    let row = tx
        .query_one_raw(statement(
            "SELECT schema_version,database_id,thread_id FROM history_store_meta WHERE singleton=1",
            vec![],
        ))
        .await?
        .ok_or_else(|| HistoryError::Integrity("history identity is missing".into()))?;
    let version: i64 = row.try_get("", "schema_version")?;
    if row.try_get::<String>("", "thread_id")? == thread_id
        && !legacy
        && version < i64::from(expected)
        && matches!(version, 25..=28)
    {
        return Err(HistoryError::Integrity(format!(
            "history schema {version} requires explicit maintenance to reach schema {expected}"
        )));
    }
    if version != i64::from(expected) || row.try_get::<String>("", "thread_id")? != thread_id {
        return Err(HistoryError::Integrity(
            "history schema or Thread identity differs".into(),
        ));
    }
    let mut objects = Vec::new();
    for object in tx
        .query_all_raw(statement(
            "SELECT type,name FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
            vec![],
        ))
        .await?
    {
        let kind: String = object.try_get("", "type")?;
        let name: String = object.try_get("", "name")?;
        if kind == "table"
            && !["history_store_meta", "history_events", "seaql_migrations"]
                .contains(&name.as_str())
            && !(legacy && matches!(name.as_str(), "history_bodies" | "history_body_chunks"))
        {
            return Err(HistoryError::Integrity(format!(
                "unexpected table in schema {expected} history: {name}"
            )));
        }
        objects.push((kind, name));
    }
    let database_id: String = row.try_get("", "database_id")?;
    if database_id.is_empty() {
        return Err(HistoryError::Integrity(
            "invalid history database identity".into(),
        ));
    }
    let migration = tx
        .query_all_raw(statement("SELECT version FROM seaql_migrations", vec![]))
        .await?;
    let mut found = false;
    for row in &migration {
        let version: String = row.try_get("", "version")?;
        if version != required_migration && !known_legacy_versions().contains(&version) {
            return Err(HistoryError::Integrity(format!(
                "unknown history migration {version}"
            )));
        }
        if version == required_migration {
            found = true;
        }
    }
    if !found {
        return Err(HistoryError::Integrity(
            "unsupported history migration state".into(),
        ));
    }
    for (kind, names) in [
        (
            "table",
            if legacy {
                &["history_events", "history_bodies", "history_body_chunks"][..]
            } else {
                &["history_events"][..]
            },
        ),
        (
            "trigger",
            &["history_events_no_update", "history_events_no_delete"][..],
        ),
        (
            "index",
            &[
                "idx_events_boundaries",
                "idx_events_work",
                "history_one_anchor",
                "history_row_head",
                "history_business_anchors",
                "idx_events_entity",
                "idx_events_turn",
                "idx_events_source",
                "idx_events_call",
                "idx_events_originals_all",
                "idx_events_originals_parent",
                "idx_events_originals_text",
            ][..],
        ),
    ] {
        for name in names {
            if !objects
                .iter()
                .any(|(known_kind, known_name)| known_kind == kind && known_name.as_str() == *name)
            {
                return Err(HistoryError::Integrity(format!(
                    "history {kind} {name} is missing"
                )));
            }
        }
    }
    let max = tx
        .query_one_raw(statement(
            "SELECT COALESCE(MAX(seq),0) AS seq FROM history_events",
            vec![],
        ))
        .await?
        .ok_or_else(|| HistoryError::Integrity("history sequence is unavailable".into()))?;
    let head = u64::try_from(max.try_get::<i64>("", "seq")?)
        .map_err(|_| HistoryError::Integrity("negative history sequence".into()))?;
    tx.commit().await?;
    Ok((database_id, head))
}
