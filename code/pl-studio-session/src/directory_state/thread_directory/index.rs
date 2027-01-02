//! 会话与成员的唯一目录切面、反向索引及有界查询。

use super::acp_activity::AcpActivityProjection;
use super::desktop_activity::DesktopActivityIndex;
use super::*;
use pl_studio_protocol::{DirectoryCandidate, projected_directory_status};
use std::num::NonZeroU64;
use std::ops::Bound::{Excluded, Unbounded};

/// 一个会话在内存目录中的完整事实：会话记录 + 其全部成员。
pub(super) struct SessionDirectoryEntry {
    pub(super) session: SessionDirectoryRecord,
    /// None is permanent exhaustion, not an uninitialized or reusable generation.
    pub(super) session_cost_generation: Option<NonZeroU64>,
    pub(super) agents: BTreeMap<String, AgentDirectoryRecord>,
    /// 成员默认 Thread → 成员 ID；首版一一同字节映射。
    pub(super) agents_by_thread: HashMap<String, String>,
}

impl SessionDirectoryEntry {
    pub(super) fn new(session: SessionDirectoryRecord) -> Self {
        Self {
            session,
            session_cost_generation: Some(NonZeroU64::MIN),
            agents: BTreeMap::new(),
            agents_by_thread: HashMap::new(),
        }
    }

    pub(super) fn insert_agent(&mut self, agent: AgentDirectoryRecord) {
        if let Some(previous) = self.agents.get(&agent.agent_id) {
            self.agents_by_thread.remove(&previous.thread_id);
        }
        self.agents_by_thread
            .insert(agent.thread_id.clone(), agent.agent_id.clone());
        self.agents.insert(agent.agent_id.clone(), agent);
    }

    pub(super) fn root_agent(&self) -> Option<&AgentDirectoryRecord> {
        self.agents.get(&self.session.root_agent_id)
    }

    fn advance_session_cost_generation(&mut self) {
        // Mutation publication must finish even after durable persistence has succeeded.
        // Exhaustion invalidates only this session's reads; it never wraps or reuses a stamp.
        self.session_cost_generation = self
            .session_cost_generation
            .and_then(|generation| generation.get().checked_add(1))
            .and_then(NonZeroU64::new);
    }

    pub(super) fn agent_by_thread(&self, thread_id: &str) -> Option<&AgentDirectoryRecord> {
        let agent_id = self.agents_by_thread.get(thread_id)?;
        self.agents.get(agent_id)
    }
}

/// 目录 owner 维护的 `(account_id, acp_session_id) -> ThreadId` 唯一归属状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AcpRemoteSessionBinding {
    /// 外部 Load/Resume/New 在异步准备完成前的原子预留槽位；失败或取消自动释放。
    Reserved { thread_id: String, claim_id: u64 },
    /// 已提交到目录的永久绑定（覆盖冷成员与常驻成员），仅随正式删除释放。
    Bound { thread_id: String },
}

impl AcpRemoteSessionBinding {
    pub(super) fn thread_id(&self) -> &str {
        match self {
            Self::Reserved { thread_id, .. } | Self::Bound { thread_id } => thread_id,
        }
    }
}

/// 装载旧目录时发现的重复 ACP 远端绑定冲突记录（显式保留诊断，不静默覆盖）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpRemoteSessionConflict {
    pub account_id: String,
    pub acp_session_id: String,
    pub canonical_thread_id: String,
    pub conflicting_thread_id: String,
}

pub struct ThreadDirectoryIndex {
    pub(super) sessions: HashMap<String, SessionDirectoryEntry>,
    pub(super) order: BTreeSet<(i64, String)>,
    order_by_workspace: HashMap<(String, bool), BTreeSet<(i64, String)>>,
    pub(super) thread_to_session: HashMap<String, String>,
    pub(super) agent_to_session: HashMap<String, String>,
    /// `(account_id, acp_session_id)` 的规范 1:1 认领/绑定索引（覆盖 Reserved 与 Bound）。
    pub(super) acp_remote_sessions: HashMap<(String, String), AcpRemoteSessionBinding>,
    pub(super) acp_claim_seq: u64,
    pub(super) acp_remote_conflicts: Vec<AcpRemoteSessionConflict>,
    agent_order: BTreeSet<String>,
    projects: HashMap<String, ProjectSearchEntry>,
    project_order: BTreeSet<(i64, String)>,
    pub(super) explicitly_closed: HashMap<String, Option<ThreadStatus>>,
    pub(super) deleted: HashSet<String>,
    pub(super) deleted_sessions: HashSet<String>,
    pub(super) updates: pl_bus::Bus,
    pub(super) child_membership_signals: KeyedWatch<String>,
    /// Only Native runtime facts. Membership and common metadata remain in `sessions`.
    pub(super) native_activity: HashMap<String, NativeAgentProjection>,
    pub(super) acp_activity: HashMap<String, AcpActivityProjection>,
    pub(super) desktop_activity: DesktopActivityIndex,
    pub(super) observation_generation: u64,
}

