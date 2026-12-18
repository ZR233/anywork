use std::fmt;
use std::path::{Path, PathBuf};

use super::error::{WorktreeCreateFailure, WorktreeError};
use super::git_path::{
    MAX_ADMIN_BACKLINK_BYTES, checked_admin_dir, decode_backlink, resolved_git_path,
};
use futures::FutureExt;
use futures::future::BoxFuture;
pub use pl_git::Registration as RegisteredWorktree;
use pl_remote_helper::git::{Action, Response};

/// Backends that only serve part of the worktree surface report the gap explicitly.
macro_rules! unsupported_backend {
    ($operation:literal) => {
        Err(WorktreeError::Embedded(pl_git::Failure::Unsupported(
            $operation.into(),
        )))
    };
}

/// Target-side path of one managed location relative to the pool's anchor directory.
fn pool_relative(anchor: &Path, path: &Path) -> Result<String, WorktreeError> {
    path.strip_prefix(anchor)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .map_err(|_| {
            WorktreeError::InvalidResource("worktree path is outside the managed pool".into())
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeStatus {
    pub head: String,
    pub branch: Option<String>,
    pub changed_files: Vec<String>,
    pub ignored_files: Vec<String>,
    pub site_id: String,
}

pub trait WorktreeBackend: fmt::Debug + Send + Sync {
    /// Proves commit delivery without rewriting or deleting any reference.
    fn is_ancestor<'a>(
        &'a self,
        repo_root: &'a Path,
        ancestor: &'a str,
        descendant: &'a str,
    ) -> BoxFuture<'a, Result<bool, WorktreeError>>;

    fn resolve_repo_root<'a>(
        &'a self,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<PathBuf, WorktreeError>>;

    fn create_parent<'a>(
        &'a self,
        pool_root: &'a Path,
        target_path: &'a Path,
    ) -> BoxFuture<'a, Result<(), WorktreeError>>;

    fn path_exists<'a>(
        &'a self,
        pool_root: &'a Path,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<bool, WorktreeError>>;

    fn create<'a>(
        &'a self,
        repo_root: &'a Path,
        target_path: &'a Path,
        base_commit: &'a str,
    ) -> BoxFuture<'a, Result<(), WorktreeCreateFailure>>;

    fn resolve_head<'a>(
        &'a self,
        worktree_path: &'a Path,
    ) -> BoxFuture<'a, Result<String, WorktreeError>>;

    fn site<'a>(
        &'a self,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<(String, String), WorktreeError>> {
        async move {
            let status = self.status(path).await?;
            Ok((status.head, status.site_id))
        }
        .boxed()
    }

    fn status<'a>(
        &'a self,
        worktree_path: &'a Path,
    ) -> BoxFuture<'a, Result<WorktreeStatus, WorktreeError>>;

    fn remove<'a>(
        &'a self,
        repo_root: &'a Path,
        target_path: &'a Path,
        force: bool,
        expected_head: Option<&'a str>,
        expected_site: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), WorktreeError>>;

    /// Lists the worktrees this repository has registered, as Git itself reports them.
    ///
    /// This is the repository's own identity statement: an expected directory alone cannot prove
    /// ownership. Branches and HEAD are not identity.
    fn worktree_list<'a>(
        &'a self,
        repo_root: &'a Path,
    ) -> BoxFuture<'a, Result<Vec<RegisteredWorktree>, WorktreeError>>;

    /// The Git directory a directory shares with the repository it belongs to.
    ///
    /// Two directories of the same repository answer with the same common Git directory, and a
    /// directory that belongs to another repository answers with a different one, which is what makes
    /// this a repository identity fact rather than a path convention.
    fn git_common_dir<'a>(&'a self, path: &'a Path)
    -> BoxFuture<'a, Result<String, WorktreeError>>;

    /// Reads the checkout backlink from its Git worktree admin directory after checking that the
    /// admin directory is a direct registration under the already verified common directory.
    fn worktree_backlink<'a>(
        &'a self,
        path: &'a Path,
        common_dir: &'a str,
    ) -> BoxFuture<'a, Result<String, WorktreeError>>;

    /// Resolves a starting reference in the repository, defaulting to its `HEAD`.
    fn resolve_ref<'a>(
        &'a self,
        _repo_root: &'a Path,
        _base_ref: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String, WorktreeError>> {
        async move { unsupported_backend!("resolve starting reference") }.boxed()
    }

    /// Lists the repository's branches and its current checkout with one read.
    fn list_branches<'a>(
        &'a self,
        _repo_root: &'a Path,
    ) -> BoxFuture<'a, Result<pl_git::RepositoryBranchListing, WorktreeError>> {
        async move { unsupported_backend!("list repository branches") }.boxed()
    }

    /// Creates a named branch at one managed checkout's current commit.
    fn create_branch<'a>(
        &'a self,
        _worktree_path: &'a Path,
        _branch: &'a str,
    ) -> BoxFuture<'a, Result<pl_git::BranchInfo, WorktreeError>> {
        async move { unsupported_backend!("create branch in checkout") }.boxed()
    }

    /// Captures a managed checkout into the hidden archive snapshot ref.
    fn capture_snapshot<'a>(
        &'a self,
        _worktree_path: &'a Path,
        _snapshot_ref: &'a str,
    ) -> BoxFuture<'a, Result<pl_git::WorktreeSnapshotInfo, WorktreeError>> {
        async move { unsupported_backend!("capture worktree snapshot") }.boxed()
    }

    /// Rebuilds one managed checkout from its hidden archive snapshot ref.
    fn restore_snapshot<'a>(
        &'a self,
        _repo_root: &'a Path,
        _target_path: &'a Path,
        _snapshot_ref: &'a str,
        _preferred_branch: Option<&'a str>,
    ) -> BoxFuture<'a, Result<pl_git::RestoredWorktreeInfo, WorktreeError>> {
        async move { unsupported_backend!("restore worktree snapshot") }.boxed()
    }

    /// Deletes one hidden archive snapshot ref, reporting whether it existed.
    fn delete_snapshot<'a>(
        &'a self,
        _repo_root: &'a Path,
        _snapshot_ref: &'a str,
    ) -> BoxFuture<'a, Result<bool, WorktreeError>> {
        async move { unsupported_backend!("delete worktree snapshot") }.boxed()
    }

    /// Moves one registered checkout to its new managed location, repairing both Git links.
    fn move_worktree<'a>(
        &'a self,
        _repo_root: &'a Path,
        _old_path: &'a Path,
        _new_path: &'a Path,
    ) -> BoxFuture<'a, Result<pl_git::MovedWorktreeInfo, WorktreeError>> {
        async move { unsupported_backend!("move worktree") }.boxed()
    }
}

