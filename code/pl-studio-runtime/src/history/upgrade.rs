//! Explicit history upgrades and maintenance from Schema 27/28 through current Schema 29.
//!
//! The upgrade entry holds the history writer lease and publishes a logical backup before
//! transforming the database in an Immediate transaction. Pre-Schema 27 databases are rejected
//! fail-closed with all original files preserved.

pub(super) mod legacy_bodies;
mod provider_failure;
#[cfg(test)]
pub(crate) use schema26_manifest::tests::seed_schema27_run;
pub(super) mod schema26_manifest;

mod v27_to_v29;
mod v28_to_v29;

use super::{HistoryError, Result, db::statement, schema, writer_lease::WriterLease};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

const BACKUP_ROOT_SCHEMA27: &str = "migration-backups/history-27-maintenance-2";
const SCHEMA27_BACKUP_NAME: &str = "history.v27.sqlite";
const PENDING_REPORT_FILE: &str = "pending-upgrade-report.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpgradeReport {
    pub operation_id: String,
    pub thread_id: String,
    pub database_id: String,
    pub status: UpgradeStatus,
    pub backup: Option<PathBuf>,
    pub current_original_backup: Option<PathBuf>,
    pub source_table_rows: BTreeMap<String, u64>,
    pub imported_categories: BTreeMap<String, u64>,
    pub backup_only_categories: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpgradeStatus {
    Upgraded,
    AlreadyCurrent,
}

#[derive(Debug, PartialEq, Eq)]
enum SourceFormat {
    Schema27,
    Schema28,
    Schema29,
}

/// File operations used to publish validated migration artifacts.
#[derive(Clone, Copy)]
struct UpgradeFiles {
    move_owned_path: fn(&Path, &Path) -> io::Result<()>,
}

impl UpgradeFiles {
    const DISK: Self = Self {
        move_owned_path: pl_tool::workspace::move_owned_path,
    };
}

struct PendingReport<'a> {
    path: &'a Path,
    backup_name: &'static str,
}

pub(crate) enum HistoryMaintenance {
    Current,
    PendingReport,
    Upgrade,
}

/// Checks format, identity and the original recovery markers while admission is held.
pub(crate) async fn history_maintenance(
    path: &Path,
    thread_id: &str,
    session_dir: &Path,
) -> Result<HistoryMaintenance> {
    let read = schema::connect(path, true, false).await?;
    let required = match classify_source(&read).await? {
        SourceFormat::Schema27 => {
            schema::migration_identity_v27(&read, thread_id).await?;
            true
        }
        SourceFormat::Schema28 => {
            schema::migration_identity_v28(&read, thread_id).await?;
            true
        }
        SourceFormat::Schema29 => {
            schema::require_current(&read, thread_id).await?;
            false
        }
    };
    read.close().await?;
    if required {
        return Ok(HistoryMaintenance::Upgrade);
    }
    if has_pending_history_report(session_dir)? {
        Ok(HistoryMaintenance::PendingReport)
    } else {
        Ok(HistoryMaintenance::Current)
    }
}

