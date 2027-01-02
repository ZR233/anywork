//! 成员投影差异与 Native observation 的身份／修订裁决。

use pl_protocol::SessionId;

use super::*;

pl_bus::channel_family!(AGENT_DIRECTORY: () => (), Signal);
pl_bus::channel_family!(SESSION_AGENTS: SessionId => (), Signal);

pub(super) fn cold_native_activity(agent: &AgentDirectoryRecord) -> StudioAgentActivity {
    let state = match crate::records::projected_backend(agent).native_status() {
        Some(ThreadStatus::Closed) => {
            pl_studio_protocol::AgentState::Closed(pl_studio_protocol::ClosedAgentState::new())
        }
        Some(ThreadStatus::CloseFailed) => pl_studio_protocol::AgentState::CloseFailed(
            pl_studio_protocol::CloseFailedAgentState::new(),
        ),
        Some(ThreadStatus::Closing) => {
            pl_studio_protocol::AgentState::Closing(pl_studio_protocol::ClosingAgentState::new())
        }
        _ => pl_studio_protocol::AgentState::idle(),
    };
    StudioAgentActivity::Native {
        state,
        execution: None,
        can_stop: false,
        awaiting_scheduling: false,
    }
}

impl StudioDirectoryState {
    /// Membership, runtime projection and revision belong to this same published RAM slice.
    pub fn subscribe_agent_directory(&self) -> pl_bus::Subscription<(), pl_bus::Signal> {
        self.directory_updates
            .subscribe(AGENT_DIRECTORY.at(()))
            .expect("the directory owner does not explicitly close its bus")
    }

    pub fn subscribe_session_agents(
        &self,
        session_id: &SessionId,
    ) -> pl_bus::Subscription<(), pl_bus::Signal> {
        self.directory_updates
            .subscribe(SESSION_AGENTS.at(session_id.clone()))
            .expect("the directory owner does not explicitly close its bus")
    }

    pub async fn read_agent_directory(&self) -> StudioAgentDirectoryState {
        self.read_agent_directory_if_changed(None)
            .expect("no prior agent directory revision")
    }

