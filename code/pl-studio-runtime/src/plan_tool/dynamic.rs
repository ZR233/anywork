//! Studio adapter bridging the standalone `pl-tool-plan` tool family onto `CallContext`.

use super::types::{AgentSessionPlanState, LegacyAgentSessionPlanState};
use crate::plan_tool::state::AgentSessionPlanOptions;
use crate::thread_assembler::ThreadAssemblyError;
use crate::tool_json::{JsonToolInput, json_output, put_extension};
use crate::{AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID, UserQuestion, UserQuestionOption};
use any_agent::{
    context::OpaquePayload,
    model::ToolPresentationContract,
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use pl_agent_tool::typed::{TypedTool, input_schema_for, output_schema_for};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use pl_model::completion::ToolCallPolicy;
use pl_tool::binding::prepare_registration;
use pl_tool_plan::{
    Plan, PlanActor, PlanCurrentTool, PlanHistoryArgs, PlanHistoryResponse, PlanHistoryTool,
    PlanHost, PlanNextResponse, PlanNextTool, PlanSnapshot, PlanTransitionArgs,
    PlanTransitionCommand, PlanTransitionOutcome, PlanTransitionTool,
};
use schemars::JsonSchema;
use std::sync::{Arc, Mutex};

pub const PLAN_EXTENSION: &str = "studio.plan";
const FORMAT: &str = "pl.studio.plan";
const PLAN_PAYLOAD_VERSION: u32 = 2;

#[derive(Debug, thiserror::Error)]
enum PlanPayloadError {
    #[error("unsupported plan payload {format} version {version}")]
    Unsupported { format: String, version: u32 },
    #[error("invalid plan host context")]
    Context,
}

/// Encodes the complete product state for a generic Thread extension.
///
/// # Errors
/// Rejects invalid or excessive plan state and encoding errors.
pub fn encode_plan_state(state: &AgentSessionPlanState) -> Result<OpaquePayload, ToolError> {
    crate::plan_tool::state::validate_session_state_size(state).map_err(ToolError::new)?;
    OpaquePayload::new(
        FORMAT,
        PLAN_PAYLOAD_VERSION,
        serde_json::to_string(state).map_err(ToolError::new)?,
    )
    .map_err(ToolError::new)
}

/// Decodes the current `pl.studio.plan` payload.
///
/// Version 1, including the pre-unification shape, is accepted only by [`migrate_plan_payload`].
///
/// # Errors
/// Rejects unknown payload formats, obsolete versions, corrupt plan state, and excessive content.
pub fn decode_plan_state(payload: &OpaquePayload) -> Result<AgentSessionPlanState, ToolError> {
    if payload.format() != FORMAT || payload.version() != PLAN_PAYLOAD_VERSION {
        return Err(ToolError::new(PlanPayloadError::Unsupported {
            format: payload.format().into(),
            version: payload.version(),
        }));
    }
    let state = serde_json::from_str(payload.content()).map_err(ToolError::new)?;
    crate::plan_tool::state::validate_session_state_size(&state).map_err(ToolError::new)?;
    Ok(state)
}

/// Upgrades a saved version-1 plan payload at the recovery migration boundary.
///
/// Current payloads are returned unchanged. A version-1 payload is re-encoded as version 2;
/// the pre-unification shape is converted only here.
///
/// # Errors
/// Rejects an unsupported plan version or a payload that cannot be converted.
pub fn migrate_plan_payload(payload: &OpaquePayload) -> anyhow::Result<Option<OpaquePayload>> {
    if payload.format() != FORMAT {
        return Ok(None);
    }
    if payload.version() == PLAN_PAYLOAD_VERSION {
        return Ok(None);
    }
    anyhow::ensure!(
        payload.version() == 1,
        "unsupported plan payload {} version {}",
        payload.format(),
        payload.version()
    );
    let state = decode_saved_v1(payload)?;
    Ok(Some(encode_plan_state(&state)?))
}

fn decode_saved_v1(payload: &OpaquePayload) -> Result<AgentSessionPlanState, ToolError> {
    let state = if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload.content())
        && value.get("plan").is_none()
        && (value.get("state").is_some()
            || value.get("revision").is_some()
            || value.get("historyTail").is_some())
    {
        let legacy: LegacyAgentSessionPlanState =
            serde_json::from_value(value).map_err(ToolError::new)?;
        legacy.into()
    } else {
        serde_json::from_str(payload.content()).map_err(ToolError::new)?
    };
    crate::plan_tool::state::validate_session_state_size(&state).map_err(ToolError::new)?;
    Ok(state)
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PlanConfirmationPrompt {
    pub question: crate::UserQuestion,
    pub expected_plan_revision: u64,
    pub plan_hash: String,
    /// Preserved inside the confirmation prompt itself so history reads remain self-contained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_version: Option<u64>,
    pub created_at: i64,
    pub presentation: crate::MessagePresentation,
}

pub(crate) fn confirmation_question(plan: String) -> UserQuestion {
    UserQuestion {
        id: AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID.to_string(),
        header: "Plan".to_string(),
        question: plan,
        options: Some(vec![
            UserQuestionOption {
                label: "Approve".to_string(),
                description: "Approve this exact Plan and allow the task to proceed.".to_string(),
            },
            UserQuestionOption {
                label: "Revise".to_string(),
                description: "Request a revised Plan and optionally describe the changes."
                    .to_string(),
            },
        ]),
    }
}

struct StudioPlanCallState {
    previous: AgentSessionPlanState,
    next: AgentSessionPlanState,
    operation_id: String,
    argument_hash: String,
    interaction_id: String,
    now_secs: i64,
    options: AgentSessionPlanOptions,
    interaction: Option<OpaquePayload>,
}

struct StudioPlanCallContext(Arc<Mutex<StudioPlanCallState>>);

#[derive(Debug, Default)]
struct StudioPlanHost;

impl PlanHost for StudioPlanHost {
    type Context = StudioPlanCallContext;
    type Error = ToolError;

    async fn current(&self, context: Self::Context) -> Result<PlanSnapshot, Self::Error> {
        let guard = context
            .0
            .lock()
            .map_err(|_| ToolError::new(PlanPayloadError::Context))?;
        let plan = Plan::from_record(guard.previous.plan.clone()).map_err(ToolError::new)?;
        Ok(plan.snapshot())
    }

    async fn next(&self, context: Self::Context) -> Result<PlanNextResponse, Self::Error> {
        let guard = context
            .0
            .lock()
            .map_err(|_| ToolError::new(PlanPayloadError::Context))?;
        let plan = Plan::from_record(guard.previous.plan.clone()).map_err(ToolError::new)?;
        Ok(plan.next())
    }

    async fn history(
        &self,
        args: PlanHistoryArgs,
        context: Self::Context,
    ) -> Result<PlanHistoryResponse, Self::Error> {
        let guard = context
            .0
            .lock()
            .map_err(|_| ToolError::new(PlanPayloadError::Context))?;
        let plan = Plan::from_record(guard.previous.plan.clone()).map_err(ToolError::new)?;
        Ok(plan.history(args.limit))
    }

    async fn transition(
        &self,
        args: PlanTransitionArgs,
        context: Self::Context,
    ) -> Result<PlanTransitionOutcome, Self::Error> {
        let mut guard = context
            .0
            .lock()
            .map_err(|_| ToolError::new(PlanPayloadError::Context))?;
        let mut plan = Plan::from_record(guard.previous.plan.clone()).map_err(ToolError::new)?;
        let force = args.force;
        let idempotency_key = args
            .idempotency_key
            .clone()
            .or_else(|| Some(guard.operation_id.clone()));
        let command = PlanTransitionCommand {
            target_state: args.target_state,
            content: args.content,
            feedback: args.feedback,
            reason: args.reason,
            force,
            expected_revision: args.expected_revision,
            idempotency_key,
            argument_hash: Some(guard.argument_hash.clone()),
            actor: PlanActor::Agent,
            timestamp_ms: guard.now_secs.saturating_mul(1000),
        };
        let outcome = plan.transition(command);
        if outcome.accepted && !outcome.replayed {
            let mut next_state = AgentSessionPlanState {
                plan: plan.into_record(),
                pending_interaction_id: None,
            };
            if outcome.awaiting_confirmation
                && guard.options.allow_confirmation_interaction()
                && !force
                && let Some(doc) = &next_state.plan.document
            {
                let interaction_id = guard.interaction_id.clone();
                let prompt = PlanConfirmationPrompt {
                    question: confirmation_question(doc.content.clone()),
                    expected_plan_revision: next_state.plan.revision,
                    plan_hash: doc.hash.clone(),
                    document_version: Some(doc.revision),
                    created_at: guard.now_secs,
                    presentation: guard.options.submitted_plan_presentation(),
                };
                next_state.pending_interaction_id = Some(interaction_id);
                guard.interaction = Some(
                    OpaquePayload::new(
                        super::PLAN_CONFIRMATION_FORMAT,
                        1,
                        serde_json::to_string(&prompt).map_err(ToolError::new)?,
                    )
                    .map_err(ToolError::new)?,
                );
            }
            guard.next = next_state;
        }
        Ok(outcome)
    }
}

struct ThreadPlanTool<T> {
    tool: T,
    definition: ToolDefinition,
    options: AgentSessionPlanOptions,
}

impl<T> ThreadPlanTool<T>
where
    T: TypedTool<Context = StudioPlanCallContext, Error = ToolError>,
    T::Output: JsonSchema,
{
    fn build(
        tool: T,
        options: AgentSessionPlanOptions,
    ) -> Result<Self, pl_agent_tool::DefinitionError> {
        let declared = const { pl_agent_tool::checked_tool_description(T::DESCRIPTION) };
        let description = if T::NAME == pl_tool_plan::PLAN_TRANSITION_TOOL {
            format!(
                "{}\n\nFor Native interactive confirmation, submit this call alone through run_code and wait for the user's decision. The program timeout and periodic wakeups pause during confirmation.",
                declared
            )
        } else {
            declared.to_owned()
        };
        let definition = ToolDefinition::json(T::NAME, description, input_schema_for::<T::Args>())?
            .with_output_schema(output_schema_for::<T::Output>())?;
        Ok(Self {
            tool,
            definition,
            options,
        })
    }
}

impl<T> Tool for ThreadPlanTool<T>
where
    T: TypedTool<Context = StudioPlanCallContext, Error = ToolError>,
    T::Output: serde::Serialize,
{
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        let input = JsonToolInput::new(&input)?;
        let args: T::Args = input.decode()?;
        let saved = context.extensions.get(PLAN_EXTENSION);
        let expected_extension_revision = saved.map(|record| record.revision);
        let previous = match saved {
            Some(record) => decode_plan_state(&record.payload)?,
            None => AgentSessionPlanState::default(),
        };
        let operation_id = format!(
            "{}/{}/{}",
            context.thread_id, context.turn_id, context.call_id
        );
        let argument_hash = input.argument_hash();
        let interaction_id = context.interaction_id();
        let now_secs = crate::studio::unix_seconds();

        let shared = Arc::new(Mutex::new(StudioPlanCallState {
            previous: previous.clone(),
            next: previous.clone(),
            operation_id,
            argument_hash,
            interaction_id,
            now_secs,
            options: self.options,
            interaction: None,
        }));
        let result = self
            .tool
            .execute(args, StudioPlanCallContext(Arc::clone(&shared)))
            .await?;
        let mut output = json_output(&result)?;
        let mut guard = shared
            .lock()
            .map_err(|_| ToolError::new(PlanPayloadError::Context))?;
        if guard.next != previous {
            output = put_extension(
                output,
                PLAN_EXTENSION,
                expected_extension_revision,
                encode_plan_state(&guard.next)?,
            );
        }
        if let Some(prompt) = guard.interaction.take() {
            output = output.with_interaction(prompt);
        }
        Ok(output)
    }
}