fn has_pending_history_report(session_dir: &Path) -> Result<bool> {
    for directory in [
        BACKUP_ROOT_SCHEMA27,
        v27_to_v29::BACKUP_ROOT,
        v28_to_v29::BACKUP_ROOT,
    ] {
        if session_dir
            .join(directory)
            .join(PENDING_REPORT_FILE)
            .try_exists()?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
pub(crate) async fn requires_history_upgrade(
    path: &Path,
    thread_id: &str,
    session_dir: &Path,
) -> Result<bool> {
    Ok(matches!(
        history_maintenance(path, thread_id, session_dir).await?,
        HistoryMaintenance::Upgrade
    ))
}

/// Maintains saved History before an isolated owner opens it. A missing or
/// uninitialized database remains the writer's responsibility.
pub(crate) async fn prepare_isolated_history(
    path: &Path,
    thread_id: &str,
    session_dir: &Path,
) -> Result<()> {
    if !preserved_file_exists(path)? {
        return Ok(());
    }
    let read = schema::connect(path, true, false).await?;
    let empty = schema::is_empty(&read).await?;
    read.close().await?;
    if !empty {
        upgrade_history(path, thread_id, session_dir).await?;
    }
    Ok(())
}

pub async fn upgrade_history(
    history_path: impl AsRef<Path>,
    thread_id: &str,
    session_dir: impl AsRef<Path>,
) -> Result<UpgradeReport> {
    upgrade_history_with_files(
        history_path.as_ref(),
        thread_id,
        session_dir.as_ref(),
        UpgradeFiles::DISK,
    )
    .await
}

async fn upgrade_history_with_files(
    history_path: &Path,
    thread_id: &str,
    session_dir: &Path,
    files: UpgradeFiles,
) -> Result<UpgradeReport> {
    if thread_id.is_empty() {
        return Err(HistoryError::InvalidEvent(
            "Thread identity is empty".into(),
        ));
    }
    if !preserved_file_exists(history_path)? {
        return Err(HistoryError::NotFound(history_path.display().to_string()));
    }
    let read = schema::connect(history_path, true, false).await?;
    let format = classify_source(&read).await?;
    if format == SourceFormat::Schema29 && !has_pending_history_report(session_dir)? {
        let (database_id, _) = schema::require_current(&read, thread_id).await?;
        read.close().await?;
        return Ok(UpgradeReport {
            operation_id: "already-schema-29".into(),
            thread_id: thread_id.to_owned(),
            database_id,
            status: UpgradeStatus::AlreadyCurrent,
            backup: None,
            current_original_backup: None,
            source_table_rows: BTreeMap::new(),
            imported_categories: BTreeMap::new(),
            backup_only_categories: BTreeMap::new(),
        });
    }
    read.close().await?;
    if format == SourceFormat::Schema29 {
        let step27_path = session_dir
            .join(v27_to_v29::BACKUP_ROOT)
            .join(PENDING_REPORT_FILE);
        if step27_path.try_exists()? {
            return v27_to_v29::upgrade(history_path, session_dir, thread_id, files).await;
        }
        return v28_to_v29::upgrade(history_path, session_dir, thread_id, files).await;
    }
    if format == SourceFormat::Schema28 {
        v27_to_v29::upgrade(history_path, session_dir, thread_id, files).await?;
        return v28_to_v29::upgrade(history_path, session_dir, thread_id, files).await;
    }
    // Schema 27: ensure manifest revision >= 2 before running v27 -> v29.
    let _lease = WriterLease::acquire(history_path)?;
    let read = schema::connect(history_path, true, false).await?;
    let (database_id, _) = schema::migration_identity_v27(&read, thread_id).await?;
    let repair_needed = schema26_manifest::repair_needed(&read).await?;
    read.close().await?;
    let pending_maintenance_path = session_dir
        .join(BACKUP_ROOT_SCHEMA27)
        .join(PENDING_REPORT_FILE);
    let pending_maintenance = PendingReport {
        path: &pending_maintenance_path,
        backup_name: SCHEMA27_BACKUP_NAME,
    };
    let maintenance = if repair_needed {
        Some(
            upgrade_schema27_revision(
                history_path,
                session_dir,
                thread_id,
                &database_id,
                pending_maintenance,
                files,
            )
            .await?,
        )
    } else if pending_maintenance.path.try_exists()? {
        Some(complete_pending_report(
            pending_maintenance.path,
            thread_id,
            &database_id,
            pending_maintenance.backup_name,
            files,
        )?)
    } else {
        None
    };
    drop(_lease);
    let current = v27_to_v29::upgrade(history_path, session_dir, thread_id, files).await?;
    Ok(maintenance
        .filter(|m| m.status == UpgradeStatus::Upgraded)
        .unwrap_or(current))
}

async fn history_table_rows(db: &impl ConnectionTrait) -> Result<BTreeMap<String, u64>> {
    count_history_table_rows(
        db,
        &["history_events", "history_bodies", "history_body_chunks"],
    )
    .await
}

async fn count_history_table_rows(
    db: &impl ConnectionTrait,
    tables: &[&str],
) -> Result<BTreeMap<String, u64>> {
    let mut counts = BTreeMap::new();
    for &table in tables {
        let row = db
            .query_one_raw(statement(
                &format!("SELECT COUNT(*) AS c FROM {table}"),
                vec![],
            ))
            .await?
            .ok_or_else(|| HistoryError::Integrity(format!("failed counting {table}")))?;
        counts.insert(table.into(), db_u64(row.try_get::<i64>("", "c")?, table)?);
    }
    Ok(counts)
}

async fn classify_source(db: &DatabaseConnection) -> Result<SourceFormat> {
    let old = table_exists(db, "history_meta").await?;
    let new = table_exists(db, "history_store_meta").await?;
    match (old, new) {
        (true, false) => {
            let row = db
                .query_one_raw(statement(
                    "SELECT schema_version FROM history_meta WHERE id=1",
                    vec![],
                ))
                .await?
                .ok_or_else(|| {
                    HistoryError::Integrity("legacy history identity is missing".into())
                })?;
            let version: i64 = row.try_get_by_index(0)?;
            Err(HistoryError::Integrity(format!(
                "history schema {version} requires upgrading through an earlier release; original files preserved"
            )))
        }
        (false, true) => {
            let row = db
                .query_one_raw(statement(
                    "SELECT schema_version FROM history_store_meta WHERE singleton=1",
                    vec![],
                ))
                .await?
                .ok_or_else(|| {
                    HistoryError::Integrity("history_store_meta identity is missing".into())
                })?;
            match row.try_get_by_index::<i64>(0)? {
                27 => Ok(SourceFormat::Schema27),
                28 => Ok(SourceFormat::Schema28),
                29 => Ok(SourceFormat::Schema29),
                other if (25..=26).contains(&other) => Err(HistoryError::Integrity(format!(
                    "history schema {other} requires upgrading through an earlier release; original files preserved"
                ))),
                other => Err(HistoryError::Integrity(format!(
                    "unsupported history schema version {other}"
                ))),
            }
        }
        (true, true) => Err(HistoryError::Integrity(
            "database contains both legacy and current identity tables".into(),
        )),
        (false, false) => Err(HistoryError::Integrity(
            "database has no recognizable history identity table".into(),
        )),
    }
}

async fn table_exists(db: &DatabaseConnection, table: &str) -> Result<bool> {
    Ok(db
        .query_one_raw(statement(
            "SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?",
            vec![table.into()],
        ))
        .await?
        .is_some())
}

fn db_u64(value: i64, field: &str) -> Result<u64> {
    u64::try_from(value)
        .map_err(|_| HistoryError::Integrity(format!("negative database integer for {field}")))
}

fn prepare_directory(anchor: &Path, target: &Path) -> Result<()> {
    if !target.starts_with(anchor) {
        return Err(HistoryError::Integrity(
            "upgrade directory escapes its session".into(),
        ));
    }
    std::fs::create_dir_all(target)?;
    #[cfg(unix)]
    {
        let mut current = target;
        loop {
            let handle = File::open(current)?;
            handle.sync_all()?;
            if current == anchor {
                break;
            }
            current = current.parent().ok_or_else(|| {
                HistoryError::Integrity("upgrade directory has no session parent".into())
            })?;
        }
    }
    Ok(())
}

async fn vacuum_backup_candidate(
    history_path: &Path,
    operation_dir: &Path,
    version: i64,
) -> Result<PathBuf> {
    let db = schema::connect(history_path, true, false).await?;
    db.execute_raw(statement("PRAGMA synchronous=FULL", Vec::new()))
        .await?;
    let temporary = std::fs::canonicalize(operation_dir)?.join(format!(
        ".history-v{version}-{}.sqlite",
        uuid::Uuid::new_v4().simple()
    ));
    let temporary_sql = temporary
        .to_str()
        .ok_or_else(|| HistoryError::Storage(anyhow::anyhow!("backup path is not valid UTF-8")))?;
    db.execute_raw(statement(
        "VACUUM INTO ?",
        vec![temporary_sql.to_owned().into()],
    ))
    .await?;
    db.close().await?;
    Ok(temporary)
}

fn publish_backup(temporary: &Path, target: &Path, files: UpgradeFiles) -> Result<()> {
    File::options().write(true).open(temporary)?.sync_all()?;
    (files.move_owned_path)(temporary, target)?;
    sync_parent(target)
}

async fn quick_check(db: &DatabaseConnection) -> Result<()> {
    for row in db
        .query_all_raw(statement("PRAGMA quick_check", Vec::new()))
        .await?
    {
        if row.try_get_by_index::<String>(0)? != "ok" {
            return Err(HistoryError::Integrity(
                "history backup integrity check failed".into(),
            ));
        }
    }
    Ok(())
}

fn backup_exact_bytes(target: &Path, bytes: &[u8], files: UpgradeFiles) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| HistoryError::Storage(anyhow::anyhow!("backup has no parent")))?;
    let parent = std::fs::canonicalize(parent)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".upgrade-copy-")
        .tempfile_in(&parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    let (file, temporary_path) = temporary.keep().map_err(|error| error.error)?;
    drop(file);
    (files.move_owned_path)(&temporary_path, target)?;
    sync_parent(target)?;
    Ok(())
}

