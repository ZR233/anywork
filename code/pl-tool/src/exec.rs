//! Command tools adapted to the Thread-owned process manager and reliable output store.
#[cfg(all(test, target_os = "linux"))]
mod admission_tests;
mod capture_retention;
mod input;
mod list_commands;
mod output;
mod process;
mod progress;
mod thread;
pub use input::{ExecInputError, parse_and_validate_exec_input};
pub use list_commands::ThreadCommandQuery;
pub use output::permission_denied;
pub use pl_tool_command::exec::{ExecInput, ValidatedExecInput, exec_definition};
pub use process::{ThreadProcessControl, ThreadProcessWait, saved_process_result};
pub(crate) use thread::FrozenCommandOutputArchive;
pub use thread::{CommandOutputArchive, ExecFailure, ThreadExecTool};

/// Reads the exit status from the command author's original domain facts.
pub fn saved_command_exit_code(details: Option<&serde_json::Value>) -> Option<i32> {
    details?
        .get("command")?
        .get("exitCode")?
        .as_i64()?
        .try_into()
        .ok()
}

/// Reads the reliable capture references kept by the author's command result.
pub fn saved_command_resources(
    details: Option<&serde_json::Value>,
) -> Result<Vec<any_agent::context::ResourceReference>, any_agent::tool::opaque::ToolError> {
    use any_agent::tool::opaque::ToolError;
    let Some(command) = details.and_then(|details| details.get("command")) else {
        return Ok(Vec::new());
    };
    let command = command.as_object().ok_or_else(|| {
        ToolError::new(std::io::Error::other(
            "saved command details must be an object",
        ))
    })?;
    ["stdoutResource", "stderrResource"]
        .into_iter()
        .filter_map(|key| command.get(key).filter(|value| !value.is_null()))
        .map(|value| {
            let reference: any_agent::context::ResourceReference =
                serde_json::from_value(value.clone()).map_err(ToolError::new)?;
            reference.validate().map_err(ToolError::new)?;
            Ok(reference)
        })
        .collect()
}
pub const TOOL_EXEC: &str = "exec";
