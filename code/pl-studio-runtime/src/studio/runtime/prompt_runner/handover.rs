//! 子任务交互的主会话投影。
//!
//! 事实归属不变：原交互只在它所属的子会话中保存与决议。主会话得到的是同一事实的只读摘要；
//! 它不会因此自动再启动子会话，也不会改写旧轮次报告。决议通知属于窄交互所有者。

use anyhow::Result;

use crate::ChildInteractionSummary;
use any_agent::thread::ThreadSnapshot;

use super::super::StudioRuntime;

impl StudioRuntime {
    /// Lists the pending interactions raised by the direct children of one main session.
    ///
    /// A loaded child answers from its live owner snapshot; a child that is not resident is read
    /// from its saved current only, so reopening the application still surfaces questions the
    /// user has to decide, without activating a child, starting a model call or touching its
    /// workspace. A child Plan interaction is main-session-only and stays a diagnostic: it is not
    /// offered here, and its resolution entry rejects it too.
    pub async fn read_child_interactions(
        &self,
        host_thread_id: &str,
    ) -> Result<Vec<ChildInteractionSummary>> {
        // Opening publishes the parent owner before cold-child preparation finishes. A composer
        // read must await that lifecycle boundary while remaining strictly read-only itself.
        self.sessions()
            .serialize_directory_change(self.session_commands.child_interactions(host_thread_id))
            .await
    }
}

impl super::super::SessionCommandOwner {
    async fn child_interactions(
        &self,
        host_thread_id: &str,
    ) -> Result<Vec<ChildInteractionSummary>> {
        // Listing shares the decision entry's host check: a child id cannot read the interactions of
        // its own subtree, so "main session projection, child read-only" holds for reads too.
        self.ensure_root_host(host_thread_id).await?;
        let mut summaries = Vec::new();
        for (child_id, snapshot) in self.child_states(host_thread_id).await? {
            summaries.extend(
                pl_studio_session::interaction_router::project_pending_child_interactions(
                    &child_id, &snapshot,
                )?,
            );
        }
        Ok(summaries)
    }

    /// The Thread ids of every active direct child of `host_thread_id`, never activating one.
    async fn child_thread_ids(&self, host_thread_id: &str) -> Result<Vec<String>> {
        Ok(self
            .store
            .read_directory_tree(host_thread_id)
            .await?
            .into_iter()
            .filter(|record| {
                record.parent_thread_id.as_deref() == Some(host_thread_id)
                    && !record.session.archived
            })
            .map(|record| record.agent.thread_id)
            .collect())
    }

    /// Loaded or saved state of every direct child of `host_thread_id`, never activating one.
    async fn child_states(&self, host_thread_id: &str) -> Result<Vec<(String, ThreadSnapshot)>> {
        let mut states = Vec::new();
        for child_id in self.child_thread_ids(host_thread_id).await? {
            if let Some(thread) = self
                .reads
                .session_of(&child_id)
                .and_then(|session| session.thread(&child_id))
            {
                states.push((child_id, thread.snapshot()));
                continue;
            }
            let Some(record) = self.store.read_thread(&child_id).await? else {
                continue;
            };
            let thread = crate::Thread::from(record);
            let Some(current) = self.store.load_current_read_only(&thread).await? else {
                continue;
            };
            states.push((child_id, current.state.to_paused_snapshot()));
        }
        Ok(states)
    }
}
