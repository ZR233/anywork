//! Thread-owned tool registration, trusted execution controls and immutable producer output.
//! Authors implement `pl_agent_tool::Tool`; `opaque::RuntimeTool` fixes its Anywork boundary.
pub mod documentation;
pub mod execution_policy;
pub mod opaque;
mod output;
pub(crate) use output::WakePolicy;
pub mod task;
pub use opaque::ToolFailureKind;
pub use output::{PlanSkipReason, ToolControl, ToolOutput};
