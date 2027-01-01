//! Explicit passive Step boundary or one-shot timer for the current Turn.
use super::object_union;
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
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
#[schemars(transform = object_union)]
pub enum WaitInput {
    Event {},
    Timer {
        /// Delay in milliseconds before waking this Turn with a timer_fired event. Omit for wait({}).
        #[schemars(range(min = 1, max = 86_400_000))]
        delay_ms: u64,
        /// Optional short label for the timer. Only allowed with delayMs.
        #[serde(default)]
        #[schemars(length(min = 1, max = 512))]
        reason: Option<String>,
    },
}

impl WaitControl {
    pub fn prepare() -> Result<crate::binding::PreparedNativeTool<Self>, DefinitionError> {
        prepare_native_tool::<Self>()
    }
}

impl pl_agent_tool::typed::TypedTool for WaitControl {
    const NAME: &'static str = TOOL_WAIT;
    const DESCRIPTION: &'static str = r#"Yield this Step to await existing background results, or schedule a one-shot wake when none can arrive.

Call wait({}) when all remaining work depends on an in-flight run_code Program or child report. Do not poll or add an empty answer. The passive receipt does not end the Turn or create a wake source: ready events are handled next, active sources keep the Turn suspended, and without either the Turn ends normally.

Use wait({delayMs, reason?}) only when no internal event source will notify you and you need a delayed wake (for example, checking an external deployment later). An earlier deliverable event cancels the timer."#;
    type Args = WaitInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        request: WaitInput,
        _context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        match request {
            WaitInput::Event {} => Ok(ToolOutput::json(json!({"status": "waiting"})).passive()),
            WaitInput::Timer { delay_ms, reason } => schedule_timer(delay_ms, reason),
        }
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

fn schedule_timer(delay_ms: u64, reason: Option<String>) -> Result<ToolOutput, ToolError> {
    if !(1..=MAX_WAIT_DELAY_MS).contains(&delay_ms) {
        return Err(ToolError::new(ThreadError::InvalidWaitTimeout));
    }
    if let Some(reason) = &reason
        && (reason.trim().is_empty() || reason.len() > 512)
    {
        return Err(ToolError::new(super::ControlInputError::InvalidArgument));
    }
    Ok(
        ToolOutput::json(json!({"status": "timer_scheduled", "delayMs": delay_ms}))
            .passive()
            .with_wake_timer(Duration::from_millis(delay_ms), reason),
    )
}
