//! Startup errors retain whether business Start may have reached its owner.
use pl_protocol::PureError;

#[derive(Debug, thiserror::Error)]
pub(crate) enum CommandAdmissionError {
    #[error(transparent)]
    Target(#[from] crate::execution_domain::ExecutionDomainError),
    #[error(transparent)]
    Process(#[from] PureError),
    #[error("command process capacity is exhausted")]
    Capacity,
}

impl CommandAdmissionError {
    pub(crate) fn failure(&self) -> CommandRunFailure {
        match self {
            Self::Capacity => CommandRunFailure::CapacityUnavailable,
            Self::Target(
                crate::execution_domain::ExecutionDomainError::PermissionDenied(_)
                | crate::execution_domain::ExecutionDomainError::NoCommands(_),
            ) => CommandRunFailure::PermissionDenied,
            Self::Target(_) => CommandRunFailure::TargetUnavailable,
            Self::Process(_) => CommandRunFailure::StartFailed,
        }
    }
}

impl From<CommandAdmissionError> for PureError {
    fn from(error: CommandAdmissionError) -> Self {
        match error {
            CommandAdmissionError::Target(error) => crate::tool_error("exec", error),
            CommandAdmissionError::Process(error) => error,
            CommandAdmissionError::Capacity => {
                crate::tool_error("exec", "command process capacity is exhausted")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub enum CommandRunFailure {
    #[serde(rename = "capacity_unavailable")]
    CapacityUnavailable,
    #[serde(rename = "permission_denied")]
    PermissionDenied,
    #[serde(rename = "exec.argument_out_of_range")]
    ArgumentOutOfRange,
    #[serde(rename = "exec.target_unavailable")]
    TargetUnavailable,
    #[serde(rename = "exec.start_failed")]
    StartFailed,
    #[serde(rename = "exec.start_uncertain")]
    StartUncertain,
    #[serde(rename = "exec.cancelled")]
    Cancelled,
    #[serde(rename = "exec.timed_out")]
    TimedOut,
    #[serde(rename = "exec.archive_failed")]
    OutputPublication,
}

#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub struct CommandRunError {
    pub failure: CommandRunFailure,
    pub process_started: Option<bool>,
    #[source]
    pub source: PureError,
}