#[derive(Debug, Clone)]
pub struct ExecutorWorktreeBackend {
    executor: pl_remote_helper::Executor,
}

impl ExecutorWorktreeBackend {
    pub fn new(executor: pl_remote_helper::Executor) -> Self {
        Self { executor }
    }
    fn files(
        &self,
        root: &str,
    ) -> Result<pl_tool::workspace_file::ExecutorWorkspaceFileBackend, WorktreeError> {
        pl_tool::workspace_file::ExecutorWorkspaceFileBackend::new(self.executor.clone(), root)
            .map_err(|source| WorktreeError::Target {
                operation: "bind worktree files",
                source,
            })
    }
    fn path(&self, path: &Path) -> Result<pl_remote_helper::TargetPath, WorktreeError> {
        let path = path
            .to_str()
            .ok_or_else(|| WorktreeError::InvalidResource("worktree path is not UTF-8".into()))?;
        // A Windows PathBuf may contain host separators after allocation. Interpret them
        // at the remote Git boundary, without changing native POSIX filename semantics.
        let path = super::git_path::workspace_path_text(
            Path::new(path),
            !self.executor.is_local() && self.executor.target_info().os == "linux",
        )
        .map_err(|error| WorktreeError::InvalidResource(error.to_string()))?;
        self.executor
            .path(path)
            .map_err(|source| WorktreeError::Target {
                operation: "resolve worktree path",
                source: source.into(),
            })
    }
    async fn request(&self, path: &Path, action: Action) -> Result<Response, WorktreeError> {
        self.executor
            .git(&self.path(path)?, action)
            .await
            .map_err(|_| WorktreeError::OutcomeUnknown)?
            .map_err(WorktreeError::Embedded)
    }
    async fn git_path(&self, path: &Path, action: Action) -> Result<String, WorktreeError> {
        match self.request(path, action).await? {
            Response::Path(path) => Ok(path),
            _ => Err(WorktreeError::OutcomeUnknown),
        }
    }
}

