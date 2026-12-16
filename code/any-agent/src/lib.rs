//! Single-owner Tokio execution and the logical model, tool and context contracts.
//!
//! Hosts supply concrete model sessions, tool implementations and durable record ports.

pub mod binding;
pub mod context;
pub mod control;
pub mod model;
mod sdk;
pub mod thread;
mod time;
pub mod tool;
pub mod usage;

pub use binding::{ApprovalPolicy, ToolContext, ToolOptions, TypedTool};
#[doc(hidden)]
pub use pl_agent_tool::__macro_support;
pub use pl_agent_tool::{Tool, ToolDefinition, tool, tool_args};
use pl_model_types::__error_record as error_record;
pub use sdk::{
    Agent, AgentBuildError, AgentBuildOperation, AgentBuilder, AgentState, CompactionOptions,
    CompactionStrategy, InstructionBlock, MessageReceipt, ModelTarget, Prompt, RunLimits, Turn,
    TurnStream, TurnStreamError, TurnStreamItem, UnregisteredToolCleanup, WakePolicy,
};
pub use thread::{
    AgentCommittedEvent, AgentHost, AgentSnapshot, CommittedEvents, ContinuationOperation,
    EventReadError, ModelStepLimit, ResumeRequest, ThreadError, TurnAdmissionHold, TurnOutcome,
    TurnState, WakeLease,
    context_preparation::ContextPreparationHook as StepHook,
    current::{CurrentError, ForkCachePolicy},
    input::InputRecord,
    permissions::PermissionDecision,
};
