//! Product Plan confirmation over generic core interaction and extension commits.
use super::SessionRuntime;
use crate::plan_tool::{PLAN_EXTENSION, decode_plan_state, encode_plan_state};
use crate::{InteractionCommand, InteractionRequest, ResolveUserInput, UserInputResolution};
use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::{
        extensions::{ExtensionMutation, ExtensionRecord},
        interactions::{
            InteractionRecord, InteractionResolution as CoreResolution, InteractionResponse,
            InteractionState,
        },
    },
};
use std::{collections::BTreeMap, sync::Arc};

pub use pl_studio_session::plan_confirmation::{PlanInteractionError, project_plan_confirmation};
use pl_studio_session::plan_confirmation::{decode_answer, prompt};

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
        continuation: None,
    })
}

impl SessionRuntime {
    /// Commits the Plan decision and state together before releasing the parked Program call.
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
        let (thread, is_root) = {
            self.0
                .state()
                .session
                .members
                .entries
                .get(thread_id)
                .and_then(|entry| {
                    let native = entry.native().ok()?;
                    Some({
                        (
                            native.thread.clone(),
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
            let answer: UserInputResolution = decode_answer(&existing.payload)?;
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
        let committed = thread.resolve_interaction(prepared).await?;
        project_plan_confirmation(thread_id, &committed)
    }
}
