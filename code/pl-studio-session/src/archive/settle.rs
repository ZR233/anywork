//! Durable archive receipts and cleanup ordering.
use super::journal::{ArchiveMember, ArchivePhase, ThreadArchiveOperation};
use super::{ArchiveDomain, ArchiveLeaseValidator};
use crate::session_data_error::adapt_preparation_error;
use anyhow::{Context, Result, ensure};
use futures::future::BoxFuture;
use pl_studio_storage::{
    thread_preparation::{PreparationBinding, PreparationSave, ThreadPreparationRecord},
    workspace_identity::WorkspaceIdentity,
};
use std::path::Path;

#[derive(Clone, Copy)]
pub enum ArchiveTempTarget {
    Public(usize),
    Private(usize),
}

pub struct HostTempBinding<'a> {
    pub workspace_id: &'a str,
    pub thread_id: &'a str,
    pub host_session: &'a Path,
    pub host_temp: &'a Path,
    pub mismatch: &'static str,
}

/// Acknowledges concrete retirement/removal operations. Only the physical operation
/// owns its pre-I/O fence and writes the corresponding per-object confirmation.
pub trait ArchiveCleanupHost: Send + Sync {
    fn retire_private_preparation<'a>(
        &'a self,
        record: &'a ThreadPreparationRecord,
    ) -> BoxFuture<'a, Result<()>>;
    fn clean_host_execution<'a>(
        &'a self,
        archive: &'a mut ThreadArchiveOperation,
        target: ArchiveTempTarget,
    ) -> BoxFuture<'a, Result<()>>;
    fn clean_worktree<'a>(
        &'a self,
        archive: &'a mut ThreadArchiveOperation,
        index: usize,
    ) -> BoxFuture<'a, Result<()>>;
    fn clean_execution_temp<'a>(&'a self, member: &'a ArchiveMember) -> BoxFuture<'a, Result<()>>;
    fn clean_recorded_host_temp<'a>(
        &'a self,
        binding: HostTempBinding<'a>,
    ) -> BoxFuture<'a, Result<()>>;
}

