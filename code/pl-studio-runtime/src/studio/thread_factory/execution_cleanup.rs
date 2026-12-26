//! Unpublished preparation reclaims confirmed private resources and retains uncertain sites.
use super::StudioThreadFactory;
use crate::agent::worktree::{WorktreeCleanupPolicy, WorktreeHandle};
use crate::studio::store::thread_preparation::{
    PreparationBinding, PreparationDisposition, PreparationRemovalProgress, PreparationSave,
};
use crate::studio::worktree::{
    workspace_preparation,
    worktree_lease::{
        WorkspaceEndpoint, WorkspaceIdentity, WorkspaceUsageLease, WorktreeLeaseState,
    },
};
use anyhow::{Result, ensure};
use pl_studio_storage::worktree_lease::{LeaseGitPhase, WorktreeLeaseOwnerKind};
use std::path::Path;

impl StudioThreadFactory {
    pub(super) async fn discard_prepared_workspace(
        &self,
        id: &str,
        usage: Option<&WorkspaceUsageLease>,
    ) -> Result<()> {
        ensure!(
            self.services.store.agent_close(id).await?.is_none(),
            "explicitly closed resources belong to the child close owner"
        );
        // The original preparation owns both independent allocations. Attempt both so an
        // offline workspace cannot orphan an otherwise cleanable host root.
        let workspace = self.discard_prepared_workspace_inner(id, usage).await;
        let host = self
            .services
            .store
            .remove_unpublished_host_execution(id)
            .await;
        let result = match (workspace, host) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(workspace), Ok(())) => Err(workspace),
            (Ok(()), Err(host)) => Err(host),
            (Err(workspace), Err(host)) => Err(workspace.context(format!(
                "independent host allocation cleanup also failed: {host:#}"
            ))),
        };
        if let Err(error) = result {
            if let Some(mut lease) = self.services.worktrees.get(id)
                && lease.state != WorktreeLeaseState::Cleaned
            {
                lease.transition(WorktreeLeaseState::Preserved);
                if let Err(retention) = self.services.worktrees.record_durable(lease).await {
                    return Err(error.context(format!(
                        "cannot persist unpublished workspace cleanup owner: {retention:#}"
                    )));
                }
            }
            return Err(error);
        }
        Ok(())
    }

    async fn discard_prepared_workspace_inner(
        &self,
        id: &str,
        usage: Option<&WorkspaceUsageLease>,
    ) -> Result<()> {
        let lease = self.services.worktrees.get(id);
        let identity = match self.services.store.workspace_identity(id).await? {
            Some(identity) => identity,
            None => match self
                .services
                .store
                .thread_preparation(id)
                .await?
                .map(|record| record.binding)
            {
                Some(PreparationBinding::Bound { identity }) => identity,
                _ if lease.is_none() => return Ok(()),
                _ => {
                    workspace_preparation::cleanup_identity(
                        &self.services.store,
                        lease.as_ref().unwrap(),
                    )
                    .await?
                }
            },
        };
        let progress = self
            .services
            .store
            .preparation_workspace_cleanup(id, &identity)
            .await?;
        if progress.is_some_and(|progress| progress.cleaned) {
            return Ok(());
        }
        let removal = if lease.is_some() {
            Some(
                self.services
                    .worktrees
                    .begin_workspace_cleanup(id, &identity, usage)?,
            )
        } else {
            self.services
                .worktrees
                .ensure_thread_workspace_idle_except(id, usage)?;
            None
        };
        // This cleanup use survives every filesystem/Git await. It is not an execution borrow and
        // cannot activate a retired member; it still blocks a containing workspace's deletion.
        let resolution = if removal.is_none() {
            Some(
                self.services
                    .worktrees
                    .cleanup_resolution(id, identity.clone())?,
            )
        } else {
            None
        };
        if let Some(lease) = lease {
            if lease.state != WorktreeLeaseState::Cleaned {
                let private = self.services.store.thread_preparation(id).await?.is_some_and(|record| {
                    record.stopped
                        && !record.published
                        && record.save == PreparationSave::Unattached
                        && record.disposition == PreparationDisposition::Remove
                        && record.identity.root_id == lease.root_thread_id
                        && record.identity.workspace_id == lease.workspace_id
                        && matches!(record.binding, PreparationBinding::Bound { identity: frozen } if frozen == identity)
                });
                let site = (private
                    && lease.owner_kind == WorktreeLeaseOwnerKind::Child
                    && matches!(lease.git_phase, LeaseGitPhase::Bound | LeaseGitPhase::RemovalRequested { site: Some(_) }))
                    .then(|| self.services.worktrees.original_created_site(&lease))
                    .flatten()
                    .ok_or_else(|| anyhow::anyhow!(
                        "unpublished worktree creation has no confirmed deletion authority; original site and preparation owner preserved"
                    ))?;
                let manager = workspace_preparation::manager_from_lease(
                    &self.services.store,
                    &self.services.ssh_manager,
                    &lease,
                    Some(&identity.endpoint),
                )
                .await?;
                let handle = WorktreeHandle {
                    path: lease.path.clone().into(),
                    base_commit: lease.base_commit.clone(),
                };
                let (current_site, registered) = manager.removal_site(&handle).await?;
                if registered && current_site.as_deref() == Some(site.site.as_str()) {
                    // ACP installs SessionFiles before session/new. Retire only
                    // that exact allocation before Git checks ignored content;
                    // any other files must still prevent automatic removal.
                    self.remove_owned_execution_files(
                        id,
                        &identity,
                        Path::new(&identity.root),
                        progress,
                    )
                    .await?;
                    if site.pool_ignore_was_absent {
                        self.remove_generated_session_pool_ignore(&identity).await?;
                    }
                }
                workspace_preparation::cleanup_worktree_checkout(
                    &self.services.worktrees,
                    &manager,
                    lease,
                    WorktreeCleanupPolicy::Safe,
                    Some(&site.site),
                )
                .await?;
            }
        } else {
            self.remove_owned_execution_files(id, &identity, Path::new(&identity.root), progress)
                .await?;
        }
        // For worktrees this ACK must follow Git cleanup, not merely the
        // removal of SessionFiles. NoSideEffects never touches the old site.
        self.services
            .store
            .confirm_preparation_workspace_cleanup(id, &identity)
            .await?;
        drop(resolution);
        if let Some(removal) = removal {
            removal.complete();
        } else {
            self.services
                .worktrees
                .release_workspace_resources(id, &identity)?;
        }
        Ok(())
    }

    async fn remove_owned_execution_files(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
        container: &Path,
        progress: Option<PreparationRemovalProgress>,
    ) -> Result<()> {
        let source =
            Path::new(&identity.root).join(pl_tool::workspace::SessionFiles::new(id).root());
        match &identity.endpoint {
            WorkspaceEndpoint::Local => {
                pl_tool::workspace::path_safety::validate_path_for_write_async(container, &source)
                    .await?;
                match tokio::fs::symlink_metadata(&source).await {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(error.into()),
                    Ok(metadata) => ensure!(
                        metadata.is_dir()
                            && !pl_tool::workspace::path_safety::is_link_or_reparse(&metadata),
                        "execution cleanup target is not an original real directory"
                    ),
                }
                ensure!(
                    progress.is_some_and(|progress| !progress.removal_started),
                    "previous workspace removal is unresolved or unknown; existing replacement preserved"
                );
                self.services
                    .store
                    .begin_preparation_workspace_removal(id, identity)
                    .await?;
                pl_tool::workspace::path_safety::remove_dir_all_no_follow_async(container, &source)
                    .await?;
                ensure!(
                    !tokio::fs::try_exists(&source).await?,
                    "execution files remain after cleanup for {id}"
                );
            }
            WorkspaceEndpoint::Ssh { .. } => {
                let host = super::ssh_binding::open_frozen_workspace(
                    &self.services.ssh_manager,
                    &identity.endpoint,
                    &container.to_string_lossy(),
                    "frozen cleanup SSH endpoint is not configured",
                    "execution cleanup endpoint or canonical container changed",
                )
                .await?;
                let path = source.to_string_lossy().into_owned();
                if host
                    .files()
                    .inspect_path(path.clone(), None)
                    .await?
                    .is_some()
                {
                    ensure!(
                        progress.is_some_and(|progress| !progress.removal_started),
                        "previous workspace removal is unresolved or unknown; existing replacement preserved"
                    );
                    self.services
                        .store
                        .begin_preparation_workspace_removal(id, identity)
                        .await?;
                    host.files().remove_path(path.clone(), None, true).await?;
                }
                ensure!(
                    host.files().inspect_path(path, None).await?.is_none(),
                    "execution files remain after cleanup for {id}"
                );
            }
        }
        Ok(())
    }

    async fn remove_generated_session_pool_ignore(
        &self,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        use pl_tool::workspace::{POOL_GITIGNORE, SESSIONS_POOL};
        use pl_tool::workspace_file::{WorkspaceFileBackend, WorkspaceFileReadBytesRequest};

        let execution = match &identity.endpoint {
            WorkspaceEndpoint::Local => pl_tool::command::WorkspaceExecutionBinding::new(
                self.services.local_executor.clone(),
                &identity.root,
            )?,
            WorkspaceEndpoint::Ssh { .. } => {
                super::ssh_binding::open_frozen_workspace(
                    &self.services.ssh_manager,
                    &identity.endpoint,
                    &identity.root,
                    "frozen cleanup SSH endpoint is not configured",
                    "execution cleanup endpoint or canonical container changed",
                )
                .await?
                .execution
            }
        };
        let relative = format!("{SESSIONS_POOL}/.gitignore");
        let executor = execution.executor();
        let root = identity.root.trim_end_matches(['/', '\\']);
        let target = |relative: &str| executor.path(format!("{root}/{relative}"));
        let host_dir = SESSIONS_POOL
            .rsplit_once('/')
            .expect("sessions pool has a parent")
            .0;
        let fs = executor.fs();
        for dir in [host_dir, SESSIONS_POOL] {
            if fs
                .symlink_metadata(&target(dir)?)
                .await?
                .is_some_and(|stat| !stat.is_dir || stat.is_symlink)
            {
                return Ok(());
            }
        }
        let expected = POOL_GITIGNORE.as_bytes();
        let files = execution.files();
        if let Some(stat) = fs.symlink_metadata(&target(&relative)?).await?
            && stat.is_file
            && !stat.is_symlink
            && stat.len == expected.len() as u64
            && files
                .read_bytes(WorkspaceFileReadBytesRequest {
                    path: relative.clone(),
                    cwd: None,
                    max_bytes: Some(expected.len() + 1),
                })
                .await?
                == expected
        {
            retire_pool_ignore(&execution, &relative, &stat).await?;
        }
        // Git's library may report empty ignored directories as local content.
        // Remove only empty layout parents, never another session or user file.
        for dir in [SESSIONS_POOL, host_dir] {
            let path = target(dir)?;
            if fs
                .symlink_metadata(&path)
                .await?
                .is_some_and(|stat| stat.is_dir && !stat.is_symlink)
                && fs.read_dir(&path).await?.next().await?.is_none()
            {
                files.remove_path(dir.to_owned(), None, false).await?;
            }
        }
        Ok(())
    }
}