#[derive(PartialEq, Eq)]
struct ProjectSearchEntry {
    label: String,
    active_order_time: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeAgentObservation {
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) thread_id: String,
    pub(super) generation: u64,
}

pub(super) struct NativeAgentProjection {
    pub(super) observation: NativeAgentObservation,
    pub(super) revision: Option<u64>,
    pub(super) activity: Option<StudioAgentActivity>,
    pub(super) summary: Option<String>,
}

/// Projection differences among the members affected by one commit.
pub(super) struct AgentDirectoryChanges {
    pub(super) previous: BTreeMap<String, Option<StudioAgentDirectoryEntry>>,
    pub(super) upserted: Vec<StudioAgentDirectoryEntry>,
    pub(super) removed: Vec<String>,
    pub(super) compared: usize,
}

impl ThreadDirectoryIndex {
    pub(super) fn session_cost_directory_sample(
        &self,
        session_id: &pl_protocol::SessionId,
    ) -> std::result::Result<SessionCostDirectorySample, StudioError> {
        if self.deleted_sessions.contains(session_id.as_str()) {
            return Ok(SessionCostDirectorySample::Deleted);
        }
        let Some(entry) = self.sessions.get(session_id.as_str()) else {
            return Ok(SessionCostDirectorySample::Unknown);
        };
        let generation = entry.session_cost_generation.ok_or_else(|| {
            StudioError::new(
                StudioErrorCode::Internal,
                "Session cost directory generation exhausted",
                false,
            )
        })?;
        let actual_id =
            pl_protocol::SessionId::new(entry.session.session_id.clone()).map_err(|_| {
                StudioError::new(
                    StudioErrorCode::Internal,
                    "Invalid session identity in directory",
                    false,
                )
            })?;
        Ok(SessionCostDirectorySample::Present(
            SessionCostDirectoryState {
                session_id: actual_id,
                workspace_id: entry.session.workspace_id.clone(),
                archived: entry.session.archived,
                root_agent_id: entry.session.root_agent_id.clone(),
                root: entry.root_agent().map(|agent| SessionCostRootIdentity {
                    session_id: agent.session_id.clone(),
                    agent_id: agent.agent_id.clone(),
                    thread_id: agent.thread_id.clone(),
                    parent_agent_id: agent.parent_agent_id.clone(),
                }),
                generation,
            },
        ))
    }

    pub fn new(
        sessions: Vec<SessionDirectoryRecord>,
        agents: Vec<AgentDirectoryRecord>,
        projects: &[pl_studio_protocol::WorkspaceRecord],
        navigable_ids: &HashSet<&str>,
        updates: pl_bus::Bus,
    ) -> ThreadDirectoryIndex {
        let mut index = Self {
            sessions: HashMap::new(),
            order: BTreeSet::new(),
            order_by_workspace: HashMap::new(),
            thread_to_session: HashMap::new(),
            agent_to_session: HashMap::new(),
            acp_remote_sessions: HashMap::new(),
            acp_claim_seq: 0,
            acp_remote_conflicts: Vec::new(),
            agent_order: BTreeSet::new(),
            projects: HashMap::new(),
            project_order: BTreeSet::new(),
            explicitly_closed: HashMap::new(),
            deleted: HashSet::new(),
            deleted_sessions: HashSet::new(),
            updates,
            child_membership_signals: KeyedWatch::default(),
            native_activity: HashMap::new(),
            acp_activity: HashMap::new(),
            desktop_activity: DesktopActivityIndex::default(),
            observation_generation: 0,
        };
        for session in sessions {
            index.insert_session(session);
        }
        for agent in agents {
            index.insert_agent(agent);
        }
        index.update_projects(projects, &[], |project| {
            navigable_ids.contains(project.id.as_str())
        });
        index
    }

