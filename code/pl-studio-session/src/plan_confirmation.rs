//! Read-side projection of a saved Plan confirmation and its checked document identity.
use any_agent::{
    context::OpaquePayload,
    thread::interactions::{InteractionRecord, InteractionState},
};
use pl_studio_protocol::{
    InteractionCommand, InteractionRequest, InteractionScope, ResolveUserInput, UserInputResolution,
};

pub const PLAN_ANSWER_FORMAT: &str = "pl.studio.plan-answer";
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanConfirmationPrompt {
    pub question: crate::UserQuestion,
    pub expected_plan_revision: u64,
    pub plan_hash: String,
    /// Preserved inside the confirmation prompt itself so history reads remain self-contained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_version: Option<u64>,
    pub created_at: i64,
    pub presentation: crate::MessagePresentation,
}

#[derive(Debug, thiserror::Error)]
pub enum PlanInteractionError {
    #[error(transparent)]
    Key(#[from] crate::interaction_key::InteractionKeyError),
    #[error("unsupported Plan interaction payload {format} version {version}")]
    Unsupported { format: String, version: u32 },
    #[error("Plan interaction payload is invalid")]
    Decode(#[from] serde_json::Error),
    #[error("Plan confirmation does not match its pending Plan or interaction revision")]
    Identity,
    /// Plan 确认是主会话能力：子会话历史里的同类交互只保留诊断，不进入可决议路径。
    #[error("Plan confirmation is a main-session capability, not a child interaction")]
    NotRoot,
    #[error("invalid Plan confirmation answer: {0}")]
    Answer(String),
    #[error("Plan confirmation was rejected: {0:?}")]
    Rejected(pl_studio_protocol::plan_types::AgentSessionPlanResultCode),
    #[error("Plan interaction transition failed")]
    Projection(#[from] crate::InteractionTransitionError),
    #[error("Plan state could not be decoded or frozen")]
    State(#[from] any_agent::tool::opaque::ToolError),
    #[error("Plan state transition failed")]
    Machine(#[from] pl_tool_plan::PlanValidationError),
    #[error("Plan context projection failed")]
    Context(#[from] crate::PureError),
    #[error("Plan continuation payload could not be frozen")]
    Payload(#[from] any_agent::context::PayloadError),
    #[error("Thread rejected Plan resolution")]
    Thread(#[from] any_agent::thread::ThreadError),
}

fn decode<T: serde::de::DeserializeOwned>(
    payload: &OpaquePayload,
    format: &str,
) -> Result<T, PlanInteractionError> {
    super::interaction_projection::decode(payload, format).map_err(Into::into)
}

/// Reads the canonical response format used by the originating confirmation.
pub fn decode_answer(payload: &OpaquePayload) -> Result<UserInputResolution, PlanInteractionError> {
    decode(payload, PLAN_ANSWER_FORMAT)
}

pub fn prompt(record: &InteractionRecord) -> Result<PlanConfirmationPrompt, PlanInteractionError> {
    let prompt: PlanConfirmationPrompt = decode(
        &record.request.payload,
        pl_studio_protocol::plan_types::PLAN_CONFIRMATION_FORMAT,
    )?;
    if prompt.expected_plan_revision == 0
        || prompt.question.id != crate::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID
        || any_agent::context::content_hash(prompt.question.question.as_bytes()) != prompt.plan_hash
    {
        return Err(PlanInteractionError::Identity);
    }
    Ok(prompt)
}

/// 由已校验的确认请求读取当时文档身份；缺失的旧版本不会由当前计划补齐。
pub fn document_identity(
    record: &InteractionRecord,
) -> Result<crate::ThreadPlanDocumentIdentity, PlanInteractionError> {
    let prompt = prompt(record)?;
    Ok(crate::ThreadPlanDocumentIdentity {
        version: prompt.document_version,
        content_hash: prompt.plan_hash,
    })
}

/// Converts saved question and answer facts into Studio DTOs without rerendering the Plan.
///
/// # Errors
/// Rejects unknown encodings, changed Plan text, contradictory revisions and invalid answers.
pub fn project_plan_confirmation(
    thread_id: &str,
    record: &InteractionRecord,
) -> Result<InteractionRequest, PlanInteractionError> {
    let prompt = prompt(record)?;
    let wire_id = super::interaction_key::encode(thread_id, &record.request.id);
    let projected = InteractionRequest::user_input(
        wire_id.clone(),
        InteractionScope {
            thread_id: thread_id.into(),
            turn_id: record.request.turn_id.clone(),
            item_id: None,
            tool_id: None,
            agent_path: Some(thread_id.into()),
            purpose: crate::InteractionPurpose::AgentSessionPlanConfirmation(
                pl_studio_protocol::plan_types::AgentSessionPlanConfirmationPurpose {
                    expected_revision: prompt.expected_plan_revision - 1,
                    operation_id: record.request.id.clone(),
                    argument_hash: any_agent::context::content_hash(
                        record.request.payload.content().as_bytes(),
                    ),
                    plan_hash: prompt.plan_hash,
                },
            ),
        },
        vec![prompt.question],
        record.created_at,
    );
    let command = match &record.state {
        InteractionState::Pending => None,
        InteractionState::Resolved(response) => {
            let answer: UserInputResolution = decode_answer(&response.payload)?;
            Some(InteractionCommand::ResolveUserInput(ResolveUserInput {
                interaction_id: wire_id.clone(),
                expected_revision: 1,
                operation_id: format!("resolve:{}", record.request.id),
                resolved_at: record.updated_at,
                answers: answer.answers,
            }))
        }
        InteractionState::Cancelled => Some(InteractionCommand::Cancel(crate::CancelInteraction {
            interaction_id: wire_id.clone(),
            expected_revision: 1,
            operation_id: format!("cancel:{}", record.request.id),
            reason: "Plan confirmation was cancelled.".into(),
            cancelled_at: record.updated_at,
        })),
    };
    super::interaction_projection::replay(projected, command, record.revision, record.updated_at)
        .map_err(Into::into)
}

impl From<super::interaction_projection::DecodeError> for PlanInteractionError {
    fn from(error: super::interaction_projection::DecodeError) -> Self {
        use super::interaction_projection::DecodeError;
        match error {
            DecodeError::Unsupported { format, version } => Self::Unsupported { format, version },
            DecodeError::Json(error) => Self::Decode(error),
        }
    }
}
impl From<super::interaction_projection::ReplayError> for PlanInteractionError {
    fn from(error: super::interaction_projection::ReplayError) -> Self {
        use super::interaction_projection::ReplayError;
        match error {
            ReplayError::Transition(error) => Self::Projection(error),
            ReplayError::Revision => Self::Identity,
        }
    }
}
