//! Archive and removal binding decisions over the original journals.
mod delete;
mod delete_files;
mod freeze;
mod settle;
pub use settle::{ArchiveCleanupHost, ArchiveTempTarget, HostTempBinding};
pub mod journal;
use anyhow::{Result, ensure};
pub use freeze::merge_host_execution;
use futures::future::BoxFuture;
use pl_studio_protocol::WorkspaceRecord;
use pl_studio_storage::{
    studio_store::StudioStorage,
    thread_delete::ThreadDeleteOperation,
    thread_preparation::{
        PreparationBinding, PreparationDisposition, PreparationIdentity,
        PreparationRemovalProgress, PreparationSave, ThreadPreparationRecord,
    },
    workspace_identity::WorkspaceIdentity,
    worktree_lease::WorktreeLease,
};
use std::{
    marker::PhantomData,
    path::{Path, PathBuf},
};

use crate::{
    conversation_store::StateStore,
    records::DirectoryMember,
    session_data_error::{SessionDataError, adapt_preparation_error},
};
use journal::{
    ArchiveJournalEntry, ArchiveLeaseValidator, ArchiveMember, ArchiveScope, PrivateArchiveMember,
    ThreadArchiveOperation,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ArchivePurpose {
    Preserve,
    Delete,
}

/// Only original physical identity/Current decoding are supplied by the host.
pub trait ArchiveBindingHost: Send + Sync {
    fn current_store(&self, directory: PathBuf, thread_id: &str) -> StateStore;
    fn resolve_workspace_identity<'a>(
        &'a self,
        workspace: &'a WorkspaceRecord,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<WorkspaceIdentity>>;
    fn worktree_binding<'a>(
        &'a self,
        owner: &'a str,
    ) -> BoxFuture<'a, Result<Option<(WorktreeLease, WorkspaceIdentity)>>>;
}

pub struct ArchiveDomain<'a, V> {
    store: &'a StudioStorage,
    bindings: &'a dyn ArchiveBindingHost,
    input_error: fn(anyhow::Error) -> anyhow::Error,
    validator: PhantomData<V>,
}
impl<'a, V: ArchiveLeaseValidator> ArchiveDomain<'a, V> {
    pub fn new(
        store: &'a StudioStorage,
        bindings: &'a dyn ArchiveBindingHost,
        input_error: fn(anyhow::Error) -> anyhow::Error,
    ) -> Self {
        Self {
            store,
            bindings,
            input_error,
            validator: PhantomData,
        }
    }

    pub(crate) async fn thread_archive(
        &self,
        scope: &ArchiveScope,
    ) -> Result<Option<ThreadArchiveOperation>> {
        self.store
            .load_product_object::<ArchiveJournalEntry<V>>(&scope.key())
            .await
            .map(|entry| entry.map(|entry| entry.operation))
            .map_err(self.input_error)
    }

    async fn thread_archives(&self) -> Result<Vec<ThreadArchiveOperation>> {
        Ok(self
            .store
            .list_product_objects::<ArchiveJournalEntry<V>>()
            .await?
            .into_iter()
            .map(|entry| entry.operation)
            .collect())
    }

    pub async fn save_archive(&self, operation: &ThreadArchiveOperation) -> Result<()> {
        let key = operation.scope.key();
        operation.validate(&key, V::validate_lease)?;
        self.store
            .save_product_object(&key, &ArchiveJournalEntry::<V>::new(operation.clone()))
            .await
    }

    fn directory_member(&self, id: &str) -> Result<Option<DirectoryMember>> {
        crate::session_reads::read_catalog_member(self.store, id)
    }

    async fn thread_preparation(&self, id: &str) -> Result<Option<ThreadPreparationRecord>> {
        self.store
            .thread_preparation(id)
            .await
            .map_err(adapt_preparation_error)
    }

    async fn begin_thread_preparation(&self, identity: PreparationIdentity) -> Result<()> {
        if let Some(previous) = self.thread_preparation(&identity.thread_id).await? {
            ensure!(
                previous.identity == identity,
                "preparation original owner changed"
            );
            return Ok(());
        }
        let published = if identity.parent_id.is_none() {
            let paths = self
                .store
                .session_paths(&identity.workspace_id, &identity.thread_id)?;
            self.bindings
                .current_store(paths.root().to_owned(), &identity.thread_id)
                .load_current()
                .await?
                .is_some()
        } else {
            false
        };
        self.store
            .record_thread_preparation(identity, published)
            .await
            .map_err(adapt_preparation_error)
    }

    async fn begin_deletion_preparation(
        &self,
        identity: PreparationIdentity,
        published: bool,
    ) -> Result<()> {
        self.store
            .begin_deletion_preparation(identity, published)
            .await
            .map_err(adapt_preparation_error)
    }

