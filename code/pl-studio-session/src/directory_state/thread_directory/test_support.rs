use super::*;
use crate::records::{AgentDirectoryRecord, SessionDirectoryRecord};

impl StudioDirectoryState {
    pub fn notify_thread_metadata_for_test(&self, thread_id: &str) {
        let index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = index
            .updates
            .notify(THREAD_METADATA.at(thread_id.to_owned()));
    }

    pub fn has_metadata_subscribers(&self, thread_id: &str) -> bool {
        self.directory_updates
            .has_subscribers(&THREAD_METADATA.at(thread_id.to_owned()))
    }

    /// 应用一次目录增量并发布目录 patch（纯内存维护）。
    pub async fn apply_thread_delta(
        &self,
        upserted: Vec<SessionDirectoryRow>,
        removed: Vec<String>,
    ) -> Result<StudioThreadDirectoryDelta> {
        Ok(self.publish_thread_delta(upserted, removed, Vec::new()))
    }

    pub(super) fn publish_thread_delta(
        &self,
        upserted: Vec<SessionDirectoryRow>,
        removed: Vec<String>,
        archived: Vec<SessionDirectoryRow>,
    ) -> StudioThreadDirectoryDelta {
        let mut index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.publish_thread_delta_locked(&mut index, upserted, removed, archived)
    }

    pub(super) fn publish_thread_delta_locked(
        &self,
        index: &mut ThreadDirectoryIndex,
        mut upserted: Vec<SessionDirectoryRow>,
        removed: Vec<String>,
        archived: Vec<SessionDirectoryRow>,
    ) -> StudioThreadDirectoryDelta {
        let before_agents = index.agent_directory_members(
            index
                .agent_to_session
                .keys()
                .cloned()
                .chain(upserted.iter().map(|row| row.agent_id.clone())),
        );
        upserted.retain(|row| !index.deleted.contains(&row.thread_id));
        for row in &mut upserted {
            Self::apply_explicit_close_row(index, row);
            // 迟到快照不得使最近用户消息时间回退：目录命令携带的完整行可能
            // 早于一次已受理的用户输入，进入当前摘要前保留较新值。
            if let Some((session, agent)) = index.directory_facts(&row.thread_id) {
                if row.is_root_row() {
                    row.last_user_message_at =
                        row.last_user_message_at.max(session.last_user_message_at);
                }
                let _ = agent;
            }
            Self::index_insert_row(index, row.clone());
        }
        for id in &removed {
            if let Some(agent) = index.agent_by_thread(id) {
                let agent_id = agent.agent_id.clone();
                index.remove_agent(&agent_id);
            }
        }
        for row in archived {
            Self::index_insert_row(index, row);
        }
        self.prepare_child_interaction_directory(&upserted);
        self.remove_child_interaction_directory(&removed);
        self.publish_agent_directory_locked(index, before_agents);
        // State and tombstones are visible before observers receive removal.
        self.emit_thread_delta_locked(index, upserted, removed)
    }

    /// 把行投影拆回会话/成员事实写入索引。
    pub(super) fn index_insert_row(index: &mut ThreadDirectoryIndex, row: SessionDirectoryRow) {
        if index.deleted.contains(&row.thread_id)
            || index.deleted_sessions.contains(&row.session_id)
        {
            return;
        }
        let existing = index.get_session(&row.session_id);
        let acp_title = existing.and_then(|session| session.acp_title.clone());
        let session = SessionDirectoryRecord {
            session_id: row.session_id.clone(),
            root_agent_id: if row.is_root_row() {
                row.agent_id.clone()
            } else {
                index
                    .get_session(&row.session_id)
                    .map(|session| session.root_agent_id.clone())
                    .unwrap_or_default()
            },
            workspace_id: row.workspace_id.clone(),
            // Projected rows carry the visible value, not the underlying ACP label.
            title: match existing {
                Some(session) if acp_title.is_some() || !row.is_root_row() => session.title.clone(),
                _ if row.is_root_row() => row.title.clone(),
                _ => String::new(),
            },
            acp_title,
            native_mode: if row.is_root_row() {
                row.mode.clone()
            } else {
                index
                    .sessions
                    .get(&row.session_id)
                    .and_then(|entry| entry.session.native_mode.clone())
            },
            workspace_mode: row.workspace_mode,
            delegation_mode: row.delegation_mode,
            delegation_preference: row.delegation_preference,
            workspace_path: row.workspace_path.clone(),
            created_at: if row.is_root_row() {
                row.created_at
            } else {
                index
                    .get_session(&row.session_id)
                    .map(|session| session.created_at)
                    .unwrap_or(row.created_at)
            },
            updated_at: row.updated_at,
            last_user_message_at: if row.is_root_row() {
                row.last_user_message_at
            } else {
                index
                    .get_session(&row.session_id)
                    .and_then(|session| session.last_user_message_at)
            },
            archived: row.archived,
        };
        let mut agent = AgentDirectoryRecord {
            agent_id: row.agent_id.clone(),
            session_id: row.session_id.clone(),
            parent_agent_id: row.parent_agent_id.clone(),
            thread_id: row.thread_id.clone(),
            role: row.role.clone(),
            title: (!row.is_root_row()).then(|| row.title.clone()),
            backend: row.backend.clone(),
            explicitly_closed: false,
            created_at: row.created_at,
            updated_at: row.updated_at,
        };
        index.insert_session(session);
        Self::apply_explicit_close_agent(index, &mut agent);
        index.insert_agent(agent);
    }

    pub(super) fn apply_explicit_close_row(
        index: &ThreadDirectoryIndex,
        row: &mut SessionDirectoryRow,
    ) {
        if index.explicitly_closed.contains_key(&row.agent_id)
            && let pl_studio_protocol::AgentBackend::Native { status, .. } = &mut row.backend
        {
            let agent = index
                .get_agent(&row.agent_id)
                .expect("explicit close retains its directory agent");
            if let Some(current) = agent.native_status() {
                *status = crate::records::directory_status(current, true);
            }
        }
    }
}