fn stage_pending_report(
    pending_report: &Path,
    report: &UpgradeReport,
    files: UpgradeFiles,
) -> Result<()> {
    if pending_report.try_exists()? {
        return Err(HistoryError::Conflict(
            "another history upgrade report is already pending".into(),
        ));
    }
    let target = report_operation_dir(pending_report, report)?.join("upgrade-report.json");
    if target.try_exists()? {
        return Err(HistoryError::Conflict(
            "the history upgrade report already exists".into(),
        ));
    }
    let bytes = serde_json::to_vec_pretty(report)?;
    backup_exact_bytes(pending_report, &bytes, files)
}

async fn upgrade_schema27_revision(
    history_path: &Path,
    session_dir: &Path,
    thread_id: &str,
    database_id: &str,
    pending: PendingReport<'_>,
    files: UpgradeFiles,
) -> Result<UpgradeReport> {
    discard_rolled_back_pending_report(&pending, thread_id, database_id, files)?;
    let operation_id = uuid::Uuid::new_v4().to_string();
    let operation_dir = session_dir.join(BACKUP_ROOT_SCHEMA27).join(&operation_id);
    prepare_directory(session_dir, &operation_dir)?;

    let temporary = vacuum_backup_candidate(history_path, &operation_dir, 27).await?;
    let backup = schema::connect(&temporary, true, false).await?;
    let (backup_id, _) = schema::migration_identity_v27(&backup, thread_id).await?;
    if backup_id != database_id || !schema26_manifest::repair_needed(&backup).await? {
        return Err(HistoryError::Integrity(
            "schema 27 maintenance backup identity or revision differs".into(),
        ));
    }
    quick_check(&backup).await?;
    let source_table_rows = history_table_rows(&backup).await?;
    backup.close().await?;
    let backup_path = operation_dir.join(pending.backup_name);
    publish_backup(&temporary, &backup_path, files)?;

    let writer = schema::connect(history_path, false, false).await?;
    let repaired = schema26_manifest::repair(&writer, database_id, |rewritten| {
        stage_pending_report(
            pending.path,
            &UpgradeReport {
                operation_id,
                thread_id: thread_id.into(),
                database_id: database_id.into(),
                status: UpgradeStatus::Upgraded,
                backup: Some(backup_path),
                current_original_backup: None,
                source_table_rows,
                imported_categories: BTreeMap::from([(
                    "turn_payloads_rewritten".into(),
                    rewritten,
                )]),
                backup_only_categories: BTreeMap::new(),
            },
            files,
        )
    })
    .await;
    let closed = writer.close().await;
    repaired?;
    closed?;
    complete_pending_report(
        pending.path,
        thread_id,
        database_id,
        pending.backup_name,
        files,
    )
}

