//! History format maintenance for Studio storage admission.

use std::path::Path;

use anyhow::{Result, bail};

use super::coordinator::ThreadPersistenceCoordinator;

/// Prepares saved History under the caller's exclusive history admission.
/// Missing is distinct from a malformed or unsupported database.
/// Legacy TOML-only checkpoints without `current.json` are rejected fail-closed without
/// modifying any preserved files on disk.
pub(in crate::studio) async fn prepare_history(
    path: &Path,
    session_dir: &Path,
    thread_id: &str,
    coordinator: &ThreadPersistenceCoordinator,
) -> Result<()> {
    if !tokio::fs::try_exists(path).await? {
        if !tokio::fs::try_exists(
            session_dir.join(crate::agent_host::current_file::CURRENT_FILE_NAME),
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

    use crate::history::HistoryMaintenance;
    match crate::history::history_maintenance(path, thread_id, session_dir).await? {
        HistoryMaintenance::Current => return Ok(()),
        HistoryMaintenance::Upgrade => {
            coordinator.retire_history_for_upgrade(thread_id).await?;
        }
        HistoryMaintenance::PendingReport => {}
    }
    crate::history::upgrade_history(path, thread_id, session_dir).await?;
    Ok(())
}
