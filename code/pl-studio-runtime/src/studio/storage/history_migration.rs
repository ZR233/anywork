//! History format maintenance for Studio storage admission and v2 layout migration.

mod toml_checkpoint;
mod toml_import;

#[cfg(test)]
pub(crate) use super::history::frozen_v24_migrations;
pub(crate) use super::history::schema as schema24;

use std::path::Path;

use anyhow::Result;

use super::{
    calls::CallsStore, coordinator::ThreadPersistenceCoordinator,
    legacy_checkpoint::ThreadCheckpoint,
};
use toml_checkpoint::LegacyCheckpointSource;

pub(in crate::studio) enum HistoryPreparation<'a> {
    ExistingOnly,
    IncludeLegacyCheckpoint(&'a CallsStore),
}

/// Prepares saved History under the caller's exclusive history admission.
/// Missing is distinct from a malformed or unsupported database.
pub(in crate::studio) async fn prepare_history(
    path: &Path,
    session_dir: &Path,
    thread_id: &str,
    coordinator: &ThreadPersistenceCoordinator,
    preparation: HistoryPreparation<'_>,
) -> Result<()> {
    if !tokio::fs::try_exists(path).await? {
        let HistoryPreparation::IncludeLegacyCheckpoint(calls) = preparation else {
            return Ok(());
        };
        if !tokio::fs::try_exists(
            session_dir.join(crate::agent_host::current_file::CURRENT_FILE_NAME),
        )
        .await?
            && let Some(checkpoint) =
                read_legacy_checkpoint(session_dir, thread_id, Some(coordinator)).await?
        {
            coordinator.retire_history_for_upgrade(thread_id).await?;
            // Check Send here without exposing the frozen import future to callers.
            let import: futures::future::BoxFuture<'_, Result<()>> = Box::pin(
                toml_import::import_and_close(path, thread_id, calls, checkpoint),
            );
            import.await?;
        }
        if !tokio::fs::try_exists(path).await? {
            return Ok(());
        }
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

/// Recovery preflight validates the legacy source without acquiring history admission or
/// carrying a decoded checkpoint into the writer.
pub(in crate::studio) async fn has_legacy_checkpoint(
    directory: &Path,
    thread_id: &str,
    coordinator: &ThreadPersistenceCoordinator,
) -> Result<bool> {
    Ok(
        read_legacy_checkpoint(directory, thread_id, Some(coordinator))
            .await?
            .is_some(),
    )
}

/// Shared v2 checkpoint validation for layout ownership proof, with no live fallback diagnostics.
pub(in crate::studio) async fn read_layout_checkpoint(
    directory: &Path,
    thread_id: &str,
) -> Result<Option<Box<ThreadCheckpoint>>> {
    read_legacy_checkpoint(directory, thread_id, None).await
}

fn read_legacy_checkpoint<'a>(
    directory: &'a Path,
    thread_id: &'a str,
    coordinator: Option<&'a ThreadPersistenceCoordinator>,
) -> futures::future::BoxFuture<'a, Result<Option<Box<ThreadCheckpoint>>>> {
    Box::pin(async move {
        LegacyCheckpointSource {
            directory,
            thread_id,
            coordinator,
        }
        .read()
        .await
    })
}

#[cfg(test)]
pub(in crate::studio) async fn copy_frozen_v24_fixture(
    target: &Path,
    checkpoint: &ThreadCheckpoint,
) -> Result<()> {
    let donor = tempfile::tempdir()?;
    let live = donor.path().join("history.sqlite");
    let history = super::history::FrozenV24Store::open(&live, &checkpoint.thread_id)?;
    let copied = async {
        history.import_checkpoint(checkpoint, &[]).await?;
        // Keep the quiescent donor open until its WAL/SHM have been copied to the fixture.
        for suffix in ["", "-wal", "-shm"] {
            let source = donor.path().join(format!("history.sqlite{suffix}"));
            if source.exists() {
                tokio::fs::copy(
                    source,
                    target.with_file_name(format!("history.sqlite{suffix}")),
                )
                .await?;
            }
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    let closed = history.close().await;
    copied?;
    closed
}