fn complete_schema27_entry(
    pending: PendingReport<'_>,
    thread_id: &str,
    database_id: String,
    files: UpgradeFiles,
) -> Result<UpgradeReport> {
    if !pending.path.try_exists()? {
        return Ok(UpgradeReport {
            operation_id: "already-schema-27".into(),
            thread_id: thread_id.to_owned(),
            database_id,
            status: UpgradeStatus::AlreadyCurrent,
            backup: None,
            current_original_backup: None,
            source_table_rows: BTreeMap::new(),
            imported_categories: BTreeMap::new(),
            backup_only_categories: BTreeMap::new(),
        });
    }
    let mut report = complete_pending_report(
        pending.path,
        thread_id,
        &database_id,
        pending.backup_name,
        files,
    )?;
    report.status = UpgradeStatus::AlreadyCurrent;
    Ok(report)
}

fn report_operation_dir(pending_report: &Path, report: &UpgradeReport) -> Result<PathBuf> {
    let operation_id = uuid::Uuid::parse_str(&report.operation_id).map_err(|error| {
        HistoryError::Integrity(format!("pending upgrade operation is invalid: {error}"))
    })?;
    if operation_id.get_version_num() != 4 || operation_id.to_string() != report.operation_id {
        return Err(HistoryError::Integrity(
            "pending upgrade operation is not a canonical version 4 UUID".into(),
        ));
    }
    Ok(pending_report
        .parent()
        .ok_or_else(|| HistoryError::Integrity("pending upgrade report has no parent".into()))?
        .join(&report.operation_id))
}

