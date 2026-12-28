//! ACP-bound Workflow, Plan and Interaction tool adapters for Host MCP.

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use pl_agent_tool::ToolDefinition;
use pl_studio_mcp::{HostError, HostResult};
use pl_tool::collaboration::control::AgentCallContext;
use serde_json::Value;

use super::super::acp_business::{AcpPlanConfirmation, InteractionStatus};
use super::interactions::Disposition;
use super::{
    BindingReply, HostBinding, InvocationMode, attach_direct, host_result, insert_binding,
    prepare_binding,
};

fn compact_input_schema(definition: &ToolDefinition) -> Result<schemars::Schema> {
    use schemars::transform::{RecursiveTransform, Transform};

    let pl_agent_tool::InputFormat::JsonSchema(schema) = definition.input() else {
        anyhow::bail!("{} requires a JSON input schema", definition.name());
    };
    let mut schema = schemars::Schema::try_from(schema.clone())?;
    RecursiveTransform(|subschema: &mut schemars::Schema| {
        for key in ["title", "description", "default", "format"] {
            subschema.remove(key);
        }
    })
    .transform(&mut schema);
    Ok(schema)
}

fn compact_workflow_transition_declaration(definition: &ToolDefinition) -> Result<ToolDefinition> {
    let output = definition
        .output_schema()
        .context("workflow transition output schema")?;
    Ok(ToolDefinition::json(
        definition.name(),
        const { pl_agent_tool::checked_tool_description("Complete the current workflow stage and follow an allowed next edge.\n\nUse the workflow snapshot revision, targetStateId and completion with reason and summary. Call alone.") },
        compact_input_schema(definition)?.to_value(),
    )?
    .with_output_schema(output.clone())?)
}

#[derive(Debug, Clone, Copy)]
enum AcpPlanToolKind {
    AskUser,
    InteractionStatus,
    Current,
    Next,
    History,
    Transition { allow_confirmation: bool },
}

/// ACP submits or withdraws a Plan. Feedback and approval arrive through the host card.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AcpPlanTransitionInput {
    #[schemars(with = "String")]
    target_state: pl_tool_plan::PlanState,
    #[serde(default)]
    #[schemars(with = "String", transform = omit_plan_argument_default)]
    content: Option<String>,
    #[serde(default)]
    #[schemars(with = "u64", transform = omit_plan_argument_default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    #[schemars(transform = omit_plan_argument_default)]
    force: bool,
}

fn omit_plan_argument_default(schema: &mut schemars::Schema) {
    schema.remove("default");
}

