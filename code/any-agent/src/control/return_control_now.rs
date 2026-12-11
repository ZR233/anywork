//! Explicitly return control to the caller while background wake sources remain.
use crate::{
    binding::{BindingError, prepare_native_tool},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use pl_agent_tool::{DefinitionError, ToolDefinition};
use serde::Deserialize;
use serde_json::json;

pub const TOOL_RETURN_CONTROL_NOW: &str = "return_control_now";

#[derive(Debug)]
pub struct ReturnControlNow;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReturnControlNowInput {}

impl ReturnControlNow {
    pub fn prepare() -> Result<crate::binding::PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()
    }
}

impl pl_agent_tool::typed::TypedTool for ReturnControlNow {
    const NAME: &'static str = TOOL_RETURN_CONTROL_NOW;
    const DESCRIPTION: &'static str = r#"Immediately end the entire current Turn and return control to the caller. NOT a wait, pause, or Step-ending tool.

If you still need a child agent or background Program result, emit no tool calls; the runtime suspends this Turn and wakes you automatically. Do not call this tool while required work or verification remains. Normal completion needs only a final answer, not this tool.

Use only when deliberately giving up further work in this Turn (for example, returning control to a desktop user while optional background work remains). A one-shot CLI may exit and cancel unfinished work."#;
    type Args = ReturnControlNowInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        _request: ReturnControlNowInput,
        _context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::json(json!({"status": "turn_ended"}))
            .passive()
            .ending_turn())
    }
}

pub fn declaration() -> ToolDefinition {
    ReturnControlNow::prepare()
        .expect("static return_control_now declaration")
        .definition()
        .clone()
}

pub fn register() -> Result<Registration, BindingError> {
    Ok(super::register_native(ReturnControlNow)?
        .into_inline_control()
        .with_turn_ending())
}
