//! Current-layout loading for cold Threads.
//!
//! Pre-v2 shared journals remain isolated; complete current documents are validated on activation.
//!
//! Which entries may touch storage:
//!
//! - **May prepare storage** (one-shot schema upgrade or legacy current materialization):
//!   [`load_current_for_recovery`] when called by explicit activation or other storage maintenance.
//! - **Read-only**: [`StudioStore::load_current_read_only`] and projections such as directory
//!   listing, Thread snapshot and interaction reads report only an already-complete
//!   `context.sqlite`; missing and invalid current stay distinct at their normal error boundaries.

use any_agent::thread::{ThreadSnapshot, current::ThreadCurrent};
use anyhow::Result;

use super::errors::resource_error;
use crate::{
    agent::definition::VerifiedAgentIdentity,
    session::ThreadAssemblyError,
    studio::{StudioStore, producer_migration, storage::state::state_store},
};

/// Explicit activation, parent continuation or archive may enter storage maintenance.
/// The host supplies legacy codecs, not the order of recovery or its storage ownership.
pub(crate) fn load_current_for_recovery<'a>(
    store: &'a StudioStore,
    thread: &'a crate::Thread,
) -> impl std::future::Future<Output = Result<Option<ThreadCurrent>>> + Send + 'a {
    Box::pin(pl_studio_session::recovery::load_current_for_recovery(
        store.product(),
        thread,
        state_store,
        async {
            #[cfg(not(feature = "history-migration"))]
            store
                .require_history_migration_available(&thread.workspace_id, &thread.id)
                .await?;
            Ok(())
        },
        store.prepare_history_for_recovery(&thread.workspace_id, &thread.id),
        normalize_recovered_current,
        store.open_history_reader(&thread.id),
    ))
}

fn normalize_recovered_current(current: &mut ThreadCurrent) -> Result<()> {
    producer_migration::prepare_model_current(current)?;
    producer_migration::prepare_plan_current(&mut current.state.extensions)?;
    Ok(())
}

/// Migrate the paused view first. Only commit after all fallible migrations succeed.
pub(super) fn restore_instructions(
    current: &mut ThreadCurrent,
    saved: &mut ThreadSnapshot,
    identity: &VerifiedAgentIdentity,
    delegation_available: bool,
    remote: bool,
) -> Result<(), ThreadAssemblyError> {
    let operation = match identity {
        VerifiedAgentIdentity::GenericRoot => "migrate saved Mode and instructions",
        VerifiedAgentIdentity::Child { .. } => "migrate saved child instructions",
    };
    crate::instruction::migrate_saved_representation(saved, identity, delegation_available)
        .map_err(|error| resource_error(operation, error))?;
    if remote {
        crate::instruction::discard_frozen_remote_project_documents(saved)
            .map_err(|error| resource_error("migrate remote project instructions", error))?;
    }
    write_instruction_changes(current, saved);
    Ok(())
}

// The paused projection cannot round-trip model_call, tool previews or active execution.
fn write_instruction_changes(current: &mut ThreadCurrent, saved: &ThreadSnapshot) {
    current.state.context = saved.context.clone();
    current.state.runtime_facts = saved.runtime_facts.clone();
    current.state.extensions = saved.extensions.clone();
    current.state.extension_sequence = saved.extension_sequence;
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::thread::current::{RuntimeEpoch, SavedToolProgress};

    #[test]
    fn instruction_writeback_preserves_current_only_state() {
        let mut current = ThreadCurrent::new("root".into(), RuntimeEpoch::new());
        current.state.input_ordinal = 5;
        current.state.tool_previews.insert(
            "call".into(),
            SavedToolProgress {
                source_run_id: RuntimeEpoch::new(),
                version: 3,
                parts: Vec::new(),
                execution: None,
            },
        );
        let mut saved = current.state.to_paused_snapshot();
        saved.input_ordinal = 0;
        saved.extension_sequence = 8;
        write_instruction_changes(&mut current, &saved);
        assert_eq!(current.state.extension_sequence, 8);
        assert_eq!(current.state.input_ordinal, 5);
        assert_eq!(current.state.tool_previews["call"].version, 3);
    }

    #[test]
    fn missing_instructions_leave_original_current_untouched() {
        let mut current = ThreadCurrent::new("root".into(), RuntimeEpoch::new());
        let mut saved = current.state.to_paused_snapshot();
        let original = current.state.extension_sequence;
        saved.extension_sequence = original + 1;
        let error = restore_instructions(
            &mut current,
            &mut saved,
            &VerifiedAgentIdentity::GenericRoot,
            false,
            true,
        )
        .unwrap_err();
        assert!(matches!(error, ThreadAssemblyError::Resource { .. }));
        assert_eq!(current.state.extension_sequence, original);
    }
}
