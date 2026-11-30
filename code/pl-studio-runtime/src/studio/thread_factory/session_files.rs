//! Bind one Thread's execution-side session layout before tools freeze the workspace.
use super::errors::resource_error;
use crate::thread_assembler::ThreadAssemblyError;
use pl_tool::workspace::{SessionFiles, ToolWorkspace, WorkspaceMutability};

/// Attaches [`SessionFiles::new`] using the original Thread identity.
///
/// Call this before [`ToolWorkspace`] is cloned into a frozen tool binding so
/// refresh, permissions, and host facts share one layout. The Thread key is
/// hashed once here; callers must not hash a `task-` key again.
pub(super) fn bind_thread_session_files(
    workspace: ToolWorkspace,
    thread_id: &str,
) -> ToolWorkspace {
    let lsp = workspace.lsp_runtime();
    ToolWorkspace::new(
        workspace
            .workspace()
            .clone()
            .with_session_files(SessionFiles::new(thread_id)),
    )
    .with_lsp_runtime(lsp)
}

/// Creates this Thread's temp/artifacts through the physical backend.
///
/// ReadOnly workspaces keep the bound layout but do not create directories.
/// Infrastructure preparation uses a confined backend so directory write policy
/// cannot refuse pool ignore files, and HostGranted never opens an arbitrary host path.
pub(super) async fn prepare_bound_session_files(
    workspace: &ToolWorkspace,
    execution: &pl_tool::command::WorkspaceExecutionBinding,
) -> Result<(), ThreadAssemblyError> {
    let files = workspace
        .workspace()
        .session_files()
        .cloned()
        .ok_or_else(|| {
            resource_error(
                "prepare Thread session files",
                std::io::Error::other("Thread workspace is missing bound session files"),
            )
        })?;
    if workspace.workspace().mutability() == WorkspaceMutability::ReadOnly {
        return Ok(());
    }
    let backend = execution.files();
    pl_tool::workspace::SessionTempBackend::new(&backend)
        .migrate(&files)
        .await
        .map_err(|error| resource_error("migrate Thread temp files", error))?;
    pl_tool::workspace::prepare_session_files(&backend, &files)
        .await
        .map_err(|error| resource_error("prepare Thread session files", error))
}
