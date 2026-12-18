//! Bind one Thread's execution-side session layout before tools freeze the workspace.
use super::errors::resource_error;
use crate::session::ThreadAssemblyError;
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
/// cannot refuse the managed runtime pool layout.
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
    prepare_bound_session_files_inner(&backend, &files, false).await
}

/// Refreshes this Thread's session directories only when its workspace root still exists.
///
/// Background catalog refresh must never resurrect a deleted worktree or publish a bogus tool
/// refresh error while the worktree is missing (missing workspaces have their own recovery owner).
pub(super) async fn prepare_bound_session_files_for_refresh(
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
    prepare_bound_session_files_inner(&backend, &files, true).await
}

async fn workspace_root_exists(
    backend: &pl_tool::workspace_file::ExecutorWorkspaceFileBackend,
) -> Result<bool, ThreadAssemblyError> {
    Ok(backend
        .inspect_path(".".to_owned(), None)
        .await
        .map_err(|error| resource_error("inspect Thread workspace root", error))?
        .is_some_and(|stat| stat.is_dir))
}

async fn prepare_bound_session_files_inner(
    backend: &pl_tool::workspace_file::ExecutorWorkspaceFileBackend,
    files: &SessionFiles,
    allow_missing_workspace: bool,
) -> Result<(), ThreadAssemblyError> {
    if !workspace_root_exists(backend).await? {
        if allow_missing_workspace {
            return Ok(());
        }
        return Err(resource_error(
            "prepare Thread session files",
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Thread workspace directory does not exist",
            ),
        ));
    }
    let migrated = pl_tool::workspace::SessionTempBackend::new(backend)
        .migrate(files)
        .await;
    if let Err(error) = migrated {
        if allow_missing_workspace && !workspace_root_exists(backend).await? {
            return Ok(());
        }
        return Err(resource_error("migrate Thread temp files", error));
    }
    let prepared = pl_tool::workspace::prepare_session_files(backend, files).await;
    if let Err(error) = prepared {
        if allow_missing_workspace && !workspace_root_exists(backend).await? {
            return Ok(());
        }
        return Err(resource_error("prepare Thread session files", error));
    }
    Ok(())
}