/// Claim the directory entry without replacement before the final content check.
/// A new .gitignore at the public path must survive and veto Safe cleanup.
async fn retire_pool_ignore(
    execution: &pl_tool::command::WorkspaceExecutionBinding,
    relative: &str,
    original: &pl_remote_helper::fs::Metadata,
) -> Result<()> {
    use pl_remote_helper::fs::PathCollision::FailIfExists;
    use pl_tool::workspace::POOL_GITIGNORE;
    use pl_tool::workspace_file::{WorkspaceFileBackend, WorkspaceFileReadBytesRequest};

    let executor = execution.executor();
    let fs = executor.fs();
    let root = execution.root().trim_end_matches(['/', '\\']);
    let source = executor.path(format!("{root}/{relative}"))?;
    let private = format!("{relative}.cleanup-{}", uuid::Uuid::now_v7());
    let claimed = executor.path(format!("{root}/{private}"))?;
    fs.rename(&source, &claimed, FailIfExists).await?;
    let verify = async {
        let expected = POOL_GITIGNORE.as_bytes();
        let unchanged = |stat: pl_remote_helper::fs::Metadata| {
            stat.is_file
                && !stat.is_symlink
                && stat.len == original.len
                && stat.modified_at == original.modified_at
                && stat.readonly == original.readonly
        };
        ensure!(
            fs.symlink_metadata(&claimed).await?.is_some_and(unchanged)
                && execution
                    .files()
                    .read_bytes(WorkspaceFileReadBytesRequest {
                        path: private.clone(),
                        cwd: None,
                        max_bytes: Some(expected.len() + 1),
                    })
                    .await?
                    == expected
                && fs.symlink_metadata(&claimed).await?.is_some_and(unchanged),
            "session pool ignore changed during cleanup"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = verify {
        if let Err(restore) = fs.rename(&claimed, &source, FailIfExists).await {
            return Err(error.context(format!("preserved {private}; restore failed: {restore}")));
        }
        return Err(error);
    }
    fs.remove(&claimed, false).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::retire_pool_ignore;
    use pl_tool::workspace::POOL_GITIGNORE;
    use pl_tool::workspace_file::ExecutorWorkspaceFileBackend;

    #[tokio::test]
    async fn worktree_retains_same_size_ignore_overwritten_after_initial_check()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let execution = ExecutorWorkspaceFileBackend::local(dir.path().to_owned(), false)
            .await?
            .binding();
        let ignore = dir.path().join(".gitignore");
        std::fs::write(&ignore, POOL_GITIGNORE)?;
        let executor = execution.executor();
        let original = executor
            .fs()
            .symlink_metadata(&executor.path(ignore.to_str().unwrap())?)
            .await?
            .unwrap();
        std::fs::write(&ignore, "x\n")?;
        retire_pool_ignore(&execution, ".gitignore", &original)
            .await
            .unwrap_err();
        assert_eq!(std::fs::read_to_string(ignore)?, "x\n");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
