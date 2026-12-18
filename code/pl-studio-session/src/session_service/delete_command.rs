//! The permanent-deletion stage driver over the original journal and directory facts.
use super::{ArchiveAdmission, ArchiveGeneration, SessionService};
use crate::{
    ThreadAssemblyError,
    archive::{
        ArchiveDomain, ArchivePurpose,
        journal::{
            ArchiveJournalEntry, ArchiveLeaseValidator, ArchiveScope, ThreadArchiveOperation,
        },
        merge_host_execution,
    },
    command_receipts::{command_receipt, resource_stamp, validate_operation_id},
    session_reads::{read_catalog_member, read_directory_tree},
};
use anyhow::{Context, Result, ensure};
use futures::future::BoxFuture;
use pl_studio_protocol::{CommandEffectPoint, SessionDirectoryRow, StudioCommandReceipt};
use pl_studio_statistics::service::StatisticsService;
use pl_studio_storage::{
    studio_store::directory::DirectoryDelta,
    thread_delete::{DeleteMember, DeletePhase, ThreadDeleteOperation},
    thread_preparation::{PreparationBinding, PreparationIdentity, ThreadPreparationRecord},
    workspace_identity::WorkspaceIdentity,
};
use pl_tool::workspace::{SessionTempBackend, path_safety};
use std::{path::Path, time::Duration};

/// Close policy on the exact same generation and admission seal used by archiving.
pub trait DeleteGeneration: ArchiveGeneration {
    fn prepare_deletion(&self, ids: &[String]);
    fn close_tree_for_deletion<'a>(
        &'a self,
        root: &'a str,
        ids: &'a [PreparationIdentity],
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>;
}

/// Physical owners and externally projected resources. None decides or advances a deletion stage.
pub trait DeleteHost: Send + Sync {
    fn cancel_title<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()>;
    fn retire_private_preparation<'a>(
        &'a self,
        record: &'a ThreadPreparationRecord,
    ) -> BoxFuture<'a, Result<()>>;
    fn close_projection_readers<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>>;
    fn clean_worktree<'a>(
        &'a self,
        archive: &'a mut ThreadArchiveOperation,
        index: usize,
    ) -> BoxFuture<'a, Result<()>>;
    fn delete_thread_settings(&self, ids: &[String]) -> Result<()>;
    /// None proves the exact remote root is absent, not that a replacement can be removed.
    fn execution_files<'a>(
        &'a self,
        identity: &'a WorkspaceIdentity,
    ) -> BoxFuture<'a, Result<Option<SessionTempBackend>>>;
    fn host_session_exists<'a>(&'a self, session: &'a Path) -> BoxFuture<'a, Result<bool>>;
    fn remove_host_directory<'a>(
        &'a self,
        anchor: &'a Path,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<(), path_safety::PathSafetyError>>;
    fn forget_deleted_resources(&self, id: &str) -> Result<()>;
}

/// Result of permanently deleting a root Thread and all its descendants.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioDeleteThreadResult {
    pub deleted_root_id: String,
    pub deleted_thread_ids: Vec<String>,
    pub next_root: Option<SessionDirectoryRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteThreadCommandReply {
    pub result: StudioDeleteThreadResult,
    pub receipt: StudioCommandReceipt,
}

