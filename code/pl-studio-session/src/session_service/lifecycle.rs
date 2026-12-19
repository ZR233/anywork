//! Thread lifecycle transactions over the canonical directory and original removal journal.
use crate::command_receipts::{command_receipt, resource_stamp};
use anyhow::{Context, Result, bail};
use pl_studio_protocol::SessionDirectoryRow;
use pl_studio_storage::{
    studio_store::directory::DirectoryDelta,
    thread_delete::{DeletePhase, ThreadDeleteOperation},
};

use super::{SessionGeneration, SessionService};
use crate::{
    records::{DirectoryMember, row_projection},
    session_reads::{read_catalog_members_for_project, read_directory_tree},
};

pub struct ThreadArchiveSelection {
    pub root: DirectoryMember,
    pub members: Vec<DirectoryMember>,
    pub next_root: Option<SessionDirectoryRow>,
}

pub struct ThreadDeletePublication {
    pub revision: u64,
    pub next_root: Option<SessionDirectoryRow>,
}

impl<G: SessionGeneration> SessionService<G> {
    /// Merge archived descendants from catalog and the currently published directory, with the
    /// live association winning for each exact member. Does not restore a generation.
    pub(super) async fn select_thread_archive_scope(
        &self,
        root_thread_id: &str,
    ) -> Result<Option<ThreadArchiveSelection>> {
        let mut tree = read_directory_tree(&self.reads.storage, root_thread_id)?;
        for hot in self.reads.directory.members_for_root(root_thread_id)? {
            tree.retain(|candidate| candidate.agent.thread_id != hot.agent.thread_id);
            tree.push(hot);
        }
        let Some(root) = tree
            .iter()
            .find(|thread| thread.agent.thread_id == root_thread_id && thread.agent.is_root_agent())
            .cloned()
        else {
            return Ok(None);
        };
        let mut roots = self
            .active_project_roots(&root.session.workspace_id)
            .await?;
        sort_project_roots(&mut roots);
        Ok(Some(ThreadArchiveSelection {
            root,
            members: tree,
            next_root: next_project_root(&roots, root_thread_id),
        }))
    }

    async fn active_project_roots(&self, workspace_id: &str) -> Result<Vec<SessionDirectoryRow>> {
        let mut roots = read_catalog_members_for_project(&self.reads.storage, workspace_id)?
            .into_iter()
            .filter(|member| member.agent.is_root_agent() && !member.session.archived)
            .map(|member| row_projection(&member.session, &member.agent))
            .collect::<Vec<_>>();
        // A newly created root may not yet be in SQLite. Archive selection must
        // use the same canonical hot facts as the tree itself.
        let hot = self.reads.directory.read_thread_directory().await?;
        if let Some(directory) = hot.state.value() {
            for row in &directory.rows {
                if row.workspace_id == workspace_id && row.is_root_row() {
                    roots.retain(|entry| entry.thread_id != row.thread_id);
                    if !row.archived {
                        roots.push(row.clone());
                    }
                }
            }
        }
        Ok(roots)
    }

    /// Publish only after the original tree's stop, save and physical archive work succeeded.
    pub(super) async fn publish_thread_archive_directory(&self, session_id: &str) -> Result<u64> {
        let committed = self
            .reads
            .directory
            .commit_directory(DirectoryDelta::archive_sessions(vec![
                session_id.to_owned(),
            ]))
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!("archive did not publish its thread directory result")
            })?;
        Ok(committed.revision)
    }

    /// Close history admission for the target tree before persisting the transition.
    /// Acquires per-Thread history locks in canonical sorted order without blocking unrelated sessions.
    pub(super) async fn seal_thread_delete_storage(
        &self,
        operation: &mut ThreadDeleteOperation,
    ) -> Result<()> {
        let mut sorted_ids = operation.thread_ids.clone();
        sorted_ids.sort();
        sorted_ids.dedup();
        let persistence = self.reads.storage.thread_persistence();
        let mut _guards = Vec::with_capacity(sorted_ids.len());
        for id in &sorted_ids {
            _guards.push(persistence.history_thread_maintenance(id).await);
        }
        operation.phase = DeletePhase::Removing;
        operation.changed()?;
        self.reads.storage.save_thread_delete(operation).await
    }

    /// Publish removal and retire the operation's member journal only after the caller has
    /// completed physical removal and product retirement.
    pub(super) async fn publish_thread_delete_directory(
        &self,
        workspace_id: &str,
        root: Option<&DirectoryMember>,
        operation: &mut ThreadDeleteOperation,
    ) -> Result<ThreadDeletePublication> {
        let ids = &operation.thread_ids;
        let root_id = operation.root_id.as_str();
        let mut roots = self.active_project_roots(workspace_id).await?;
        roots.retain(|row| row.thread_id == root_id || !ids.contains(&row.thread_id));
        if !roots.iter().any(|row| row.thread_id == root_id)
            && let Some(root) = root.filter(|root| !root.session.archived)
        {
            // The durable deletion can remove the anchor before directory publication.
            roots.push(row_projection(&root.session, &root.agent));
        }
        sort_project_roots(&mut roots);
        let next_root = next_project_root(&roots, root_id);
        let committed = self
            .reads
            .directory
            .commit_directory(DirectoryDelta::delete_threads(ids.clone()))
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!("deletion did not publish its thread directory result")
            })?;
        self.reads.directory.drain_directory_writes().await?;
        operation.phase = DeletePhase::Published;
        operation.members.clear();
        operation.changed()?;
        self.reads.storage.save_thread_delete(operation).await?;
        Ok(ThreadDeletePublication {
            revision: committed.revision,
            next_root,
        })
    }
}

