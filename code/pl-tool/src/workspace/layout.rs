//! Idempotent execution-side layout preparation for sessions and worktree pools.
//!
//! Pool `.gitignore` files (`*\n`) are created only when absent; existing ignore
//! bytes are left untouched. Callers reuse [`WorkspaceFileBackend`] rather than a
//! second filesystem router.
//!
//! Managed worktrees live in the user-level pool below the Studio home. The
//! in-repository pool (`<repo>/.anywork/worktrees/`) is retired: its constants stay here
//! only so cleanup can still recognise and remove old locations, and no ignore file is
//! written into a business repository for new worktrees.

use std::path::{Path, PathBuf};

use pl_protocol::Result;

use super::session_files::SessionFiles;
use crate::workspace::WriteMode;
use crate::workspace_file::{
    WorkspaceFileBackend, WorkspaceFileStat, WorkspaceFileStatRequest, WorkspaceFileWriteRequest,
};

/// Contents written into a newly created pool `.gitignore`. Existing files are not replaced.
pub const POOL_GITIGNORE: &str = "*\n";

/// Relative path of the sessions pool inside a workspace.
pub const SESSIONS_POOL: &str = ".anywork/sessions";

/// Retired relative path of the worktree run pool inside a repository.
///
/// Current managed worktrees live in the user-level pool; this constant only identifies
/// legacy locations for cleanup.
pub const WORKTREES_POOL: &str = ".anywork/worktrees";

/// Directory name of the managed worktree pool below a Studio home (`~/.anywork/worktrees`).
pub const WORKTREES_HOME_DIR: &str = "worktrees";

/// Directory name of the nested child pool inside one session slot.
pub const WORKTREE_CHILDREN_DIR: &str = "children";

/// Prepares one Thread's execution-side directories through an existing file backend.
///
/// Creates the sessions pool ignore (when missing), then this Thread's `temp`,
/// `artifacts`, and `temp/commands` directories. Existing ignore files keep their bytes.
///
/// # Errors
/// Returns backend I/O or workspace-escape errors from the underlying file backend.
pub async fn prepare_session_files<B>(backend: &B, files: &SessionFiles) -> Result<()>
where
    B: WorkspaceFileBackend,
{
    if !files.is_flat() {
        ensure_pool_gitignore(backend, SESSIONS_POOL).await?;
    }
    create_directory(backend, files.scratch()).await?;
    create_directory(backend, files.artifacts()).await?;
    create_directory(backend, files.commands()).await?;
    Ok(())
}

/// Prepares the retired in-repository worktree pool and its non-overwriting ignore file.
///
/// Only cleanup of legacy locations needs this: new worktrees are never created inside a
/// business repository.
///
/// # Errors
/// Returns backend I/O or workspace-escape errors from the underlying file backend.
pub async fn prepare_worktree_pool<B>(backend: &B) -> Result<()>
where
    B: WorkspaceFileBackend,
{
    ensure_pool_gitignore(backend, WORKTREES_POOL).await
}

/// Absolute parent directory of one managed worktree in the user-level pool below `home`.
///
/// Root sessions use `<home>/worktrees/<thread-slot>`; child worktrees use
/// `<home>/worktrees/<thread-slot>/children/<child-slot>`. Slots are the caller's stable
/// directory keys and must each be a single path component.
///
/// # Errors
/// Returns a tool error when a slot is not one plain path component or `home` is not absolute.
pub fn worktree_pool_parent(
    home: &Path,
    thread_slot: &str,
    child_slot: Option<&str>,
) -> Result<PathBuf> {
    if !home.is_absolute() {
        return Err(crate::tool_error(
            "workspace",
            "the worktree pool home must be an absolute path",
        ));
    }
    let parent = home
        .join(WORKTREES_HOME_DIR)
        .join(checked_slot(thread_slot)?);
    Ok(match child_slot {
        Some(child) => parent
            .join(WORKTREE_CHILDREN_DIR)
            .join(checked_slot(child)?),
        None => parent,
    })
}

/// Prepares one worktree pool parent directory through the execution-side file backend.
///
/// `backend` is rooted at the managed pool and `parent` is one
/// [`worktree_pool_parent`] location inside it. Only the missing suffix below that root is
/// created, so this never writes an ignore file into a business repository.
///
/// # Errors
/// Returns a tool error for a parent outside the pool root and backend I/O or confinement
/// errors from the underlying file backend.
pub async fn prepare_worktree_pool_parent<B>(
    backend: &B,
    pool_root: &Path,
    parent: &Path,
) -> Result<()>
where
    B: WorkspaceFileBackend,
{
    let relative = parent.strip_prefix(pool_root).map_err(|_| {
        crate::tool_error(
            "workspace",
            format!(
                "worktree pool path '{}' is outside the managed pool",
                parent.display()
            ),
        )
    })?;
    create_directory(backend, relative.to_path_buf()).await
}

fn checked_slot(slot: &str) -> Result<&str> {
    let mut components = Path::new(slot).components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(name)), None)
            if name.to_str() == Some(slot) && !slot.is_empty() =>
        {
            Ok(slot)
        }
        _ => Err(crate::tool_error(
            "workspace",
            format!("worktree pool slot '{slot}' is not one directory name"),
        )),
    }
}

/// Ensures a command capture parent directory and the sessions pool exist before first write.
///
/// # Errors
/// Returns backend I/O or workspace-escape errors from the underlying file backend.
pub async fn prepare_command_capture<B>(
    backend: &B,
    capture_file: &Path,
    files: Option<&SessionFiles>,
) -> Result<()>
where
    B: WorkspaceFileBackend,
{
    if !files.is_some_and(SessionFiles::is_flat) {
        ensure_pool_gitignore(backend, SESSIONS_POOL).await?;
    }
    let Some(parent) = capture_file.parent() else {
        return Ok(());
    };
    create_directory(backend, parent.to_path_buf()).await
}

async fn ensure_pool_gitignore<B>(backend: &B, pool: &str) -> Result<()>
where
    B: WorkspaceFileBackend,
{
    create_directory(backend, PathBuf::from(pool)).await?;
    let ignore = format!("{pool}/.gitignore");
    if regular_ignore_file(backend, &ignore).await?.is_some() {
        return Ok(());
    }
    match backend
        .write_text(WorkspaceFileWriteRequest {
            mode: WriteMode::Create,
            path: ignore.clone(),
            cwd: None,
            content: POOL_GITIGNORE.to_string(),
        })
        .await
    {
        Ok(()) => Ok(()),
        Err(error) => match regular_ignore_file(backend, &ignore).await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(error),
            Err(observe) => Err(observe),
        },
    }
}

async fn regular_ignore_file<B>(backend: &B, path: &str) -> Result<Option<WorkspaceFileStat>>
where
    B: WorkspaceFileBackend,
{
    let Some(stat) = backend
        .stat_optional(WorkspaceFileStatRequest {
            path: path.to_string(),
            cwd: None,
        })
        .await?
    else {
        return Ok(None);
    };
    if stat.is_file && !stat.is_dir {
        return Ok(Some(stat));
    }
    Err(crate::tool_error(
        "workspace",
        format!("pool ignore '{path}' is not a regular file"),
    ))
}

async fn create_directory<B>(backend: &B, path: PathBuf) -> Result<()>
where
    B: WorkspaceFileBackend,
{
    let relative = posix_relative(&path);
    if relative == "." {
        return Ok(());
    }
    backend.create_directory(relative, None).await
}

fn posix_relative(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    let trimmed = value.trim_end_matches('/');
    if trimmed.is_empty() {
        ".".to_string()
    } else {
        trimmed.to_string()
    }
}
