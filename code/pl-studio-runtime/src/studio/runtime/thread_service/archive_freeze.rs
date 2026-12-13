//! Physical archive binding preparation used by the Session freeze transaction.
use super::super::StudioRuntime;
#[cfg(test)]
use crate::studio::store::thread_archive::{ArchiveScope, HostExecutionCleanup};
use crate::studio::worktree::workspace_preparation::cleanup_identity;
use anyhow::Result;
use futures::future::BoxFuture;
use pl_studio_session::archive::ArchiveBindingHost;
use pl_studio_storage::{workspace_identity::WorkspaceIdentity, worktree_lease::WorktreeLease};
use std::path::{Path, PathBuf};
#[cfg(test)]
use {
    crate::studio::store::thread_archive::RuntimeArchiveValidator,
    pl_studio_session::archive::ArchiveDomain,
};

pub(in crate::studio::runtime) struct ArchiveBindings {
    pub store: crate::studio::StudioStore,
    pub factory: crate::studio::StudioThreadFactory,
    pub worktrees: crate::studio::worktree::worktree_lease::WorktreeLeaseOwner,
}

impl ArchiveBindingHost for ArchiveBindings {
    fn current_store(
        &self,
        directory: PathBuf,
        thread_id: &str,
    ) -> pl_studio_session::conversation_store::StateStore {
        crate::studio::storage::state::state_store(directory, thread_id)
    }

    fn resolve_workspace_identity<'a>(
        &'a self,
        workspace: &'a crate::WorkspaceRecord,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<WorkspaceIdentity>> {
        Box::pin(self.factory.resolve_workspace_identity(workspace, path))
    }

    fn worktree_binding<'a>(
        &'a self,
        owner: &'a str,
    ) -> BoxFuture<'a, Result<Option<(WorktreeLease, WorkspaceIdentity)>>> {
        Box::pin(async move {
            let Some(lease) = self.worktrees.get(owner) else {
                return Ok(None);
            };
            let identity = cleanup_identity(&self.store, &lease).await?;
            Ok(Some((lease, identity)))
        })
    }
}

impl StudioRuntime {
    pub(super) fn archive_bindings(&self) -> ArchiveBindings {
        ArchiveBindings {
            store: self.store.clone(),
            factory: self.session_commands.thread_factory.clone(),
            worktrees: self.workspaces.worktrees.clone(),
        }
    }

    #[cfg(test)]
    pub(super) async fn freeze_archive_scope(
        &self,
        scope: pl_studio_session::archive::journal::ArchiveScope,
        members: &[crate::studio::records::DirectoryMember],
        admitted: &[pl_studio_storage::thread_preparation::PreparationIdentity],
        purpose: pl_studio_session::archive::ArchivePurpose,
    ) -> Result<pl_studio_session::archive::journal::ThreadArchiveOperation> {
        ArchiveDomain::<RuntimeArchiveValidator>::new(
            self.store.product(),
            &self.archive_bindings(),
            crate::studio::startup::input_error,
        )
        .freeze_archive_scope(scope, members, admitted, purpose)
        .await
    }
}

#[cfg(test)]
mod host_allocation_tests {
    use super::*;
    use crate::studio::runtime::thread_service::test_support::{configure, options};
    use crate::studio::store::thread_archive::ArchiveMember;
    use pl_studio_session::archive::merge_host_execution;
    use pl_studio_storage::{
        thread_preparation::PreparationIdentity, workspace_identity::WorkspaceEndpoint,
    };

    #[test]
    fn pending_host_temp_survives_older_completion_in_both_merge_orders() -> Result<()> {
        let root = tempfile::tempdir()?;
        let pending = HostExecutionCleanup {
            root: root.path().to_owned(),
            allocation_id: Some("allocation".into()),
            temp_operation_id: Some("current-operation".into()),
            removal_started: true,
            cleaned: false,
            archive_temp_intent: None,
        };
        let mut completed = pending.clone();
        completed.temp_operation_id = Some("older-operation".into());
        completed.cleaned = true;
        for (deleting, next_deleting) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            for pending_first in [false, true] {
                let (mut original, mut next) = if pending_first {
                    (pending.clone(), completed.clone())
                } else {
                    (completed.clone(), pending.clone())
                };
                if deleting {
                    original = original.for_delete();
                }
                if next_deleting {
                    next = next.for_delete();
                }
                let mut merged = Some(original);
                merge_host_execution(&mut merged, &Some(next))?;
                let merged = merged.unwrap();
                assert_eq!(
                    merged.temp_operation_id.as_deref(),
                    Some("current-operation")
                );
                if deleting || next_deleting {
                    let temp = merged.archive_temp_intent.unwrap();
                    assert!(temp.removal_started && !temp.cleaned);
                    assert!(!merged.removal_started && !merged.cleaned);
                } else {
                    assert!(merged.removal_started && !merged.cleaned);
                }
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn ssh_members_without_allocations_do_not_grant_cleanup_of_same_name_host_roots()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let owner = PreparationIdentity {
            thread_id: "ssh-without-host-allocation".into(),
            workspace_id: "fixture-workspace".into(),
            parent_id: None,
            root_id: "ssh-without-host-allocation".into(),
        };
        let host = runtime
            .store
            .product()
            .paths()
            .host_execution_workspace(&owner.workspace_id, &owner.thread_id)?;
        tokio::fs::create_dir_all(host.join("temp")).await?;
        tokio::fs::write(host.join("temp/sentinel"), b"not allocated by Studio").await?;
        let session = runtime
            .store
            .product()
            .session_paths(&owner.workspace_id, &owner.thread_id)?;
        let member = ArchiveMember {
            association_only: false,
            thread_id: owner.thread_id.clone(),
            workspace_id: owner.workspace_id.clone(),
            parent_id: None,
            root_id: owner.root_id.clone(),
            host_session: session.root().to_owned(),
            host_temp: session.temp_dir(),
            execution: WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Ssh {
                    host: "offline.fixture.invalid".into(),
                    port: 22,
                    username: "fixture".into(),
                },
                "/fixture/workspace".into(),
            )?,
            host_cleaned: false,
            execution_cleaned: false,
            host_execution: None,
        };
        let bindings = runtime.archive_bindings();
        let frozen = ArchiveDomain::<RuntimeArchiveValidator>::new(
            runtime.store.product(),
            &bindings,
            crate::studio::startup::input_error,
        )
        .assemble_frozen_archive(
            ArchiveScope::Thread(owner.thread_id.clone()),
            None,
            false,
            vec![member],
            vec![],
        )
        .await?;
        assert!(
            frozen.members[0].host_execution.is_none(),
            "SSH membership and a matching root hash fabricated deletion authority"
        );
        assert_eq!(
            tokio::fs::read(host.join("temp/sentinel")).await?,
            b"not allocated by Studio"
        );
        assert!(
            runtime
                .store
                .host_execution_allocation(&owner.thread_id)
                .await?
                .is_none()
        );
        runtime.shutdown_runtime().await?;
        Ok(())
    }
}
