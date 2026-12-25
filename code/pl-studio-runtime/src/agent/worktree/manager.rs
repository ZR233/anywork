use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{
    RegisteredWorktree, WorktreeBackend, WorktreeCreateFailure, WorktreeError, WorktreeStatus,
};

/// Retired relative location of the in-repository worktree pool.
///
/// It is never allocated any more; the constant stays only so cleanup and legacy lease
/// validation still recognise the old stable leaf of an existing checkout.
pub const LEGACY_WORKTREE_DIR: &str = ".anywork/worktrees";
/// Directory name of the nested child pool inside one session slot.
pub const WORKTREE_CHILDREN_DIR: &str = "children";
/// File-name component of a session's own leaf in the retired pool.
pub const SESSION_WORKTREE_LEAF: &str = "session";
/// Leaf used when a repository root has no usable directory name.
const FALLBACK_REPO_COMPONENT: &str = "repo";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeHandle {
    pub path: PathBuf,
    /// Frozen creation provenance, not a constraint on the checkout's current HEAD.
    pub base_commit: String,
}

/// Failure phase of an exact child retirement, independent of the diagnostic text.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ChildRetirementError {
    #[error(transparent)]
    BeforeRemoval(WorktreeError),
    #[error(transparent)]
    Remove(WorktreeError),
    #[error(transparent)]
    Verify(WorktreeError),
}

/// Durable caller authorization for one exact, stopped child workspace identity.
/// The product owner must separately prove lease ownership, no active borrowers and writer ACK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRetirementRequest {
    pub delivery_target: PathBuf,
    pub expected_head: String,
    pub expected_common_dir: String,
    pub expected_site: String,
    /// Only permits discarding dirty or not-yet-integrated content. Git locks remain binding.
    pub force: bool,
}

/// Stable ownership determines the managed leaf, never the mutable Git state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeOwnership {
    Session { thread_id: String },
    Child { child_id: String },
}

impl WorktreeOwnership {
    pub fn leaf(&self) -> &str {
        match self {
            Self::Session { .. } => SESSION_WORKTREE_LEAF,
            Self::Child { child_id } => child_id,
        }
    }
}

/// Authorization is supplied by the owning lifecycle entry, not inferred from Git state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeCleanupPolicy {
    /// Independent Recovery cleanup must preserve all local content and requires a present site.
    Safe,
    /// An existing explicitly authorized cleanup may discard content, never bypassing Git locks.
    Discard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeCreateSpec {
    pub repo_root: PathBuf,
    pub root_thread_id: String,
    pub ownership: WorktreeOwnership,
    /// The caller's already resolved immutable commit. Creation forwards this value to Git and
    /// never chooses a Project/root checkout or resolves a mutable default branch itself.
    pub base_commit: String,
}

#[derive(Debug, Clone)]
pub struct WorktreeManager {
    /// User-level managed pool root: `<studio home>/worktrees` locally and
    /// `<remote home>/.anywork/worktrees` on an SSH target.
    pool_root: PathBuf,
    repo_root: PathBuf,
    backend: Arc<dyn WorktreeBackend>,
}

impl WorktreeManager {
    /// Uses the pool root and repository root already resolved by the caller.
    /// The manager preserves these frozen paths when allocating and checking owned handles.
    pub fn new(pool_root: PathBuf, repo_root: PathBuf, backend: Arc<dyn WorktreeBackend>) -> Self {
        Self {
            pool_root,
            repo_root,
            backend,
        }
    }

    pub fn pool_root(&self) -> &Path {
        &self.pool_root
    }

    pub async fn resolve_repository_root(
        backend: &dyn WorktreeBackend,
        project_path: &Path,
    ) -> Result<PathBuf, WorktreeError> {
        backend.resolve_repo_root(project_path).await
    }

