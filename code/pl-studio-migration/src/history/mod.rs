//! History admission inspection and explicit, optionally compiled maintenance.
//!
//! Inspection never opens a writer, creates a database or decodes an old payload.

use std::path::Path;

use pl_studio_storage::history::{HistoryError, Result};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, Value};

mod schema;
#[cfg(feature = "history-migration")]
mod upgrade;
#[cfg(feature = "history-migration")]
pub use upgrade::{UpgradeReport, UpgradeStatus, upgrade_history};

// These names are persisted. Even without old decoders, a pending report must block admission.
const BACKUP_ROOT_SCHEMA27: &str = "migration-backups/history-27-maintenance-2";
const BACKUP_ROOT_V27: &str = "migration-backups/history-27-to-28";
const BACKUP_ROOT_V28: &str = "migration-backups/history-28-to-29";
const PENDING_REPORT_FILE: &str = "pending-upgrade-report.json";

#[derive(Debug, PartialEq, Eq)]
enum SourceFormat {
    Schema27,
    Schema28,
    Schema29,
}

/// Result of inspecting saved History under the caller's maintenance admission.
#[derive(Debug, PartialEq, Eq)]
pub enum HistoryMaintenance {
    Missing,
    Current,
    PendingReport,
    Upgrade { version: u32 },
}

impl HistoryMaintenance {
    /// Rejects data needing maintenance when the caller has no History migration capability.
    pub fn require_no_maintenance(self) -> Result<()> {
        let reason = match self {
            Self::Missing | Self::Current => return Ok(()),
            Self::PendingReport => "history has an unfinished migration report".to_owned(),
            Self::Upgrade { version } => format!("history schema {version} needs maintenance"),
        };
        Err(HistoryError::Integrity(format!(
            "{reason}; use an official build with History migration enabled to run saved session maintenance; original files preserved"
        )))
    }
}

pub async fn inspect_history(
    path: &Path,
    thread_id: &str,
    session_dir: &Path,
) -> Result<HistoryMaintenance> {
    inspect_saved_history(path, thread_id, session_dir, false).await
}

/// Runs under the isolated session lane, before it opens the History writer.
/// An empty database can be initialized by the writer; it cannot bypass a pending report.
pub async fn prepare_isolated_history(
    path: &Path,
    thread_id: &str,
    session_dir: &Path,
) -> Result<()> {
    let maintenance = inspect_saved_history(path, thread_id, session_dir, true).await?;
    #[cfg(not(feature = "history-migration"))]
    maintenance.require_no_maintenance()?;
    #[cfg(feature = "history-migration")]
    if matches!(
        maintenance,
        HistoryMaintenance::Upgrade { .. } | HistoryMaintenance::PendingReport
    ) {
        upgrade_history(path, thread_id, session_dir).await?;
    }
    Ok(())
}

async fn inspect_saved_history(
    path: &Path,
    thread_id: &str,
    session_dir: &Path,
    allow_empty: bool,
) -> Result<HistoryMaintenance> {
    if !path.try_exists()? {
        if has_pending_history_report(session_dir)? {
            let action = if cfg!(feature = "history-migration") {
                "inspect the preserved backup and migration report before retrying session maintenance"
            } else {
                "use an official build with History migration enabled to inspect saved session maintenance"
            };
            return Err(HistoryError::Integrity(format!(
                "history database is missing with an unfinished migration report; {action}; original files preserved"
            )));
        }
        return Ok(HistoryMaintenance::Missing);
    }
    let read = schema::connect(path, true, false).await?;
    if allow_empty && pl_studio_storage::history::maintenance::is_empty(&read).await? {
        read.close().await?;
        if has_pending_history_report(session_dir)? {
            return Err(HistoryError::Integrity(
                "history database is empty with an unfinished migration report; inspect the preserved backup and migration report before retrying session maintenance".into(),
            ));
        }
        return Ok(HistoryMaintenance::Missing);
    }
    let result = match classify_source(&read).await? {
        SourceFormat::Schema27 => {
            #[cfg(feature = "history-migration")]
            schema::migration_identity_v27(&read, thread_id).await?;
            HistoryMaintenance::Upgrade { version: 27 }
        }
        SourceFormat::Schema28 => {
            #[cfg(feature = "history-migration")]
            schema::migration_identity_v28(&read, thread_id).await?;
            HistoryMaintenance::Upgrade { version: 28 }
        }
        SourceFormat::Schema29 => {
            schema::require_current(&read, thread_id).await?;
            if has_pending_history_report(session_dir)? {
                HistoryMaintenance::PendingReport
            } else {
                HistoryMaintenance::Current
            }
        }
    };
    read.close().await?;
    Ok(result)
}

fn has_pending_history_report(session_dir: &Path) -> Result<bool> {
    for directory in [BACKUP_ROOT_SCHEMA27, BACKUP_ROOT_V27, BACKUP_ROOT_V28] {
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

fn statement(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Sqlite, sql, values)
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

#[cfg(test)]
mod tests;
