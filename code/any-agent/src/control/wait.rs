//! Explicit one-shot timer control for waking a Turn after a fixed delay.
use crate::{
    binding::{BindingError, prepare_native_tool},
    thread::ThreadError,
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use pl_agent_tool::{DefinitionError, ToolDefinition};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

pub const TOOL_WAIT: &str = "wait";
pub const MAX_WAIT_DELAY_MS: u64 = 86_400_000;

#[derive(Debug)]
pub struct WaitControl;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WaitInput {
    /// Delay in milliseconds before waking this Turn with a timer_fired event.
    #[schemars(range(min = 1, max = 86_400_000))]
    pub delay_ms: u64,
    /// Optional short label explaining why the timer was scheduled.
    #[serde(default)]
    #[schemars(length(min = 1, max = 512))]
    pub reason: Option<String>,
}

impl WaitControl {
    pub fn prepare() -> Result<crate::binding::PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()
    }
}

impl pl_agent_tool::typed::TypedTool for WaitControl {
    const NAME: &'static str = TOOL_WAIT;
    const DESCRIPTION: &'static str = r#"Schedule a one-shot timer to wake this Turn after a fixed delay.

Do NOT call wait to wait for run_code Programs or child agents: the runtime automatically keeps this Turn suspended and wakes you when they complete. Use wait only when no internal event source will notify you and you explicitly need to wake up after delayMs (for example, checking an external deployment later). Any earlier deliverable event automatically cancels this timer."#;
    type Args = WaitInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        request: WaitInput,
        _context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        if !(1..=MAX_WAIT_DELAY_MS).contains(&request.delay_ms) {
            return Err(ToolError::new(ThreadError::InvalidWaitTimeout));
        }
        if let Some(reason) = &request.reason
            && (reason.trim().is_empty() || reason.len() > 512)
        {
            return Err(ToolError::new(super::ControlInputError::InvalidArgument));
        }
        let delay = Duration::from_millis(request.delay_ms);
        Ok(ToolOutput::json(json!({
            "status": "timer_scheduled",
            "delayMs": request.delay_ms,
        }))
        .passive()
        .with_wake_timer(delay, request.reason))
    }
}

pub fn declaration() -> ToolDefinition {
    WaitControl::prepare()
        .expect("static wait declaration")
        .definition()
        .clone()
}

pub fn register() -> Result<Registration, BindingError> {
    Ok(super::register_native(WaitControl)?
        .into_inline_control()
        .with_wake_timer())
}