    pub fn read_agent_directory_if_changed(
        &self,
        previous: Option<u64>,
    ) -> Option<StudioAgentDirectoryState> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if previous == Some(self.revision(&self.revisions.agent).0) {
            return None;
        }
        let agents = index.agent_directory_entries();
        tracing::trace!(materialized_agents = agents.len(), "read agent directory");
        Some(self.agent_directory_state_locked(agents))
    }

    pub fn read_session_agents(
        &self,
        session_id: &SessionId,
        previous: Option<u64>,
    ) -> Option<pl_studio_protocol::StudioSessionAgentsState> {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if previous == Some(self.revision(&self.revisions.agent).0) {
            return None;
        }
        Some(pl_studio_protocol::StudioSessionAgentsState {
            session_id: session_id.to_string(),
            directory: self.agent_directory_state_locked(index.session_agent_entries(session_id)),
        })
    }

    pub(super) fn agent_directory_state_locked(
        &self,
        agents: Vec<StudioAgentDirectoryEntry>,
    ) -> StudioAgentDirectoryState {
        StudioAgentDirectoryState {
            state: self.resource(&self.revisions.agent, StudioAgentDirectoryData { agents }),
        }
    }

    pub(super) fn publish_agent_directory_locked(
        &self,
        index: &ThreadDirectoryIndex,
        before: BTreeMap<String, Option<StudioAgentDirectoryEntry>>,
    ) {
        let changes = index.agent_directory_changes(before);
        tracing::trace!(
            compared = changes.compared,
            upserted = changes.upserted.len(),
            removed = changes.removed.len(),
            "compare agent directory members"
        );
        if !changes.upserted.is_empty() || !changes.removed.is_empty() {
            self.bump(&self.revisions.agent);
            let _ = self.directory_updates.notify(AGENT_DIRECTORY.at(()));
            let affected: BTreeSet<_> = changes
                .previous
                .values()
                .flatten()
                .chain(changes.upserted.iter())
                .map(|agent| agent.session_id.as_str())
                .collect();
            for session_id in affected {
                // The directory DTO uses strings. Match the same validation as admission;
                // an invalid DTO identity cannot have a corresponding subscriber.
                if let Ok(session_id) = SessionId::new(session_id) {
                    let _ = self.directory_updates.notify(SESSION_AGENTS.at(session_id));
                }
            }
        }
    }

    pub fn begin_native_observation(&self, thread_id: &str) -> Option<NativeAgentObservation> {
        let mut index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (session, agent) = index.directory_facts(thread_id)?;
        if session.archived
            || !matches!(
                agent.backend,
                pl_studio_protocol::AgentBackend::Native { .. }
            )
        {
            return None;
        }
        let before = index.agent_directory_members([agent.agent_id.clone()]);
        let mut observation = NativeAgentObservation {
            session_id: agent.session_id.clone(),
            agent_id: agent.agent_id.clone(),
            thread_id: agent.thread_id.clone(),
            generation: 0,
        };
        // Replacing an execution observer revokes runtime facts, not the same member's
        // confirmed summary. Backend changes and removals invalidate this Native projection.
        let summary = index
            .native_activity
            .get(&observation.agent_id)
            .filter(|projection| {
                projection.observation.session_id == observation.session_id
                    && projection.observation.agent_id == observation.agent_id
                    && projection.observation.thread_id == observation.thread_id
            })
            .and_then(|projection| projection.summary.clone());
        index.observation_generation = index
            .observation_generation
            .checked_add(1)
            .expect("Native observation generation exhausted");
        observation.generation = index.observation_generation;
        index.clear_desktop_activity(thread_id);
        index.native_activity.insert(
            observation.agent_id.clone(),
            NativeAgentProjection {
                observation: observation.clone(),
                revision: None,
                activity: None,
                summary,
            },
        );
        self.publish_agent_directory_locked(&index, before);
        Some(observation)
    }

    /// Cold continuation reconciliation cannot take over a live observation incarnation.
    pub fn publish_cold_agent_scheduling(
        &self,
        session_id: &str,
        agent_id: &str,
        thread_id: &str,
        snapshot: &any_agent::thread::ThreadSnapshot,
    ) -> Result<()> {
        let scheduling = crate::thread_projection::awaiting_scheduling(snapshot)?;
        let mut index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((session, agent)) = index.directory_facts(thread_id) else {
            return Ok(());
        };
        if session.session_id != session_id
            || agent.agent_id != agent_id
            || session.archived
            || !matches!(
                agent.backend,
                pl_studio_protocol::AgentBackend::Native { .. }
            )
            || index
                .native_activity
                .get(&agent.agent_id)
                .is_some_and(|projection| projection.observation.generation != 0)
        {
            return Ok(());
        }
        let before = index.agent_directory_members([agent.agent_id.clone()]);
        let observation = NativeAgentObservation {
            session_id: agent.session_id.clone(),
            agent_id: agent.agent_id.clone(),
            thread_id: agent.thread_id.clone(),
            generation: 0,
        };
        let mut activity = cold_native_activity(agent);
        if let StudioAgentActivity::Native {
            awaiting_scheduling,
            ..
        } = &mut activity
        {
            *awaiting_scheduling = scheduling;
        }
        index.native_activity.insert(
            observation.agent_id.clone(),
            NativeAgentProjection {
                observation,
                revision: None,
                activity: Some(activity),
                summary: None,
            },
        );
        self.publish_agent_directory_locked(&index, before);
        Ok(())
    }

    /// Qualifies a live terminal cut without publishing runtime status or queueing a directory write.
    /// The current token must still own this Native member. A newer published revision on the same
    /// token already covers an older cut; a stale token or a different backend never does.
    pub fn qualifies_native_terminal_cut(
        &self,
        observation: &NativeAgentObservation,
        snapshot: &any_agent::thread::ThreadSnapshot,
    ) -> Result<bool> {
        // Keep the existing validation of lifecycle and execution facts before writer admission.
        // The resulting activity belongs to product publication, not terminal preparation.
        crate::thread_projection::native_activity(snapshot)?;
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(index.native_observation_facts(observation).is_some())
    }

    /// Applies only runtime-owned fields to the current directory summary.
    /// Missing or archived entries are never reinserted by a delayed observation.
    pub fn patch_thread_runtime(
        &self,
        observation: Option<&NativeAgentObservation>,
        status: pl_studio_protocol::ThreadStatus,
        committed_at: i64,
        snapshot: &any_agent::thread::ThreadSnapshot,
        summary: Option<Option<String>>,
    ) -> Result<Option<SessionDirectoryRow>> {
        let Some(observation) = observation else {
            return Ok(None);
        };
        let activity = crate::thread_projection::native_activity(snapshot)?;
        let mut index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((session_record, agent, projection)) = index.native_observation_facts(observation)
        else {
            return Ok(None);
        };
        if projection
            .revision
            .is_some_and(|revision| snapshot.observation_revision < revision)
        {
            return Ok(None);
        }
        let desktop_baseline = projection.revision.is_none();
        let (session_record, mut agent) = (session_record.clone(), agent.clone());
        let before_agents = index.agent_directory_members([agent.agent_id.clone()]);
        let previous_row = row_projection(&session_record, &agent);
        let mut session_next = session_record.clone();
        // Runtime observations own no title, ancestry, delegation or frozen model metadata.
        agent.set_native_status(status);
        Self::apply_explicit_close_agent(&index, &mut agent);
        agent.updated_at = agent.updated_at.max(committed_at);
        session_next.updated_at = session_next.updated_at.max(committed_at);
        index.insert_agent(agent.clone());
        index.insert_session(session_next.clone());
        index.update_native_desktop_activity(
            &agent.thread_id,
            snapshot,
            agent.explicitly_closed,
            desktop_baseline,
        );
        // Early runtime publication has no new summary. Only the complete product projection
        // explicitly replaces or clears it; repeated terminal handoffs must not erase it briefly.
        let summary = summary.unwrap_or_else(|| {
            index
                .native_activity
                .get(&agent.agent_id)
                .and_then(|projection| projection.summary.clone())
        });
        index.native_activity.insert(
            agent.agent_id.clone(),
            NativeAgentProjection {
                observation: observation.clone(),
                revision: Some(snapshot.observation_revision),
                activity: Some(activity),
                summary,
            },
        );
        // 状态观察是目录事实：只把有界摘要并入 write-behind 目录队列，不在观察热路径做文件 I/O。
        // 同一成员的连续 delta 由队列合并；write-behind 批次经 `apply_directory_delta` 把摘要
        // 幂等写入 catalog/workspaces TOML。调用方在发布后用固定目标 ticket（`flush_through`）
        // 建立保存屏障；状态错误不回滚已提交的内存目录事实。
        let row = row_projection(&session_next, &agent);
        if row != previous_row {
            self.writer.record_directory(DirectoryDelta {
                session_upserts: vec![session_next],
                agent_upserts: vec![agent],
                ..Default::default()
            });
            self.emit_thread_delta_locked(&index, vec![row.clone()], Vec::new());
        }
        self.publish_agent_directory_locked(&index, before_agents);
        Ok(Some(row))
    }
}
