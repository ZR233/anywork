//! Dynamic workflow tools own decoding and rendering; core sees only versioned extension mutations.
use super::WorkflowBinding;
use super::machine::{
    EmptyInput, RestartInput, TransitionInput, WorkflowMachine, WorkflowOperation,
};
use super::output::{
    WorkflowCurrentSnapshot, WorkflowGraphSnapshot, WorkflowHistorySnapshot,
    WorkflowMutationResponse, WorkflowNextSnapshot,
};
use super::state::validate_session_state_size;
use crate::thread_mode_id::MODE_EXTENSION;
use crate::tool_json::{JsonToolInput, json_output, put_extension};
use crate::workflow_tool::WorkflowSessionState;
use any_agent::{
    context::OpaquePayload,
    model::ToolPresentationContract,
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use pl_agent_tool::typed::{input_schema_for, output_schema_for};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use pl_model::completion::ToolCallPolicy;
use pl_tool::binding::{BindingError, prepare_registration};

#[derive(Debug, thiserror::Error)]
enum WorkflowPayloadError {
    #[error("workflow state is not initialized")]
    Missing,
    #[error("workflow graph differs from the saved run; an explicit product upgrade is required")]
    GraphMismatch,
}

#[derive(Debug, thiserror::Error)]
#[error("{source}. {hint}")]
struct InvalidWorkflowArguments {
    source: ToolError,
    hint: &'static str,
}

impl TransitionInput {
    pub(crate) fn decode(input: &JsonToolInput<'_>) -> Result<Self, ToolError> {
        input.decode().map_err(|source| {
            ToolError::new(InvalidWorkflowArguments {
                source,
                hint: "Use {revision, targetStateId, completion: {reason, summary}}. Copy revision from the current workflow snapshot. Provide non-empty reason and summary strings. Optional completion.evidence is a list of strings and force is a boolean.",
            })
        })
    }
}

impl RestartInput {
    pub(crate) fn decode(input: &JsonToolInput<'_>) -> Result<Self, ToolError> {
        input.decode().map_err(|source| {
            ToolError::new(InvalidWorkflowArguments {
                source,
                hint: "Use {revision, reason} with the current workflow revision and a non-empty reason string.",
            })
        })
    }
}

#[derive(Debug)]
pub(crate) enum DecodedWorkflowInput {
    Empty(WorkflowOperationKind),
    Transition(TransitionInput),
    Restart(RestartInput),
}

const WORKFLOW_OPERATION_KINDS: [WorkflowOperationKind; 6] = [
    WorkflowOperationKind::Current,
    WorkflowOperationKind::Next,
    WorkflowOperationKind::Graph,
    WorkflowOperationKind::History,
    WorkflowOperationKind::Transition,
    WorkflowOperationKind::Restart,
];

/// Encodes a product state without exposing its structure to core.
///
/// # Errors
/// Returns invalid state size or encoding errors.
pub fn encode_workflow_state(state: &WorkflowSessionState) -> Result<OpaquePayload, ToolError> {
    validate_session_state_size(state).map_err(ToolError::new)?;
    OpaquePayload::new(
        FORMAT,
        1,
        serde_json::to_string(state).map_err(ToolError::new)?,
    )
    .map_err(ToolError::new)
}

use pl_studio_session::workflow_projection::FORMAT;
pub use pl_studio_session::workflow_projection::{WORKFLOW_EXTENSION, decode_workflow_state};

#[derive(Debug, Clone, Copy)]
pub(crate) enum WorkflowOperationKind {
    Current,
    Next,
    Graph,
    History,
    Transition,
    Restart,
}
impl WorkflowOperationKind {
    pub(crate) fn decode(
        self,
        input: &JsonToolInput<'_>,
    ) -> Result<DecodedWorkflowInput, ToolError> {
        match self {
            Self::Current | Self::Next | Self::Graph | Self::History => {
                input.decode::<EmptyInput>()?;
                Ok(DecodedWorkflowInput::Empty(self))
            }
            Self::Transition => Ok(DecodedWorkflowInput::Transition(TransitionInput::decode(
                input,
            )?)),
            Self::Restart => Ok(DecodedWorkflowInput::Restart(RestartInput::decode(input)?)),
        }
    }

    pub(crate) fn definition(self) -> Result<ToolDefinition, pl_agent_tool::DefinitionError> {
        let (name, description, input_schema, output_schema) = match self {
            Self::Current => (
                super::TOOL_WORKFLOW_CURRENT,
                const {
                    pl_agent_tool::checked_tool_description(
                        "Read the current workflow run, state and CAS revision.",
                    )
                },
                input_schema_for::<EmptyInput>(),
                output_schema_for::<WorkflowCurrentSnapshot>(),
            ),
            Self::Next => (
                super::TOOL_WORKFLOW_NEXT,
                const {
                    pl_agent_tool::checked_tool_description(
                        "Read direct next workflow transitions and their guards.",
                    )
                },
                input_schema_for::<EmptyInput>(),
                output_schema_for::<WorkflowNextSnapshot<'_>>(),
            ),
            Self::Graph => (
                super::TOOL_WORKFLOW_GRAPH,
                const {
                    pl_agent_tool::checked_tool_description(
                        "Read the frozen workflow graph used by this Thread's tools.",
                    )
                },
                input_schema_for::<EmptyInput>(),
                output_schema_for::<WorkflowGraphSnapshot<'_>>(),
            ),
            Self::History => (
                super::TOOL_WORKFLOW_HISTORY,
                const {
                    pl_agent_tool::checked_tool_description(
                        "Read saved workflow transitions and archive receipts.",
                    )
                },
                input_schema_for::<EmptyInput>(),
                output_schema_for::<WorkflowHistorySnapshot<'_>>(),
            ),
            Self::Transition => (
                super::TOOL_WORKFLOW_TRANSITION,
                const {
                    pl_agent_tool::checked_tool_description(
                        "Advance the workflow along an allowed transition.\n\nCall alone with revision from the current snapshot, targetStateId from allowedTransitions and completion={reason=..., summary=...}. Explain the guard and outcome. Optional completion.evidence is a list of strings. Use force=true only for an intentional override.",
                    )
                },
                input_schema_for::<TransitionInput>(),
                output_schema_for::<WorkflowMutationResponse>(),
            ),
            Self::Restart => (
                super::TOOL_WORKFLOW_RESTART,
                const {
                    pl_agent_tool::checked_tool_description(
                        "Archive the current workflow run and begin a new one.\n\nCall alone with the current snapshot revision and a non-empty reason.",
                    )
                },
                input_schema_for::<RestartInput>(),
                output_schema_for::<WorkflowMutationResponse>(),
            ),
        };
        ToolDefinition::json(name, description, input_schema)?.with_output_schema(output_schema)
    }
    fn id(self) -> &'static str {
        match self {
            Self::Current => super::TOOL_WORKFLOW_CURRENT,
            Self::Next => super::TOOL_WORKFLOW_NEXT,
            Self::Graph => super::TOOL_WORKFLOW_GRAPH,
            Self::History => super::TOOL_WORKFLOW_HISTORY,
            Self::Transition => super::TOOL_WORKFLOW_TRANSITION,
            Self::Restart => super::TOOL_WORKFLOW_RESTART,
        }
    }
}

