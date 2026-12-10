//! Explicit history upgrades and maintenance from Schema 27/28 through current Schema 29.
//!
//! The upgrade entry holds the history writer lease and publishes a logical backup before
//! transforming the database in an Immediate transaction. Pre-Schema 27 databases are rejected
//! fail-closed with all original files preserved.

pub(super) mod legacy_bodies;
mod provider_failure;
pub(super) mod schema26_manifest;

mod v27_to_v29;
mod v28_to_v29;

use super::{
    BACKUP_ROOT_SCHEMA27, BACKUP_ROOT_V27, HistoryError, PENDING_REPORT_FILE, Result, SourceFormat,
    classify_source, has_pending_history_report, schema, statement,
};
#[cfg(test)]
use super::{HistoryMaintenance, inspect_history};
use pl_studio_storage::history::maintenance::WriterLease;

fn number(value: u64) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| HistoryError::InvalidEvent("history integer exceeds SQLite range".into()))
}
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

const SCHEMA27_BACKUP_NAME: &str = "history.v27.sqlite";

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

#[cfg(test)]
pub(crate) async fn requires_history_upgrade(
    path: &Path,
    thread_id: &str,
    session_dir: &Path,
) -> Result<bool> {
    Ok(matches!(
        inspect_history(path, thread_id, session_dir).await?,
        HistoryMaintenance::Upgrade { .. }
    ))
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
    if classify_source(&read).await? == SourceFormat::Schema29
        && !has_pending_history_report(session_dir)?
    {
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
    let _lease = WriterLease::acquire(history_path)?;
    // Recheck after acquiring the same physical lease used by the live writer.
    let read = schema::connect(history_path, true, false).await?;
    let format = classify_source(&read).await?;
    read.close().await?;
    if format == SourceFormat::Schema29 {
        let step27_path = session_dir.join(BACKUP_ROOT_V27).join(PENDING_REPORT_FILE);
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
    use any_agent::context::{ResourceReader, ResourceReference};
    use pl_studio_storage::resource_store::FileResourceStore;

    pub(super) async fn read_material(
        store: &FileResourceStore,
        value: &serde_json::Value,
        max: Option<usize>,
    ) -> Result<Option<Vec<u8>>> {
        if value.is_null() {
            return Ok(None);
        }
        let bytes = if let Some(text) = value.as_str() {
            text.as_bytes().to_vec()
        } else {
            let reference: ResourceReference = serde_json::from_value(value.clone())?;
            store
                .read(reference, Default::default())
                .await
                .map_err(anyhow::Error::from)?
                .to_vec()
        };
        assert!(max.is_none_or(|max| bytes.len() <= max));
        Ok(Some(bytes))
    }

    #[tokio::test]
    async fn isolated_admission_leaves_uninitialized_history_to_the_writer() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("history.sqlite");
        File::create(&path)?;

        super::super::prepare_isolated_history(&path, "isolated", directory.path()).await?;
        let store =
            pl_studio_storage::history::HistoryStore::open(&path, "isolated", Default::default())
                .await?;
        assert_eq!(store.durable_head(), 0);
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn current_history_read_coexists_with_its_live_history_writer() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("history.sqlite");
        let store = pl_studio_storage::history::HistoryStore::open(
            &path,
            "live-writer",
            pl_studio_storage::history::HistoryLimits::default(),
        )
        .await?;
        let report = upgrade_history(&path, "live-writer", directory.path()).await?;
        assert_eq!(report.status, UpgradeStatus::AlreadyCurrent);
        assert_eq!(report.database_id, store.database_id());
        assert!(!directory.path().join(BACKUP_ROOT_SCHEMA27).try_exists()?);
        assert!(!directory.path().join(BACKUP_ROOT_V27).try_exists()?);
        assert!(!directory.path().join("current.json").try_exists()?);

        let reader = store.reader();
        let page = reader
            .timeline_page(
                None,
                None,
                pl_studio_storage::history::HistoryDemand::default(),
            )
            .await?;
        assert!(page.entries.is_empty());
        assert!(!page.has_folded_before_oldest);
        reader.close().await;
        let accepted = store
            .accept_batch(&[pl_studio_storage::history::HistoryEvent::new(
                "run-still-writable",
                pl_studio_storage::history::HistoryEventKind::RunStarted,
                pl_studio_storage::history::HistoryTimelineRole::Hidden,
                1,
            )])
            .await?;
        assert_eq!(accepted, [1]);
        store.flush().await?;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn resumes_report_publication_after_schema_commit_under_the_writer_lease() -> Result<()> {
        fn fail_report_publication(source: &Path, target: &Path) -> io::Result<()> {
            if target
                .file_name()
                .is_some_and(|name| name == "upgrade-report.json")
            {
                return Err(io::Error::other(
                    "simulated interruption before report publication",
                ));
            }
            (UpgradeFiles::DISK.move_owned_path)(source, target)
        }

        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let path = root.join("history.sqlite");
        let db = schema::connect(&path, false, true).await?;
        db.execute_unprepared(include_str!("fixtures/schema27.sql"))
            .await?;
        db.execute_unprepared(
            "INSERT INTO history_store_meta VALUES(1,27,'db','thread'); PRAGMA user_version=2;",
        )
        .await?;
        db.close().await?;
        let original = std::fs::read(&path)?;

        let lease = WriterLease::acquire(&path)?;
        let error = upgrade_history(&path, "thread", root).await.unwrap_err();
        assert!(error.to_string().contains("history writer lease"));
        assert_eq!(std::fs::read(&path)?, original);
        assert!(!root.join("migration-backups").exists());
        drop(lease);

        let error = upgrade_history_with_files(
            &path,
            "thread",
            root,
            UpgradeFiles {
                move_owned_path: fail_report_publication,
            },
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("simulated interruption"));
        assert_eq!(
            inspect_history(&path, "thread", root).await?,
            HistoryMaintenance::PendingReport
        );

        let journal = root.join(BACKUP_ROOT_V27).join(PENDING_REPORT_FILE);
        let pending_bytes = std::fs::read(&journal)?;
        let pending: UpgradeReport = serde_json::from_slice(&pending_bytes)?;
        let backup = pending.backup.as_ref().unwrap();
        let preserved = std::fs::read(backup)?;
        let db = schema::connect(backup, true, false).await?;
        assert_eq!(
            schema::migration_identity_v27(&db, "thread").await?,
            ("db".into(), 0)
        );
        db.close().await?;

        let lease = WriterLease::acquire(&path)?;
        let error = upgrade_history(&path, "thread", root).await.unwrap_err();
        assert!(error.to_string().contains("history writer lease"));
        assert_eq!(std::fs::read(&journal)?, pending_bytes);
        drop(lease);

        let resumed = upgrade_history(&path, "thread", root).await?;
        assert_eq!(resumed.operation_id, pending.operation_id);
        assert!(!journal.exists());
        assert_eq!(std::fs::read(backup)?, preserved);
        assert_eq!(
            std::fs::read(backup.with_file_name("upgrade-report.json"))?,
            pending_bytes
        );
        assert_eq!(
            inspect_history(&path, "thread", root).await?,
            HistoryMaintenance::Current
        );
        assert_eq!(
            upgrade_history(&path, "thread", root).await?.status,
            UpgradeStatus::AlreadyCurrent
        );
        Ok(())
    }

    #[tokio::test]
    async fn pre_cutoff_schema26_is_rejected_before_modifying_file() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let history_path = directory.path().join("history.sqlite");
        let thread_id = "pre-cutoff-v26";
        let db = schema::connect(&history_path, false, true).await?;
        let ddl = schema::CURRENT_SCHEMA_SQL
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
        assert!(!directory.path().join(BACKUP_ROOT_V27).try_exists()?);
        Ok(())
    }
}
