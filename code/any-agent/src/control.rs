//! Explicit opt-in controls. No control tool is installed by default.
pub mod discover_tools;
pub mod finish_turn;
pub mod request_user_input;
pub mod sleep;
pub mod task_control;

use crate::{
    binding::{BindingError, ToolCallPolicy, TypedTool, prepare_native_tool, prepare_registration},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};

/// Prepares both declarations before transferring a stateless control tool.
fn register_native<T>(tool: T) -> Result<Registration, BindingError>
where
    T: TypedTool<Context = CallContext, Output = ToolOutput, Error = ToolError>,
{
    let prepared = prepare_native_tool::<T>()?;
    let registration =
        prepare_registration(T::NAME, prepared.definition(), ToolCallPolicy::DirectOnly)?;
    Ok(registration.attach(pl_agent_tool::ToolHandle::new(prepared.attach(tool))))
}

#[cfg(test)]
mod tests;