#[derive(Debug)]
struct ThreadWorkflowTool {
    definition: ToolDefinition,
    kind: WorkflowOperationKind,
    resolve_workflow: ResolveWorkflow,
}

type ResolveWorkflow = fn(&OpaquePayload) -> Result<Option<WorkflowBinding>, crate::PureError>;
impl Tool for ThreadWorkflowTool {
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
        let saved = context
            .extensions
            .get(WORKFLOW_EXTENSION)
            .ok_or_else(|| ToolError::new(WorkflowPayloadError::Missing))?;
        let previous = decode_workflow_state(&saved.payload)?;
        let mode_record = context
            .extensions
            .get(MODE_EXTENSION)
            .ok_or_else(|| ToolError::new(WorkflowPayloadError::Missing))?;
        let binding = (self.resolve_workflow)(&mode_record.payload)
            .map_err(ToolError::new)?
            .ok_or_else(|| ToolError::new(WorkflowPayloadError::Missing))?;
        if let Some(run) = &previous.current_run
            && (run.mode_id != binding.mode_id || run.graph_hash != binding.graph.graph_hash())
        {
            return Err(ToolError::new(WorkflowPayloadError::GraphMismatch));
        }
        let mut machine = WorkflowMachine::new(binding, previous.clone());
        let decoded = self.kind.decode(&input)?;
        let identity = WorkflowOperation {
            turn_id: context.turn_id,
            call_id: context.call_id,
        };
        let hash = input.argument_hash();
        let mut output = match decoded {
            DecodedWorkflowInput::Empty(kind) => match kind {
                WorkflowOperationKind::Current => json_output(&machine.current_snapshot()),
                WorkflowOperationKind::Next => json_output(&machine.next_snapshot()),
                WorkflowOperationKind::Graph => json_output(&machine.graph_snapshot()),
                WorkflowOperationKind::History => json_output(&machine.history_snapshot()),
                WorkflowOperationKind::Transition | WorkflowOperationKind::Restart => {
                    unreachable!("mutation operation cannot decode empty input")
                }
            },
            DecodedWorkflowInput::Transition(args) => json_output(
                &machine
                    .apply_transition(args, &identity, hash, crate::studio::unix_seconds())
                    .map_err(ToolError::new)?,
            ),
            DecodedWorkflowInput::Restart(args) => json_output(
                &machine
                    .apply_restart(args, &identity, hash, crate::studio::unix_seconds())
                    .map_err(ToolError::new)?,
            ),
        }?;
        let next = machine.state();
        if next != &previous {
            output = put_extension(
                output,
                WORKFLOW_EXTENSION,
                Some(saved.revision),
                encode_workflow_state(next)?,
            );
        }
        Ok(output)
    }
}

