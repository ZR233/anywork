//! Product timeline projections read core facts and never drive models, tools or persistence reducers.
mod agent_directory;
pub mod attachments;
mod item;
pub use agent_directory::{awaiting_scheduling, native_activity};
pub use item::{ExecutionItem, ExecutionShape, ItemStamp};
mod activity;
pub use activity::project_activity;
mod completions;
mod content;
pub use content::{ContentError, InputView, input_view};
mod effect;
pub(crate) use effect::project_effect_items;
pub mod live;
pub(crate) use live::provenance::{hidden, work};
pub use live::{LiveProjection, PreparedEffect, TurnResult};

pub fn project_interactions(
    thread_id: &str,
    state: &any_agent::thread::ThreadSnapshot,
) -> Result<Vec<crate::InteractionRequest>, ProjectionError> {
    let mut interactions = Vec::new();
    for id in state.permissions.keys().chain(state.interactions.keys()) {
        if let Some(interaction) =
            crate::interaction_router::project_thread_interaction(thread_id, id, state)
                .map_err(|error| ProjectionError::History(error.to_string()))?
        {
            interactions.push(interaction);
        }
    }
    interactions.sort_by_key(
        |interaction| match (interaction.status(), interaction.kind()) {
            (crate::InteractionStatus::Pending, crate::InteractionKind::ToolApproval) => 0_u8,
            (crate::InteractionStatus::Pending, crate::InteractionKind::UserInput) => 1_u8,
            _ => 2_u8,
        },
    );
    Ok(interactions)
}
mod runtime;
mod usage_projection;
pub use runtime::{
    active_skills, conversation_usage, project_runtime, workflow_graph_from_definition,
    workflow_graph_from_saved_mode,
};
mod snapshot;
pub use snapshot::{saved_mode, status, storage_state};
pub mod order;
mod tool_media;
pub use tool_media::{delivery_attachments, persisted_reference};
mod inputs;
mod observation_parts;
mod responses;
mod tools;
mod turns;
mod user_input;
#[cfg(test)]
mod user_input_history;
pub use turns::project_active_turn;
pub use user_input::project_question_answers;
#[cfg(test)]
pub(crate) use user_input::{
    attach as attach_tool_user_input, project_user_input as project_tool_user_input,
};

/// The canonical terminal Turn transitioned by this reliable effect.
pub fn prepared_terminal_turn(prepared: &PreparedEffect) -> Option<crate::Turn> {
    let turn_id = prepared.terminal_turn_id.as_deref()?;
    prepared
        .history_turn_details
        .get(turn_id)
        .filter(|turn| turn.state.is_terminal())
        .cloned()
}

/// Identity of one streaming channel item (`reasoning` or `text`) for an attempt.
///
/// Both the durable writer and the live projection derive the finalize set from the same identity,
/// so a failure never finalizes a channel the attempt never started.
pub fn attempt_channel_id(attempt_id: &str, channel: &str) -> String {
    order::response_id(attempt_id, channel)
}

#[derive(Debug, thiserror::Error)]
pub enum ProjectionError {
    #[error("review delivery application fact cannot be projected")]
    ReviewDelivery(#[source] anyhow::Error),
    #[error("saved product state cannot be projected")]
    Product(#[from] crate::PureError),
    #[error("saved workflow state cannot be projected")]
    Workflow(#[from] any_agent::tool::opaque::ToolError),
    #[error("saved plan cannot be projected")]
    Plan(#[from] SavedPlanProjectionError),
    #[error("saved tool media receipt cannot be decoded")]
    ToolMedia(any_agent::tool::opaque::ToolError),
    #[error("durable history identity lookup failed: {0}")]
    History(String),
    #[error("timeline item {0} has no unique admission position")]
    ItemOrder(String),
    #[error("historical content metadata could not be encoded")]
    Encoding(#[from] serde_json::Error),
    #[error("duplicate or contradictory saved tool call {0}")]
    DuplicateCall(String),
    #[error("saved user-input history fact is invalid: {0}")]
    UserInput(String),
    #[error("terminal tool call {0} has no saved result")]
    MissingToolResult(String),
    #[error("saved model receipt cannot be decoded")]
    Model(#[from] any_agent::model::ModelError),
    #[error("unsupported saved model content: {0}")]
    UnsupportedOutput(String),
    #[error("missing committed metadata for input {0}")]
    MissingInput(String),
    #[error("durable history is missing the committed input item(s) {0}")]
    MissingDurableInput(String),
    #[error("hidden input {0} also has a visible durable timeline item")]
    ContradictoryHiddenInput(String),
    #[error("durable history is missing the accepted tool call item(s) {0}")]
    MissingDurableToolCall(String),
    #[error("timeline count exceeds the product representation")]
    Count,
    #[error("Turn {0} has no measured final duration")]
    MissingDuration(String),
}

pub use inputs::{InputProjection, project_input_shape};

pub fn parent_message_text(payload: &any_agent::context::OpaquePayload) -> Option<&str> {
    (payload.format() == "text/plain" && payload.version() == 1).then(|| payload.content())
}

pub fn parent_message_shape(
    payload: &any_agent::context::OpaquePayload,
    timestamp: i64,
    opaque_notice: &str,
) -> ExecutionShape {
    if let Some(text) = parent_message_text(payload) {
        ExecutionShape::Text(crate::ThreadTextItem::new(
            crate::ThreadTextChannel::ParentAgent,
            text.into(),
            Vec::new(),
            crate::ThreadContentLifecycle::completed(timestamp),
        ))
    } else {
        ExecutionShape::Raw(crate::ThreadRawItem::stored(
            vec![raw_payload(payload)],
            opaque_notice,
            timestamp,
        ))
    }
}

/// Identity and trusted parent route needed to encode immutable History facts.
#[derive(Clone, Copy)]
pub struct ProjectionSubject<'a> {
    pub id: &'a str,
    pub parent_thread_id: Option<&'a str>,
}

impl<'a> From<&'a crate::Thread> for ProjectionSubject<'a> {
    fn from(thread: &'a crate::Thread) -> Self {
        Self {
            id: &thread.id,
            parent_thread_id: thread.parent_thread_id.as_deref(),
        }
    }
}

impl ProjectionSubject<'_> {
    pub fn matches_parent_message(self, message: &any_agent::thread::inbox::ThreadMessage) -> bool {
        self.parent_thread_id
            .is_some_and(|parent| message.source_id == format!("agent:{parent}"))
    }
}

pub(crate) fn raw_payload(payload: &any_agent::context::OpaquePayload) -> crate::ThreadRawPayload {
    crate::ThreadRawPayload {
        format: payload.format().into(),
        version: payload.version(),
        content: payload.content().into(),
    }
}

pub use tool_media::resource_references;

// The Runtime's API mapper records this as a non-retryable saved-data failure.
#[derive(Debug, thiserror::Error)]
#[error("Could not decode the saved plan (pl.studio.plan revision {revision})")]
pub struct SavedPlanProjectionError {
    revision: u32,
    #[source]
    source: any_agent::tool::opaque::ToolError,
}
