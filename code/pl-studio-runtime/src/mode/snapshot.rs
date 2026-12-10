//! Self-contained execution snapshots. Execution recovery requires a full definition; passive reads preserve old run facts.
use super::{RegisteredThreadMode, ThreadModeManager};
use crate::PureError;
#[cfg(feature = "current-migration")]
use crate::instruction::INSTRUCTIONS_EXTENSION;
use crate::mode::{MODE_EXTENSION, ThreadModeDefinition, ThreadModeId};
use crate::workflow_tool::{WorkflowBinding, WorkflowRuntimeSnapshot, WorkflowSessionState};
use any_agent::{context::OpaquePayload, thread::ThreadSnapshot};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const FORMAT: &str = "pl.studio.mode";
const VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SavedThreadMode {
    pub definition: ThreadModeDefinition,
    pub graph_revision: u64,
    pub frozen_turn_id: Option<String>,
}
impl SavedThreadMode {
    pub fn capture(mode: &RegisteredThreadMode, turn_id: Option<String>) -> Self {
        Self {
            definition: mode.definition(),
            graph_revision: mode.graph_revision(),
            frozen_turn_id: turn_id,
        }
    }
    /// Catalog revisions belong to a process incarnation. An unchanged graph keeps the
    /// recovered session's graph revision so Prompt-only updates cannot relabel its run.
    pub fn updated_for_turn(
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

    pub fn registered(&self) -> Result<Arc<RegisteredThreadMode>, PureError> {
        RegisteredThreadMode::from_definition(self.definition.clone(), self.graph_revision)
            .map_err(|error| PureError::ConfigError(error.to_string()))
    }

    pub(crate) fn project_workflow_state(
        &self,
        state: &WorkflowSessionState,
        mode_deleted: bool,
    ) -> WorkflowRuntimeSnapshot {
        // Passive readers use saved metadata without recompiling the executable graph.
        let current_state_title = state
            .current_run
            .as_ref()
            .and_then(|run| {
                self.definition
                    .workflow
                    .as_ref()?
                    .states
                    .iter()
                    .find(|stage| stage.id == run.current_state_id)
            })
            .map_or("", |stage| stage.title.as_str());
        WorkflowRuntimeSnapshot::from_state(
            state,
            current_state_title,
            &self.definition.display_name,
            mode_deleted,
        )
    }
}
pub(crate) fn encode_mode_snapshot(snapshot: &SavedThreadMode) -> Result<OpaquePayload, PureError> {
    OpaquePayload::new(FORMAT, VERSION, serde_json::to_string(snapshot)?)
        .map_err(|error| PureError::ConfigError(error.to_string()))
}
pub(crate) fn decode_mode_snapshot(payload: &OpaquePayload) -> Result<SavedThreadMode, PureError> {
    if payload.format() != FORMAT || payload.version() != VERSION {
        return Err(PureError::ConfigError(
            "unsupported saved Mode; explicit recovery migration required".into(),
        ));
    }
    Ok(serde_json::from_str(payload.content())?)
}
pub(crate) fn decode_saved_mode(payload: &OpaquePayload) -> Result<ThreadModeId, PureError> {
    Ok(decode_mode_snapshot(payload)?.definition.id)
}

pub(crate) fn workflow_binding_from_snapshot(
    payload: &OpaquePayload,
) -> Result<Option<WorkflowBinding>, PureError> {
    Ok(decode_mode_snapshot(payload)?
        .registered()?
        .workflow_binding())
}

/// A passive presentation can retain an old run even when its original executable graph is no
/// longer available. Validate the published ID-only envelope but leave missing labels unknown;
/// never rebuild execution metadata from the current catalog or rewrite the saved checkpoint.
pub(crate) fn presentation_mode(
    payload: &OpaquePayload,
) -> Result<Option<SavedThreadMode>, PureError> {
    if payload.format() == FORMAT && payload.version() == 1 {
        let _: ThreadModeId = serde_json::from_str(payload.content())?;
        return Ok(None);
    }
    decode_mode_snapshot(payload).map(Some)
}
pub(crate) fn saved_registered_mode(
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
pub(crate) fn migrate_mode_snapshot(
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