impl<V: ArchiveLeaseValidator> ArchiveDomain<'_, V> {
    pub async fn archive_save_confirmed(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        ensure!(
            operation.private_members.iter().all(|member| member.stopped
                && member.retired
                && member.save != PreparationSave::Required),
            "private archive members still have pending stop/save/resource responsibility"
        );
        if operation.phase == ArchivePhase::Sealed {
            operation.phase = ArchivePhase::Saved;
            operation.changed()?;
            self.save_archive(operation).await?;
        }
        Ok(())
    }

    pub async fn retire_private_archive_members(
        &self,
        operation: &mut ThreadArchiveOperation,
        host: &dyn ArchiveCleanupHost,
    ) -> Result<()> {
        for index in 0..operation.private_members.len() {
            let member = operation.private_members[index].clone();
            let mut record = self
                .thread_preparation(&member.identity.thread_id)
                .await?
                .context("private archive responsibility is missing")?;
            // Only the original incarnation can have persisted this closed/joined receipt.
            // It also proves producer stop if a crash separated receipt persistence from stop.
            if !record.stopped
                && record.save == PreparationSave::Confirmed
                && record.storage.as_ref().is_some_and(|storage| {
                    storage
                        .closed_receipt
                        .is_some_and(|through| through >= storage.required_through)
                })
            {
                self.store
                    .confirm_preparation_stop(&member.identity.thread_id)
                    .await
                    .map_err(adapt_preparation_error)?;
                record = self
                    .thread_preparation(&member.identity.thread_id)
                    .await?
                    .context("original receipt owner disappeared")?;
            }
            ensure!(
                record.identity == member.identity && record.binding == member.binding,
                "private archive original binding changed"
            );
            ensure!(
                record.stopped && record.save != PreparationSave::Required,
                "private preparation has not acknowledged its original producers/checkpoint; responsibility retained"
            );
            if !record.retired {
                host.retire_private_preparation(&record).await?;
            }
            let confirmed = self
                .thread_preparation(&member.identity.thread_id)
                .await?
                .context("private retirement ACK disappeared")?;
            ensure!(
                confirmed.retired && confirmed.stopped,
                "private resource retirement remains pending"
            );
            operation.private_members[index].stopped = confirmed.stopped;
            operation.private_members[index].save = confirmed.save;
            operation.private_members[index].retired = confirmed.retired;
            operation.changed()?;
            self.save_archive(operation).await?;
        }
        Ok(())
    }

    /// Invoked only after close_tree returned its stop/join/writer ACK and resource-release ACK.
    pub async fn clean_archive_temps(
        &self,
        operation: &mut ThreadArchiveOperation,
        host: &dyn ArchiveCleanupHost,
    ) -> Result<()> {
        ensure!(
            operation.phase != ArchivePhase::Sealed,
            "archive has no durable save confirmation"
        );
        // Public and private duties stay distinct, but each flag is still persisted alone.
        let targets = (0..operation.members.len())
            .map(ArchiveTempTarget::Public)
            .chain((0..operation.private_members.len()).map(ArchiveTempTarget::Private))
            .collect::<Vec<_>>();
        for &target in &targets {
            host.clean_host_execution(operation, target).await?;
        }
        for index in 0..operation.worktrees.len() {
            host.clean_worktree(operation, index).await?;
        }
        for target in targets {
            self.clean_archive_temp_target(operation, target, host)
                .await?;
        }
        operation.phase = ArchivePhase::Cleaned;
        operation.changed()?;
        self.save_archive(operation).await
    }

    async fn clean_archive_temp_target(
        &self,
        operation: &mut ThreadArchiveOperation,
        target: ArchiveTempTarget,
        host: &dyn ArchiveCleanupHost,
    ) -> Result<()> {
        match target {
            ArchiveTempTarget::Public(index) => {
                let member = operation.members[index].clone();
                if member.association_only {
                    // ACP has only a product association, never Native SessionFiles or history.
                    return Ok(());
                }
                if !member.execution_cleaned {
                    if !execution_removed_with_worktree(operation, &member.execution) {
                        host.clean_execution_temp(&member).await?;
                    }
                    self.acknowledge_temp_flag(operation, |operation| {
                        operation.members[index].execution_cleaned = true;
                    })
                    .await?;
                }
                host.clean_recorded_host_temp(HostTempBinding {
                    workspace_id: &member.workspace_id,
                    thread_id: &member.thread_id,
                    host_session: &member.host_session,
                    host_temp: &member.host_temp,
                    mismatch: "archive host session binding changed",
                })
                .await?;
                if !member.host_cleaned {
                    self.acknowledge_temp_flag(operation, |operation| {
                        operation.members[index].host_cleaned = true;
                    })
                    .await?;
                }
                Ok(())
            }
            ArchiveTempTarget::Private(index) => {
                let member = operation.private_members[index].clone();
                ensure!(
                    member.stopped && member.retired && member.save != PreparationSave::Required,
                    "private producer/save ACK is pending"
                );
                if !member.execution_cleaned {
                    if let PreparationBinding::Bound { identity } = &member.binding
                        && !execution_removed_with_worktree(operation, identity)
                    {
                        host.clean_execution_temp(&ArchiveMember {
                            association_only: false,
                            thread_id: member.identity.thread_id.clone(),
                            workspace_id: member.identity.workspace_id.clone(),
                            parent_id: member.identity.parent_id.clone(),
                            root_id: member.identity.root_id.clone(),
                            host_session: member.host_session.clone(),
                            host_temp: member.host_temp.clone(),
                            execution: identity.clone(),
                            host_cleaned: member.host_cleaned,
                            execution_cleaned: false,
                            host_execution: None,
                        })
                        .await?;
                    }
                    self.acknowledge_temp_flag(operation, |operation| {
                        operation.private_members[index].execution_cleaned = true;
                    })
                    .await?;
                }
                host.clean_recorded_host_temp(HostTempBinding {
                    workspace_id: &member.identity.workspace_id,
                    thread_id: &member.identity.thread_id,
                    host_session: &member.host_session,
                    host_temp: &member.host_temp,
                    mismatch: "private host binding changed",
                })
                .await?;
                if !member.host_cleaned {
                    self.acknowledge_temp_flag(operation, |operation| {
                        operation.private_members[index].host_cleaned = true;
                    })
                    .await?;
                }
                self.store
                    .confirm_preparation_temp_cleanup(&member.identity, &member.binding)
                    .await
                    .map_err(adapt_preparation_error)?;
                Ok(())
            }
        }
    }

    async fn acknowledge_temp_flag(
        &self,
        operation: &mut ThreadArchiveOperation,
        mark: impl FnOnce(&mut ThreadArchiveOperation),
    ) -> Result<()> {
        mark(operation);
        operation.changed()?;
        self.save_archive(operation).await
    }

    pub async fn archive_published(&self, operation: &mut ThreadArchiveOperation) -> Result<()> {
        operation.phase = ArchivePhase::Published;
        operation.changed()?;
        self.save_archive(operation).await
    }
}

fn execution_removed_with_worktree(
    operation: &ThreadArchiveOperation,
    identity: &WorkspaceIdentity,
) -> bool {
    // A new archive/delete can revisit a previously archived SSH worktree. Opening that removed
    // directory would fail before reaching the existing Git absence verification below.
    operation.worktrees.iter().any(|worktree| {
        (worktree.cleaned
            || worktree.lease.state
                == pl_studio_storage::worktree_lease::WorktreeLeaseState::Cleaned)
            && identity.within(&worktree.identity)
    })
}
