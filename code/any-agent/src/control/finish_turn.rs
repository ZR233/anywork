//! Ordinary explicit Turn handoff. Product review authority belongs to the host.
use crate::{
    binding::{ToolCallPolicy, prepare_registration, program_schema},
    context::OpaquePayload,
    tool::{
        ToolOutput,
        opaque::{CallContext, PreparedRegistration, Registration, ToolError},
    },
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const TOOL_FINISH_TURN: &str = "finish_turn";

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FinishTurnInput {
    /// Complete Markdown report; no application length limit.
    #[schemars(length(min = 1))]
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
#[error("message must contain a non-whitespace character")]
struct EmptyReport;

/// Validates the common report without applying any host role or review policy.
pub fn validate_report(message: &str) -> Result<(), ToolError> {
    if message.trim().is_empty() {
        Err(ToolError::new(EmptyReport))
    } else {
        Ok(())
    }
}

pub fn report_output(message: String) -> Result<ToolOutput, ToolError> {
    validate_report(&message)?;
    Ok(ToolOutput::text(message).ending_turn())
}

pub fn declaration() -> ToolDefinition {
    ToolDefinition::json(
        TOOL_FINISH_TURN,
        "End this Turn with a complete Markdown report. This does not declare the task complete.",
        pl_agent_tool::typed::input_schema_for::<FinishTurnInput>(),
    )
    .expect("static finish declaration")
    .with_output_schema(program_schema::<String>())
    .expect("static finish report data schema")
}

#[derive(Debug)]
pub struct FinishTurnTool(ToolDefinition);

pub fn registration(prepared: PreparedRegistration, definition: ToolDefinition) -> Registration {
    prepared
        .attach(ToolHandle::new(FinishTurnTool(definition)))
        .with_turn_completion()
}

/// Opts in using the standard declaration and explicit Turn-ending authority.
pub fn register() -> Result<Registration, crate::binding::BindingError> {
    let definition = declaration();
    let prepared = prepare_registration(TOOL_FINISH_TURN, &definition, ToolCallPolicy::DirectOnly)?;
    Ok(registration(prepared, definition))
}

impl Tool for FinishTurnTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.0
    }

    async fn execute(&self, input: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        let report: FinishTurnInput =
            pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
        report_output(report.message)
    }
}