    async fn set_preparation_disposition(
        &self,
        id: &str,
        disposition: PreparationDisposition,
    ) -> Result<()> {
        self.store
            .set_preparation_disposition(id, disposition)
            .await
            .map_err(adapt_preparation_error)
    }

    async fn workspace_identity(&self, id: &str) -> Result<Option<WorkspaceIdentity>> {
        self.store
            .workspace_identity(id)
            .await
            .map_err(|source| SessionDataError::WorkspaceIdentityStorage(source).into())
    }

    async fn restore_deleted_members(
        &self,
        archive: &mut ThreadArchiveOperation,
        deletion: &ThreadDeleteOperation,
    ) -> Result<()> {
        // The durable deletion is the complete identity/binding authority. Auxiliary archive
        // rows may retain progress, but losing them cannot shrink this frozen responsibility.
        for frozen in &deletion.members {
            let record = self
                .store
                .thread_preparation_for_deletion(&frozen.identity.thread_id)
                .await?;
            if let Some(record) = &record {
                ensure!(
                    record.identity == frozen.identity,
                    "delete preparation original identity changed"
                );
                if let (
                    PreparationBinding::Bound { identity: original },
                    PreparationBinding::Bound { identity: current },
                ) = (&frozen.execution, &record.binding)
                {
                    ensure!(
                        original == current,
                        "delete preparation original binding changed"
                    );
                }
            }
            if let Some(member) = archive
                .members
                .iter()
                .find(|member| member.thread_id == frozen.identity.thread_id)
            {
                ensure!(
                    member.workspace_id == frozen.identity.workspace_id
                        && member.root_id == frozen.identity.root_id
                        && member.parent_id == frozen.identity.parent_id
                        && member.host_session == frozen.host_session,
                    "delete archive member changed its original identity"
                );
                if let PreparationBinding::Bound { identity } = &frozen.execution {
                    ensure!(
                        *identity == member.execution,
                        "delete archive original binding changed"
                    );
                }
                continue;
            }
            if let Some(member) = archive
                .private_members
                .iter_mut()
                .find(|member| member.identity.thread_id == frozen.identity.thread_id)
            {
                ensure!(
                    member.identity == frozen.identity
                        && member.host_session == frozen.host_session,
                    "delete archive member changed its original identity"
                );
                if let PreparationBinding::Bound { .. } = &frozen.execution {
                    ensure!(
                        member.binding == PreparationBinding::Unbound
                            || member.binding == frozen.execution,
                        "delete archive original binding changed"
                    );
                    member.binding = frozen.execution.clone();
                }
                let progress = member
                    .workspace_cleanup
                    .get_or_insert(PreparationRemovalProgress {
                        removal_started: false,
                        cleaned: false,
                    });
                progress.removal_started |= frozen.execution_removal_started;
                progress.cleaned |= frozen.execution_deleted;
                continue;
            }
            let binding = if frozen.execution == PreparationBinding::Unbound {
                record
                    .as_ref()
                    .map(|record| record.binding.clone())
                    .unwrap_or(PreparationBinding::Unbound)
            } else {
                frozen.execution.clone()
            };
            let host_temp = frozen.host_session.join("temp");
            if let PreparationBinding::Bound { identity } = &binding
                && record.as_ref().is_none_or(|record| record.published)
            {
                archive.members.push(ArchiveMember {
                    association_only: frozen.association_only,
                    thread_id: frozen.identity.thread_id.clone(),
                    workspace_id: frozen.identity.workspace_id.clone(),
                    root_id: frozen.identity.root_id.clone(),
                    parent_id: frozen.identity.parent_id.clone(),
                    host_session: frozen.host_session.clone(),
                    host_temp,
                    execution: identity.clone(),
                    host_cleaned: false,
                    execution_cleaned: false,
                    host_execution: frozen.host_execution.as_ref().cloned(),
                });
            } else {
                archive.private_members.push(PrivateArchiveMember {
                    identity: frozen.identity.clone(),
                    host_session: frozen.host_session.clone(),
                    host_temp,
                    binding,
                    workspace_cleanup: Some(PreparationRemovalProgress {
                        removal_started: frozen.execution_removal_started,
                        cleaned: frozen.execution_deleted,
                    }),
                    stopped: record.as_ref().is_some_and(|record| record.stopped),
                    save: record
                        .as_ref()
                        .map_or(PreparationSave::Unattached, |record| record.save),
                    retired: record.as_ref().is_some_and(|record| record.retired),
                    host_cleaned: false,
                    execution_cleaned: false,
                    host_execution: frozen.host_execution.as_ref().cloned(),
                });
            }
        }
        Ok(())
    }
}