    /// Managed leaf inside the user-level pool: `<pool>/<thread-slot>/<repo-name>` for a root
    /// session and `<pool>/<thread-slot>/children/<child-slot>/<repo-name>` for a child.
    pub fn allocate_path(
        pool_root: &Path,
        repo_root: &Path,
        root_thread_id: &str,
        ownership: &WorktreeOwnership,
    ) -> PathBuf {
        let slot = pool_root.join(safe_component(root_thread_id));
        let parent = match ownership {
            WorktreeOwnership::Session { .. } => slot,
            WorktreeOwnership::Child { .. } => slot
                .join(WORKTREE_CHILDREN_DIR)
                .join(safe_component(ownership.leaf())),
        };
        parent.join(repo_component(repo_root))
    }

    /// Stable leaf of the retired in-repository pool, used to find an existing legacy checkout
    /// before it is moved or cleaned up in place.
    pub fn legacy_allocate_path(
        repo_root: &Path,
        root_thread_id: &str,
        ownership: &WorktreeOwnership,
    ) -> PathBuf {
        repo_root
            .join(LEGACY_WORKTREE_DIR)
            .join(safe_component(root_thread_id))
            .join(safe_component(ownership.leaf()))
    }

    pub async fn resolve_head(&self, path: &Path) -> Result<String, WorktreeError> {
        self.backend.resolve_head(path).await
    }

    /// Whether the managed pool location exists on the execution target.
    pub(crate) async fn pooled_path_exists(&self, path: &Path) -> Result<bool, WorktreeError> {
        self.backend.path_exists(&self.pool_root, path).await
    }

    /// Whether a retired in-repository checkout still exists on the execution target.
    ///
    /// The legacy pool sits below its repository, so the repository supplies the anchor the
    /// backend stats against.
    pub(crate) async fn legacy_path_exists(&self, path: &Path) -> Result<bool, WorktreeError> {
        let pool = self.repo_root.join(LEGACY_WORKTREE_DIR);
        self.backend.path_exists(&pool, path).await
    }

    /// Whether one managed checkout exists on the execution target.
    ///
    /// A lease which still names the retired in-repository pool keeps that pool as its anchor
    /// until its own controlled move runs, so presence must be read through the pool that owns
    /// the path: reading it below the user-level pool reports an unusable managed path instead
    /// of the checkout's absence, which hides a missing legacy checkout from its diagnosis and
    /// keeps its stale Git registration from being released.
    async fn managed_path_exists(&self, path: &Path) -> Result<bool, WorktreeError> {
        if path.starts_with(self.repo_root.join(LEGACY_WORKTREE_DIR)) {
            self.legacy_path_exists(path).await
        } else {
            self.pooled_path_exists(path).await
        }
    }

    /// Resolves a starting reference for a new root worktree, defaulting to the repository HEAD.
    pub async fn resolve_ref(
        &self,
        repo_root: &Path,
        base_ref: Option<&str>,
    ) -> Result<String, WorktreeError> {
        self.backend.resolve_ref(repo_root, base_ref).await
    }

    /// Read-only listing of the repository's branches and its current checkout.
    pub async fn list_branches(
        &self,
        repo_root: &Path,
    ) -> Result<pl_git::RepositoryBranchListing, WorktreeError> {
        self.backend.list_branches(repo_root).await
    }

    /// Turns the managed checkout's detached HEAD into a named branch at the same commit.
    pub async fn create_branch(
        &self,
        worktree_path: &Path,
        branch: &str,
    ) -> Result<pl_git::BranchInfo, WorktreeError> {
        self.backend.create_branch(worktree_path, branch).await
    }

    /// Captures the checkout into its hidden archive snapshot ref.
    pub async fn capture_snapshot(
        &self,
        worktree_path: &Path,
        snapshot_ref: &str,
    ) -> Result<pl_git::WorktreeSnapshotInfo, WorktreeError> {
        self.backend
            .capture_snapshot(worktree_path, snapshot_ref)
            .await
    }

