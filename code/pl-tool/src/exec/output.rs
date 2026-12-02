//! Owner identity, structured startup results and original host errors.
use any_agent::tool::{ToolOutput, opaque::ToolError};
use pl_tool_command::process::{
    ProcessError, ProcessErrorCode, ProcessInfo, ProcessResult, ProcessStatus,
};

pub(super) fn current_receipt(context: &crate::invocation::WorkspaceInvocation) -> Option<String> {
    context
        .tasks
        .as_ref()
        .and_then(|tasks| tasks.current_receipt())
}

/// Permission failures before admission have no process side effects.
pub fn permission_denied(source: impl std::error::Error + Send + Sync + 'static) -> ToolError {
    let output = ToolOutput::json(serde_json::json!({
        "error": {"code": "permission_denied", "message": source.to_string()},
        "notStarted": true,
    }));
    ToolError::new(source).with_output(output)
}

fn failure_output(
    context: &crate::invocation::WorkspaceInvocation,
    domain: &str,
    status: ProcessStatus,
    code: ProcessErrorCode,
    message: String,
) -> Result<ToolOutput, serde_json::Error> {
    let result = ProcessResult {
        info: ProcessInfo {
            pid: current_receipt(context).unwrap_or_else(|| context.call_id.clone()),
            domain: domain.into(),
            status,
            elapsed_ms: 0,
            cancel_requested: context.cancellation.is_cancelled(),
            code: None,
            signal: None,
        },
        stdout: String::new(),
        stderr: String::new(),
        stdout_truncated: false,
        stderr_truncated: false,
        stdout_ref: None,
        stderr_ref: None,
        error: Some(ProcessError::new(code, message)),
    };
    serde_json::to_value(result).map(ToolOutput::json)
}

pub(super) fn domain_error(
    error: crate::execution_domain::ExecutionDomainError,
    context: &crate::invocation::WorkspaceInvocation,
    requested: Option<&str>,
) -> ToolError {
    use crate::execution_domain::ExecutionDomainError as Domain;
    let code = match &error {
        Domain::InvalidId(_) => ProcessErrorCode::InvalidArgument,
        Domain::Unknown(_) => ProcessErrorCode::NotFound,
        Domain::NoCommands(_) | Domain::ReadOnly(_) | Domain::PermissionDenied(_) => {
            ProcessErrorCode::PermissionDenied
        }
        _ => ProcessErrorCode::DomainUnavailable,
    };
    let output = failure_output(
        context,
        requested.unwrap_or("workspace"),
        ProcessStatus::Failed,
        code,
        error.to_string(),
    );
    match output {
        Ok(output) => ToolError::new(error).with_output(output),
        Err(error) => ToolError::new(error),
    }
}

pub(super) fn start_error(
    error: crate::command::CommandRunError,
    context: &crate::invocation::WorkspaceInvocation,
    execution: Option<&any_agent::model::ToolExecutionMetadata>,
) -> ToolError {
    use crate::command::CommandRunFailure as Failure;
    use any_agent::thread::ThreadError;
    let (status, code) = match error.failure {
        Failure::CapacityUnavailable => {
            (ProcessStatus::Failed, ProcessErrorCode::CapacityUnavailable)
        }
        Failure::PermissionDenied => (ProcessStatus::Failed, ProcessErrorCode::PermissionDenied),
        Failure::ArgumentOutOfRange => (ProcessStatus::Failed, ProcessErrorCode::InvalidArgument),
        Failure::TargetUnavailable => (
            ProcessStatus::Interrupted,
            ProcessErrorCode::DomainUnavailable,
        ),
        Failure::Cancelled => (ProcessStatus::Failed, ProcessErrorCode::Cancelled),
        Failure::TimedOut => (ProcessStatus::TimedOut, ProcessErrorCode::TimedOut),
        _ => (ProcessStatus::Failed, ProcessErrorCode::ExecutionFailed),
    };
    let output = failure_output(
        context,
        execution.map_or("workspace", |execution| execution.domain.as_str()),
        status,
        code,
        error.to_string(),
    )
    .and_then(|output| {
        Ok(output.with_details(serde_json::json!({
            "execution": execution.map(serde_json::to_value).transpose()?,
            "command": {
                "exitCode": null, "signal": null, "processStarted": error.process_started,
                "startFailure": error.failure,
            },
        })))
    });
    let output = match output {
        Ok(output) => output,
        Err(error) => return ToolError::new(error),
    };
    let failure = match error.failure {
        Failure::TargetUnavailable => ToolError::new(ThreadError::TaskInterrupted),
        Failure::Cancelled => ToolError::new(ThreadError::Cancelled),
        Failure::TimedOut => ToolError::new(ThreadError::TaskTimedOut),
        _ => ToolError::new(error),
    };
    failure.with_output(output)
}