/// Registers the standalone per-agent Plan tools (`plan_current`, `plan_next`, `plan_history`,
/// `plan_transition`) without binding them to a mutable product session handle or workflow.
///
/// # Errors
/// Returns model declaration or core registration failures.
pub fn plan_registrations(
    options: AgentSessionPlanOptions,
) -> Result<Vec<Registration>, ThreadAssemblyError> {
    let host = Arc::new(StudioPlanHost);
    let r_current = register_one(
        ThreadPlanTool::build(PlanCurrentTool::new(Arc::clone(&host)), options)?,
        "builtin.plan_current@1",
        false,
        false,
    )?;
    let r_next = register_one(
        ThreadPlanTool::build(PlanNextTool::new(Arc::clone(&host)), options)?,
        "builtin.plan_next@1",
        false,
        false,
    )?;
    let r_history = register_one(
        ThreadPlanTool::build(PlanHistoryTool::new(Arc::clone(&host)), options)?,
        "builtin.plan_history@1",
        false,
        false,
    )?;
    let r_transition = register_one(
        ThreadPlanTool::build(PlanTransitionTool::new(host), options)?,
        "builtin.plan_transition@1",
        true,
        true,
    )?;
    Ok(vec![r_current, r_next, r_history, r_transition])
}

fn register_one<T>(
    adapter: ThreadPlanTool<T>,
    contract: &'static str,
    extension_updates: bool,
    interactions: bool,
) -> Result<Registration, ThreadAssemblyError>
where
    T: TypedTool<Context = StudioPlanCallContext, Error = ToolError>,
    T::Output: serde::Serialize,
{
    let definition = adapter.definition().clone();
    let prepared = prepare_registration(T::NAME, &definition, ToolCallPolicy::DirectOnly)?;
    let mut registration = prepared
        .attach(ToolHandle::new(adapter))
        .with_presentation_contract(ToolPresentationContract::new(contract));
    if extension_updates {
        registration = registration.with_extension_updates();
    }
    if interactions {
        registration = registration.with_interactions();
    }
    Ok(registration)
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::thread::extensions::{ExtensionMutation, ExtensionRecord};
    use pl_agent_tool::typed::{ArgumentError, JsonError};
    use serde_json::json;

    fn initial_context() -> CallContext {
        CallContext {
            thread_id: "argument-thread".into(),
            turn_id: "argument-turn".into(),
            call_id: "argument-call".into(),
            cancellation: Default::default(),
            extensions: Arc::new(std::collections::BTreeMap::from([(
                PLAN_EXTENSION.into(),
                ExtensionRecord {
                    revision: 0,
                    payload: encode_plan_state(&Default::default()).unwrap(),
                },
            )])),
            catalog: Arc::from([]),
            extension_sequence: 0,
            grant: Default::default(),
            context: Default::default(),
            history_fence: 0,
            model_projection: None,
            tasks: None,
        }
    }

    #[tokio::test]
    async fn plan_adapter_retains_argument_paths_and_trailing_source() {
        let host = Arc::new(StudioPlanHost);
        let tool = ThreadPlanTool::build(
            PlanTransitionTool::new(host),
            AgentSessionPlanOptions::default().with_confirmation_interaction(true),
        )
        .unwrap();
        let context = initial_context();
        for (raw, expected_path) in [
            (
                r##"{"targetState":"awaitingConfirmation","expectedRevision":"bad","content":"# Plan"}"##,
                Some("expectedRevision"),
            ),
            (
                r#"{"targetState":"awaitingConfirmation","content":7}"#,
                Some("content"),
            ),
            (
                r##"{"targetState":"awaitingConfirmation","content":"# Plan"} true"##,
                None,
            ),
        ] {
            let error = tool
                .execute(
                    OpaquePayload::new("application/json", 1, raw).unwrap(),
                    context.clone(),
                )
                .await
                .unwrap_err();
            let argument = error
                .source
                .downcast_ref::<ArgumentError>()
                .expect("product adapter must retain ArgumentError identity");
            match (argument, expected_path) {
                (ArgumentError::Decode { path, source }, Some(expected)) => {
                    assert_eq!(path, expected);
                    assert!(source.is_data());
                }
                (ArgumentError::Trailing { source }, None) => assert!(source.is_syntax()),
                _ => panic!("unexpected argument error classification: {argument:?}"),
            }
            assert!(
                std::error::Error::source(argument)
                    .unwrap()
                    .is::<JsonError>()
            );
            assert_eq!(
                decode_plan_state(&context.extensions[PLAN_EXTENSION].payload).unwrap(),
                Default::default()
            );
        }
        tool.close().await.unwrap();
    }

    #[tokio::test]
    async fn plan_outputs_report_the_document_and_a_stale_revision_without_control_effects() {
        let host = Arc::new(StudioPlanHost);
        let options = AgentSessionPlanOptions::default().with_confirmation_interaction(true);
        let current =
            ThreadPlanTool::build(PlanCurrentTool::new(Arc::clone(&host)), options).unwrap();
        let transition = ThreadPlanTool::build(PlanTransitionTool::new(host), options).unwrap();
        let mut context = initial_context();
        let query = OpaquePayload::new("application/json", 1, "{}").unwrap();
        let initial = current
            .execute(query.clone(), context.clone())
            .await
            .unwrap();
        let initial_data = initial.data().unwrap();
        assert_eq!(initial_data["state"], "drafting");
        assert_eq!(initial_data["revision"], 0);
        assert!(initial_data.get("document").is_none());

        let submit = OpaquePayload::new(
            "application/json",
            1,
            json!({"targetState": "awaitingConfirmation", "expectedRevision": 0, "content": "# Plan"}).to_string(),
        )
        .unwrap();
        let accepted = transition.execute(submit, context.clone()).await.unwrap();
        let data = accepted.data().unwrap();
        assert_eq!(data["accepted"], true);
        assert_eq!(data["record"]["toState"], "awaitingConfirmation");
        assert_eq!(data["snapshot"]["document"]["content"], "# Plan");
        assert!(data.get("error").is_none());
        assert!(accepted.interaction().is_some());
        let [
            ExtensionMutation::Put {
                id,
                expected_revision,
                payload,
            },
        ] = accepted.extension_mutations()
        else {
            panic!("the Plan submission must update its extension");
        };
        assert_eq!(id, PLAN_EXTENSION);
        assert_eq!(*expected_revision, Some(0));
        Arc::make_mut(&mut context.extensions).insert(
            id.clone(),
            ExtensionRecord {
                revision: 1,
                payload: payload.clone(),
            },
        );
        context.call_id = "stale-plan-call".into();

        let stale = OpaquePayload::new(
            "application/json",
            1,
            r#"{"targetState":"revisionRequested","feedback":"revise","expectedRevision":0}"#,
        )
        .unwrap();
        let rejected = transition.execute(stale, context.clone()).await.unwrap();
        let data = rejected.data().unwrap();
        assert_eq!(data["accepted"], false);
        assert_eq!(data["error"]["code"], "staleRevision");
        assert_eq!(data["error"]["currentRevision"], 1);
        assert!(data.get("record").is_none());
        assert!(rejected.interaction().is_none());
        assert!(rejected.extension_mutations().is_empty());

        let saved = current.execute(query, context).await.unwrap();
        assert_eq!(saved.data(), data.get("snapshot"));
        let schema = transition.definition().output_schema().unwrap();
        assert_eq!(schema["properties"]["accepted"]["type"], "boolean");
        assert_eq!(
            schema["$defs"]["PlanDocument"]["properties"]["content"]["type"],
            "string"
        );
        assert_eq!(
            schema["$defs"]["PlanTransitionError"]["properties"]["currentRevision"]["type"],
            "integer"
        );
    }
}