    /// Rebuilds one managed checkout from a hidden archive snapshot ref.
    pub async fn restore_snapshot(
        &self,
        target_path: &Path,
        snapshot_ref: &str,
        preferred_branch: Option<&str>,
    ) -> Result<pl_git::RestoredWorktreeInfo, WorktreeError> {
        self.backend
            .create_parent(&self.pool_root, target_path)
            .await?;
        self.backend
            .restore_snapshot(&self.repo_root, target_path, snapshot_ref, preferred_branch)
            .await
    }

    /// Deletes one hidden archive snapshot ref, reporting whether it existed.
    pub async fn delete_snapshot(&self, snapshot_ref: &str) -> Result<bool, WorktreeError> {
        self.backend
            .delete_snapshot(&self.repo_root, snapshot_ref)
            .await
    }

    /// Moves one registered checkout into the user-level pool, repairing both Git links.
    pub async fn move_worktree(
        &self,
        old_path: &Path,
        new_path: &Path,
    ) -> Result<pl_git::MovedWorktreeInfo, WorktreeError> {
        self.backend
            .move_worktree(&self.repo_root, old_path, new_path)
            .await
    }

    /// Pins the caller's actual clean checkout before a child or branch is created.
    pub(crate) async fn clean_spawn_head(&self, path: &Path) -> Result<String, WorktreeError> {
        let head = self.backend.resolve_head(path).await?;
        let status = self.backend.status(path).await?;
        if !status.changed_files.is_empty() {
            return Err(WorktreeError::InvalidResource(
                "请先完成 commit，使工作区干净后重试（包括已暂存、未暂存及未跟踪文件）".into(),
            ));
        }
        if status.head != head {
            return Err(WorktreeError::InvalidResource(
                "工作区 HEAD 在准备期间发生变化，请重试".into(),
            ));
        }
        Ok(head)
    }

    pub(crate) async fn registered_worktrees(
        &self,
    ) -> Result<Vec<super::RegisteredWorktree>, WorktreeError> {
        self.backend.worktree_list(&self.repo_root).await
    }