impl<G: DeleteGeneration> SessionService<G> {
    /// Runs the full deletion transaction in the caller's original retained lifecycle worker.
    pub async fn delete_thread<V: ArchiveLeaseValidator>(
        &self,
        operation_id: String,
        root_id: String,
        archive_domain: &ArchiveDomain<'_, V>,
        host: &impl DeleteHost,
        statistics: &StatisticsService,
        timeout: Duration,
    ) -> Result<Option<DeleteThreadCommandReply>> {
        // First-input claim and deletion sealing share lifecycle admission.
        // Return Busy while a publisher owns this root instead of joining it here.
        validate_operation_id(&operation_id)?;
        let storage = &self.reads.storage;
        self.drafts
            .draft_start
            .ensure_first_input_admission(&root_id, None)?;
        let previous = storage.thread_delete(&root_id).await?;
        if previous
            .as_ref()
            .is_some_and(|operation| operation.phase == DeletePhase::Published)
        {
            // A crash can happen after the durable deletion journal is marked Published but
            // before the directory projection commit becomes visible. Reconcile that projection
            // on the next retry instead of permanently treating the stale row as a no-op.
            if self.reads.directory.directory_member(&root_id)?.is_some() {
                let committed = self
                    .reads
                    .directory
                    .commit_directory(DirectoryDelta::delete_threads(
                        previous.as_ref().unwrap().thread_ids.clone(),
                    ))
                    .await?
                    .context("deletion recovery did not publish its thread directory result")?;
                self.reads.directory.drain_directory_writes().await?;
                return Ok(Some(DeleteThreadCommandReply {
                    result: StudioDeleteThreadResult {
                        deleted_root_id: root_id,
                        deleted_thread_ids: previous.unwrap().thread_ids,
                        next_root: None,
                    },
                    receipt: command_receipt(
                        operation_id,
                        true,
                        vec![resource_stamp(
                            &self.owner_epoch,
                            "thread-directory",
                            committed.revision,
                        )],
                        CommandEffectPoint::Immediate,
                        false,
                    ),
                }));
            }
            return Ok(None);
        }
        let root = self
            .reads
            .directory
            .directory_member(&root_id)?
            .or(read_catalog_member(storage, &root_id)?);
        if let Some(root) = &root {
            ensure!(
                root.parent_thread_id.is_none() && root.root_thread_id == root_id,
                "permanent deletion requires a root Thread"
            );
        } else if previous.is_none() {
            return Ok(None);
        }
        // Removing has already acknowledged every runtime owner. Later publication retries
        // must use the durable deletion responsibility, even after the directory is gone.
        let runtime_scope = if previous
            .as_ref()
            .is_none_or(|operation| operation.phase == DeletePhase::Sealed)
        {
            let session = self.session_for_roots(std::slice::from_ref(&root_id))?;
            let scope = session.seal_archive_scope(std::slice::from_ref(&root_id))?;
            Some((session, scope))
        } else {
            None
        };
        let workspace_id = root
            .as_ref()
            .map(|root| root.session.workspace_id.as_str())
            .or_else(|| {
                previous
                    .as_ref()
                    .and_then(|operation| operation.members.first())
                    .map(|member| member.identity.workspace_id.as_str())
            })
            .context("delete responsibility lost its original workspace")?
            .to_owned();
        let admitted = runtime_scope
            .as_ref()
            .map(|(_, scope)| scope.preparation_identities(&workspace_id))
            .unwrap_or_default();
        let mut operation = if let Some(previous) = previous {
            previous
        } else {
            let tree = read_directory_tree(storage, &root_id)?;
            let archive = archive_domain
                .freeze_archive_scope(
                    ArchiveScope::Thread(root_id.clone()),
                    &tree,
                    &admitted,
                    ArchivePurpose::Delete,
                )
                .await?;
            let members = delete_members(&archive);
            let mut thread_ids = members
                .iter()
                .map(|member| member.identity.thread_id.clone())
                .collect::<Vec<_>>();
            thread_ids.sort();
            thread_ids.dedup();
            let operation = ThreadDeleteOperation {
                root_id: root_id.clone(),
                thread_ids,
                revision: 1,
                phase: DeletePhase::Sealed,
                members,
            };
            archive_domain
                .save_thread_removal_scope(&archive, &operation)
                .await?;
            operation
        };
        let ids = operation.thread_ids.clone();
        let mut frozen_ids = ids.clone();
        frozen_ids.sort();
        frozen_ids.dedup();
        let _pins = self.residency.pin_many(frozen_ids.iter().cloned());
        if let Some((session, scope)) = &runtime_scope {
            session.prepare_deletion(&frozen_ids);
            scope.cancel_preparations();
        }
        if operation.phase == DeletePhase::Sealed {
            let (session, scope) = runtime_scope
                .as_ref()
                .context("sealed deletion lost its original runtime responsibility")?;
            for id in &frozen_ids {
                host.cancel_title(id).await;
            }
            tokio::time::timeout(timeout, scope.drain())
                .await
                .context("delete preparations did not join")??;
            let tree = read_directory_tree(storage, &root_id)?;
            ensure!(
                tree.iter()
                    .all(|thread| frozen_ids.contains(&thread.agent.thread_id)),
                "delete scope gained an unfrozen member",
            );
            let archive = archive_domain
                .freeze_archive_scope(
                    ArchiveScope::Thread(root_id.clone()),
                    &tree,
                    &admitted,
                    ArchivePurpose::Delete,
                )
                .await?;
            ensure!(
                archive
                    .thread_ids()
                    .iter()
                    .all(|thread| frozen_ids.contains(thread)),
                "delete preparation escaped its frozen scope",
            );
            // A preparation can bind only after the first durable deletion scope. Freeze that
            // original assignment after joining it, before any disposable or permanent removal.
            for member in delete_members(&archive) {
                let original = operation
                    .members
                    .iter_mut()
                    .find(|original| original.identity == member.identity)
                    .context("delete member changed its original identity")?;
                ensure!(
                    original.association_only == member.association_only,
                    "delete backend changed"
                );
                merge_host_execution(&mut original.host_execution, &member.host_execution)?;
                if original.execution == PreparationBinding::Unbound {
                    original.execution = member.execution;
                } else {
                    ensure!(
                        original.execution == member.execution,
                        "delete member rebound its execution endpoint"
                    );
                }
                original.execution_removal_started |= member.execution_removal_started;
                original.execution_deleted |= member.execution_deleted;
            }
            operation.changed()?;
            archive_domain
                .save_thread_removal_scope(&archive, &operation)
                .await?;
            // Existing owners must really stop/join and release their storage and workspace
            // handles. Cold members have no producer to close and need no checkpoint recovery.
            let identities = operation
                .members
                .iter()
                .map(|member| member.identity.clone())
                .collect::<Vec<_>>();
            let close_result = session.close_tree_for_deletion(&root_id, &identities).await;
            for id in &ids {
                storage
                    .thread_persistence()
                    .acknowledge_deleted_history_stop(id);
            }
            close_result.context(DeleteStage("停止会话与释放存储"))?;
            deletion_step(
                &root_id,
                "退役私有准备责任",
                self.retire_private_deleted_members(&archive, host),
            )
            .await?;
            for id in &ids {
                self.residency.remove(id);
            }
            // Git owns worktree removal. Dedicated execution and host roots are removed below
            // as a whole; archive temp migration/cleanup would only traverse them twice.
            // Worktrees may contain this member's entire execution SessionFiles root.
            for member in &mut operation.members {
                member.host_removal_started = false;
                if member.association_only {
                    member.execution_deleted = true;
                } else if let PreparationBinding::Bound { identity } = &member.execution {
                    member.execution_deleted |= archive
                        .worktrees
                        .iter()
                        .any(|worktree| worktree.cleaned && identity.within(&worktree.identity));
                }
            }
            self.retire_deleted_session_scope(&operation)
                .await
                .context(DeleteStage("解除首发草稿"))?;
            self.seal_thread_delete_storage(&mut operation).await?;
        }
        if operation.phase == DeletePhase::Removing {
            // Older Removing journals may predate the handoff.
            self.retire_deleted_session_scope(&operation)
                .await
                .context(DeleteStage("解除首发草稿"))?;
            // No later handle can enter history_for after Removing commits. Existing handles
            // remain registered until their actual pools have released in-flight SQL.
            let histories = {
                let _admission = storage.thread_persistence().history_maintenance().await;
                operation
                    .members
                    .iter()
                    .map(|member| &member.identity.thread_id)
                    .filter_map(|id| storage.thread_persistence().shared_history(id))
                    .collect::<Vec<_>>()
            };
            for id in operation
                .members
                .iter()
                .map(|member| &member.identity.thread_id)
            {
                host.close_projection_readers(id).await?;
            }
            for history in histories {
                history.close().await?;
            }
            for id in &ids {
                self.forget_deleted_persistence(id)?;
            }
            self.reads.directory.drain_directory_writes().await?;
            let mut failures = DeletionFailures::default();
            let mut blocked_worktrees = Vec::new();
            // Worktree progress is retained by its original archive owner. Removing means all
            // producers have joined, not that each independent physical target has disappeared.
            if let Some(entry) = storage
                .load_deletion_archive::<ArchiveJournalEntry<V>>(
                    &ArchiveScope::Thread(root_id.clone()).key(),
                )
                .await?
            {
                let mut archive = entry.operation;
                failures.record(
                    "删除专属工作树",
                    clean_deleted_worktrees(host, &mut archive).await,
                );
                blocked_worktrees.extend(
                    archive
                        .worktrees
                        .iter()
                        .filter(|worktree| !worktree.cleaned)
                        .map(|worktree| worktree.identity.clone()),
                );
                for member in &mut operation.members {
                    if let PreparationBinding::Bound { identity } = &member.execution
                        && archive
                            .worktrees
                            .iter()
                            .any(|worktree| worktree.cleaned && identity.within(&worktree.identity))
                    {
                        member.execution_deleted = true;
                    }
                }
                operation.changed()?;
                storage.save_thread_delete(&operation).await?;
            }
            failures.record(
                "删除调用记录",
                deletion_step(
                    &root_id,
                    "删除调用记录",
                    delete_thread_statistics(statistics, &ids),
                )
                .await,
            );
            failures.record("删除会话设置", host.delete_thread_settings(&ids));
            for index in 0..operation.members.len() {
                let member = operation.members[index].clone();
                if !member.execution_deleted {
                    if matches!(&member.execution, PreparationBinding::Bound { identity }
                        if blocked_worktrees.iter().any(|worktree| identity.within(worktree)))
                    {
                        tracing::warn!(stage = "删除执行端目录", member = %member.identity.thread_id,
                            reason = "worktree_unresolved", decision = "preserve", outcome = "incomplete",
                            "保留未确认工作树内的执行目录");
                        failures.record(
                            "删除执行端目录",
                            Err(anyhow::anyhow!(
                                "original worktree removal remains unresolved"
                            )),
                        );
                    } else {
                        failures.record(
                            "删除执行端目录",
                            deletion_step(
                                &member.identity.thread_id,
                                "删除执行端目录",
                                archive_domain.delete_execution_session(
                                    &mut operation,
                                    index,
                                    host,
                                ),
                            )
                            .await,
                        );
                    }
                }
                if member.host_execution.is_some() {
                    failures.record(
                        "删除宿主执行域目录",
                        deletion_step(
                            &member.identity.thread_id,
                            "删除宿主执行域目录",
                            archive_domain.delete_host_execution(&mut operation, index, host),
                        )
                        .await,
                    );
                }
                if !member.host_deleted {
                    failures.record(
                        "删除宿主会话目录",
                        deletion_step(
                            &member.identity.thread_id,
                            "删除宿主会话目录",
                            archive_domain.delete_host_session(&mut operation, index, host),
                        )
                        .await,
                    );
                }
            }
            // Product retirement would erase original lease/preparation responsibilities needed
            // by failed physical items. Keep those until all independent work has succeeded.
            failures.finish()?;
            archive_domain
                .delete_thread_product_data(&operation)
                .await
                .context(DeleteStage("删除产品记录"))?;
            for id in &ids {
                host.forget_deleted_resources(id)?;
            }
            operation.phase = DeletePhase::DataDeleted;
            operation.changed()?;
            storage.save_thread_delete(&operation).await?;
        }
        let published = self
            .publish_thread_delete_directory(&workspace_id, root.as_ref(), &mut operation)
            .await?;
        Ok(Some(DeleteThreadCommandReply {
            result: StudioDeleteThreadResult {
                deleted_root_id: root_id,
                deleted_thread_ids: ids,
                next_root: published.next_root,
            },
            receipt: command_receipt(
                operation_id,
                true,
                vec![resource_stamp(
                    &self.owner_epoch,
                    "thread-directory",
                    published.revision,
                )],
                CommandEffectPoint::Immediate,
                false,
            ),
        }))
    }

