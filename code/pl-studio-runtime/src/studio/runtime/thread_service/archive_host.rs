//! Host bindings for original archive resource operations.
use super::{super::StudioRuntime, archive_freeze::ArchiveBindings};
use crate::studio::{StudioStore, store::thread_archive::RuntimeArchiveValidator};
use anyhow::Result;
use futures::future::BoxFuture;
use pl_studio_session::archive::{
    ArchiveCleanupHost, ArchiveDomain, ArchiveTempTarget, HostTempBinding,
    journal::{ArchiveMember, ThreadArchiveOperation},
};
use pl_studio_storage::thread_preparation::ThreadPreparationRecord;

pub(super) struct ArchivePhysical {
    pub store: StudioStore,
    pub(super) bindings: ArchiveBindings,
    pub(super) ssh_manager: std::sync::Arc<pl_tool::remote::SshManager>,
    pub(super) recovery: crate::studio::StudioRecoveryRegistry,
    pub(super) title_tasks: super::super::thread_title::ThreadTitleTasks,
}

impl StudioRuntime {
    pub(super) fn archive_host(&self) -> ArchivePhysical {
        ArchivePhysical {
            store: self.store.clone(),
            bindings: self.archive_bindings(),
            ssh_manager: self.workspaces.ssh_manager.clone(),
            recovery: self.lifecycle.recovery.clone(),
            title_tasks: self.title_tasks.clone(),
        }
    }
}

impl ArchivePhysical {
    pub fn domain(&self) -> ArchiveDomain<'_, RuntimeArchiveValidator> {
        ArchiveDomain::new(
            self.store.product(),
            &self.bindings,
            crate::studio::startup::input_error,
        )
    }
}

impl ArchiveCleanupHost for ArchivePhysical {
    fn retire_private_preparation<'a>(
        &'a self,
        record: &'a ThreadPreparationRecord,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            Ok(self
                .bindings
                .factory
                .retire_archive_preparation(record)
                .await?)
        })
    }
    fn clean_host_execution<'a>(
        &'a self,
        archive: &'a mut ThreadArchiveOperation,
        target: ArchiveTempTarget,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.clean_archive_host_execution(archive, target))
    }
    fn clean_worktree<'a>(
        &'a self,
        archive: &'a mut ThreadArchiveOperation,
        index: usize,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.clean_archive_worktree(archive, index, false))
    }
    fn clean_execution_temp<'a>(&'a self, member: &'a ArchiveMember) -> BoxFuture<'a, Result<()>> {
        Box::pin(super::archive::clean_execution_temp(
            &self.ssh_manager,
            member,
        ))
    }
    fn clean_recorded_host_temp<'a>(
        &'a self,
        binding: HostTempBinding<'a>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.clean_recorded_host_temp(binding))
    }
}

use crate::{
    session::SessionRuntime,
    session::{ArchiveScopeSeal, ThreadAssemblyError},
};
use any_agent::thread::AgentHost;
use pl_studio_session::session_service::{ArchiveAdmission, ArchiveCommandHost, ArchiveGeneration};
use pl_studio_storage::thread_preparation::PreparationIdentity;

pub struct RuntimeArchiveAdmission {
    generation: SessionRuntime,
    seal: ArchiveScopeSeal,
}
impl ArchiveAdmission for RuntimeArchiveAdmission {
    fn thread_ids(&self) -> Vec<String> {
        self.seal.thread_ids()
    }
    fn preparation_identities(&self, workspace_id: &str) -> Vec<PreparationIdentity> {
        self.seal.preparation_identities(workspace_id)
    }
    fn cancel_preparations(&self) {
        self.seal.cancel_preparations();
    }
    fn drain(&self) -> BoxFuture<'_, Result<(), ThreadAssemblyError>> {
        Box::pin(self.generation.drain_archive_preparations(&self.seal))
    }
}
impl ArchiveGeneration for SessionRuntime {
    type ArchiveAdmission = RuntimeArchiveAdmission;
    fn acp_roots_for_workspace(&self, workspace_id: &str) -> Vec<String> {
        SessionRuntime::acp_roots_for_workspace(self, workspace_id)
    }
    fn acp_busy<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<bool>>> {
        Box::pin(async move {
            let Some(acp) = self.resident_acp(id)? else {
                return Ok(None);
            };
            let Ok(session) = acp.session() else {
                return Ok(Some(false));
            };
            let snapshot = session.snapshot().await?;
            Ok(Some(
                snapshot.active_run.is_some() || snapshot.config_pending,
            ))
        })
    }
    fn seal_archive_scope(
        &self,
        roots: &[String],
    ) -> Result<Self::ArchiveAdmission, ThreadAssemblyError> {
        Ok(RuntimeArchiveAdmission {
            seal: SessionRuntime::seal_archive_scope(self, roots)?,
            generation: self.clone(),
        })
    }
    fn observed_thread(&self, id: &str) -> Option<AgentHost> {
        SessionRuntime::observed_thread(self, id)
    }
    fn ensure_archive_storage_owner<'a>(
        &'a self,
        record: &'a crate::Thread,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        Box::pin(SessionRuntime::ensure_archive_storage_owner(self, record))
    }
    fn close_archived_tree<'a>(
        &'a self,
        root: &'a str,
        identities: &'a [PreparationIdentity],
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        Box::pin(self.close_tree(root, identities))
    }
}
impl ArchiveCommandHost for ArchivePhysical {
    fn cancel_archive_title<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(self.title_tasks.cancel(
            id,
            super::super::thread_title::ThreadTitleCancellationCause::ThreadArchive,
        ))
    }
    fn cancel_project_title<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(self.title_tasks.cancel(
            id,
            super::super::thread_title::ThreadTitleCancellationCause::ProjectArchive,
        ))
    }
    fn retire_recovery(&self, id: &str) {
        self.recovery.retire_thread(id);
    }
}
