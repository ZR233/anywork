//! Product Plan confirmation over generic core interaction and extension commits.
use super::SessionRuntime;
use crate::plan_tool::{
    PLAN_EXTENSION, PlanConfirmationPrompt, decode_plan_state, encode_plan_state,
};
use crate::{
    InteractionCommand, InteractionRequest, InteractionScope, ResolveUserInput, UserInputResolution,
};
use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::{
        extensions::{ExtensionMutation, ExtensionRecord},
        input::ThreadInput,
        interactions::{
            InteractionRecord, InteractionResolution as CoreResolution, InteractionResponse,
            InteractionState,
        },
    },
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, thiserror::Error)]
pub enum PlanInteractionError {
    #[error(transparent)]
    Key(#[from] super::InteractionKeyError),
    #[error("Plan continuation model is unavailable")]
    Admission(#[from] super::ThreadAssemblyError),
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
    Rejected(crate::plan_tool::AgentSessionPlanResultCode),
    #[error("Plan interaction transition failed")]
    Projection(#[from] crate::InteractionTransitionError),
    #[error("Plan state could not be decoded or frozen")]
    State(#[from] any_agent::tool::opaque::ToolError),
    #[error("Plan state transition failed")]
    Machine(#[from] crate::plan_tool::state::PlanValidationError),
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

fn prompt(record: &InteractionRecord) -> Result<PlanConfirmationPrompt, PlanInteractionError> {
    let prompt: PlanConfirmationPrompt = decode(
        &record.request.payload,
        crate::plan_tool::PLAN_CONFIRMATION_FORMAT,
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
pub(crate) fn document_identity(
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
                crate::plan_tool::AgentSessionPlanConfirmationPurpose {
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
    )
    .with_continuation(crate::InteractionContinuationPreset::question(
        crate::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID,
        prompt.presentation,
    ));
    let command = match &record.state {
        InteractionState::Pending => None,
        InteractionState::Resolved(response) => {
            let answer: UserInputResolution =
                decode(&response.payload, crate::plan_tool::PLAN_ANSWER_FORMAT)?;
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

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct OrderedAnswer<'a> {
    answers: BTreeMap<&'a str, &'a crate::UserInputAnswer>,
    /// 该决议的操作身份；随决定一起冻结，重放与冲突裁决都读它。
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_id: Option<String>,
}
fn answer_payload(resolution: &ResolveUserInput) -> Result<OpaquePayload, PlanInteractionError> {
    let answer = OrderedAnswer {
        answers: resolution
            .answers
            .iter()
            .map(|(id, answer)| (id.as_str(), answer))
            .collect(),
        operation_id: Some(resolution.operation_id.clone()),
    };
    Ok(OpaquePayload::new(
        crate::plan_tool::PLAN_ANSWER_FORMAT,
        1,
        serde_json::to_string(&answer)?,
    )?)
}

fn prepare_resolution(
    thread_id: &str,
    current: &InteractionRecord,
    saved_plan: &ExtensionRecord,
    resolution: &ResolveUserInput,
) -> Result<CoreResolution, PlanInteractionError> {
    if current.request.id != resolution.interaction_id
        || current.revision != resolution.expected_revision
        || !matches!(current.state, InteractionState::Pending)
    {
        return Err(PlanInteractionError::Identity);
    }
    let projected = project_plan_confirmation(thread_id, current)?;
    let mut projected_resolution = resolution.clone();
    projected_resolution.interaction_id = projected.interaction_id.clone();
    projected.decide(InteractionCommand::ResolveUserInput(projected_resolution))?;
    let prompt = prompt(current)?;
    let mut state = decode_plan_state(&saved_plan.payload)?;
    if state.plan.revision != prompt.expected_plan_revision
        || state.pending_interaction_id.as_deref() != Some(current.request.id.as_str())
        || !state.plan.document.as_ref().is_some_and(|document| {
            document.hash == prompt.plan_hash && document.content == prompt.question.question
        })
    {
        return Err(PlanInteractionError::Identity);
    }
    let answer = UserInputResolution {
        answers: resolution.answers.clone(),
    };
    let decision = crate::plan_tool::state::confirmation_decision(&answer)
        .map_err(PlanInteractionError::Answer)?;
    let payload = answer_payload(resolution)?;
    let mut plan = crate::plan_tool::state::Plan::from_record(state.plan)?;
    let cmd = crate::plan_tool::state::user_resolution_command(
        decision,
        prompt.expected_plan_revision,
        format!("resolve:{}", current.request.id),
        any_agent::context::content_hash(payload.content().as_bytes()),
        crate::studio::unix_seconds(),
    );
    let outcome = plan.transition(cmd);
    if !outcome.accepted {
        return Err(PlanInteractionError::Rejected(
            crate::plan_tool::AgentSessionPlanResultCode::InvalidState,
        ));
    }
    state = crate::plan_tool::AgentSessionPlanState::from_plan(plan, None);
    let projection = crate::plan_tool::plan_model_context_section(&state)?;
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Continuation<'a> {
        interaction_id: &'a str,
        presentation: crate::MessagePresentation,
    }
    let continuation_payload = OpaquePayload::new(
        "pl.studio.interaction-continuation",
        1,
        serde_json::to_string(&Continuation {
            interaction_id: &current.request.id,
            presentation: prompt.presentation,
        })?,
    )?;
    Ok(CoreResolution {
        id: current.request.id.clone(),
        expected_revision: current.revision,
        response: InteractionResponse {
            context: vec![
                ContextContent::Text {
                    text: Arc::from(format!("Plan confirmation: {}", payload.content())),
                },
                ContextContent::Text {
                    text: projection.content.into(),
                },
            ],
            payload,
        },
        mutations: vec![ExtensionMutation::Put {
            id: PLAN_EXTENSION.into(),
            expected_revision: Some(saved_plan.revision),
            payload: encode_plan_state(&state)?,
        }],
        continuation: Some(ThreadInput {
            purpose: any_agent::thread::input::InputPurpose::Message,
            id: format!("interaction:{}:continuation", current.request.id),
            payload: continuation_payload,
            context: vec![ContextContent::Text {
                text: prompt.question.question.into(),
            }],
        }),
    })
}

impl SessionRuntime {
    /// Commits a Plan answer, its product state and the exact follow-up input, then resumes execution.
    ///
    /// # Errors
    /// Rejects missing owners, stale or incompatible Plan state and invalid confirmation answers.
    pub async fn resolve_plan_confirmation(
        &self,
        thread_id: &str,
        mut resolution: ResolveUserInput,
    ) -> Result<InteractionRequest, PlanInteractionError> {
        let (owner, local_id) = super::decode_interaction_key(&resolution.interaction_id)?;
        if owner != thread_id {
            return Err(PlanInteractionError::Identity);
        }
        resolution.interaction_id = local_id.to_owned();
        let _operation = self.agent_operation(thread_id).await;
        let (thread, execution, is_root) = {
            self.0
                .state()
                .members
                .entries
                .get(thread_id)
                .and_then(|entry| {
                    let native = entry.native().ok()?;
                    Some({
                        (
                            native.thread.clone(),
                            native.execution,
                            entry.identity.parent_agent_id.is_none(),
                        )
                    })
                })
        }
        .ok_or(PlanInteractionError::Identity)?;
        // A plan answer decides the main session's own workflow. A child can never own that
        // capability, so a historical child Plan interaction stays a diagnostic and is not decidable
        // — approving it would both fabricate a root decision and resume a child execution.
        if !is_root {
            return Err(PlanInteractionError::NotRoot);
        }
        let snapshot = thread.snapshot();
        let current = snapshot
            .interactions
            .get(&resolution.interaction_id)
            .ok_or(PlanInteractionError::Identity)?;
        if let InteractionState::Resolved(existing) = &current.state {
            let answer: UserInputResolution =
                decode(&existing.payload, crate::plan_tool::PLAN_ANSWER_FORMAT)?;
            if resolution.expected_revision.checked_add(1) == Some(current.revision)
                && answer.answers == resolution.answers
            {
                return project_plan_confirmation(thread_id, current);
            }
            return Err(PlanInteractionError::Identity);
        }
        let saved_plan = snapshot
            .extensions
            .get(PLAN_EXTENSION)
            .ok_or(PlanInteractionError::Identity)?;
        let prepared = prepare_resolution(thread_id, current, saved_plan, &resolution)?;
        self.prepare_input_admission(thread_id, &thread).await?;
        let committed = thread.resolve_interaction(prepared).await?;
        thread.drive_pending(execution).await?;
        project_plan_confirmation(thread_id, &committed)
    }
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
