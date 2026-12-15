//! Ordinary question projection and resolution of the original Program call.
use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::interactions::{
        InteractionRecord, InteractionResolution as CoreResolution, InteractionResponse,
        InteractionState,
    },
};
use pl_studio_protocol::{
    InteractionCommand, InteractionRequest, InteractionScope, ResolveUserInput, UserInputResolution,
};
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error)]
pub enum UserInteractionError {
    #[error(transparent)]
    Key(#[from] crate::interaction_key::InteractionKeyError),
    #[error("unsupported user interaction payload {format} version {version}")]
    Unsupported { format: String, version: u32 },
    #[error("user interaction question id {id} is reserved for plan confirmation")]
    ReservedQuestion { id: String },
    #[error("user interaction payload is invalid")]
    Decode(#[from] serde_json::Error),
    #[error("user interaction identity or revision does not match")]
    Identity,
    #[error("user answer validation failed")]
    Projection(#[from] pl_studio_protocol::InteractionTransitionError),
    #[error("user answer could not be frozen")]
    Payload(#[from] any_agent::context::PayloadError),
    #[error("Thread rejected user answer")]
    Thread(#[from] any_agent::thread::ThreadError),
}
fn decode<T: serde::de::DeserializeOwned>(
    payload: &OpaquePayload,
    format: &str,
) -> Result<T, UserInteractionError> {
    crate::interaction_projection::decode(payload, format).map_err(Into::into)
}

/// Projects the original tool questions and saved user response into the existing product DTO.
///
/// # Errors
/// Rejects unknown encodings, invalid responses and contradictory record revisions.
pub fn project_user_input(
    thread_id: &str,
    record: &InteractionRecord,
) -> Result<InteractionRequest, UserInteractionError> {
    // Desktop consent can happen several times inside one live invocation.
    // Each prompt has its own receipt, separate from a completed tool's question history.
    let format = match record.request.payload.format() {
        pl_tool::request_user_input::MCP_DECISION_FORMAT => {
            pl_tool::request_user_input::MCP_DECISION_FORMAT
        }
        _ => "pl.tool.user-input",
    };
    let questions: Vec<pl_studio_protocol::UserQuestion> = decode(&record.request.payload, format)?;
    // 计划确认的问题身份是保留标识：普通提问不得占用它。否则界面无法仅凭该身份把子会话的
    // 计划诊断与普通问题区分开，普通问题也会被误当作诊断事实隐藏。
    if let Some(reserved) = questions.iter().find(|question| {
        question.id == pl_tool::request_user_input::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID
    }) {
        return Err(UserInteractionError::ReservedQuestion {
            id: reserved.id.clone(),
        });
    }
    let wire_id = crate::interaction_key::encode(thread_id, &record.request.id);
    let projected = InteractionRequest::user_input(
        wire_id.clone(),
        InteractionScope {
            thread_id: thread_id.into(),
            turn_id: record.request.turn_id.clone(),
            item_id: None,
            tool_id: None,
            agent_path: Some(thread_id.into()),
            purpose: Default::default(),
        },
        questions,
        record.created_at,
    );
    let command = match &record.state {
        InteractionState::Pending => None,
        InteractionState::Resolved(response) => {
            let response: UserInputResolution = decode(&response.payload, "pl.studio.user-answer")?;
            Some(InteractionCommand::ResolveUserInput(ResolveUserInput {
                interaction_id: wire_id.clone(),
                expected_revision: 1,
                operation_id: format!("resolve:{wire_id}"),
                resolved_at: record.updated_at,
                answers: response.answers,
            }))
        }
        InteractionState::Cancelled => Some(InteractionCommand::Cancel(
            pl_studio_protocol::CancelInteraction {
                interaction_id: wire_id.clone(),
                expected_revision: 1,
                operation_id: format!("cancel:{wire_id}"),
                reason: "User input was cancelled.".into(),
                cancelled_at: record.updated_at,
            },
        )),
    };
    crate::interaction_projection::replay(projected, command, record.revision, record.updated_at)
        .map_err(Into::into)
}

fn prepare_resolution(
    thread_id: &str,
    record: &InteractionRecord,
    resolution: ResolveUserInput,
) -> Result<CoreResolution, UserInteractionError> {
    if record.request.id != resolution.interaction_id
        || record.revision != resolution.expected_revision
        || !matches!(record.state, InteractionState::Pending)
    {
        return Err(UserInteractionError::Identity);
    }
    let projected = project_user_input(thread_id, record)?;
    if record.request.payload.format() == pl_tool::request_user_input::MCP_DECISION_FORMAT {
        let pl_studio_protocol::InteractionContent::UserInput(content) = &projected.content else {
            return Err(UserInteractionError::Identity);
        };
        let [question] = content.questions() else {
            return Err(UserInteractionError::Identity);
        };
        let Some([label]) = resolution
            .answers
            .get(&question.id)
            .map(|a| a.answers.as_slice())
        else {
            return Err(UserInteractionError::Identity);
        };
        if resolution.answers.len() != 1
            || !question
                .options
                .iter()
                .flatten()
                .any(|option| option.label == *label)
        {
            return Err(UserInteractionError::Identity);
        }
    }
    let mut validation = resolution.clone();
    validation.interaction_id = projected.interaction_id.clone();
    projected.decide(InteractionCommand::ResolveUserInput(validation))?;
    let answers = resolution
        .answers
        .iter()
        .map(|(id, answer)| (id.as_str(), answer))
        .collect::<BTreeMap<_, _>>();
    // The operation identity is part of the frozen decision, so the same operation is answered from
    // this record and a different one under the same id is visibly a conflict.
    let encoded = serde_json::to_string(
        &serde_json::json!({"answers":answers,"operationId":resolution.operation_id}),
    )?;
    let payload = OpaquePayload::new("pl.studio.user-answer", 1, encoded)?;
    Ok(CoreResolution {
        id: record.request.id.clone(),
        expected_revision: record.revision,
        mutations: Vec::new(),
        response: InteractionResponse {
            payload,
            context: vec![ContextContent::Text {
                text: "User response received.".into(),
            }],
        },
        continuation: None,
    })
}

impl From<crate::interaction_projection::DecodeError> for UserInteractionError {
    fn from(error: crate::interaction_projection::DecodeError) -> Self {
        use crate::interaction_projection::DecodeError;
        match error {
            DecodeError::Unsupported { format, version } => Self::Unsupported { format, version },
            DecodeError::Json(error) => Self::Decode(error),
        }
    }
}
impl From<crate::interaction_projection::ReplayError> for UserInteractionError {
    fn from(error: crate::interaction_projection::ReplayError) -> Self {
        use crate::interaction_projection::ReplayError;
        match error {
            ReplayError::Transition(error) => Self::Projection(error),
            ReplayError::Revision => Self::Identity,
        }
    }
}

/// Resolve a parked question on the admitted member. Caller retains its operation permit.
pub async fn resolve_user_input(
    thread: &any_agent::thread::AgentHost,
    thread_id: &str,
    resolution: ResolveUserInput,
) -> Result<InteractionRequest, UserInteractionError> {
    let snapshot = thread.snapshot();
    let current = snapshot
        .interactions
        .get(&resolution.interaction_id)
        .ok_or(UserInteractionError::Identity)?;
    if let InteractionState::Resolved(saved) = &current.state {
        let answer: UserInputResolution = decode(&saved.payload, "pl.studio.user-answer")?;
        if resolution.expected_revision.checked_add(1) == Some(current.revision)
            && answer.answers == resolution.answers
        {
            return project_user_input(thread_id, current);
        }
        return Err(UserInteractionError::Identity);
    }
    let committed = thread
        .resolve_interaction(prepare_resolution(thread_id, current, resolution)?)
        .await?;
    project_user_input(thread_id, &committed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_tool::request_user_input::{MCP_DECISION_FORMAT, MCP_DECISION_ID};

    #[test]
    fn desktop_consent_only_accepts_one_offered_label_and_never_restarts_the_turn() {
        let request = any_agent::thread::interactions::InteractionRequest {
            id: "live-interaction:grant:desktop".into(),
            turn_id: "turn".into(),
            payload: OpaquePayload::new(
                MCP_DECISION_FORMAT,
                1,
                serde_json::json!([{
                    "id": MCP_DECISION_ID, "header":"DeepSeek Computer Use", "question":"Allow?",
                    "options":[{"label":"Allow","description":""},{"label":"Refuse","description":""}]
                }]).to_string(),
            ).unwrap(),
        };
        let record = InteractionRecord {
            request,
            created_at: 1,
            updated_at: 1,
            revision: 1,
            state: InteractionState::Pending,
            continuation_id: None,
            extension_mutations: vec![],
        };
        let decide = |labels: &[&str]| {
            prepare_resolution(
                "thread",
                &record,
                ResolveUserInput {
                    interaction_id: record.request.id.clone(),
                    expected_revision: 1,
                    operation_id: "answer".into(),
                    resolved_at: 2,
                    answers: [(
                        MCP_DECISION_ID.into(),
                        pl_studio_protocol::UserInputAnswer {
                            answers: labels.iter().map(|label| (*label).into()).collect(),
                        },
                    )]
                    .into(),
                },
            )
        };
        for invalid in [&[][..], &["Allow", "Refuse"], &["free text"]] {
            assert!(matches!(
                decide(invalid),
                Err(UserInteractionError::Identity)
            ));
        }
        let answer = decide(&["Refuse"]).unwrap();
        assert!(answer.continuation.is_none());
        let payload: UserInputResolution =
            decode(&answer.response.payload, "pl.studio.user-answer").unwrap();
        assert_eq!(payload.answers[MCP_DECISION_ID].answers, ["Refuse"]);
    }
}