    /// Absence releases a deletion association, never authorizes deleting leftover files.
    pub(crate) async fn is_registered(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<bool, WorktreeError> {
        self.validate_handle(handle)?;
        let base = self.repo_root.to_string_lossy();
        let target = super::git_path::resolved_git_path(&handle.path.to_string_lossy(), &base)
            .ok_or_else(|| {
                WorktreeError::IdentityMismatch("managed path cannot be normalized".into())
            })?;
        Ok(self.registered_worktrees().await?.iter().any(|entry| {
            super::git_path::resolved_git_path(&entry.path, &base).as_deref()
                == Some(target.as_str())
        }))
    }

    pub(crate) async fn git_common_dir(
        &self,
        path: &Path,
    ) -> Result<Option<String>, WorktreeError> {
        let raw = self.backend.git_common_dir(path).await?;
        Ok(super::git_path::resolved_git_path(
            &raw,
            &path.to_string_lossy(),
        ))
    }

    /// Verifies physical repository/path identity without reading tracked, untracked or ignored files.
    pub async fn verify(&self, handle: &WorktreeHandle) -> Result<(), WorktreeError> {
        if !self.inspect_identity(handle).await?.0 {
            return Err(WorktreeError::Missing);
        }
        Ok(())
    }

    pub async fn preview(&self, handle: &WorktreeHandle) -> Result<WorktreeStatus, WorktreeError> {
        self.verify(handle).await?;
        self.backend.status(&handle.path).await
    }

    /// Git alone adjudicates creation conflicts. An uncertain failure retains cleanup ownership;
    /// the caller must not assume an error means no physical side effects occurred.
    pub async fn create(
        &self,
        spec: WorktreeCreateSpec,
    ) -> Result<WorktreeHandle, WorktreeCreateFailure> {
        if spec.repo_root != self.repo_root || spec.base_commit.trim().is_empty() {
            return Err(WorktreeCreateFailure::no_side_effects(
                WorktreeError::InvalidResource("repository or resolved base is invalid".into()),
            ));
        }
        let handle = WorktreeHandle {
            path: Self::allocate_path(
                &self.pool_root,
                &self.repo_root,
                &spec.root_thread_id,
                &spec.ownership,
            ),
            base_commit: spec.base_commit,
        };
        self.validate_handle(&handle)
            .map_err(WorktreeCreateFailure::no_side_effects)?;
        self.backend
            .create_parent(&self.pool_root, &handle.path)
            .await
            .map_err(WorktreeCreateFailure::no_side_effects)?;
        self.backend
            .create(&self.repo_root, &handle.path, &handle.base_commit)
            .await?;
        self.verify(&handle)
            .await
            .map_err(WorktreeCreateFailure::may_have_created)?;
        let created_head = self
            .backend
            .resolve_head(&handle.path)
            .await
            .map_err(WorktreeCreateFailure::may_have_created)?;
        if created_head != handle.base_commit {
            return Err(WorktreeCreateFailure::may_have_created(
                WorktreeError::IdentityMismatch(
                    "created worktree HEAD differs from the pinned base".into(),
                ),
            ));
        }
        Ok(handle)
    }

    fn validate_handle(&self, handle: &WorktreeHandle) -> Result<(), WorktreeError> {
        if managed_pool_relative(
            &self.pool_root,
            &handle.path,
            &repo_component(&self.repo_root),
        )
        .is_some()
        {
            return Ok(());
        }
        // A checkout created before the move still lives in its repository until its own
        // controlled migration or in-place cleanup runs, so its exact legacy leaf stays valid.
        let legacy_root = self.repo_root.join(LEGACY_WORKTREE_DIR);
        if handle.path.starts_with(&legacy_root)
            && handle.path.components().count() == legacy_root.components().count() + 2
        {
            return Ok(());
        }
        Err(WorktreeError::IdentityMismatch(
            "path is not an exact managed worktree leaf".into(),
        ))
    }

    /// Returns checkout presence and the exact registration. A missing checkout may retain
    /// a registration, but cannot supply the checkout identity needed to override its lock.
    async fn inspect_identity(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<(bool, Option<RegisteredWorktree>), WorktreeError> {
        self.validate_handle(handle)?;
        let exists = self.managed_path_exists(&handle.path).await?;
        let mut registered = self.registered_worktrees().await?;
        let target = super::git_path::resolved_git_path(
            &handle.path.to_string_lossy(),
            &self.repo_root.to_string_lossy(),
        )
        .ok_or_else(|| {
            WorktreeError::IdentityMismatch("managed path cannot be normalized".into())
        })?;
        let registration_index = registered.iter().position(|entry| {
            super::git_path::resolved_git_path(&entry.path, &self.repo_root.to_string_lossy())
                .as_deref()
                == Some(target.as_str())
        });
        if exists {
            let registration = registration_index.map(|index| &registered[index]);
            if registration.is_none_or(|entry| entry.prunable) {
                let matched_prunable = registration
                    .map(|entry| entry.prunable)
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "none".to_string());
                let registration_sample = registered
                    .iter()
                    .take(8)
                    .map(|entry| {
                        format!(
                            "path={}, normalized={:?}, prunable={}",
                            entry.path,
                            super::git_path::resolved_git_path(
                                &entry.path,
                                &self.repo_root.to_string_lossy()
                            ),
                            entry.prunable,
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                tracing::warn!(
                    target: "worktree",
                    reason = "registration_missing_or_prunable",
                    managed_path = %handle.path.display(),
                    repo_root = %self.repo_root.display(),
                    normalized_target = %target,
                    matched_prunable = %matched_prunable,
                    registered_count = registered.len(),
                    registration_sample = %registration_sample,
                    "worktree registration does not name the existing managed checkout"
                );
                return Err(WorktreeError::IdentityMismatch(
                    "registration does not name the existing managed checkout".into(),
                ));
            }
            let site = match self.git_common_dir(&handle.path).await {
                // A redirected or bare checkout cannot establish the managed identity.
                Err(WorktreeError::Embedded(pl_git::Failure::Unsupported(reason))) => {
                    return Err(WorktreeError::IdentityMismatch(reason));
                }
                result => result?,
            };
            let repository = self.git_common_dir(&self.repo_root).await?;
            if site.is_none() || site != repository {
                return Err(WorktreeError::IdentityMismatch(
                    "repository common-dir differs from the owning repository".into(),
                ));
            }
            let common = site.ok_or_else(|| {
                WorktreeError::IdentityMismatch(
                    "repository common-dir could not be confirmed".into(),
                )
            })?;
            let backlink = self
                .backend
                .worktree_backlink(&handle.path, &common)
                .await?;
            if backlink != format!("{target}/.git") {
                return Err(WorktreeError::IdentityMismatch(
                    "registration admin backlink names another checkout".into(),
                ));
            }
        }
        Ok((
            exists,
            registration_index.map(|index| registered.swap_remove(index)),
        ))
    }

    pub(crate) async fn child_cleanup_site(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<(Option<WorktreeStatus>, bool), WorktreeError> {
        let (exists, registered) = self.inspect_identity(handle).await?;
        Ok((
            if exists {
                Some(self.backend.status(&handle.path).await?)
            } else {
                None
            },
            registered.is_some(),
        ))
    }

    /// Forced lifecycle deletion needs identity and retry provenance, never a content scan.
    pub(crate) async fn removal_site(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<(Option<String>, bool), WorktreeError> {
        let (exists, registered) = self.inspect_identity(handle).await?;
        let site = if exists {
            Some(self.backend.site(&handle.path).await?.1)
        } else {
            None
        };
        Ok((site, registered.is_some()))
    }

    pub(crate) async fn has_session_pool_ignore(
        &self,
        handle: &WorktreeHandle,
    ) -> Result<bool, WorktreeError> {
        self.validate_handle(handle)?;
        self.backend
            .path_exists(
                &self.pool_root,
                &handle
                    .path
                    .join(pl_tool::workspace::SESSIONS_POOL)
                    .join(".gitignore"),
            )
            .await
    }

    async fn validate_child_delivery(
        &self,
        request: &WorktreeRetirementRequest,
    ) -> Result<(), WorktreeError> {
        if self.git_common_dir(&self.repo_root).await?.as_ref()
            != Some(&request.expected_common_dir)
            || self
                .git_common_dir(&request.delivery_target)
                .await?
                .as_ref()
                != Some(&request.expected_common_dir)
        {
            return Err(WorktreeError::IdentityMismatch(
                "close repository or actual delivery site changed".into(),
            ));
        }
        if !request.force {
            let delivered = self.backend.resolve_head(&request.delivery_target).await?;
            if !self
                .backend
                .is_ancestor(&self.repo_root, &request.expected_head, &delivered)
                .await?
            {
                return Err(WorktreeError::InvalidResource("child HEAD is not contained in the actual root delivery HEAD; integrate it or explicitly force close".into()));
            }
        }
        Ok(())
    }

    pub(crate) async fn validate_child_retirement(
        &self,
        handle: &WorktreeHandle,
        request: &WorktreeRetirementRequest,
    ) -> Result<(), WorktreeError> {
        self.validate_handle(handle)?;
        if handle
            .path
            .file_name()
            .is_some_and(|leaf| leaf == SESSION_WORKTREE_LEAF)
            || handle.path == request.delivery_target
            || !matches!(request.expected_head.len(), 40 | 64)
            || !request
                .expected_head
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || request.expected_common_dir.is_empty()
        {
            return Err(WorktreeError::InvalidResource(
                "retirement requires one stopped child and a distinct delivery target".into(),
            ));
        }
        let (site, _) = self.child_cleanup_site(handle).await?;
        let site = site.ok_or_else(|| {
            WorktreeError::IdentityMismatch(
                "child disappeared before removal; registration preserved".into(),
            )
        })?;
        if site.head != request.expected_head || site.site_id != request.expected_site {
            return Err(WorktreeError::IdentityMismatch(
                "child HEAD changed after the persisted deletion grant".into(),
            ));
        }
        if !request.force && !site.changed_files.is_empty() {
            return Err(WorktreeError::InvalidResource(
                "child has uncommitted or untracked changes; explicit force is required".into(),
            ));
        }
        self.validate_child_delivery(request).await
    }

    pub async fn retire_child(
        &self,
        handle: &WorktreeHandle,
        request: &WorktreeRetirementRequest,
    ) -> Result<(), WorktreeError> {
        self.retire_child_classified(handle, request)
            .await
            .map_err(|error| match error {
                ChildRetirementError::BeforeRemoval(error)
                | ChildRetirementError::Remove(error)
                | ChildRetirementError::Verify(error) => error,
            })
    }

    pub(crate) async fn retire_child_classified(
        &self,
        handle: &WorktreeHandle,
        request: &WorktreeRetirementRequest,
    ) -> Result<(), ChildRetirementError> {
        self.validate_child_retirement(handle, request)
            .await
            .map_err(ChildRetirementError::BeforeRemoval)?;
        self.backend
            .remove(
                &self.repo_root,
                &handle.path,
                request.force,
                Some(&request.expected_head),
                Some(&request.expected_site),
            )
            .await
            .map_err(ChildRetirementError::Remove)?;
        self.verify_child_retired(handle, &request.expected_common_dir)
            .await
            .map_err(ChildRetirementError::Verify)
    }

    pub(crate) async fn verify_child_retired(
        &self,
        handle: &WorktreeHandle,
        common: &str,
    ) -> Result<(), WorktreeError> {
        if self.git_common_dir(&self.repo_root).await?.as_deref() != Some(common) {
            return Err(WorktreeError::IdentityMismatch(
                "retired repository identity changed".into(),
            ));
        }
        let (exists, registered) = self.inspect_identity(handle).await?;
        if exists || registered.is_some() {
            return Err(WorktreeError::IdentityMismatch(
                "closed child path or exact registration is present; replacement preserved".into(),
            ));
        }
        Ok(())
    }

    /// Ordinary cleanup never overrides a Git worktree lock.
    pub async fn cleanup(
        &self,
        handle: &WorktreeHandle,
        policy: WorktreeCleanupPolicy,
    ) -> Result<(), WorktreeError> {
        self.cleanup_with_authority(handle, policy, None).await
    }

    pub(crate) async fn cleanup_with_authority(
        &self,
        handle: &WorktreeHandle,
        policy: WorktreeCleanupPolicy,
        expected_site: Option<&str>,
    ) -> Result<(), WorktreeError> {
        let (exists, registered) = self.inspect_identity(handle).await?;
        let observed = if policy == WorktreeCleanupPolicy::Safe {
            if !exists {
                return Err(WorktreeError::Missing);
            }
            let status = self.backend.status(&handle.path).await?;
            if !status.changed_files.is_empty() || !status.ignored_files.is_empty() {
                return Err(WorktreeError::InvalidResource(
                    "cleanup refused tracked, untracked or ignored local content".into(),
                ));
            }
            Some((status.head, status.site_id))
        } else if exists {
            Some(self.backend.site(&handle.path).await?)
        } else {
            None
        };
        if let Some(expected) = expected_site
            && observed.as_ref().is_some_and(|(_, site)| site != expected)
        {
            return Err(WorktreeError::IdentityMismatch(
                "replacement checkout preserved".into(),
            ));
        }
        if registered.as_ref().is_some_and(|entry| entry.locked) {
            return Err(WorktreeError::Embedded(pl_git::Failure::Invalid(
                "locked worktree".into(),
            )));
        }
        if exists || registered.is_some() {
            self.backend
                .remove(
                    &self.repo_root,
                    &handle.path,
                    policy == WorktreeCleanupPolicy::Discard,
                    observed
                        .as_ref()
                        .and_then(|(head, _)| (!head.is_empty()).then_some(head.as_str())),
                    observed.as_ref().map(|(_, site)| site.as_str()),
                )
                .await?;
        }
        let (exists, registered) = self.inspect_identity(handle).await?;
        if exists || registered.is_some() {
            return Err(WorktreeError::IdentityMismatch(
                "cleanup did not remove the managed checkout and registration".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn safe_component(raw: &str) -> String {
    let value = sanitized_component(raw);
    if value.trim_matches('-').is_empty() {
        "agent".into()
    } else {
        value
    }
}

/// Directory name a repository contributes to its managed worktree leaf.
pub(crate) fn repo_component(repo_root: &Path) -> String {
    let value = repo_root
        .file_name()
        .and_then(|name| name.to_str())
        .map(sanitized_component)
        .unwrap_or_default();
    if value.trim_matches('-').is_empty() {
        FALLBACK_REPO_COMPONENT.into()
    } else {
        value
    }
}

fn sanitized_component(raw: &str) -> String {
    let mut value = raw
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    value.truncate(80);
    value
}

/// Position of `path` inside the managed pool as a validated leaf shape.
/// The directory the managed pool is created below: `<studio home>` locally and the
/// remote home for `<remote home>/.anywork/worktrees`.
pub(crate) fn pool_anchor(pool_root: &Path) -> Option<&Path> {
    if pool_root.file_name()? != "worktrees" {
        return pool_root.parent();
    }
    let parent = pool_root.parent()?;
    match parent.file_name() {
        Some(name) if name == ".anywork" => parent.parent(),
        _ => Some(parent),
    }
}

/// Position of `path` inside the managed pool as a validated leaf shape.
///
/// The leaf is `<thread-slot>/<repo-name>` for a root session and
/// `<thread-slot>/children/<child-slot>/<repo-name>` for a child worktree. Every component must
/// be a plain directory name, so the shape itself rules out `..` and extra nesting.
pub(crate) fn managed_pool_relative(
    pool_root: &Path,
    path: &Path,
    expected_repo: &str,
) -> Option<usize> {
    let relative = path.strip_prefix(pool_root).ok()?;
    let components: Vec<_> = relative.components().collect();
    let normal = |index: usize| match components.get(index) {
        Some(std::path::Component::Normal(name)) => Some(*name),
        _ => None,
    };
    let matches_repo =
        |index: usize| normal(index).is_some_and(|name| name.to_str() == Some(expected_repo));
    match components.len() {
        2 if normal(0).is_some() && matches_repo(1) => Some(2),
        4 if normal(0).is_some()
            && normal(1).and_then(|name| name.to_str()) == Some(WORKTREE_CHILDREN_DIR)
            && normal(2).is_some()
            && matches_repo(3) =>
        {
            Some(4)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use futures::FutureExt;

    use super::super::{WorktreeBackend, WorktreeCreateFailure, WorktreeError, WorktreeStatus};
    use super::{WorktreeHandle, WorktreeManager};

    #[derive(Debug)]
    struct ListedCheckout {
        list: Vec<pl_git::Registration>,
    }

    impl ListedCheckout {
        fn unused(&self) -> WorktreeError {
            WorktreeError::InvalidResource("identity fixture does not run this git command".into())
        }
    }

    impl WorktreeBackend for ListedCheckout {
        fn is_ancestor<'a>(
            &'a self,
            _repo_root: &'a Path,
            _ancestor: &'a str,
            _descendant: &'a str,
        ) -> futures::future::BoxFuture<'a, Result<bool, WorktreeError>> {
            async move { Err(self.unused()) }.boxed()
        }

        fn resolve_repo_root<'a>(
            &'a self,
            _path: &'a Path,
        ) -> futures::future::BoxFuture<'a, Result<PathBuf, WorktreeError>> {
            async move { Err(self.unused()) }.boxed()
        }

        fn create_parent<'a>(
            &'a self,
            _pool_root: &'a Path,
            _target_path: &'a Path,
        ) -> futures::future::BoxFuture<'a, Result<(), WorktreeError>> {
            async move { Err(self.unused()) }.boxed()
        }

        fn path_exists<'a>(
            &'a self,
            _pool_root: &'a Path,
            _path: &'a Path,
        ) -> futures::future::BoxFuture<'a, Result<bool, WorktreeError>> {
            async move { Ok(true) }.boxed()
        }

        fn create<'a>(
            &'a self,
            _repo_root: &'a Path,
            _target_path: &'a Path,
            _base_commit: &'a str,
        ) -> futures::future::BoxFuture<'a, Result<(), WorktreeCreateFailure>> {
            async move { Err(WorktreeCreateFailure::may_have_created(self.unused())) }.boxed()
        }

        fn resolve_head<'a>(
            &'a self,
            _worktree_path: &'a Path,
        ) -> futures::future::BoxFuture<'a, Result<String, WorktreeError>> {
            async move { Err(self.unused()) }.boxed()
        }

        fn status<'a>(
            &'a self,
            _worktree_path: &'a Path,
        ) -> futures::future::BoxFuture<'a, Result<WorktreeStatus, WorktreeError>> {
            async move { Err(self.unused()) }.boxed()
        }

