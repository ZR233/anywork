//! Worktree-specific safe failure facts, not a general-purpose secret sanitizer.
use super::{WorkspaceDownloadError, WorktreeError};

impl WorktreeError {
    pub(crate) fn safe_diagnostic(&self) -> String {
        let message = match self {
            Self::Embedded(_) | Self::OutcomeUnknown => self.to_string(),
            Self::Missing => "stat: worktree path not found".into(),
            Self::MissingHead => "工作区没有有效的 HEAD commit；请先完成初始 commit 后重试".into(),
            // Identity messages are produced only from fixed application vocabulary, never stderr.
            Self::IdentityMismatch(reason) => format!("worktree identity: {reason}"),
            Self::Target { operation, source } => format!("{operation}: {}", file_cause(source)),
            Self::Download { operation, source } => {
                format!("{operation}: {}", download_cause(source))
            }
            Self::File { operation, source } => format!(
                "{operation}: {}",
                match source {
                    crate::PureError::Io(error) => format!(
                        "target file I/O {:?}; os_code={:?}",
                        error.kind(),
                        error.raw_os_error()
                    ),
                    crate::PureError::PermissionDenied(_) => "target file permission denied".into(),
                    _ => "target file operation failed; no structured cause is available".into(),
                }
            ),
            Self::InvalidResource(_) => "worktree backend or owned-path validation failed".into(),
        };
        message.chars().take(2048).collect()
    }
}

/// Preserve the transfer phase and typed cause without reflecting paths or arbitrary helper text.
pub(super) fn download_cause(error: &WorkspaceDownloadError) -> String {
    match error {
        WorkspaceDownloadError::Path(source) => file_cause(source),
        WorkspaceDownloadError::Open(source) => execution_error(source),
        WorkspaceDownloadError::Io(source) | WorkspaceDownloadError::Read(source) => format!(
            "file transfer IO {:?}; os={:?}",
            source.kind(),
            source.raw_os_error()
        ),
        WorkspaceDownloadError::TooLarge { limit } => {
            format!("file transfer exceeds {limit} bytes")
        }
        WorkspaceDownloadError::Incomplete => "file transfer incomplete".into(),
    }
}
fn execution_error(error: &pl_remote_helper::ExecutionError) -> String {
    use pl_remote_helper::ExecutionError;
    match error {
        ExecutionError::Io { source, .. } => {
            format!("IO {:?}; os={:?}", source.kind(), source.raw_os_error())
        }
        ExecutionError::TargetIo(source) => {
            format!("target IO {:?}; os={:?}", source.kind, source.raw_os_error)
        }
        ExecutionError::InvalidInput(_) => "invalid execution input".into(),
        ExecutionError::Disconnected(_) => "execution disconnected; result may be unknown".into(),
        ExecutionError::Protocol(_) | ExecutionError::ProtocolMismatch { .. } => {
            "execution protocol failure".into()
        }
        ExecutionError::Cancelled => "execution cancelled".into(),
        ExecutionError::CollectFailed { cause, .. } => {
            format!("output incomplete: {}", execution_error(cause))
        }
        ExecutionError::Http(_) => "HTTP egress failed".into(),
    }
}

pub(super) fn file_cause(error: &pl_tool::workspace_file::WorkspaceFileError) -> String {
    use pl_tool::workspace_file::WorkspaceFileError;
    match error {
        WorkspaceFileError::Execution(source) => execution_error(source),
        WorkspaceFileError::Removal(source) => {
            format!("removal unconfirmed: {}", execution_error(source))
        }
        WorkspaceFileError::Policy(_) => "workspace path policy rejected".into(),
    }
}
