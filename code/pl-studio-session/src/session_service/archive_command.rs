//! Complete root archive workflow, sharing the original journal and durable cleanup receipts.
use crate::{
    archive::journal::ThreadArchiveOperation, records::DirectoryMember,
    residency::ThreadResidencyPins, session_reads::read_catalog_members_for_project,
};
use any_agent::thread::AgentHost;
use anyhow::{Context, Result};
use futures::future::BoxFuture;
use pl_studio_protocol::{CommandEffectPoint, SessionDirectoryRow, StudioCommandReceipt, Thread};
use pl_studio_protocol::{WorkspaceKind, WorkspaceRecord};
use pl_studio_storage::studio_store::directory::{DirectoryDelta, ProjectRemoval};
use pl_studio_storage::thread_preparation::PreparationIdentity;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use super::{SessionService, ThreadArchiveSelection};
use crate::{
    SessionGeneration, ThreadAssemblyError,
    archive::{
        ArchiveCleanupHost, ArchiveDomain, ArchivePurpose,
        journal::{ArchiveLeaseValidator, ArchivePhase, ArchiveScope},
    },
    command_receipts::{command_receipt, resource_stamp, validate_operation_id},
    session_data_error::adapt_preparation_error,
    session_reads::{read_catalog_member, read_directory_tree},
};

/// The exact registry seal retained across the durable freeze, stop and publish.
pub trait ArchiveAdmission: Send + Sync {
    fn thread_ids(&self) -> Vec<String>;
    fn preparation_identities(&self, workspace_id: &str) -> Vec<PreparationIdentity>;
    fn cancel_preparations(&self);
    fn drain(&self) -> BoxFuture<'_, Result<(), ThreadAssemblyError>>;
}

/// Native/ACP resource assembly and retirement on the same generation used by Session admission.
pub trait ArchiveGeneration: SessionGeneration {
    type ArchiveAdmission: ArchiveAdmission;
    fn acp_roots_for_workspace(&self, workspace_id: &str) -> Vec<String>;
    fn acp_busy<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<bool>>>;
    fn seal_archive_scope(
        &self,
        roots: &[String],
    ) -> Result<Self::ArchiveAdmission, ThreadAssemblyError>;
    fn observed_thread(&self, id: &str) -> Option<AgentHost>;
    fn ensure_archive_storage_owner<'a>(
        &'a self,
        record: &'a Thread,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>;
    fn close_archived_tree<'a>(
        &'a self,
        root: &'a str,
        identities: &'a [PreparationIdentity],
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>;
}

/// External resource suboperations; no directory, membership or journal decisions.
pub trait ArchiveCommandHost: ArchiveCleanupHost {
    fn cancel_archive_title<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()>;
    fn cancel_project_title<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()>;
    fn retire_recovery(&self, id: &str);
}

/// Result of archiving a root Thread tree.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioArchiveThreadResult {
    pub archived_root_id: String,
    pub removed_thread_ids: Vec<String>,
    pub next_root: Option<SessionDirectoryRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveThreadCommandReply {
    pub result: StudioArchiveThreadResult,
    pub receipt: StudioCommandReceipt,
}

struct ArchiveSelection<'a, A> {
    scope: ArchiveScope,
    workspace_id: &'a str,
    members: Vec<DirectoryMember>,
    seals: Vec<A>,
}

// Keep the initial residency pins alive until publication of the directory and journal.
struct SettledArchive<A> {
    _pins: ThreadResidencyPins,
    _seals: Vec<A>,
    members: Vec<DirectoryMember>,
    journal: ThreadArchiveOperation,
}

impl<G: ArchiveGeneration> SessionService<G> {
    /// Runs the canonical root archive under the host's existing lifecycle admission and
    /// retained worker. The host supplies only the original resource operations.
    pub async fn archive_thread<V: ArchiveLeaseValidator>(
        &self,
        operation_id: String,
        thread_id: String,
        domain: &ArchiveDomain<'_, V>,
        host: &impl ArchiveCommandHost,
        timeout: Duration,
    ) -> Result<Option<ArchiveThreadCommandReply>> {
        validate_operation_id(&operation_id)?;
        let workspace_id = self
            .reads
            .directory
            .directory_member(&thread_id)?
            .map(|member| member.session.workspace_id);
        let _workspace_lock = match workspace_id.as_deref() {
            Some(id) => Some(self.lock_workspace(id).await),
            None => None,
        };
        let Some(ThreadArchiveSelection {
            root: thread,
            members: thread_tree,
            next_root,
        }) = self.select_thread_archive_scope(&thread_id).await?
        else {
            return Ok(None);
        };
        let session = self.session_for_roots(std::slice::from_ref(&thread_id))?;
        let scope = session.seal_archive_scope(std::slice::from_ref(&thread_id))?;
        let mut settled = self
            .settle_archive(
                ArchiveSelection {
                    scope: ArchiveScope::Thread(thread_id),
                    workspace_id: &thread.session.workspace_id,
                    members: thread_tree,
                    seals: vec![scope],
                },
                domain,
                host,
                timeout,
            )
            .await?;
        let removed_thread_ids = settled
            .members
            .iter()
            .map(|m| m.agent.thread_id.clone())
            .collect();
        let revision = self
            .publish_thread_archive_directory(&thread.session.session_id)
            .await?;
        domain.archive_published(&mut settled.journal).await?;
        Ok(Some(ArchiveThreadCommandReply {
            result: StudioArchiveThreadResult {
                archived_root_id: thread.agent.thread_id,
                removed_thread_ids,
                next_root,
            },
            receipt: command_receipt(
                operation_id,
                true,
                vec![resource_stamp(
                    &self.owner_epoch,
                    "thread-directory",
                    revision,
                )],
                CommandEffectPoint::Immediate,
                false,
            ),
        }))
    }

