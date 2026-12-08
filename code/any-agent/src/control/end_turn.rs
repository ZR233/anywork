//! Explicit Turn completion control for ending a Turn while background wake sources remain.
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

pub const TOOL_END_TURN: &str = "end_turn";

#[derive(Debug)]
pub struct EndTurnControl;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EndTurnInput {}

impl EndTurnControl {
    pub fn prepare() -> Result<crate::binding::PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()
    }
}

impl pl_agent_tool::typed::TypedTool for EndTurnControl {
    const NAME: &'static str = TOOL_END_TURN;
    const DESCRIPTION: &'static str = r#"End the current Turn immediately and return control to the user.

Only call this when background Programs, child agents, or timers are still active and you deliberately want to stop waiting and hand control back to the user right now. To wait for a child agent or background Program, stop calling tools and the runtime will suspend and wake you automatically when it finishes. When no active wake sources remain, a normal text response ends the Turn automatically."#;
    type Args = EndTurnInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        _request: EndTurnInput,
        _context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::json(json!({"status": "turn_ended"}))
            .passive()
            .ending_turn())
    }
}

pub fn declaration() -> ToolDefinition {
    EndTurnControl::prepare()
        .expect("static end_turn declaration")
        .definition()
        .clone()
}

pub fn register() -> Result<Registration, BindingError> {
    Ok(super::register_native(EndTurnControl)?
        .into_inline_control()
        .with_turn_ending())
}
