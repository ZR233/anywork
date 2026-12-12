//! Recovery of the saved Native Current after the original writer releases its registration.

use crate::{conversation_store::StateStore, session_data_error::SessionDataError};
use any_agent::thread::current::ThreadCurrent;
use anyhow::Result;
use pl_studio_protocol::{StudioError, StudioErrorCode, Thread};
use pl_studio_storage::{history::HistoryReader, studio_store::StudioStorage};
use std::{future::Future, path::PathBuf};

/// Read the real saved checkpoint under Storage's writer/maintenance gate, then reconcile
/// pending Plan output from History. Legacy format policy and codecs are supplied by the host.
pub async fn load_current_for_recovery(
    storage: &StudioStorage,
    thread: &Thread,
    state_store: fn(PathBuf, &str) -> StateStore,
    require_supported_history: impl Future<Output = Result<()>>,
    prepare_saved_history: impl Future<Output = Result<bool>>,
    normalize: fn(&mut ThreadCurrent) -> Result<()>,
    open_history: impl Future<Output = Result<HistoryReader>>,
) -> Result<Option<ThreadCurrent>> {
    let current = async {
        require_supported_history.await?;
        let session = storage.session_paths(&thread.workspace_id, &thread.id)?;
        let root = session.root().to_path_buf();
        storage
            .thread_persistence()
            .upgrade_current_for_recovery(&thread.id, root.clone())
            .await?;
        let state = state_store(root, &thread.id);
        if let Some(current) = state.load_current().await? {
            return Ok(Some(current));
        }
        // Legacy History can materialize a missing Current under its own maintenance gate.
        if prepare_saved_history.await? {
            return state.load_current().await;
        }
        Ok(None)
    }
    .await
    .map_err(SessionDataError::Load)?;
    let Some(mut current) = current else {
        return Ok(None);
    };
    normalize(&mut current)?;
    reconcile_plan_tail(storage, &thread.id, &mut current, open_history)
        .await
        .map_err(SessionDataError::Load)?;
    Ok(Some(current))
}

async fn reconcile_plan_tail(
    storage: &StudioStorage,
    thread_id: &str,
    current: &mut ThreadCurrent,
    open_history: impl Future<Output = Result<HistoryReader>>,
) -> Result<()> {
    let ids = current.pending_plan_tail_results()?;
    if ids.is_empty() {
        return Ok(());
    }
    let reader = match open_history.await {
        Ok(reader) => reader,
        Err(error)
            if error
                .downcast_ref::<StudioError>()
                .is_some_and(|error| error.code == StudioErrorCode::NotFound) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let resources = storage.session_resources(thread_id)?;
    let result = async {
        let mut originals = Vec::new();
        for id in ids {
            if let Some(original) =
                pl_studio_storage::thread_writer::tool_task::read_by_call(&reader, &resources, &id)
                    .await?
            {
                originals.push(original);
            }
        }
        current.add_plan_tail_results(originals)?;
        Ok(())
    }
    .await;
    reader.close().await;
    result
}
