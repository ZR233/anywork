//! Thread lifecycle transactions over the canonical directory and original removal journal.
use anyhow::Result;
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
    pub async fn select_thread_archive_scope(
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
    pub async fn publish_thread_archive_directory(&self, session_id: &str) -> Result<u64> {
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

    /// Close history admission before persisting the transition. Physical removal can only start
    /// after this returns, and previously admitted History pools still have to be joined.
    pub(super) async fn seal_thread_delete_storage(
        &self,
        operation: &mut ThreadDeleteOperation,
    ) -> Result<()> {
        let _admission = self
            .reads
            .storage
            .thread_persistence()
            .history_maintenance()
            .await;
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