#[cfg(test)]
mod migration_tests {
    use super::super::types::PlanState;
    use super::*;
    use any_agent::context::OpaquePayload;

    #[test]
    fn version_one_legacy_shape_migrates_once_and_hot_decode_rejects_it() {
        let hash = any_agent::context::content_hash(b"keep");
        let saved = OpaquePayload::new(
            FORMAT,
            1,
            serde_json::json!({
                "revision": 4,
                "state": "approved",
                "document": {"version": 2, "markdown": "keep", "contentHash": hash},
                "updatedAt": 9
            })
            .to_string(),
        )
        .unwrap();
        assert!(decode_plan_state(&saved).is_err());
        let mislabeled = OpaquePayload::new(FORMAT, PLAN_PAYLOAD_VERSION, saved.content()).unwrap();
        let rejected = decode_plan_state(&mislabeled).expect_err("current payload requires plan");
        assert!(rejected.to_string().contains("missing field `plan`"));
        let current = migrate_plan_payload(&saved).unwrap().unwrap();
        assert_eq!(current.version(), PLAN_PAYLOAD_VERSION);
        let state = decode_plan_state(&current).unwrap();
        assert_eq!(state.plan.revision, 4);
        assert_eq!(state.plan.state, PlanState::Approved);
        assert_eq!(state.plan.updated_at_ms, 9_000);
        let document = state.plan.document.unwrap();
        assert_eq!(document.revision, 2);
        assert_eq!(document.content, "keep");
        assert_eq!(document.hash, hash);
        assert!(migrate_plan_payload(&current).unwrap().is_none());
    }

    #[test]
    fn version_one_current_shape_is_rewrapped_without_changing_fields() {
        let state = AgentSessionPlanState::with_document(PlanState::Drafting, 3, "body", 1_000);
        let saved = OpaquePayload::new(FORMAT, 1, serde_json::to_string(&state).unwrap()).unwrap();
        let current = migrate_plan_payload(&saved).unwrap().unwrap();
        assert_eq!(decode_plan_state(&current).unwrap(), state);
    }

    #[test]
    fn current_empty_plan_round_trips_with_its_required_field() {
        let state = AgentSessionPlanState::default();
        let encoded = encode_plan_state(&state).unwrap();
        let mut body: serde_json::Value = serde_json::from_str(encoded.content()).unwrap();
        assert!(body["plan"].is_object());
        body["extra"] = serde_json::json!("ignored extension field");
        let extended = OpaquePayload::new(FORMAT, PLAN_PAYLOAD_VERSION, body.to_string()).unwrap();
        assert_eq!(decode_plan_state(&extended).unwrap(), state);
    }
}

#[cfg(test)]
#[path = "confirmation_tests.rs"]
mod confirmation_tests;
