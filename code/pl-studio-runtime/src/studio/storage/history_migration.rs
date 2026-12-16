//! History format maintenance for Studio storage admission.

use std::path::Path;

use anyhow::{Result, bail};
use pl_studio_migration::history::{HistoryMaintenance, inspect_history};

#[cfg(feature = "history-migration")]
use super::coordinator::ThreadPersistenceCoordinator;

/// Prepares saved History under the caller's exclusive history admission.
/// Missing is distinct from a malformed or unsupported database.
/// Legacy TOML-only checkpoints without a checkpoint are rejected fail-closed without
/// modifying any preserved files on disk.
pub(in crate::studio) async fn prepare_history(
    path: &Path,
    session_dir: &Path,
    thread_id: &str,
    #[cfg(feature = "history-migration")] coordinator: &ThreadPersistenceCoordinator,
) -> Result<()> {
    let maintenance = inspect_history(path, thread_id, session_dir).await?;
    if maintenance == HistoryMaintenance::Missing {
        if !tokio::fs::try_exists(
            session_dir.join(crate::agent_host::current_file::CURRENT_FILE_NAME),
        )
        .await?
            && !tokio::fs::try_exists(
                session_dir.join(pl_studio_storage::current_file::JOURNAL_NAME),
            )
            .await?
            && tokio::fs::try_exists(session_dir.join("state.toml")).await?
        {
            bail!(
                "legacy TOML checkpoint in {} requires upgrading through an earlier release; original files preserved",
                session_dir.display()
            );
        }
        return Ok(());
    }

    #[cfg(not(feature = "history-migration"))]
    maintenance.require_no_maintenance()?;

    #[cfg(feature = "history-migration")]
    {
        match maintenance {
            HistoryMaintenance::Missing | HistoryMaintenance::Current => return Ok(()),
            HistoryMaintenance::Upgrade { .. } => {
                coordinator.retire_history_for_upgrade(thread_id).await?;
            }
            HistoryMaintenance::PendingReport => {}
        }
        pl_studio_migration::history::upgrade_history(path, thread_id, session_dir).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