    async fn retire_private_deleted_members(
        &self,
        archive: &ThreadArchiveOperation,
        host: &impl DeleteHost,
    ) -> Result<()> {
        for member in &archive.private_members {
            let record = self
                .reads
                .storage
                .thread_preparation_for_deletion(&member.identity.thread_id)
                .await?;
            let Some(record) = record else {
                tracing::info!(stage = "retire_private", member = %member.identity.thread_id,
                    reason = "preparation_unavailable", decision = "use_frozen_binding",
                    outcome = "skipped", "删除跳过不可用的准备记录");
                continue;
            };
            if record.identity != member.identity || record.binding != member.binding {
                tracing::warn!(stage = "退役私有准备责任", member = %member.identity.thread_id,
                    reason = "private_binding_changed", decision = "retain_retry",
                    outcome = "incomplete", "私有准备责任仍未收束");
                return Err(PrivateDeletionError::BindingChanged.into());
            }
            if !record.stopped {
                tracing::warn!(stage = "退役私有准备责任", member = %member.identity.thread_id,
                    reason = "private_producers_not_stopped", decision = "retain_retry",
                    outcome = "incomplete", "私有准备责任仍未收束");
                return Err(PrivateDeletionError::ProducersNotStopped.into());
            }
            if !record.retired {
                host.retire_private_preparation(&record).await?;
            }
        }
        Ok(())
    }
}

