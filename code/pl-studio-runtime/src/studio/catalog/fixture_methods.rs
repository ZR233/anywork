use super::*;

impl CatalogStore {
    /// 幂等写入/替换一个会话记录；内容不变时不推进 revision，也不落盘。
    ///
    /// 迟到快照不得使最近用户消息时间回退：写回时与既有记录取较新值，其余目录列
    /// 以命令顺序为准（design/17 §17.1）。
    #[cfg(test)]
    pub(in crate::studio) async fn upsert_session(
        &self,
        mut session: SessionDirectoryRecord,
    ) -> Result<()> {
        self.mutate_document(move |document| {
            match document
                .sessions
                .iter_mut()
                .find(|existing| existing.session_id == session.session_id)
            {
                Some(existing) if *existing == session => false,
                Some(existing) => {
                    session.last_user_message_at = existing
                        .last_user_message_at
                        .max(session.last_user_message_at);
                    if *existing == session {
                        return false;
                    }
                    *existing = session;
                    true
                }
                None => {
                    document.sessions.push(session);
                    true
                }
            }
        })
        .await
    }

    /// 幂等写入/替换一个成员记录；内容不变时不推进 revision，也不落盘。
    #[cfg(test)]
    pub(in crate::studio) async fn upsert_agent(
        &self,
        mut agent: AgentDirectoryRecord,
    ) -> Result<()> {
        self.mutate_document(move |document| {
            match document
                .agents
                .iter_mut()
                .find(|existing| existing.agent_id == agent.agent_id)
            {
                Some(existing) if *existing == agent => false,
                Some(existing) => {
                    // DTO observations do not carry closure intent. A late owner/metadata
                    // projection cannot erase the checkpoint-derived, monotonic seal.
                    agent.explicitly_closed |= existing.explicitly_closed;
                    if existing.explicitly_closed
                        && let Some(status) = existing.native_status()
                    {
                        agent.set_native_status(status);
                    }
                    if *existing == agent {
                        return false;
                    }
                    *existing = agent;
                    true
                }
                None => {
                    document.agents.push(agent);
                    true
                }
            }
        })
        .await
    }

    #[cfg(test)]
    pub(in crate::studio) async fn test_restore_records(
        &self,
        sessions: Vec<SessionDirectoryRecord>,
        agents: Vec<AgentDirectoryRecord>,
    ) -> Result<()> {
        self.mutate_document(move |document| {
            document.sessions = sessions;
            document.agents = agents;
            true
        })
        .await
    }

    #[cfg(test)]
    pub(in crate::studio) fn test_hold_document(&self) -> impl Drop + '_ {
        self.store.lock()
    }
}