fn sort_project_roots(roots: &mut [SessionDirectoryRow]) {
    roots.sort_by(|left, right| {
        right
            .last_user_message_at
            .unwrap_or(right.created_at)
            .cmp(&left.last_user_message_at.unwrap_or(left.created_at))
            .then_with(|| right.session_id.cmp(&left.session_id))
    });
}

fn next_project_root(roots: &[SessionDirectoryRow], root_id: &str) -> Option<SessionDirectoryRow> {
    match roots.iter().position(|row| row.thread_id == root_id) {
        Some(index) => roots.get(index + 1).or_else(|| {
            index
                .checked_sub(1)
                .and_then(|previous| roots.get(previous))
        }),
        None => roots.first(),
    }
    .cloned()
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameThreadCommandReply {
    pub thread: SessionDirectoryRow,
    pub receipt: pl_studio_protocol::StudioCommandReceipt,
}

impl<G: SessionGeneration> SessionService<G> {
    pub async fn apply_automatic_thread_title(
        &self,
        thread_id: &str,
        expected_title: &str,
        title: &str,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<()> {
        let Some((session, _)) = self.reads.directory.directory_facts(thread_id) else {
            return Ok(());
        };
        let _lifecycle_guard = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Ok(()),
            guard = self.workspace_lifecycle_admission(&session.workspace_id) => guard?,
        };
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let Some((mut session, agent)) = self.reads.directory.directory_facts(thread_id) else {
            return Ok(());
        };
        if session.archived
            || agent.parent_agent_id.is_some()
            || session.title != expected_title
            || session.title == title
        {
            return Ok(());
        }
        let baseline = session.clone();
        session.title = title.to_string();
        session.updated_at = crate::unix_seconds();
        self.reads
            .directory
            .commit_session_update(baseline, session)
            .await?;
        Ok(())
    }
}

impl<G: SessionGeneration> SessionService<G> {
    pub async fn rename_thread(
        &self,
        operation_id: String,
        thread_id: &str,
        title: String,
        cancel_title: impl std::future::Future<Output = ()>,
    ) -> Result<RenameThreadCommandReply> {
        // Cancel any best-effort automatic title generation BEFORE acquiring the workspace lock,
        // so waiting for an in-flight title model call never stalls other workspace operations.
        cancel_title.await;
        let (initial_session, _) = self
            .reads
            .directory
            .directory_facts(thread_id)
            .context("session is not registered in the directory")?;
        let _lifecycle_guard = self
            .workspace_lifecycle_admission(&initial_session.workspace_id)
            .await?;
        self.require_prompt_runtime_ready()?;
        let (mut session, agent) = self
            .reads
            .directory
            .directory_facts(thread_id)
            .context("session is not registered in the directory")?;
        anyhow::ensure!(
            agent.parent_agent_id.is_none(),
            "only root Threads can be renamed"
        );
        if session.archived {
            bail!("archived Threads cannot be renamed");
        }
        let events = &self.reads.directory;
        let (committed, changed) =
            if matches!(agent.backend, pl_studio_protocol::AgentBackend::Acp { .. }) {
                events.rename_acp_root_title(thread_id, title).await?
            } else {
                let baseline = session.clone();
                let changed = session.title != title;
                session.title = title;
                session.updated_at = crate::unix_seconds();
                (
                    events.commit_session_update(baseline, session).await?,
                    changed,
                )
            };
        let row = committed
            .upserted
            .iter()
            .find(|row| row.thread_id == thread_id)
            .ok_or_else(|| anyhow::anyhow!("thread rename result is missing its identity"))?;
        Ok(RenameThreadCommandReply {
            thread: row.clone(),
            receipt: command_receipt(
                operation_id,
                changed,
                vec![resource_stamp(
                    &self.owner_epoch,
                    "thread-directory",
                    committed.revision,
                )],
                pl_studio_protocol::CommandEffectPoint::Immediate,
                false,
            ),
        })
    }

    pub async fn restore_thread(&self, thread_id: &str) -> Result<SessionDirectoryRow> {
        let initial_root = self
            .reads
            .directory
            .directory_member(thread_id)?
            .or(crate::session_reads::read_catalog_member(
                &self.reads.storage,
                thread_id,
            )?)
            .context("restore root is missing")?;
        let _guard = self
            .workspace_lifecycle_admission(&initial_root.session.workspace_id)
            .await?;
        let root = self
            .reads
            .directory
            .directory_member(thread_id)?
            .or(crate::session_reads::read_catalog_member(
                &self.reads.storage,
                thread_id,
            )?)
            .context("restore root is missing")?;
        anyhow::ensure!(
            root.parent_thread_id.is_none(),
            "only root Threads can be restored"
        );
        let projects = self.reads.directory.project_snapshot().await;
        anyhow::ensure!(
            projects
                .iter()
                .any(|project| project.id == root.session.workspace_id),
            "open the original Project before restoring its Threads"
        );
        if !root.session.archived {
            return Ok(row_projection(&root.session, &root.agent));
        }
        // 取消归档只改变目录可见性，不检查、重建或授权重建原工作区。
        // 归档是会话级事实：恢复只更新会话记录，成员可见性随会话派生。
        let mut restored_session = root.session.clone();
        let baseline = restored_session.clone();
        restored_session.archived = false;
        restored_session.updated_at = crate::unix_seconds();
        self.reads
            .directory
            .commit_session_update(baseline, restored_session)
            .await?;
        let restored = self
            .reads
            .directory
            .directory_member(thread_id)?
            .context("committed restored root is missing")?;
        Ok(row_projection(&restored.session, &restored.agent))
    }
}