    /// A project rejects active work both before sealing and after joining preparations.
    pub async fn archive_project<V: ArchiveLeaseValidator>(
        &self,
        workspace_id: &str,
        domain: &ArchiveDomain<'_, V>,
        host: &impl ArchiveCommandHost,
        timeout: Duration,
    ) -> Result<Option<WorkspaceRecord>> {
        let _workspace_lock = self.lock_workspace(workspace_id).await;
        let published = self
            .reads
            .directory
            .project_snapshot()
            .await
            .into_iter()
            .find(|p| p.id == workspace_id);
        anyhow::ensure!(
            !published
                .as_ref()
                .is_some_and(|p| p.kind == WorkspaceKind::Standalone),
            "the standalone workspace cannot be archived"
        );
        let members = read_catalog_members_for_project(&self.reads.storage, workspace_id)?;
        let scope = ArchiveScope::Workspace(workspace_id.to_owned());
        let pending = domain
            .thread_archive(&scope)
            .await?
            .is_some_and(|op| op.phase != ArchivePhase::Published);
        // workspaces.toml may already be closed while catalog.toml still needs publication.
        let Some(project) = published.or_else(|| {
            (pending || members.iter().any(|m| !m.session.archived))
                .then(|| {
                    self.reads
                        .storage
                        .workspaces()
                        .get(workspace_id)
                        .map(|entry| entry.project())
                })
                .flatten()
        }) else {
            return Ok(None);
        };
        let mut roots = members
            .iter()
            .filter(|m| m.parent_thread_id.is_none())
            .map(|m| m.agent.thread_id.clone())
            .collect::<BTreeSet<_>>();
        // A new ACP root has no directory association until the peer returns its ID.
        let mut owners = BTreeMap::new();
        for session in self.table.resident_sessions() {
            for root in session.acp_roots_for_workspace(workspace_id) {
                roots.insert(root.clone());
                owners.insert(root, session.clone());
            }
        }
        self.require_idle_project(&members).await?;
        let mut seals = Vec::with_capacity(roots.len());
        for root in roots {
            let session = match owners.remove(&root) {
                Some(owner) => owner,
                None => self.session_for_roots(std::slice::from_ref(&root))?,
            };
            seals.push(session.seal_archive_scope(std::slice::from_ref(&root))?);
        }
        let mut settled = self
            .settle_archive(
                ArchiveSelection {
                    scope,
                    workspace_id,
                    members,
                    seals,
                },
                domain,
                host,
                timeout,
            )
            .await?;
        self.reads
            .directory
            .commit_directory(DirectoryDelta {
                project_removals: vec![ProjectRemoval {
                    workspace_id: project.id.clone(),
                    session_ids: settled
                        .members
                        .iter()
                        .map(|m| m.session.session_id.clone())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    closed_at: crate::unix_seconds(),
                }],
                ..Default::default()
            })
            .await?;
        domain.archive_published(&mut settled.journal).await?;
        Ok(Some(project))
    }

    async fn require_idle_project(&self, members: &[DirectoryMember]) -> Result<()> {
        for member in members.iter().filter(|m| !m.session.archived) {
            anyhow::ensure!(
                !self.thread_is_busy(&member.agent.thread_id).await?,
                "project has an active turn"
            );
        }
        Ok(())
    }

    /// Only resident work can be busy. Pending work is pinned across eviction.
    pub async fn thread_is_busy(&self, id: &str) -> Result<bool> {
        let Some(owner) = self.reads.resident_for_thread(id) else {
            return Ok(false);
        };
        if self
            .reads
            .directory
            .directory_member(id)?
            .is_some_and(|m| !m.is_native())
            && let Some(busy) = owner.acp_busy(id).await?
        {
            return Ok(busy);
        }
        Ok(owner
            .observed_thread(id)
            .as_ref()
            .is_some_and(archive_native_work_busy))
    }