async fn delete_thread_statistics(statistics: &StatisticsService, ids: &[String]) -> Result<()> {
    // Revoke producer leases first, then let the unique writer drain tickets and tombstone rows.
    let agents = statistics.revoke_threads(ids);
    statistics
        .calls()
        .delete_threads_and_agents(ids, &agents)
        .await
}

async fn clean_deleted_worktrees(
    host: &impl DeleteHost,
    archive: &mut ThreadArchiveOperation,
) -> Result<()> {
    let mut failures = DeletionFailures::default();
    for index in 0..archive.worktrees.len() {
        let member = archive.worktrees[index].lease.owner_thread_id.clone();
        failures.record(
            "删除专属工作树",
            deletion_step(
                &member,
                "删除专属工作树",
                host.clean_worktree(archive, index),
            )
            .await,
        );
    }
    failures.finish()
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct DeleteStage(pub &'static str);

#[derive(Debug, thiserror::Error)]
pub enum PrivateDeletionError {
    #[error("private deletion original binding changed")]
    BindingChanged,
    #[error("private deletion producers have not actually stopped")]
    ProducersNotStopped,
}

pub async fn deletion_step<T>(
    thread_id: &str,
    stage: &'static str,
    operation: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let started = std::time::Instant::now();
    let result = operation.await.context(DeleteStage(stage));
    match &result {
        Ok(_) => tracing::info!(member = %thread_id, %stage,
            elapsed_ms = started.elapsed().as_millis() as u64, reason = "completed",
            decision = "continue", outcome = "completed", "会话删除阶段结束"),
        Err(error) => {
            let io = error
                .chain()
                .find_map(|source| source.downcast_ref::<std::io::Error>());
            let parse = error
                .chain()
                .find_map(|source| source.downcast_ref::<serde_json::Error>());
            tracing::warn!(member = %thread_id, %stage,
                elapsed_ms = started.elapsed().as_millis() as u64,
                reason = deletion_reason(error), decision = "retain_retry", outcome = "incomplete",
                io_kind = ?io.map(std::io::Error::kind),
                os_code = io.and_then(std::io::Error::raw_os_error),
                line = parse.map(serde_json::Error::line),
                column = parse.map(serde_json::Error::column), "会话删除阶段结束");
        }
    }
    result
}

pub fn deletion_reason(error: &anyhow::Error) -> &'static str {
    if let Some(private) = error.downcast_ref::<PrivateDeletionError>() {
        return match private {
            PrivateDeletionError::BindingChanged => "private_binding_changed",
            PrivateDeletionError::ProducersNotStopped => "private_producers_not_stopped",
        };
    }
    if error.chain().any(|source| source.is::<std::io::Error>()) {
        "filesystem"
    } else if error.chain().any(|source| source.is::<serde_json::Error>()) {
        "decode"
    } else if error
        .chain()
        .any(|source| source.is::<pl_tool::remote::SshError>())
    {
        "remote"
    } else if error
        .chain()
        .any(|source| source.is::<path_safety::PathSafetyError>())
    {
        "path_boundary"
    } else if error.chain().any(|source| source.is::<sea_orm::DbErr>()) {
        "database"
    } else if error.chain().any(|source| {
        matches!(
            source.downcast_ref::<crate::ThreadAssemblyError>(),
            Some(crate::ThreadAssemblyError::Preparing(_))
        )
    }) {
        "preparation_owner_remaining"
    } else {
        "owner_or_storage"
    }
}

#[derive(Default)]
struct DeletionFailures {
    first: Option<anyhow::Error>,
    incomplete: Vec<(&'static str, &'static str)>,
}

#[derive(Debug, thiserror::Error)]
#[error("permanent deletion has incomplete stages: {0:?}")]
struct IncompleteDeletion(Vec<(&'static str, &'static str)>);

impl DeletionFailures {
    fn record(&mut self, stage: &'static str, result: Result<()>) {
        if let Err(error) = result {
            self.incomplete.push((stage, deletion_reason(&error)));
            tracing::warn!(%stage, reason = deletion_reason(&error), decision = "continue_independent",
                outcome = "incomplete", "删除保留未完成责任并继续独立项");
            if self.first.is_none() {
                self.first = Some(error.context(DeleteStage(stage)));
            }
        }
    }

    fn finish(self) -> Result<()> {
        match self.first {
            Some(first) => Err(first.context(IncompleteDeletion(self.incomplete))),
            None => Ok(()),
        }
    }
}

pub(crate) fn unresolved_removal(target: &str) -> pl_studio_protocol::StudioError {
    pl_studio_protocol::StudioError::new(
        pl_studio_protocol::StudioErrorCode::Conflict,
        format!("上次删除{target}的结果无法确认，已保留现存目录，避免误删替换对象"),
        false,
    )
}

fn delete_members(archive: &ThreadArchiveOperation) -> Vec<DeleteMember> {
    archive
        .members
        .iter()
        .map(|member| DeleteMember {
            association_only: member.association_only,
            identity: PreparationIdentity {
                thread_id: member.thread_id.clone(),
                workspace_id: member.workspace_id.clone(),
                parent_id: member.parent_id.clone(),
                root_id: member.root_id.clone(),
            },
            host_session: member.host_session.clone(),
            execution: PreparationBinding::Bound {
                identity: member.execution.clone(),
            },
            execution_deleted: false,
            host_deleted: false,
            host_execution: member
                .host_execution
                .as_ref()
                .map(|entry| entry.for_delete()),
            execution_removal_started: false,
            host_removal_started: false,
        })
        .chain(archive.private_members.iter().map(|member| {
            DeleteMember {
                association_only: false,
                identity: member.identity.clone(),
                host_session: member.host_session.clone(),
                execution: member.binding.clone(),
                execution_deleted: member
                    .workspace_cleanup
                    .is_some_and(|progress| progress.cleaned),
                host_deleted: false,
                host_execution: member
                    .host_execution
                    .as_ref()
                    .map(|entry| entry.for_delete()),
                execution_removal_started: member
                    .workspace_cleanup
                    .is_none_or(|progress| progress.removal_started),
                host_removal_started: false,
            }
        }))
        .collect()
}