impl WorktreeBackend for ExecutorWorktreeBackend {
    fn is_ancestor<'a>(
        &'a self,
        repo_root: &'a Path,
        ancestor: &'a str,
        descendant: &'a str,
    ) -> BoxFuture<'a, Result<bool, WorktreeError>> {
        async move {
            match self
                .request(
                    repo_root,
                    Action::Contains {
                        ancestor: ancestor.into(),
                        descendant: descendant.into(),
                    },
                )
                .await?
            {
                Response::Contains(value) => Ok(value),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn worktree_backlink<'a>(
        &'a self,
        path: &'a Path,
        common_dir: &'a str,
    ) -> BoxFuture<'a, Result<String, WorktreeError>> {
        async move {
            let raw = self.git_path(path, Action::Admin).await?;
            let admin = checked_admin_dir(&raw, common_dir)?;
            // Git-confirmed metadata can live outside the checkout. It receives a
            // separate confined file view on the same concrete executor, never a new connection.
            let common =
                self.executor
                    .path(common_dir)
                    .map_err(|source| WorktreeError::Target {
                        operation: "resolve Git common directory",
                        source: source.into(),
                    })?;
            let canonical = self
                .executor
                .fs()
                .canonicalize(&common)
                .await
                .map_err(|source| WorktreeError::Target {
                    operation: "canonicalize Git common directory",
                    source: source.into(),
                })?;
            // Compare with the same Git identity rules as the owning manager.
            // Windows Git identity is case folded, while the physical file view
            // must retain the canonical target spelling returned by the OS.
            if resolved_git_path(common.as_str(), "") != resolved_git_path(canonical.as_str(), "") {
                return Err(WorktreeError::IdentityMismatch(
                    "Git common directory changed physical identity".into(),
                ));
            }
            let files = self.files(canonical.as_str())?;
            let backlink = self
                .executor
                .join_path(
                    &self
                        .executor
                        .path(&admin)
                        .map_err(|source| WorktreeError::Target {
                            operation: "resolve Git admin directory",
                            source: source.into(),
                        })?,
                    "gitdir",
                )
                .map_err(|source| WorktreeError::Target {
                    operation: "resolve Git admin backlink",
                    source: source.into(),
                })?;
            let mut bytes = Vec::new();
            files
                .copy_capture_bounded(
                    backlink.as_str(),
                    &mut bytes,
                    MAX_ADMIN_BACKLINK_BYTES as u64,
                )
                .await
                .map_err(|source| WorktreeError::Download {
                    operation: "read Git admin backlink",
                    source,
                })?;
            decode_backlink(&bytes, &admin)
        }
        .boxed()
    }

    fn resolve_repo_root<'a>(
        &'a self,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<PathBuf, WorktreeError>> {
        async move {
            let root = self.git_path(path, Action::Root).await?;
            let root = self.path(Path::new(&root))?;
            self.executor
                .fs()
                .canonicalize(&root)
                .await
                .map(|path| PathBuf::from(path.as_str()))
                .map_err(|source| WorktreeError::Target {
                    operation: "canonicalize repository root",
                    source: source.into(),
                })
        }
        .boxed()
    }

    fn create_parent<'a>(
        &'a self,
        pool_root: &'a Path,
        target_path: &'a Path,
    ) -> BoxFuture<'a, Result<(), WorktreeError>> {
        async move {
            let anchor = super::manager::pool_anchor(pool_root).ok_or_else(|| {
                WorktreeError::InvalidResource("worktree pool root has no anchor".into())
            })?;
            let target = self.path(target_path)?;
            let parent = self
                .executor
                .parent_path(&target)
                .map_err(|source| WorktreeError::Target {
                    operation: "resolve worktree parent",
                    source: source.into(),
                })?
                .ok_or_else(|| {
                    WorktreeError::InvalidResource("worktree target has no parent".into())
                })?;
            let relative = pool_relative(anchor, Path::new(parent.as_str()))?;
            let root = self.path(anchor)?;
            self.executor
                .fs()
                .create_dir(&root, true)
                .await
                .map_err(|source| WorktreeError::Target {
                    operation: "create worktree pool anchor",
                    source: source.into(),
                })?;
            let files = self.files(root.as_str())?;
            // Only the managed pool suffix is created: a business repository never receives a
            // worktree pool directory or its ignore file.
            files
                .create_directory(relative, None)
                .await
                .map_err(|source| WorktreeError::File {
                    operation: "create worktree pool parent",
                    source,
                })
        }
        .boxed()
    }

    fn path_exists<'a>(
        &'a self,
        pool_root: &'a Path,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<bool, WorktreeError>> {
        async move {
            let anchor = super::manager::pool_anchor(pool_root).ok_or_else(|| {
                WorktreeError::InvalidResource("worktree pool root has no anchor".into())
            })?;
            let target = self.path(path)?;
            let relative = pool_relative(anchor, Path::new(target.as_str()))?;
            let root = self.path(anchor)?;
            self.files(root.as_str())?
                .inspect_path(relative, None)
                .await
                .map(|stat| stat.is_some())
                .map_err(|source| WorktreeError::Target {
                    operation: "stat worktree path",
                    source,
                })
        }
        .boxed()
    }

    fn create<'a>(
        &'a self,
        repo_root: &'a Path,
        target_path: &'a Path,
        base_commit: &'a str,
    ) -> BoxFuture<'a, Result<(), WorktreeCreateFailure>> {
        async move {
            let target = self
                .path(target_path)
                .map_err(WorktreeCreateFailure::no_side_effects)?
                .as_str()
                .to_owned();
            match self
                .request(
                    repo_root,
                    Action::Create {
                        target,
                        base: base_commit.into(),
                    },
                )
                .await
            {
                Ok(Response::Done) => Ok(()),
                Err(e @ WorktreeError::Embedded(pl_git::Failure::Unsupported(_))) => {
                    Err(WorktreeCreateFailure::no_side_effects(e))
                }
                Err(e) => Err(WorktreeCreateFailure::may_have_created(e)),
                _ => Err(WorktreeCreateFailure::may_have_created(
                    WorktreeError::OutcomeUnknown,
                )),
            }
        }
        .boxed()
    }

    fn resolve_head<'a>(
        &'a self,
        worktree_path: &'a Path,
    ) -> BoxFuture<'a, Result<String, WorktreeError>> {
        async move {
            match self.request(worktree_path, Action::Head).await? {
                Response::Head(head) => head.ok_or(WorktreeError::MissingHead),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn site<'a>(
        &'a self,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<(String, String), WorktreeError>> {
        async move {
            match self.request(path, Action::Site).await? {
                Response::Site { head, site_id } => Ok((head, site_id)),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn status<'a>(
        &'a self,
        worktree_path: &'a Path,
    ) -> BoxFuture<'a, Result<WorktreeStatus, WorktreeError>> {
        async move {
            match self.request(worktree_path, Action::Status).await? {
                Response::Status(status, site_id) => Ok(WorktreeStatus {
                    head: status.head,
                    branch: status.branch,
                    changed_files: status.changed_files,
                    ignored_files: status.ignored_files,
                    site_id,
                }),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn remove<'a>(
        &'a self,
        repo_root: &'a Path,
        target_path: &'a Path,
        force: bool,
        expected_head: Option<&'a str>,
        expected_site: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), WorktreeError>> {
        async move {
            let target = self.path(target_path)?.as_str().to_owned();
            match self
                .request(
                    repo_root,
                    Action::Remove {
                        target,
                        force,
                        expected_head: expected_head.map(str::to_owned),
                        expected_site: expected_site.map(str::to_owned),
                    },
                )
                .await?
            {
                Response::Done => Ok(()),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn worktree_list<'a>(
        &'a self,
        repo_root: &'a Path,
    ) -> BoxFuture<'a, Result<Vec<RegisteredWorktree>, WorktreeError>> {
        async move {
            match self.request(repo_root, Action::List).await? {
                Response::List(list) => Ok(list),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }
    fn git_common_dir<'a>(
        &'a self,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<String, WorktreeError>> {
        self.git_path(path, Action::Common).boxed()
    }

    fn resolve_ref<'a>(
        &'a self,
        repo_root: &'a Path,
        base_ref: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String, WorktreeError>> {
        async move {
            match self
                .request(
                    repo_root,
                    Action::ResolveRef {
                        base_ref: base_ref.map(str::to_owned),
                    },
                )
                .await?
            {
                Response::Resolved(commit) => Ok(commit),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn list_branches<'a>(
        &'a self,
        repo_root: &'a Path,
    ) -> BoxFuture<'a, Result<pl_git::RepositoryBranchListing, WorktreeError>> {
        async move {
            match self.request(repo_root, Action::ListBranches).await? {
                Response::Branches(listing) => Ok(listing),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn create_branch<'a>(
        &'a self,
        worktree_path: &'a Path,
        branch: &'a str,
    ) -> BoxFuture<'a, Result<pl_git::BranchInfo, WorktreeError>> {
        async move {
            match self
                .request(
                    worktree_path,
                    Action::CreateBranch {
                        branch: branch.to_owned(),
                    },
                )
                .await?
            {
                Response::Branch(info) => Ok(info),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn capture_snapshot<'a>(
        &'a self,
        worktree_path: &'a Path,
        snapshot_ref: &'a str,
    ) -> BoxFuture<'a, Result<pl_git::WorktreeSnapshotInfo, WorktreeError>> {
        async move {
            match self
                .request(
                    worktree_path,
                    Action::CaptureSnapshot {
                        snapshot_ref: snapshot_ref.to_owned(),
                    },
                )
                .await?
            {
                Response::Snapshot(info) => Ok(info),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn restore_snapshot<'a>(
        &'a self,
        repo_root: &'a Path,
        target_path: &'a Path,
        snapshot_ref: &'a str,
        preferred_branch: Option<&'a str>,
    ) -> BoxFuture<'a, Result<pl_git::RestoredWorktreeInfo, WorktreeError>> {
        async move {
            let target = self.path(target_path)?.as_str().to_owned();
            match self
                .request(
                    repo_root,
                    Action::RestoreSnapshot {
                        target,
                        snapshot_ref: snapshot_ref.to_owned(),
                        preferred_branch: preferred_branch.map(str::to_owned),
                    },
                )
                .await?
            {
                Response::Restored(info) => Ok(info),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn delete_snapshot<'a>(
        &'a self,
        repo_root: &'a Path,
        snapshot_ref: &'a str,
    ) -> BoxFuture<'a, Result<bool, WorktreeError>> {
        async move {
            match self
                .request(
                    repo_root,
                    Action::DeleteSnapshot {
                        snapshot_ref: snapshot_ref.to_owned(),
                    },
                )
                .await?
            {
                Response::Deleted(deleted) => Ok(deleted),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }

    fn move_worktree<'a>(
        &'a self,
        repo_root: &'a Path,
        old_path: &'a Path,
        new_path: &'a Path,
    ) -> BoxFuture<'a, Result<pl_git::MovedWorktreeInfo, WorktreeError>> {
        async move {
            let old = self.path(old_path)?.as_str().to_owned();
            let new = self.path(new_path)?.as_str().to_owned();
            match self
                .request(
                    repo_root,
                    Action::MoveWorktree {
                        old_path: old,
                        new_path: new,
                    },
                )
                .await?
            {
                Response::Moved(info) => Ok(info),
                _ => Err(WorktreeError::OutcomeUnknown),
            }
        }
        .boxed()
    }
}
