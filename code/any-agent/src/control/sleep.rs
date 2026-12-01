//! Session-scoped tools whose instances and cancellation follow their owning Thread.

use crate::tool::{
    ToolOutput,
    opaque::{CallContext, ToolError},
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::time::Duration;

/// An independently scheduled timer, subject to the same session task lifecycle.
#[derive(Debug, Default)]
pub struct SleepTool;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SleepInput {
    /// Delay in milliseconds before publishing task completion.
    #[schemars(range(min = 1, max = 86400000))]
    pub duration_ms: u64,
}

impl SleepTool {
    pub fn requests_background(input: &crate::context::OpaquePayload) -> bool {
        pl_agent_tool::typed::decode_json::<SleepInput>(input.content())
            .is_ok_and(|sleep| valid_duration(sleep.duration_ms))
    }

    pub fn declaration() -> pl_agent_tool::ToolDefinition {
        sleep_tool_definition()
    }
}
impl pl_agent_tool::typed::TypedTool for SleepTool {
    const NAME: &'static str = SLEEP_TOOL_NAME;
    const DESCRIPTION: &'static str = SLEEP_TOOL_DESCRIPTION;
    type Args = SleepInput;
    type Context = crate::tool::opaque::CallContext;
    type Output = crate::tool::ToolOutput;
    type Error = crate::tool::opaque::ToolError;

    async fn execute(
        &self,
        input: Self::Args,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        if !valid_duration(input.duration_ms) {
            return Err(ToolError::new(std::io::Error::other(
                "durationMs must be between 1 and 86400000",
            )));
        }
        tokio::select! {
            biased;
            _ = context.cancellation.cancelled() => {
                return Err(ToolError::new(crate::thread::ThreadError::Cancelled));
            }
            _ = tokio::time::sleep(Duration::from_millis(input.duration_ms)) => {},
        }
        Ok(ToolOutput::text("Timer elapsed.".into()))
    }
}

pub fn sleep_tool_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json(
        SLEEP_TOOL_NAME,
        SLEEP_TOOL_DESCRIPTION,
        pl_agent_tool::typed::input_schema_for::<SleepInput>(),
    )
    .expect("static tool definition")
    .with_output_schema(crate::binding::program_schema::<String>())
    .expect("static timer data schema")
}

fn valid_duration(duration_ms: u64) -> bool {
    (1..=86_400_000).contains(&duration_ms)
}

const SLEEP_TOOL_NAME: &str = "sleep";
const SLEEP_TOOL_DESCRIPTION: &str = "Start a cancellable timer using the Thread task lifecycle. Use the returned taskId with wait alongside other tasks; any selected task or Thread message can wake wait first.";

pub fn register() -> Result<crate::tool::opaque::Registration, crate::binding::BindingError> {
    let tool = crate::binding::prepare_native_tool::<SleepTool>()?
        .with_output_schema(crate::binding::program_schema::<String>())?;
    let registration = crate::binding::prepare_registration(
        SLEEP_TOOL_NAME,
        tool.definition(),
        crate::binding::ToolCallPolicy::DirectOnly,
    )?;
    Ok(registration
        .attach(pl_agent_tool::ToolHandle::new(tool.attach(SleepTool)))
        .with_background_request(SleepTool::requests_background))
}
