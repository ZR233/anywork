//! Passive read and write of the frozen Mode extension, independent of graph compilation.
use any_agent::context::OpaquePayload;
use pl_protocol::PureError;
pub use pl_studio_protocol::thread_mode_id::MODE_EXTENSION;
use pl_studio_protocol::{
    ThreadModeId,
    mode_types::ThreadModeDefinition,
    workflow_types::{WorkflowRuntimeSnapshot, WorkflowSessionState},
};
use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "pl.studio.mode";
const VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavedThreadMode {
    pub definition: ThreadModeDefinition,
    pub graph_revision: u64,
    pub frozen_turn_id: Option<String>,
}
impl SavedThreadMode {
    pub fn project_workflow_state(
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
pub fn encode_mode_snapshot(snapshot: &SavedThreadMode) -> Result<OpaquePayload, PureError> {
    OpaquePayload::new(FORMAT, VERSION, serde_json::to_string(snapshot)?)
        .map_err(|error| PureError::ConfigError(error.to_string()))
}
pub fn decode_mode_snapshot(payload: &OpaquePayload) -> Result<SavedThreadMode, PureError> {
    if payload.format() != FORMAT || payload.version() != VERSION {
        return Err(PureError::ConfigError(
            "unsupported saved Mode; explicit recovery migration required".into(),
        ));
    }
    Ok(serde_json::from_str(payload.content())?)
}
pub fn decode_saved_mode(payload: &OpaquePayload) -> Result<ThreadModeId, PureError> {
    Ok(decode_mode_snapshot(payload)?.definition.id)
}

/// A passive presentation can retain an old run even when its original executable graph is no
/// longer available. Validate the published ID-only envelope but leave missing labels unknown;
/// never rebuild execution metadata from the current catalog or rewrite the saved checkpoint.
pub fn presentation_mode(payload: &OpaquePayload) -> Result<Option<SavedThreadMode>, PureError> {
    if payload.format() == FORMAT && payload.version() == 1 {
        let _: ThreadModeId = serde_json::from_str(payload.content())?;
        return Ok(None);
    }
    decode_mode_snapshot(payload).map(Some)
}
