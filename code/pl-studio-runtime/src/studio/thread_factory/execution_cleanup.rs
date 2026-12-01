//! Failed unpublished preparation retains uncertain worktrees and its real cleanup owner.
use super::StudioThreadFactory;
use crate::studio::store::thread_preparation::{PreparationBinding, PreparationRemovalProgress};
use crate::studio::worktree::{
    workspace_preparation,
    worktree_lease::{
        WorkspaceEndpoint, WorkspaceIdentity, WorkspaceUsageLease, WorktreeLeaseState,
    },
};
use anyhow::{Result, ensure};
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
        if let Some(mut lease) = lease {
            if lease.state != WorktreeLeaseState::Cleaned {
                lease.transition(WorktreeLeaseState::Preserved);
                self.services.worktrees.record_durable(lease).await?;
                anyhow::bail!(
                    "unpublished worktree creation has no confirmed deletion authority; original site and preparation owner preserved"
                );
            }
            // NoSideEffects is the only settled creation failure. Do not probe or delete a path
            // that may have predated this attempt; only discharge our logical cleanup use.
            self.services
                .store
                .confirm_preparation_workspace_cleanup(id, &identity)
                .await?;
        } else {
            self.remove_owned_execution_files(id, &identity, Path::new(&identity.root), progress)
                .await?;
        }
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
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return self
                            .services
                            .store
                            .confirm_preparation_workspace_cleanup(id, identity)
                            .await;
                    }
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
        self.services
            .store
            .confirm_preparation_workspace_cleanup(id, identity)
            .await
    }
}