/// Creates ToolDefinitions for all built-in workflow operations.
pub(crate) fn workflow_tool_definitions()
-> Result<Vec<(WorkflowOperationKind, ToolDefinition)>, pl_agent_tool::DefinitionError> {
    WORKFLOW_OPERATION_KINDS
        .into_iter()
        .map(|kind| Ok((kind, kind.definition()?)))
        .collect()
}

/// Creates Thread-owned workflow operations from a frozen product Mode.
///
/// # Errors
/// Returns model declaration or registration failures.
pub(crate) fn workflow_registrations(
    resolve_workflow: ResolveWorkflow,
) -> Result<Vec<Registration>, BindingError> {
    WORKFLOW_OPERATION_KINDS
        .into_iter()
        .map(|kind| {
            let definition = kind.definition()?;
            let prepared =
                prepare_registration(kind.id(), &definition, ToolCallPolicy::DirectOnly)?;
            let contract = match kind {
                WorkflowOperationKind::Current => "builtin.workflow_current@1",
                WorkflowOperationKind::Next => "builtin.workflow_next@1",
                WorkflowOperationKind::Graph => "builtin.workflow_graph@1",
                WorkflowOperationKind::History => "builtin.workflow_history@1",
                WorkflowOperationKind::Transition => "builtin.workflow_transition@1",
                WorkflowOperationKind::Restart => "builtin.workflow_restart@1",
            };
            let registration = prepared
                .attach(ToolHandle::new(ThreadWorkflowTool {
                    definition,
                    kind,
                    resolve_workflow,
                }))
                .with_presentation_contract(ToolPresentationContract::new(contract));
            Ok(match kind {
                WorkflowOperationKind::Transition | WorkflowOperationKind::Restart => {
                    registration.with_extension_updates()
                }
                _ => registration,
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "output_tests.rs"]
mod tests;
