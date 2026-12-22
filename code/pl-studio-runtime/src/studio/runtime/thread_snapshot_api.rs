//! Point-in-time Thread snapshots and usage folds. Continuous State delivery lives in
//! `conversation_state_feed` and does not activate execution.
use super::{SessionReadOwner, StudioRuntime};
use anyhow::Result;

impl SessionReadOwner {
    /// Reads a point-in-time `ThreadSnapshot` derived from live `ThreadPresentationSource` / `AgentHost`
    /// state (pure RAM) or cold `Thread` directory + `HistoryReader` metadata.
    pub(in crate::studio::runtime) async fn thread_snapshot(
        &self,
        thread_id: &str,
    ) -> Result<crate::ThreadSnapshot> {
        let thread = self.read_protocol_thread(thread_id).await?;
        let meta = self.thread_session_meta(thread_id).await?;
        Ok(pl_studio_session::session_reads::project_thread_snapshot(
            thread, meta,
        ))
    }
}

impl StudioRuntime {
    /// Reads a point-in-time `ThreadSnapshot` derived from live `ThreadPresentationSource` / `AgentHost`
    /// state (pure RAM) or cold `Thread` directory + `HistoryReader` metadata.
    pub async fn thread_snapshot(&self, thread_id: &str) -> Result<crate::ThreadSnapshot> {
        self.session_commands.reads.thread_snapshot(thread_id).await
    }

    /// Reads the thread's frozen workflow graph on demand (live, saved cold `context.sqlite`, or
    /// catalog fallback) without bloating high-frequency `ThreadRuntimeSnapshot` frames.
    pub async fn thread_workflow_graph(
        &self,
        thread_id: &str,
    ) -> Result<Option<crate::workflow_tool::WorkflowRuntimeGraphSnapshot>> {
        self.session_commands
            .reads
            .workflow_graph(thread_id, &self.catalog.thread_modes)
            .await
    }
}

impl SessionReadOwner {
    async fn workflow_graph(
        &self,
        thread_id: &str,
        modes: &crate::mode::ThreadModeManager,
    ) -> Result<Option<crate::workflow_tool::WorkflowRuntimeGraphSnapshot>> {
        if let Some((session, agent)) = self.domain.published_facts(thread_id)
            && matches!(agent.backend, crate::AgentBackend::Acp { .. })
        {
            if let Ok(session_id) = crate::SessionId::new(session.session_id.clone())
                && let Some(owner) = self.domain.resident_session(&session_id)
                && let Some(acp) = owner.resident_acp(thread_id)?
            {
                return Ok(acp.workflow_snapshot().and_then(|s| s.graph));
            }
            if !agent.is_root_agent() {
                return Ok(None);
            }
            let resources_dir = self
                .store
                .product()
                .session_resources_dir_for(&session.workspace_id, thread_id)?;
            return super::acp_business::AcpWorkflowPlanOwner::read_cold_graph(
                &resources_dir,
                modes,
            )
            .await;
        }
        let live_mode = self
            .session_of(thread_id)
            .and_then(|session| session.observed_thread(thread_id))
            .and_then(|handle| {
                handle
                    .snapshot()
                    .extensions
                    .get("studio.mode")
                    .and_then(|record| {
                        crate::mode::presentation_mode(&record.payload)
                            .ok()
                            .flatten()
                    })
            });
        let modes = modes.snapshot();
        if let Some(saved) = live_mode {
            let deleted = modes.mode(&saved.definition.id).is_none();
            return Ok(
                pl_studio_session::thread_projection::workflow_graph_from_saved_mode(
                    &saved, deleted,
                ),
            );
        }
        let thread = self.read_protocol_thread(thread_id).await?;
        if let Some(current) = self.store.load_current_read_only(&thread).await?
            && let Some(record) = current.state.extensions.get("studio.mode")
            && let Some(saved) = crate::mode::presentation_mode(&record.payload)?
        {
            let deleted = modes.mode(&saved.definition.id).is_none();
            return Ok(
                pl_studio_session::thread_projection::workflow_graph_from_saved_mode(
                    &saved, deleted,
                ),
            );
        }
        if let Some(mode_id) = thread.mode
            && let Some(registered) = modes.mode(&mode_id)
        {
            return Ok(
                pl_studio_session::thread_projection::workflow_graph_from_definition(
                    &registered.definition(),
                    false,
                ),
            );
        }
        Ok(None)
    }
}