fn preserved_file_exists(path: &Path) -> Result<bool> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn complete_pending_report(
    pending_report: &Path,
    thread_id: &str,
    database_id: &str,
    expected_backup_name: &str,
    files: UpgradeFiles,
) -> Result<UpgradeReport> {
    let bytes = std::fs::read(pending_report)?;
    let report: UpgradeReport = serde_json::from_slice(&bytes)?;
    let operation_dir = report_operation_dir(pending_report, &report)?;
    let expected_backup = operation_dir.join(expected_backup_name);
    let expected_current_backup = operation_dir.join("current.original.json");
    let current_backup_matches = match &report.current_original_backup {
        None => true,
        Some(path) => path == &expected_current_backup,
    };
    if report.thread_id != thread_id
        || report.database_id != database_id
        || report.status != UpgradeStatus::Upgraded
        || report.backup.as_ref() != Some(&expected_backup)
        || !current_backup_matches
    {
        return Err(HistoryError::Conflict(
            "pending history upgrade report does not match this history".into(),
        ));
    }
    if !preserved_file_exists(&expected_backup)?
        || match &report.current_original_backup {
            Some(path) => !preserved_file_exists(path)?,
            None => false,
        }
    {
        return Err(HistoryError::Integrity(
            "pending history upgrade report is missing its preserved inputs".into(),
        ));
    }
    let target = operation_dir.join("upgrade-report.json");
    if target.try_exists()? {
        let existing = std::fs::read(&target)?;
        if existing != bytes {
            return Err(HistoryError::Conflict(
                "the history upgrade report conflicts with its pending copy".into(),
            ));
        }
    } else {
        backup_exact_bytes(&target, &bytes, files)?;
    }
    std::fs::remove_file(pending_report)?;
    sync_parent(pending_report)?;
    Ok(report)
}

fn discard_rolled_back_pending_report(
    pending: &PendingReport<'_>,
    thread_id: &str,
    database_id: &str,
    files: UpgradeFiles,
) -> Result<()> {
    let pending_report = pending.path;
    if !pending_report.try_exists()? {
        return Ok(());
    }
    let bytes = std::fs::read(pending_report)?;
    let report: UpgradeReport = serde_json::from_slice(&bytes)?;
    if report.thread_id != thread_id
        || report.database_id != database_id
        || report.status != UpgradeStatus::Upgraded
    {
        return Err(HistoryError::Conflict(
            "rolled-back history upgrade report does not match this history".into(),
        ));
    }
    let operation_dir = report_operation_dir(pending_report, &report)?;
    let expected_backup = operation_dir.join(pending.backup_name);
    let expected_current_backup = operation_dir.join("current.original.json");
    let current_backup_matches = match &report.current_original_backup {
        None => true,
        Some(path) => path == &expected_current_backup,
    };
    if report.backup.as_ref() != Some(&expected_backup)
        || !current_backup_matches
        || !preserved_file_exists(&expected_backup)?
        || match &report.current_original_backup {
            Some(path) => !preserved_file_exists(path)?,
            None => false,
        }
        || operation_dir.join("upgrade-report.json").try_exists()?
    {
        return Err(HistoryError::Conflict(
            "rolled-back history upgrade report has conflicting artifacts".into(),
        ));
    }
    let uncommitted = operation_dir.join("uncommitted-report.json");
    if uncommitted.try_exists()? {
        if std::fs::read(&uncommitted)? != bytes {
            return Err(HistoryError::Conflict(
                "rolled-back upgrade report conflicts with its preserved copy".into(),
            ));
        }
    } else {
        backup_exact_bytes(&uncommitted, &bytes, files)?;
    }
    std::fs::remove_file(pending_report)?;
    sync_parent(pending_report)?;
    Ok(())
}