    async fn settle_archive<V: ArchiveLeaseValidator>(
        &self,
        selection: ArchiveSelection<'_, G::ArchiveAdmission>,
        domain: &ArchiveDomain<'_, V>,
        host: &impl ArchiveCommandHost,
        timeout: Duration,
    ) -> Result<SettledArchive<G::ArchiveAdmission>> {
        let ArchiveSelection {
            scope,
            workspace_id,
            members,
            seals,
        } = selection;
        let admitted = seals
            .iter()
            .flat_map(|seal| seal.preparation_identities(workspace_id))
            .collect::<Vec<_>>();
        let mut ids = seals
            .iter()
            .flat_map(ArchiveAdmission::thread_ids)
            .collect::<BTreeSet<_>>();
        ids.extend(members.iter().map(|m| m.agent.thread_id.clone()));
        let pins = self.residency.pin_many(ids.iter().cloned());
        let frozen = domain
            .freeze_archive_scope(scope.clone(), &members, &admitted, ArchivePurpose::Preserve)
            .await?;
        domain.save_archive(&frozen).await?;
        ids.extend(frozen.thread_ids());
        for seal in &seals {
            seal.cancel_preparations();
        }
        let join_error = match &scope {
            ArchiveScope::Thread(_) => {
                for id in &ids {
                    host.cancel_archive_title(id).await;
                }
                self.end_archive_tree_work(&ids, timeout).await?;
                "archive preparations did not join"
            }
            ArchiveScope::Workspace(_) => {
                for id in &ids {
                    host.cancel_project_title(id).await;
                }
                "project archive preparations did not join"
            }
        };
        tokio::time::timeout(timeout, async {
            for seal in &seals {
                seal.drain().await?;
            }
            Ok::<(), ThreadAssemblyError>(())
        })
        .await
        .context(join_error)??;
        // A preparation may have published just before the seal. Include its binding in
        // the durable freeze, without admitting any identity outside the original scope.
        let (members, missing) = match &scope {
            ArchiveScope::Thread(id) => (
                self.select_thread_archive_scope(id)
                    .await?
                    .context("sealed archive root disappeared")?
                    .members,
                "archive member has no frozen preparation responsibility",
            ),
            ArchiveScope::Workspace(id) => (
                read_catalog_members_for_project(&self.reads.storage, id)?,
                "project archive member has no frozen preparation responsibility",
            ),
        };
        anyhow::ensure!(
            members.iter().all(|m| ids.contains(&m.agent.thread_id)),
            "{missing}"
        );
        let project = matches!(scope, ArchiveScope::Workspace(_));
        if project {
            self.require_idle_project(&members).await?;
        }
        let mut journal = domain
            .freeze_archive_scope(scope, &members, &admitted, ArchivePurpose::Preserve)
            .await?;
        domain.save_archive(&journal).await?;
        let thread_ids = members
            .iter()
            .map(|m| m.agent.thread_id.clone())
            .collect::<Vec<_>>();
        if project {
            for id in &thread_ids {
                host.cancel_project_title(id).await;
            }
        }
        // Saved/Cleaned already own the durable ACKs. Do not reopen a cold writer on retry.
        if journal.phase == ArchivePhase::Sealed {
            self.retire_archived_thread_tree(&thread_ids, host).await?;
            domain
                .retire_private_archive_members(&mut journal, host)
                .await?;
        }
        domain.archive_save_confirmed(&mut journal).await?;
        domain.clean_archive_temps(&mut journal, host).await?;
        Ok(SettledArchive {
            _seals: seals,
            _pins: pins,
            members,
            journal,
        })
    }

    async fn retire_archived_thread_tree(
        &self,
        thread_ids: &[String],
        host: &impl ArchiveCommandHost,
    ) -> Result<()> {
        for id in thread_ids {
            let member = read_catalog_member(&self.reads.storage, id)?
                .context("archive directory member is missing")?;
            if !member.is_native() {
                continue;
            }
            if self
                .reads
                .resident_for_thread(id)
                .and_then(|session| session.observed_thread(id))
                .is_none()
            {
                if self
                    .reads
                    .storage
                    .thread_preparation(id)
                    .await
                    .map_err(adapt_preparation_error)?
                    .is_some_and(|record| !record.published)
                {
                    continue;
                }
                let record = self.reads.canonical().read_thread(id)?;
                self.session_for_roots(std::slice::from_ref(id))?
                    .ensure_archive_storage_owner(&record)
                    .await?;
            }
        }
        self.close_project_agent_trees(thread_ids).await?;
        for thread_id in thread_ids {
            self.residency.remove(thread_id);
            host.retire_recovery(thread_id);
        }
        Ok(())
    }