        fn remove<'a>(
            &'a self,
            _repo_root: &'a Path,
            _target_path: &'a Path,
            _force: bool,
            _: Option<&'a str>,
            _: Option<&'a str>,
        ) -> futures::future::BoxFuture<'a, Result<(), WorktreeError>> {
            async move { Err(self.unused()) }.boxed()
        }

        fn worktree_list<'a>(
            &'a self,
            _repo_root: &'a Path,
        ) -> futures::future::BoxFuture<'a, Result<Vec<pl_git::Registration>, WorktreeError>>
        {
            let list = self.list.clone();
            async move { Ok(list) }.boxed()
        }

        fn git_common_dir<'a>(
            &'a self,
            _path: &'a Path,
        ) -> futures::future::BoxFuture<'a, Result<String, WorktreeError>> {
            async move { Err(self.unused()) }.boxed()
        }

        fn worktree_backlink<'a>(
            &'a self,
            _path: &'a Path,
            _common_dir: &'a str,
        ) -> futures::future::BoxFuture<'a, Result<String, WorktreeError>> {
            async move { Err(self.unused()) }.boxed()
        }
    }

    #[tokio::test]
    async fn prunable_registration_diagnostic_keeps_checkout_paths_out_of_the_error() {
        let repo = PathBuf::from("/var/identity-token/repo");
        let path = repo.join(".anywork/worktrees/thread-token/session");
        let list = vec![pl_git::Registration {
            path: path.display().to_string(),
            prunable: true,
            locked: false,
        }];
        let manager = WorktreeManager::new(
            PathBuf::from("/var/identity-token/home/worktrees"),
            repo,
            Arc::new(ListedCheckout { list }),
        );
        let error = manager
            .verify(&WorktreeHandle {
                path,
                base_commit: "abc".into(),
            })
            .await
            .expect_err("prunable registration is not the managed checkout");
        let display = error.to_string();
        let diagnostic = error.safe_diagnostic();
        assert!(
            display.contains("registration does not name the existing managed checkout"),
            "{display}"
        );
        assert!(
            diagnostic.contains("registration does not name the existing managed checkout"),
            "{diagnostic}"
        );
        for leaked in ["identity-token", "thread-token", "/var/"] {
            assert!(
                !display.contains(leaked),
                "display leaked {leaked}: {display}"
            );
            assert!(
                !diagnostic.contains(leaked),
                "diagnostic leaked {leaked}: {diagnostic}"
            );
        }
    }
}