    pub(super) fn insert_session(&mut self, session: SessionDirectoryRecord) {
        if self.deleted_sessions.contains(&session.session_id) {
            return;
        }
        if session.archived
            && let Some(entry) = self.sessions.get(&session.session_id)
        {
            let members: Vec<_> = entry
                .agents
                .values()
                .map(|agent| (agent.agent_id.clone(), agent.thread_id.clone()))
                .collect();
            for (agent_id, thread_id) in members {
                self.native_activity.remove(&agent_id);
                self.acp_activity.remove(&thread_id);
                self.clear_desktop_activity(&thread_id);
            }
        }
        let key = (session.directory_sort_time(), session.session_id.clone());
        let workspace = (session.workspace_id.clone(), session.archived);
        let cost_eligibility_changed =
            self.sessions
                .get(&session.session_id)
                .is_none_or(|previous| {
                    previous.session.workspace_id != session.workspace_id
                        || previous.session.archived != session.archived
                        || previous.session.root_agent_id != session.root_agent_id
                });
        let mut changed_members = Vec::new();
        let mut previous_order = None;
        if let Some(previous) = self.sessions.get_mut(&session.session_id) {
            // Session updated_at is a persistence fact, not row metadata. The root row
            // includes every common visible field; unchanged root metadata cannot affect
            // a child's row. Avoid visiting all siblings on a runtime-only timestamp patch.
            let metadata_changed = previous.root_agent().is_none_or(|root| {
                row_projection(&previous.session, root) != row_projection(&session, root)
            });
            if metadata_changed {
                for agent in previous.agents.values() {
                    if self
                        .updates
                        .has_subscribers(&THREAD_METADATA.at(agent.thread_id.clone()))
                        && row_projection(&previous.session, agent)
                            != row_projection(&session, agent)
                    {
                        changed_members.push(agent.thread_id.clone());
                    }
                }
            }
            previous_order = Some((
                (
                    previous.session.workspace_id.clone(),
                    previous.session.archived,
                ),
                (
                    previous.session.directory_sort_time(),
                    session.session_id.clone(),
                ),
            ));
            if cost_eligibility_changed {
                previous.advance_session_cost_generation();
            }
            previous.session = session;
        } else {
            self.sessions.insert(
                session.session_id.clone(),
                SessionDirectoryEntry::new(session),
            );
        }
        if let Some((previous_workspace, previous_key)) = previous_order
            && (previous_workspace != workspace || previous_key != key)
        {
            self.remove_order(&previous_workspace, &previous_key);
        }
        if cost_eligibility_changed {
            let _ = self
                .updates
                .notify(SESSION_COST_DIRECTORY.at(key.1.to_owned()));
        }
        self.order.insert(key.clone());
        self.order_by_workspace
            .entry(workspace)
            .or_default()
            .insert(key);
        for id in changed_members {
            let _ = self.updates.notify(THREAD_METADATA.at(id.to_owned()));
        }
    }