    async fn close_project_agent_trees(&self, thread_ids: &[String]) -> Result<()> {
        let mut roots = std::collections::BTreeSet::new();
        for id in thread_ids {
            let member = self
                .reads
                .directory
                .directory_member(id)?
                .or(read_catalog_member(&self.reads.storage, id)?)
                .ok_or_else(|| anyhow::anyhow!("close directory member is missing"))?;
            roots.insert(member.root_thread_id);
        }
        for root in roots {
            let mut members = read_directory_tree(&self.reads.storage, &root)?;
            for hot in self.reads.directory.members_for_root(&root)? {
                members.retain(|member| member.agent.thread_id != hot.agent.thread_id);
                members.push(hot);
            }
            let identities = members
                .into_iter()
                .map(|member| PreparationIdentity {
                    thread_id: member.agent.thread_id,
                    workspace_id: member.session.workspace_id,
                    parent_id: member.parent_thread_id,
                    root_id: member.root_thread_id,
                })
                .collect::<Vec<_>>();
            self.reads
                .resident_for_thread(&root)
                .ok_or_else(|| ThreadAssemblyError::Identity(root.clone()))?
                .close_archived_tree(&root, &identities)
                .await?;
        }
        Ok(())
    }
    async fn end_archive_tree_work(
        &self,
        thread_ids: &BTreeSet<String>,
        timeout: Duration,
    ) -> Result<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        for thread_id in thread_ids {
            let Some(session) = self.reads.resident_for_thread(thread_id) else {
                continue;
            };
            let _operation = tokio::time::timeout_at(deadline, session.member_operation(thread_id))
                .await
                .context("Thread inputs did not settle before archive")?;
            let Some(thread) = session.observed_thread(thread_id) else {
                // Cold history has no active work and must not be activated for archiving.
                continue;
            };
            match thread.interrupt_turn(None).await {
                // owner 已关闭表示它不再运行新工作，按非 busy 处理而非失败。
                Ok(_) | Err(any_agent::thread::ThreadError::Closed) => {}
                Err(error) => return Err(anyhow::Error::new(error)),
            }
        }
        loop {
            let mut still_busy = None;
            for thread_id in thread_ids {
                if self
                    .reads
                    .resident_for_thread(thread_id)
                    .and_then(|session| session.observed_thread(thread_id))
                    .is_none()
                {
                    continue;
                }
                self.discard_pending_inputs(thread_id).await?;
                if still_busy.is_none()
                    && self
                        .reads
                        .resident_for_thread(thread_id)
                        .and_then(|session| session.observed_thread(thread_id))
                        .is_some_and(|thread| archive_native_work_busy(&thread))
                {
                    still_busy = Some(thread_id.clone());
                }
            }
            let Some(thread_id) = still_busy else {
                return Ok(());
            };
            if tokio::time::Instant::now() >= deadline {
                return Err(anyhow::Error::new(
                    pl_studio_protocol::StudioError::new(
                        pl_studio_protocol::StudioErrorCode::Busy,
                        "The session could not be ended before archiving",
                        true,
                    )
                    .with_details(serde_json::json!({ "threadId": thread_id })),
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// 丢弃该 Thread 当前 canonical 快照里仍未消费的输入，不改写已消费/已丢弃的记录。
    async fn discard_pending_inputs(&self, thread_id: &str) -> Result<()> {
        let Some(thread) = self
            .reads
            .resident_for_thread(thread_id)
            .and_then(|session| session.observed_thread(thread_id))
        else {
            return Ok(());
        };
        let snapshot = thread.snapshot();
        let pending = snapshot
            .inputs
            .iter()
            .filter(|record| record.state == any_agent::thread::input::InputState::Pending)
            .map(|record| record.input.id.clone())
            .collect::<Vec<_>>();
        for input_id in pending {
            match thread.discard_input(input_id).await {
                // 已消费：保持原样；正在被驱动：交由中断收束后的下一轮重试。
                Ok(_)
                | Err(any_agent::thread::ThreadError::InputConsumed)
                | Err(any_agent::thread::ThreadError::InputInUse)
                | Err(any_agent::thread::ThreadError::Closed) => {}
                Err(error) => return Err(anyhow::Error::new(error)),
            }
        }
        Ok(())
    }
}

pub fn archive_native_work_busy(thread: &AgentHost) -> bool {
    let snapshot = thread.snapshot();
    snapshot
        .turns
        .iter()
        .any(|turn| turn.state == any_agent::thread::TurnState::Running)
        || snapshot
            .inputs
            .iter()
            .any(|input| input.state == any_agent::thread::input::InputState::Pending)
        || snapshot
            .tasks
            .values()
            .any(|task| task.status == any_agent::thread::task::TaskStatus::Running)
}