impl From<AcpPlanTransitionInput> for pl_tool_plan::PlanTransitionArgs {
    fn from(input: AcpPlanTransitionInput) -> Self {
        Self {
            target_state: input.target_state,
            content: input.content,
            feedback: None,
            reason: None,
            force: input.force,
            expected_revision: input.expected_revision,
            idempotency_key: None,
        }
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InteractionStatusInput {
    /// ID from the receipt. Omit to read the latest interaction in this session.
    #[serde(default)]
    #[schemars(with = "String", transform = omit_plan_argument_default)]
    interaction_id: Option<String>,
}

impl AcpPlanToolKind {
    async fn execute(
        self,
        owner: &super::super::acp_business::AcpWorkflowPlanOwner,
        tool_id: String,
        payload: any_agent::context::OpaquePayload,
        context: AgentCallContext,
        mode: InvocationMode,
    ) -> Result<BindingReply, any_agent::tool::opaque::ToolError> {
        use crate::tool_json::JsonToolInput;
        use any_agent::tool::opaque::ToolError;
        use pl_tool_plan::PlanHost;

        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        let domain_error = |error: anyhow::Error| ToolError::new(std::io::Error::other(error));
        let input = JsonToolInput::new(&payload)?;
        let argument_hash = || -> Result<String, ToolError> {
            let args: Value = input.decode()?;
            Ok(crate::hash::canonical_json_hash(&args))
        };
        if let InvocationMode::Resume(id) = mode {
            if !matches!(
                self,
                Self::AskUser
                    | Self::Transition {
                        allow_confirmation: true
                    }
            ) {
                return Err(ToolError::new(HostError::InvalidRequest));
            }
            let arguments: serde_json::Map<String, Value> = input.decode()?;
            let reply = if arguments.is_empty() {
                let receipts = owner
                    .list_interaction_receipts()
                    .await
                    .map_err(domain_error)?;
                if !receipts
                    .iter()
                    .any(|receipt| receipt.interaction_id == id && receipt.tool_id == tool_id)
                {
                    return Err(ToolError::new(HostError::InvalidRequest));
                }
                owner
                    .query_interaction_receipt(&id, &context.cancellation)
                    .await
                    .map_err(domain_error)?
                    .ok_or_else(|| ToolError::new(HostError::InvalidRequest))?
            } else {
                owner.repair_persistence().await.map_err(domain_error)?;
                owner
                    .interaction_status(
                        Some(id),
                        Some((
                            tool_id,
                            crate::hash::canonical_json_hash(&Value::Object(arguments)),
                        )),
                        &context.cancellation,
                    )
                    .map_err(domain_error)?
            };
            let status = reply.status();
            let (value, _) = reply.into_parts().map_err(ToolError::new)?;
            return Ok(interaction_binding(value, None, status));
        }
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let plan_ctx = super::super::acp_business::AcpPlanToolContext {
            call_id: context.call_id.clone(),
            turn_id: context.call_id,
            now_ms,
        };
        let origin = match &mode {
            InvocationMode::Prompt(origin) => Some(origin),
            _ => None,
        };
        let value = match self {
            Self::AskUser => {
                let args: pl_tool::request_user_input::AskUserInput = input.decode()?;
                let reply = owner
                    .ask_user_for_run(
                        plan_ctx.call_id,
                        args.into_questions()?,
                        tool_id,
                        argument_hash()?,
                        &context.cancellation,
                        origin.ok_or_else(|| ToolError::new(HostError::InvalidRequest))?,
                    )
                    .await
                    .map_err(domain_error)?;
                let status = reply.status();
                let (value, accepted) = reply.into_parts().map_err(ToolError::new)?;
                return Ok(interaction_binding(value, accepted, status));
            }
            Self::InteractionStatus => {
                let args: InteractionStatusInput = input.decode()?;
                owner.repair_persistence().await.map_err(domain_error)?;
                let reply = owner
                    .interaction_status(args.interaction_id, None, &context.cancellation)
                    .map_err(domain_error)?;
                reply.into_parts().map_err(ToolError::new)?.0
            }
            Self::Current => {
                let _: pl_tool_plan::PlanEmptyArgs = input.decode()?;
                serde_json::to_value(owner.current(plan_ctx).await.map_err(ToolError::new)?)
                    .map_err(ToolError::new)?
            }
            Self::Next => {
                let _: pl_tool_plan::PlanEmptyArgs = input.decode()?;
                serde_json::to_value(owner.next(plan_ctx).await.map_err(ToolError::new)?)
                    .map_err(ToolError::new)?
            }
            Self::History => {
                let args: pl_tool_plan::PlanHistoryArgs = input.decode()?;
                serde_json::to_value(
                    owner
                        .history(args, plan_ctx)
                        .await
                        .map_err(ToolError::new)?,
                )
                .map_err(ToolError::new)?
            }
            Self::Transition { allow_confirmation } => {
                let args: AcpPlanTransitionInput = input.decode()?;
                let origin = origin.ok_or_else(|| ToolError::new(HostError::InvalidRequest))?;
                let confirmation = if allow_confirmation {
                    AcpPlanConfirmation::Enabled(origin)
                } else {
                    AcpPlanConfirmation::Disabled(origin)
                };
                let outcome = owner
                    .transition_from_tool_for_run(
                        args.into(),
                        plan_ctx,
                        &context.cancellation,
                        confirmation,
                        tool_id,
                        argument_hash()?,
                    )
                    .await
                    .map_err(domain_error)?;
                let status = outcome.interaction_status();
                let (value, accepted) = outcome.into_parts().map_err(ToolError::new)?;
                if let Some(status) = status {
                    return Ok(interaction_binding(value, accepted, status));
                }
                value
            }
        };
        Ok(BindingReply::Tool(HostResult::json(value, false)))
    }
}

fn interaction_binding(
    value: Value,
    first_acceptance: Option<String>,
    status: InteractionStatus,
) -> BindingReply {
    if let Some(id) = value["interactionId"].as_str() {
        return BindingReply::Interaction {
            id: id.into(),
            first_acceptance: first_acceptance.is_some(),
            status,
            receipt: HostResult::json(value, false),
        };
    }
    BindingReply::Tool(HostResult::json(value, false))
}

struct AcpWorkflowBindingTool {
    definition: ToolDefinition,
    kind: crate::workflow_tool::WorkflowOperationKind,
    owner: Arc<super::super::acp_business::AcpWorkflowPlanOwner>,
}

impl pl_agent_tool::Tool for AcpWorkflowBindingTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = AgentCallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: any_agent::context::OpaquePayload,
        context: AgentCallContext,
    ) -> Result<any_agent::tool::ToolOutput, any_agent::tool::opaque::ToolError> {
        use crate::tool_json::{JsonToolInput, json_output};
        use crate::workflow_tool::{
            DecodedWorkflowInput, WorkflowOperationKind, machine::WorkflowOperation,
        };
        use any_agent::tool::opaque::ToolError;

        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        let input = JsonToolInput::new(&input)?;
        let decoded = self.kind.decode(&input)?;
        let arg_hash = input.argument_hash();
        let op = WorkflowOperation {
            turn_id: context.call_id.clone(),
            call_id: context.call_id,
        };
        let value = match decoded {
            DecodedWorkflowInput::Empty(kind) => match kind {
                WorkflowOperationKind::Current => self.owner.workflow_current_json(),
                WorkflowOperationKind::Next => self.owner.workflow_next_json(),
                WorkflowOperationKind::Graph => self.owner.workflow_graph_json(),
                WorkflowOperationKind::History => self.owner.workflow_history_json(),
                WorkflowOperationKind::Transition | WorkflowOperationKind::Restart => {
                    unreachable!("mutation operation cannot decode empty input")
                }
            },
            DecodedWorkflowInput::Transition(args) => {
                self.owner.workflow_transition(args, op, arg_hash).await
            }
            DecodedWorkflowInput::Restart(args) => {
                self.owner.workflow_restart(args, op, arg_hash).await
            }
        }
        .map_err(ToolError::new)?;
        json_output(&value)
    }
}