    fn remove_order(&mut self, workspace: &(String, bool), key: &(i64, String)) {
        self.order.remove(key);
        if let std::collections::hash_map::Entry::Occupied(mut entry) =
            self.order_by_workspace.entry(workspace.clone())
        {
            entry.get_mut().remove(key);
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    pub(super) fn insert_agent(&mut self, agent: AgentDirectoryRecord) -> Option<()> {
        // Validate before touching either the canonical membership or its reverse indexes.
        if self.deleted.contains(&agent.thread_id)
            || self.deleted_sessions.contains(&agent.session_id)
            || !self.sessions.contains_key(&agent.session_id)
        {
            return None;
        }
        let previous = self.get_agent(&agent.agent_id).cloned();
        let membership_changed = agent.parent_agent_id.is_some()
            && previous.as_ref().is_none_or(|previous| {
                previous.parent_agent_id != agent.parent_agent_id
                    || previous.session_id != agent.session_id
                    || matches!(
                        previous.backend,
                        pl_studio_protocol::AgentBackend::Native { .. }
                    ) != matches!(
                        agent.backend,
                        pl_studio_protocol::AgentBackend::Native { .. }
                    )
            });
        let mut changed = self
            .directory_facts(&agent.thread_id)
            .map(|(session, member)| row_projection(session, member))
            != self
                .sessions
                .get(&agent.session_id)
                .map(|entry| row_projection(&entry.session, &agent));
        // A thread has exactly one owner, including when a batch replaces its member ID.
        if let Some(other) = self.agent_by_thread(&agent.thread_id)
            && other.agent_id != agent.agent_id
        {
            let id = other.agent_id.clone();
            self.remove_agent(&id);
        }
        if let Some(previous) = previous.as_ref()
            && (previous.session_id != agent.session_id || previous.thread_id != agent.thread_id)
        {
            self.remove_agent(&previous.agent_id);
        }
        if agent.explicitly_closed {
            self.explicitly_closed
                .entry(agent.agent_id.clone())
                .or_default();
            self.clear_desktop_activity(&agent.thread_id);
        }
        if self
            .native_activity
            .get(&agent.agent_id)
            .is_some_and(|projection| {
                projection.observation.session_id != agent.session_id
                    || projection.observation.thread_id != agent.thread_id
                    || !matches!(
                        agent.backend,
                        pl_studio_protocol::AgentBackend::Native { .. }
                    )
            })
        {
            self.native_activity.remove(&agent.agent_id);
            self.clear_desktop_activity(&agent.thread_id);
        }
        if self
            .acp_activity
            .get(&agent.thread_id)
            .is_some_and(|projection| !projection.matches_member(&agent))
        {
            changed |= self
                .acp_activity
                .remove(&agent.thread_id)
                .is_some_and(|projection| projection.activity.is_some());
            self.clear_desktop_activity(&agent.thread_id);
        }
        self.agent_order.insert(agent.agent_id.clone());
        self.thread_to_session
            .insert(agent.thread_id.clone(), agent.session_id.clone());
        self.agent_to_session
            .insert(agent.agent_id.clone(), agent.session_id.clone());
        // Keep the canonical `(account_id, acp_session_id) -> ThreadId` index in sync.
        if let Some(prev) = previous.as_ref()
            && let pl_studio_protocol::AgentBackend::Acp { reference: old_ref } = &prev.backend
        {
            let same_binding = matches!(
                &agent.backend,
                pl_studio_protocol::AgentBackend::Acp { reference: new_ref }
                    if new_ref.account_id == old_ref.account_id
                        && new_ref.acp_session_id == old_ref.acp_session_id
                        && prev.thread_id == agent.thread_id
            );
            if !same_binding {
                let key = (old_ref.account_id.clone(), old_ref.acp_session_id.clone());
                if self
                    .acp_remote_sessions
                    .get(&key)
                    .is_some_and(|binding| binding.thread_id() == prev.thread_id)
                {
                    self.acp_remote_sessions.remove(&key);
                }
            }
        }
        if let pl_studio_protocol::AgentBackend::Acp { reference } = &agent.backend {
            let key = (
                reference.account_id.clone(),
                reference.acp_session_id.clone(),
            );
            match self.acp_remote_sessions.get(&key) {
                Some(AcpRemoteSessionBinding::Bound {
                    thread_id: existing,
                }) if *existing != agent.thread_id => {
                    tracing::warn!(
                        account_id = %reference.account_id,
                        acp_session_id = %reference.acp_session_id,
                        canonical_thread_id = %existing,
                        conflicting_thread_id = %agent.thread_id,
                        "detected duplicate ACP remote session binding in directory"
                    );
                    self.acp_remote_conflicts.push(AcpRemoteSessionConflict {
                        account_id: reference.account_id.clone(),
                        acp_session_id: reference.acp_session_id.clone(),
                        canonical_thread_id: existing.clone(),
                        conflicting_thread_id: agent.thread_id.clone(),
                    });
                }
                _ => {
                    self.acp_remote_sessions.insert(
                        key,
                        AcpRemoteSessionBinding::Bound {
                            thread_id: agent.thread_id.clone(),
                        },
                    );
                }
            }
        }
        let thread_id = agent.thread_id.clone();
        let session_id = agent.session_id.clone();
        let entry = self.sessions.get_mut(&session_id)?;
        let cost_root_changed = entry.session.root_agent_id == agent.agent_id
            && entry.root_agent().is_none_or(|previous| {
                previous.session_id != agent.session_id
                    || previous.agent_id != agent.agent_id
                    || previous.thread_id != agent.thread_id
                    || previous.parent_agent_id != agent.parent_agent_id
            });
        entry.insert_agent(agent);
        if cost_root_changed {
            entry.advance_session_cost_generation();
            let _ = self
                .updates
                .notify(SESSION_COST_DIRECTORY.at(session_id.to_owned()));
        }
        if changed {
            let _ = self
                .updates
                .notify(THREAD_METADATA.at(thread_id.to_owned()));
        }
        if membership_changed {
            self.child_membership_signals.wake(&session_id);
        }
        Some(())
    }

    pub(super) fn remove_agent(&mut self, agent_id: &str) {
        let mut removed_cost_root = None;
        if let Some(session_id) = self.agent_to_session.remove(agent_id)
            && let Some(entry) = self.sessions.get_mut(&session_id)
            && let Some(agent) = entry.agents.remove(agent_id)
        {
            if entry.session.root_agent_id == agent.agent_id {
                entry.advance_session_cost_generation();
                removed_cost_root = Some(session_id.clone());
            }
            entry.agents_by_thread.remove(&agent.thread_id);
            self.thread_to_session.remove(&agent.thread_id);
            self.acp_activity.remove(&agent.thread_id);
            if let pl_studio_protocol::AgentBackend::Acp { reference } = &agent.backend {
                let key = (
                    reference.account_id.clone(),
                    reference.acp_session_id.clone(),
                );
                if self
                    .acp_remote_sessions
                    .get(&key)
                    .is_some_and(|binding| binding.thread_id() == agent.thread_id)
                {
                    self.acp_remote_sessions.remove(&key);
                }
            }
            let _ = self
                .updates
                .notify(THREAD_METADATA.at(agent.thread_id.to_owned()));
            if agent.parent_agent_id.is_some() {
                self.child_membership_signals.wake(&session_id);
            }
            self.clear_desktop_activity(&agent.thread_id);
        }
        if let Some(session_id) = removed_cost_root {
            let _ = self
                .updates
                .notify(SESSION_COST_DIRECTORY.at(session_id.to_owned()));
        }
        self.agent_order.remove(agent_id);
        self.explicitly_closed.remove(agent_id);
        self.native_activity.remove(agent_id);
    }

    pub(super) fn delete_thread(&mut self, thread_id: &str) {
        if let Some(agent) = self.agent_by_thread(thread_id).cloned() {
            if agent.is_root_agent() {
                if let Some(entry) = self.sessions.remove(&agent.session_id) {
                    let _ = self
                        .updates
                        .notify(SESSION_COST_DIRECTORY.at(agent.session_id.to_owned()));
                    self.remove_order(
                        &(entry.session.workspace_id.clone(), entry.session.archived),
                        &(
                            entry.session.directory_sort_time(),
                            agent.session_id.clone(),
                        ),
                    );
                    for member in entry.agents.values() {
                        self.thread_to_session.remove(&member.thread_id);
                        self.agent_to_session.remove(&member.agent_id);
                        self.agent_order.remove(&member.agent_id);
                        let _ = self
                            .updates
                            .notify(THREAD_METADATA.at(member.thread_id.to_owned()));
                        self.explicitly_closed.remove(&member.agent_id);
                        self.native_activity.remove(&member.agent_id);
                        self.acp_activity.remove(&member.thread_id);
                        self.clear_desktop_activity(&member.thread_id);
                        if let pl_studio_protocol::AgentBackend::Acp { reference } = &member.backend
                        {
                            let key = (
                                reference.account_id.clone(),
                                reference.acp_session_id.clone(),
                            );
                            if self
                                .acp_remote_sessions
                                .get(&key)
                                .is_some_and(|binding| binding.thread_id() == member.thread_id)
                            {
                                self.acp_remote_sessions.remove(&key);
                            }
                        }
                        self.deleted.insert(member.thread_id.clone());
                    }
                }
                self.deleted_sessions.insert(agent.session_id);
            } else {
                self.remove_agent(&agent.agent_id);
            }
        }
        self.deleted.insert(thread_id.to_owned());
    }

    pub(super) fn get_session(&self, session_id: &str) -> Option<&SessionDirectoryRecord> {
        self.sessions.get(session_id).map(|entry| &entry.session)
    }

    pub(super) fn agent_directory_entry(
        &self,
        agent_id: &str,
    ) -> Option<StudioAgentDirectoryEntry> {
        let agent = self.get_agent(agent_id)?;
        let session = self.get_session(&agent.session_id)?;
        Some({
            let native = self.native_activity.get(&agent.agent_id);
            let mut activity = match agent.backend {
                pl_studio_protocol::AgentBackend::Native { .. } => native
                    .and_then(|projection| projection.activity.clone())
                    .unwrap_or_else(|| cold_native_activity(agent)),
                pl_studio_protocol::AgentBackend::Acp { .. } => StudioAgentActivity::Acp {
                    explicitly_closed: agent.explicitly_closed,
                    close_status: self.explicitly_closed.get(agent_id).copied().flatten(),
                },
            };
            if agent.explicitly_closed
                && let StudioAgentActivity::Native {
                    state,
                    execution,
                    can_stop,
                    awaiting_scheduling,
                } = &mut activity
            {
                *state = match agent.native_status() {
                    Some(ThreadStatus::Closed) => pl_studio_protocol::AgentState::Closed(
                        pl_studio_protocol::ClosedAgentState::new(),
                    ),
                    Some(ThreadStatus::CloseFailed) => pl_studio_protocol::AgentState::CloseFailed(
                        pl_studio_protocol::CloseFailedAgentState::new(),
                    ),
                    _ => pl_studio_protocol::AgentState::Closing(
                        pl_studio_protocol::ClosingAgentState::new(),
                    ),
                };
                *execution = None;
                *can_stop = false;
                *awaiting_scheduling = false;
            }
            StudioAgentDirectoryEntry {
                agent_id: agent.agent_id.clone(),
                session_id: agent.session_id.clone(),
                parent_agent_id: agent.parent_agent_id.clone(),
                thread_id: agent.thread_id.clone(),
                role: agent.role.clone(),
                delegation_mode: session.delegation_mode,
                delegation_preference: session.delegation_preference,
                frozen_model: agent.frozen_model(),
                task: agent
                    .title
                    .clone()
                    .unwrap_or_else(|| session.display_title().to_owned()),
                summary: native.and_then(|projection| projection.summary.clone()),
                activity,
                updated_at: agent.updated_at,
            }
        })
    }

    pub(super) fn agent_directory_members(
        &self,
        ids: impl IntoIterator<Item = String>,
    ) -> BTreeMap<String, Option<StudioAgentDirectoryEntry>> {
        ids.into_iter()
            .map(|id| {
                let entry = self.agent_directory_entry(&id);
                (id, entry)
            })
            .collect()
    }

    pub(super) fn session_agent_entries(
        &self,
        session_id: &pl_protocol::SessionId,
    ) -> Vec<StudioAgentDirectoryEntry> {
        self.sessions
            .get(session_id.as_str())
            .into_iter()
            .flat_map(|entry| entry.agents.keys())
            .filter_map(|id| self.agent_directory_entry(id))
            .collect()
    }

    pub(super) fn root_thread_id(&self, session_id: &str) -> Option<&str> {
        Some(
            self.sessions
                .get(session_id)?
                .root_agent()?
                .thread_id
                .as_str(),
        )
    }

    pub(super) fn agent_directory_entries(&self) -> Vec<StudioAgentDirectoryEntry> {
        tracing::trace!(
            materialized_agents = self.agent_order.len(),
            "materialize agent directory snapshot"
        );
        self.agent_order
            .iter()
            .filter_map(|id| self.agent_directory_entry(id))
            .collect()
    }

    pub(super) fn agent_directory_changes(
        &self,
        before: BTreeMap<String, Option<StudioAgentDirectoryEntry>>,
    ) -> AgentDirectoryChanges {
        let mut changes = AgentDirectoryChanges {
            previous: BTreeMap::new(),
            upserted: Vec::new(),
            removed: Vec::new(),
            compared: 0,
        };
        for (id, previous) in before {
            changes.compared += 1;
            let current = self.agent_directory_entry(&id);
            if current != previous {
                changes.previous.insert(id.clone(), previous);
                match current {
                    Some(entry) => changes.upserted.push(entry),
                    None => changes.removed.push(id),
                }
            }
        }
        changes
    }

    /// Enumerate only members whose row can be affected by this command.
    pub(super) fn delta_agent_ids(&self, delta: &DirectoryDelta) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for session_id in delta
            .session_upserts
            .iter()
            .map(|session| &session.session_id)
            .chain(
                delta
                    .session_removals
                    .iter()
                    .flat_map(|removal| &removal.session_ids),
            )
            .chain(
                delta
                    .project_removals
                    .iter()
                    .flat_map(|removal| &removal.session_ids),
            )
        {
            if let Some(entry) = self.sessions.get(session_id) {
                ids.extend(entry.agents.keys().cloned());
            }
        }
        for agent in &delta.agent_upserts {
            ids.insert(agent.agent_id.clone());
            if let Some(previous) = self.agent_by_thread(&agent.thread_id) {
                ids.insert(previous.agent_id.clone());
            }
        }
        for thread_id in &delta.thread_deletions {
            if let Some(agent) = self.agent_by_thread(thread_id) {
                if agent.is_root_agent() {
                    if let Some(entry) = self.sessions.get(&agent.session_id) {
                        ids.extend(entry.agents.keys().cloned());
                    }
                } else {
                    ids.insert(agent.agent_id.clone());
                }
            }
        }
        ids
    }

    pub(super) fn get_agent(&self, agent_id: &str) -> Option<&AgentDirectoryRecord> {
        self.sessions
            .get(self.agent_to_session.get(agent_id)?)?
            .agents
            .get(agent_id)
    }

    pub(super) fn agent_by_thread(&self, thread_id: &str) -> Option<&AgentDirectoryRecord> {
        self.sessions
            .get(self.thread_to_session.get(thread_id)?)?
            .agent_by_thread(thread_id)
    }

    pub(super) fn directory_facts(
        &self,
        thread_id: &str,
    ) -> Option<(&SessionDirectoryRecord, &AgentDirectoryRecord)> {
        let entry = self.sessions.get(self.thread_to_session.get(thread_id)?)?;
        let agent = entry.agent_by_thread(thread_id)?;
        Some((&entry.session, agent))
    }

    pub(super) fn native_observation_facts(
        &self,
        observation: &NativeAgentObservation,
    ) -> Option<(
        &SessionDirectoryRecord,
        &AgentDirectoryRecord,
        &NativeAgentProjection,
    )> {
        let (session, agent) = self.directory_facts(&observation.thread_id)?;
        let projection = self.native_activity.get(&agent.agent_id)?;
        if session.archived
            || agent.session_id != observation.session_id
            || agent.agent_id != observation.agent_id
            || !matches!(
                agent.backend,
                pl_studio_protocol::AgentBackend::Native { .. }
            )
            || projection.observation != *observation
        {
            return None;
        }
        Some((session, agent, projection))
    }

    /// 从 owner 的已提交目录切面读取成员身份、绑定及父成员默认 Thread。
    pub(super) fn execution_identity(
        &self,
        thread_id: &str,
    ) -> Option<(
        pl_studio_protocol::AgentThreadIdentity,
        pl_studio_protocol::AgentBinding,
        Option<crate::ThreadId>,
    )> {
        let (session, agent) = self.directory_facts(thread_id)?;
        let parent_thread_id = agent
            .parent_agent_id
            .as_deref()
            .and_then(|parent| self.sessions.get(&session.session_id)?.agents.get(parent))
            .map(|parent| crate::ThreadId::new(parent.thread_id.clone()))
            .transpose()
            .ok()?;
        Some((
            pl_studio_protocol::AgentThreadIdentity {
                session_id: crate::SessionId::new(session.session_id.clone()).ok()?,
                agent_id: pl_studio_protocol::AgentId::new(agent.agent_id.clone()).ok()?,
                parent_agent_id: agent
                    .parent_agent_id
                    .clone()
                    .map(pl_studio_protocol::AgentId::new)
                    .transpose()
                    .ok()?,
                thread_id: crate::ThreadId::new(agent.thread_id.clone()).ok()?,
            },
            agent.backend.binding(),
            parent_thread_id,
        ))
    }

    /// 从目录事实投影 Native 执行域 Thread（既有 Native 消费方使用）。
    pub(super) fn thread_snapshot(
        &self,
        thread_id: &str,
    ) -> Result<Option<pl_studio_protocol::Thread>> {
        self.directory_facts(thread_id)
            .map(|(session, agent)| {
                thread_projection(session, agent, |id| {
                    self.sessions
                        .get(&session.session_id)?
                        .agents
                        .get(id)
                        .map(|agent| agent.thread_id.clone())
                })
            })
            .transpose()
    }

    pub fn update_projects(
        &mut self,
        upserted: &[pl_studio_protocol::WorkspaceRecord],
        removed: &[pl_studio_storage::studio_store::directory::ProjectRemoval],
        navigable: impl Fn(&pl_studio_protocol::WorkspaceRecord) -> bool,
    ) -> bool {
        let mut changed = false;
        for project in upserted {
            let active_order_time = (project.kind == pl_studio_protocol::WorkspaceKind::Project
                && navigable(project))
            .then_some(project.updated_at);
            let projection = ProjectSearchEntry {
                label: format!("{} {}", project.name, project.path).to_lowercase(),
                active_order_time,
            };
            if self.projects.get(&project.id) != Some(&projection) {
                if let Some(previous) = self.projects.insert(project.id.clone(), projection)
                    && let Some(time) = previous.active_order_time
                {
                    self.project_order.remove(&(time, project.id.clone()));
                }
                if let Some(time) = active_order_time {
                    self.project_order.insert((time, project.id.clone()));
                }
                changed = true;
            }
        }
        for removal in removed {
            if let Some(project) = self.projects.get_mut(&removal.workspace_id)
                && let Some(time) = project.active_order_time.take()
            {
                self.project_order
                    .remove(&(time, removal.workspace_id.clone()));
                changed = true;
            }
        }
        changed
    }

    pub(super) fn projected_row(
        &self,
        session: &SessionDirectoryRecord,
        agent: &AgentDirectoryRecord,
    ) -> SessionDirectoryRow {
        let mut row = row_projection(session, agent);
        row.acp_activity = self
            .acp_activity
            .get(&agent.thread_id)
            .and_then(|projection| projection.activity);
        row
    }

    pub(super) fn sorted_active_root_rows(&self) -> Vec<SessionDirectoryRow> {
        self.order
            .iter()
            .rev()
            .filter_map(|(_, id)| self.sessions.get(id))
            .filter(|entry| !entry.session.archived)
            .filter_map(|entry| Some(self.projected_row(&entry.session, entry.root_agent()?)))
            .filter(|row| row.is_root_row())
            .collect()
    }

    pub(super) fn matching_workspaces(
        &self,
        query: &ThreadDirectoryQuery,
        before: Option<&WorkspaceDirectoryCursor>,
        limit: usize,
    ) -> (Vec<String>, Option<String>, WorkspaceReadMetrics) {
        let search = query.normalized_search();
        let pins = query
            .pinned_workspace_ids
            .iter()
            .filter_map(|id| {
                let time = self.projects.get(id)?.active_order_time?;
                Some((time, id.clone()))
            })
            .collect::<BTreeSet<_>>();
        let upper = |pinned| {
            before
                .filter(|cursor| cursor.pinned == pinned)
                .map_or(Unbounded, |cursor| {
                    Excluded((cursor.updated_at, cursor.id.clone()))
                })
        };
        let pinned = pins
            .range((Unbounded, upper(true)))
            .rev()
            .filter(|_| before.is_none_or(|cursor| cursor.pinned))
            .map(|key| (true, key));
        let ordinary = self
            .project_order
            .range((Unbounded, upper(false)))
            .rev()
            .filter(|(_, id)| query.pinned_workspace_ids.binary_search(id).is_err())
            .map(|key| (false, key));
        let mut ids: Vec<String> = Vec::with_capacity(limit);
        let mut metrics = WorkspaceReadMetrics::default();
        let mut continuation = None;
        for (pinned, (time, id)) in pinned.chain(ordinary) {
            metrics.visited += 1;
            let project_matches = !search.is_empty() && self.projects[id].label.contains(&search);
            let header_matches = !query.archived
                && query.filter == pl_studio_protocol::ThreadDirectoryFilter::All
                && project_matches;
            let mut root_matches = || {
                self.order_by_workspace
                    .get(&(id.clone(), query.archived))
                    .into_iter()
                    .flatten()
                    .rev()
                    .any(|(_, session_id)| {
                        metrics.scanned += 1;
                        self.sessions.get(session_id).is_some_and(|entry| {
                            self.root_matches(query, &search, project_matches, entry)
                                .is_some()
                        })
                    })
            };
            if header_matches || root_matches() {
                if ids.len() == limit {
                    return (
                        ids,
                        continuation.map(|cursor: WorkspaceDirectoryCursor| cursor.encode()),
                        metrics,
                    );
                }
                ids.push(id.clone());
                continuation = Some(WorkspaceDirectoryCursor {
                    pinned,
                    updated_at: *time,
                    id: id.clone(),
                });
            }
        }
        (ids, None, metrics)
    }

    fn root_matches<'a>(
        &self,
        query: &ThreadDirectoryQuery,
        search: &str,
        project_matches: bool,
        entry: &'a SessionDirectoryEntry,
    ) -> Option<&'a AgentDirectoryRecord> {
        let agent = entry.root_agent()?;
        let session = &entry.session;
        let native = agent
            .native_status()
            .map(|status| crate::records::directory_status(status, agent.explicitly_closed));
        let acp = self
            .acp_activity
            .get(&agent.thread_id)
            .and_then(|value| value.activity);
        query
            .matches_candidate(
                DirectoryCandidate {
                    root: agent.is_root_agent(),
                    archived: session.archived,
                    thread_id: &agent.thread_id,
                    workspace_id: &session.workspace_id,
                    title: session.display_title(),
                    status: projected_directory_status(native, acp),
                },
                search,
                project_matches,
            )
            .then_some(agent)
    }

    pub(super) fn query(
        &self,
        query: &ThreadDirectoryQuery,
        before: Option<&ThreadDirectoryCursor>,
        limit: usize,
    ) -> (
        Vec<SessionDirectoryRow>,
        Option<String>,
        DirectoryReadMetrics,
    ) {
        let boundary = before.map(|cursor| (cursor.sort_time, cursor.id.clone()));
        let search = query.normalized_search();
        let mut rows = Vec::with_capacity(limit.saturating_add(1));
        let mut scanned = 0;
        let mut visit = |(_, id): &(i64, String)| {
            let Some(entry) = self.sessions.get(id) else {
                return true;
            };
            scanned += 1;
            let project_matches = !search.is_empty()
                && self
                    .projects
                    .get(&entry.session.workspace_id)
                    .is_some_and(|project| project.label.contains(&search));
            if let Some(agent) = self.root_matches(query, &search, project_matches, entry) {
                rows.push(self.projected_row(&entry.session, agent));
                if rows.len() > limit {
                    return false;
                }
            }
            true
        };
        // A fixed ID group has at most the configured pin budget. Sort only its
        // ID keys instead of scanning the whole directory to find those rows.
        let included = query.thread_ids.as_ref().map(|ids| {
            ids.iter()
                .filter_map(|id| self.agent_by_thread(id))
                .filter(|agent| agent.is_root_agent())
                .filter_map(|agent| {
                    let entry = self.sessions.get(&agent.session_id)?;
                    Some((
                        entry.session.directory_sort_time(),
                        entry.session.session_id.clone(),
                    ))
                })
                .collect::<BTreeSet<_>>()
        });
        let empty = BTreeSet::new();
        let order = included
            .as_ref()
            .unwrap_or_else(|| match &query.workspace_id {
                Some(workspace_id) => self
                    .order_by_workspace
                    .get(&(workspace_id.clone(), query.archived))
                    .unwrap_or(&empty),
                None => &self.order,
            });
        if let Some(boundary) = boundary.as_ref() {
            for key in order.range(..boundary.clone()).rev() {
                if !visit(key) {
                    break;
                }
            }
        } else {
            for key in order.iter().rev() {
                if !visit(key) {
                    break;
                }
            }
        }
        let materialized = rows.len();
        let has_more = materialized > limit;
        rows.truncate(limit);
        let next_cursor = has_more
            .then(|| rows.last())
            .flatten()
            .map(|row| ThreadDirectoryCursor {
                sort_time: row.directory_sort_time(),
                id: row.session_id.clone(),
            })
            .map(|cursor| cursor.encode());
        (
            rows,
            next_cursor,
            DirectoryReadMetrics {
                scanned,
                materialized,
            },
        )
    }
}

impl ThreadDirectoryIndex {
    pub(super) fn agents_of(&self, session_id: &str) -> Vec<AgentDirectoryRecord> {
        self.sessions
            .get(session_id)
            .map(|entry| entry.agents.values().cloned().collect())
            .unwrap_or_default()
    }
}