fn sync_parent(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .ok_or_else(|| HistoryError::Storage(anyhow::anyhow!("path has no parent")))?;
        File::open(parent)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn isolated_admission_leaves_uninitialized_history_to_the_writer() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("history.sqlite");
        File::create(&path)?;

        prepare_isolated_history(&path, "isolated", directory.path()).await?;
        let store =
            crate::history::HistoryStore::open(&path, "isolated", Default::default()).await?;
        assert_eq!(store.durable_head(), 0);
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn current_history_read_coexists_with_its_live_history_writer() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("history.sqlite");
        let store = crate::history::HistoryStore::open(
            &path,
            "live-writer",
            crate::history::HistoryLimits::default(),
        )
        .await?;
        let report = upgrade_history(&path, "live-writer", directory.path()).await?;
        assert_eq!(report.status, UpgradeStatus::AlreadyCurrent);
        assert_eq!(report.database_id, store.database_id());
        assert!(!directory.path().join(BACKUP_ROOT_SCHEMA27).try_exists()?);
        assert!(
            !directory
                .path()
                .join(v27_to_v29::BACKUP_ROOT)
                .try_exists()?
        );
        assert!(!directory.path().join("current.json").try_exists()?);

        let reader = store.reader();
        let page = reader
            .timeline_page(None, None, crate::history::HistoryDemand::default())
            .await?;
        assert!(page.entries.is_empty());
        assert!(!page.has_folded_before_oldest);
        reader.close().await;
        let accepted = store
            .accept_batch(&[crate::history::HistoryEvent::new(
                "run-still-writable",
                crate::history::HistoryEventKind::RunStarted,
                crate::history::HistoryTimelineRole::Hidden,
                1,
            )])
            .await?;
        assert_eq!(accepted, [1]);
        store.flush().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn pre_cutoff_schema26_is_rejected_before_modifying_file() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let history_path = directory.path().join("history.sqlite");
        let thread_id = "pre-cutoff-v26";
        let db = schema::connect(&history_path, false, true).await?;
        let ddl = include_str!("schema.sql")
            .replace("CHECK(schema_version = 29)", "CHECK(schema_version = 26)");
        db.execute_unprepared(&ddl).await?;
        db.execute_unprepared(
            "CREATE TABLE seaql_migrations(version TEXT PRIMARY KEY, applied_at INTEGER NOT NULL)",
        )
        .await?;
        db.execute_raw(statement(
            "INSERT INTO seaql_migrations(version, applied_at) VALUES(?, 1)",
            vec![schema::MIGRATION_V26.into()],
        ))
        .await?;
        db.execute_raw(statement(
            "INSERT INTO history_store_meta(singleton,schema_version,database_id,thread_id) VALUES(1,26,'db-26',?)",
            vec![thread_id.into()],
        ))
        .await?;
        db.close().await?;

        let before = std::fs::read(&history_path)?;
        let error = upgrade_history(&history_path, thread_id, directory.path())
            .await
            .expect_err("pre-cutoff v26 history must fail closed");
        assert!(
            error
                .to_string()
                .contains("requires upgrading through an earlier release"),
            "{error}"
        );
        assert_eq!(std::fs::read(&history_path)?, before);
        assert!(
            !directory
                .path()
                .join(v27_to_v29::BACKUP_ROOT)
                .try_exists()?
        );
        Ok(())
    }
}