pub(super) fn attach_workflow_and_plan_tools(
    tools: &mut BTreeMap<String, HostBinding>,
    owner: Arc<super::super::acp_business::AcpWorkflowPlanOwner>,
    is_root: bool,
    allow_interaction: bool,
) -> Result<()> {
    use pl_agent_tool::typed::{TypedTool, input_schema_for, output_schema_for, prepare_json};
    use pl_tool_plan::{PlanCurrentTool, PlanHistoryTool, PlanNextTool, PlanTransitionTool};

    type Owner = super::super::acp_business::AcpWorkflowPlanOwner;
    let mut interactions = Vec::new();
    if allow_interaction {
        let question = pl_tool::request_user_input::ask_user_tool_definition();
        interactions.push((
            AcpPlanToolKind::AskUser,
            ToolDefinition::json(
                question.name(),
                "Ask structured questions and receive a pending interaction receipt. End the turn while waiting for the user.",
                input_schema_for::<pl_tool::request_user_input::AskUserInput>(),
            )?,
        ));
    }
    if is_root {
        interactions.push((
            AcpPlanToolKind::InteractionStatus,
            ToolDefinition::json(
                "interaction_status",
                "Read the status or decision for an interaction in this session. Omit interactionId to find the latest request when the original reply was lost.",
                input_schema_for::<InteractionStatusInput>(),
            )?,
        ));
    }
    let transition = ToolDefinition::json(
        PlanTransitionTool::<Owner>::NAME,
        if allow_interaction {
            "Save/update an optional internal draft with targetState=drafting and content. Submit targetState=awaitingConfirmation only for a necessary overall user decision, with Markdown explaining why approval is needed. End the turn after a pending receipt; read the actual decision with anywork_interaction_status. Do not repeat answered decisions. Use targetState=drafting to withdraw."
        } else {
            "Record or update an optional internal Plan with targetState=drafting and content. User confirmation is unavailable; do not assume approval or perform unauthorized work."
        },
        input_schema_for::<AcpPlanTransitionInput>(),
    )?;
    let transition = if allow_interaction {
        transition
    } else {
        transition.with_output_schema(output_schema_for::<pl_tool_plan::PlanTransitionOutcome>())?
    };
    let plan_defs = [
        (
            AcpPlanToolKind::Current,
            prepare_json::<PlanCurrentTool<Owner>>()?
                .with_output_schema()?
                .definition()
                .clone(),
        ),
        (
            AcpPlanToolKind::Next,
            prepare_json::<PlanNextTool<Owner>>()?
                .with_output_schema()?
                .definition()
                .clone(),
        ),
        (
            AcpPlanToolKind::History,
            prepare_json::<PlanHistoryTool<Owner>>()?
                .with_output_schema()?
                .definition()
                .clone(),
        ),
        (
            AcpPlanToolKind::Transition {
                allow_confirmation: allow_interaction,
            },
            transition,
        ),
    ];
    for (kind, definition) in interactions.into_iter().chain(plan_defs) {
        let projection =
            prepare_binding(tools, &definition, pl_studio_mcp::JsonInput::Object, true)?;
        let projection = if matches!(kind, AcpPlanToolKind::InteractionStatus) {
            projection
        } else {
            projection.with_pending_output_schema()
        };
        let tool_id = projection.declaration().tool_id.clone();
        let owner = Arc::clone(&owner);
        let disposition = match kind {
            AcpPlanToolKind::InteractionStatus => Disposition::Direct,
            AcpPlanToolKind::AskUser => Disposition::PromptBound { may_interact: true },
            AcpPlanToolKind::Transition { allow_confirmation } => Disposition::PromptBound {
                may_interact: allow_confirmation,
            },
            _ => Disposition::Direct,
        };
        insert_binding(
            tools,
            projection,
            disposition,
            Arc::new(move |host, input, context, mode| {
                let owner = Arc::clone(&owner);
                let tool_id = tool_id.clone();
                Box::pin(async move {
                    host.caller(&context)?;
                    Ok(kind
                        .execute(&owner, tool_id, input, context, mode)
                        .await
                        .unwrap_or_else(|error| BindingReply::Tool(host_result(Err(error)))))
                })
            }),
            Box::new(|| Box::pin(async { Ok(()) })),
        );
    }

    if is_root {
        for (kind, definition) in crate::workflow_tool::workflow_tool_definitions()? {
            let compact = matches!(
                kind,
                crate::workflow_tool::WorkflowOperationKind::Transition
            )
            .then(|| compact_workflow_transition_declaration(&definition))
            .transpose()?;
            let projection = prepare_binding(
                tools,
                compact.as_ref().unwrap_or(&definition),
                pl_studio_mcp::JsonInput::Object,
                true,
            )?;
            attach_direct(
                tools,
                projection,
                AcpWorkflowBindingTool {
                    definition,
                    kind,
                    owner: Arc::clone(&owner),
                },
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod workflow_binding_tests {
    use std::sync::Arc;

    use any_agent::context::OpaquePayload;
    use anyhow::{Context, Result};
    use pl_tool::collaboration::control::AgentCallContext;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::AcpWorkflowBindingTool;
    use crate::mode::ThreadModeManager;
    use crate::studio::runtime::acp_business::AcpWorkflowPlanOwner;
    use crate::studio::thread::register_builtins;
    use crate::workflow_tool::{WorkflowOperationKind, workflow_tool_definitions};

    async fn call(
        owner: Arc<AcpWorkflowPlanOwner>,
        kind: WorkflowOperationKind,
        input: Value,
        call_id: &str,
    ) -> Result<Value> {
        let tool = AcpWorkflowBindingTool {
            definition: kind.definition()?,
            kind,
            owner,
        };
        let payload = OpaquePayload::new("application/json", 1, input.to_string())?;
        let output = <AcpWorkflowBindingTool as pl_agent_tool::Tool>::execute(
            &tool,
            payload,
            AgentCallContext {
                caller: crate::AgentId::new("workflow-test-agent")?,
                call_id: call_id.into(),
                cancellation: CancellationToken::new(),
            },
        )
        .await?;
        output
            .data()
            .cloned()
            .context("workflow adapter returned no data")
    }

    #[tokio::test]
    async fn acp_workflow_bindings_list_query_mutate_and_reject_unknown_input() -> Result<()> {
        let definitions = workflow_tool_definitions()?;
        assert_eq!(
            definitions
                .iter()
                .map(|(_, definition)| definition.name())
                .collect::<Vec<_>>(),
            vec![
                "workflow_current",
                "workflow_next",
                "workflow_graph",
                "workflow_history",
                "workflow_transition",
                "workflow_restart",
            ]
        );

        let dir = tempfile::tempdir()?;
        let modes = ThreadModeManager::default();
        register_builtins(&modes, &crate::config::test_instructions())?;
        let owner = AcpWorkflowPlanOwner::load_or_init(
            "workflow-binding-test".into(),
            true,
            dir.path().into(),
            modes,
            None,
        )
        .await?;
        owner.reconcile_run_for_turn().await?;

        let current = call(
            owner.clone(),
            WorkflowOperationKind::Current,
            json!({}),
            "query-current",
        )
        .await?;
        let next = call(
            owner.clone(),
            WorkflowOperationKind::Next,
            json!({}),
            "query-next",
        )
        .await?;
        let target = next["transitions"][0]["targetStateId"]
            .as_str()
            .context("workflow next target")?;
        let transition = json!({
            "revision": current["revision"],
            "targetStateId": target,
            "completion": {"reason": "guard satisfied", "summary": "stage complete"}
        });
        let updated = call(
            owner.clone(),
            WorkflowOperationKind::Transition,
            transition.clone(),
            "transition-valid",
        )
        .await?;
        assert_eq!(updated["accepted"], true);

        let before_rejection = call(
            owner.clone(),
            WorkflowOperationKind::Current,
            json!({}),
            "query-before-rejection",
        )
        .await?;
        let mut invalid = transition;
        invalid["revision"] = before_rejection["revision"].clone();
        invalid["unexpected"] = json!(true);
        assert!(
            call(
                owner.clone(),
                WorkflowOperationKind::Transition,
                invalid,
                "transition-unknown-field",
            )
            .await
            .is_err()
        );
        let after_rejection = call(
            owner,
            WorkflowOperationKind::Current,
            json!({}),
            "query-after-rejection",
        )
        .await?;
        assert_eq!(after_rejection, before_rejection);
        Ok(())
    }
}
