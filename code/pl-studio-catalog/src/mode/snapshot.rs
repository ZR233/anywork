//! Self-contained execution snapshots. Execution recovery requires a full definition; passive reads preserve old run facts.
use super::{RegisteredThreadMode, ThreadModeManager};
use crate::PureError;
#[cfg(feature = "current-migration")]
use crate::instruction::INSTRUCTIONS_EXTENSION;
use crate::mode::MODE_EXTENSION;
#[cfg(feature = "current-migration")]
use crate::mode::ThreadModeId;
use crate::workflow_tool::WorkflowBinding;
use any_agent::thread::ThreadSnapshot;
use pl_studio_session::mode::FORMAT;
use std::sync::Arc;

pub use pl_studio_session::mode::{
    SavedThreadMode, decode_mode_snapshot, encode_mode_snapshot, presentation_mode,
};

pub fn workflow_binding_from_snapshot(
    payload: &any_agent::context::OpaquePayload,
) -> Result<Option<WorkflowBinding>, PureError> {
    Ok(decode_mode_snapshot(payload)?
        .registered()?
        .workflow_binding())
}

pub fn saved_registered_mode(
    state: &ThreadSnapshot,
) -> Result<Option<Arc<RegisteredThreadMode>>, PureError> {
    state
        .extensions
        .get(MODE_EXTENSION)
        .map(|record| decode_mode_snapshot(&record.payload)?.registered())
        .transpose()
}

/// Computes the recovery candidate; the history writer commits it before activation.
/// Missing definitions or graph mismatches fail without altering the original saved data.
pub fn migrate_mode_snapshot(
    state: &mut ThreadSnapshot,
    modes: &ThreadModeManager,
) -> Result<(), PureError> {
    let Some(record) = state.extensions.get(MODE_EXTENSION) else {
        if let Some(record) = state
            .extensions
            .get(crate::workflow_tool::WORKFLOW_EXTENSION)
        {
            let workflow = crate::workflow_tool::decode_workflow_state(&record.payload)
                .map_err(|error| PureError::ConfigError(error.to_string()))?;
            if workflow.current_run.is_some() {
                return Err(PureError::ConfigError("cannot recover workflow without its saved Mode identity; checkpoint and history preserved".into()));
            }
        }
        return Ok(());
    };
    if record.payload.format() != FORMAT || record.payload.version() != 1 {
        decode_mode_snapshot(&record.payload)?.registered()?;
        return Ok(());
    }
    #[cfg(not(feature = "current-migration"))]
    {
        let _ = modes;
        Err(PureError::ConfigError(
            "saved Mode version 1 requires maintenance with a migration-enabled build; checkpoint and history preserved".into(),
        ))
    }
    #[cfg(feature = "current-migration")]
    {
        let id = pl_studio_migration::instruction::decode_legacy_mode_id(record.payload.content())?;
        upgrade_mode_snapshot(state, modes, id)
    }
}

#[cfg(feature = "current-migration")]
fn upgrade_mode_snapshot(
    state: &mut ThreadSnapshot,
    modes: &ThreadModeManager,
    id: ThreadModeId,
) -> Result<(), PureError> {
    let catalog = modes.snapshot();
    let registered = catalog.mode(&id)
        .or_else(|| {
            id.legacy_builtin_replacement()
                .and_then(|replacement| catalog.mode(&replacement))
        })
        .ok_or_else(|| {
            PureError::ConfigError(format!(
                "cannot recover saved Mode {id}: definition unavailable; original checkpoint preserved"
            ))
        })?;
    let mut saved = SavedThreadMode::capture(&registered, None);
    let mut recovered_prompt = false;
    if let Some(record) = state.extensions.get(INSTRUCTIONS_EXTENSION) {
        // Mode recovery reads the saved Mode text through the instruction migration boundary, so
        // both the legacy mixed source and the current Mode source are understood here.
        if let Some((label, content)) = crate::instruction::saved_mode_instruction(&record.payload)
            .map_err(|error| PureError::ConfigError(error.to_string()))?
        {
            recovered_prompt = true;
            saved.definition.prompt = content;
            saved.definition.display_name = label;
        }
    }
    if !recovered_prompt {
        return Err(PureError::ConfigError(format!(
            "cannot recover saved Mode {id}: original Mode Prompt unavailable; checkpoint and history preserved"
        )));
    }
    if let Some(record) = state
        .extensions
        .get(crate::workflow_tool::WORKFLOW_EXTENSION)
    {
        let workflow = crate::workflow_tool::decode_workflow_state(&record.payload)
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
        if let Some(run) = workflow.current_run {
            if run.mode_id != id || Some(run.graph_hash.as_str()) != registered.graph_hash() {
                return Err(PureError::ConfigError(format!(
                    "cannot recover saved Mode {id}: original workflow definition unavailable; checkpoint and history preserved"
                )));
            }
            saved.graph_revision = run.graph_revision;
        }
    }
    let payload = encode_mode_snapshot(&saved)?;
    state
        .extensions
        .get_mut(MODE_EXTENSION)
        .expect("checked saved Mode")
        .payload = payload;
    Ok(())
}

/// Runtime-only graph compilation and recovery operations on the frozen Mode.
pub trait SavedThreadModeExt: Sized {
    fn capture(mode: &RegisteredThreadMode, turn_id: Option<String>) -> Self;
    fn updated_for_turn(
        &self,
        mode: &RegisteredThreadMode,
        turn_id: String,
    ) -> Result<Self, PureError>;
    fn registered(&self) -> Result<Arc<RegisteredThreadMode>, PureError>;
}

impl SavedThreadModeExt for SavedThreadMode {
    fn capture(mode: &RegisteredThreadMode, turn_id: Option<String>) -> Self {
        Self {
            definition: mode.definition(),
            graph_revision: mode.graph_revision(),
            frozen_turn_id: turn_id,
        }
    }
    /// Catalog revisions belong to a process incarnation. An unchanged graph keeps the
    /// recovered session's graph revision so Prompt-only updates cannot relabel its run.
    fn updated_for_turn(
        &self,
        mode: &RegisteredThreadMode,
        turn_id: String,
    ) -> Result<Self, PureError> {
        let mut next = Self::capture(mode, Some(turn_id));
        if mode.graph_hash() == self.registered()?.graph_hash() {
            next.graph_revision = self.graph_revision;
        }
        Ok(next)
    }

    fn registered(&self) -> Result<Arc<RegisteredThreadMode>, PureError> {
        RegisteredThreadMode::from_definition(self.definition.clone(), self.graph_revision)
            .map_err(|error| PureError::ConfigError(error.to_string()))
    }
}
