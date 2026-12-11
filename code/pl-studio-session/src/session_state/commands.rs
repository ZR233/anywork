//! Collaboration command authority over the existing generation and directory.
use crate::{
    AgentId, SessionId,
    collaboration::ServiceError,
    directory_state::StudioDirectoryState,
    members::{AcpMemberHost, AgentRuntime, EntryPurpose},
};
use any_agent::thread::{AgentHost, ThreadLifecycle};
use pl_studio_protocol::AgentThreadIdentity;
use pl_tool::collaboration::control::ControlError;
use std::sync::Arc;

use super::SessionState;

impl<C> SessionState<C> {
    /// The host compares the original physical binding; Session checks the
    /// published identity and backend-specific eligibility under the same lock.
    pub fn require_control_caller(
        &self,
        identity: &AgentThreadIdentity,
        matches_physical_owner: impl Fn(&AgentRuntime) -> bool,
    ) -> Result<(), ControlError> {
        let id = identity.thread_id.as_str();
        let entry = self
            .members
            .entries
            .get(id)
            .ok_or_else(|| ControlError::Missing(id.into()))?;
        if self.close.is_sealed(id) || &entry.identity != identity {
            return Err(ControlError::Closed);
        }
        match &entry.runtime {
            AgentRuntime::Native(native)
                if matches_physical_owner(&entry.runtime)
                    && native.ready
                    && native.purpose == EntryPurpose::Execution
                    && native.workspace_disposition.is_none()
                    && native.thread.snapshot().lifecycle == ThreadLifecycle::Open =>
            {
                if crate::agent_close::is_explicitly_closed(&native.thread.snapshot())
                    .map_err(|source| ControlError::service(ServiceError(source)))?
                {
                    return Err(ControlError::Closed);
                }
            }
            AgentRuntime::Acp(acp)
                if matches_physical_owner(&entry.runtime) && !acp.is_cancelled() => {}
            _ => return Err(ControlError::Closed),
        }
        Ok(())
    }

    /// An AgentId never grants access outside the caller's SessionId.
    pub fn control_target_identity(
        &self,
        directory: Option<&StudioDirectoryState>,
        session: &SessionId,
        target: &str,
    ) -> Result<AgentThreadIdentity, ControlError> {
        let agent = AgentId::new(target).map_err(ControlError::service)?;
        if let Some(id) = self.members.thread_of(&agent)
            && let Some(entry) = self.members.entries.get(id)
            && entry.identity.session_id == *session
        {
            return Ok(entry.identity.clone());
        }
        directory
            .and_then(|directory| directory.member_identity(session, &agent))
            .ok_or_else(|| ControlError::Missing(target.into()))
    }

    /// A send is narrower than interrupt: only the caller's direct child is
    /// eligible, regardless of backend and before any cold activation.
    pub fn direct_message_target(
        &self,
        directory: Option<&StudioDirectoryState>,
        caller: &AgentThreadIdentity,
        context_caller: &AgentId,
        target: &str,
    ) -> Result<AgentThreadIdentity, ControlError> {
        let identity = self.control_target_identity(directory, &caller.session_id, target)?;
        if identity.parent_agent_id.as_ref() != Some(&caller.agent_id) {
            return Err(ControlError::Relationship {
                caller: context_caller.to_string(),
                target: target.into(),
            });
        }
        Ok(identity)
    }

    pub fn control_ancestry(
        &self,
        directory: Option<&StudioDirectoryState>,
        id: &str,
    ) -> Result<Vec<String>, ControlError> {
        let mut path = Vec::new();
        let mut cursor = Some(id.to_owned());
        let mut session = None;
        while let Some(id) = cursor {
            if path.contains(&id) {
                return Err(ControlError::Ancestry);
            }
            let identity = self
                .members
                .entries
                .get(&id)
                .map(|entry| entry.identity.clone())
                .or_else(|| {
                    directory?
                        .agent_execution_identity(&id)
                        .map(|(identity, _, _)| identity)
                })
                .ok_or_else(|| ControlError::Missing(id.clone()))?;
            if session
                .as_ref()
                .is_some_and(|session| session != &identity.session_id)
            {
                return Err(ControlError::Ancestry);
            }
            session = Some(identity.session_id.clone());
            path.push(id);
            cursor = match identity.parent_agent_id {
                Some(parent) => Some(
                    self.members
                        .thread_of(&parent)
                        .map(str::to_owned)
                        .or_else(|| {
                            directory?
                                .member_identity(&identity.session_id, &parent)
                                .map(|parent| parent.thread_id.to_string())
                        })
                        .ok_or(ControlError::Ancestry)?,
                ),
                None => None,
            };
        }
        Ok(path)
    }

    pub fn require_descendant(
        &self,
        directory: Option<&StudioDirectoryState>,
        caller: &str,
        target: &str,
    ) -> Result<(), ControlError> {
        if !self
            .members
            .entries
            .get(caller)
            .is_some_and(|entry| entry.is_open())
        {
            return Err(ControlError::Missing(caller.into()));
        }
        self.control_ancestry(directory, caller)?;
        if caller == target
            || !self
                .control_ancestry(directory, target)?
                .iter()
                .skip(1)
                .any(|id| id == caller)
        {
            return Err(ControlError::Relationship {
                caller: caller.into(),
                target: target.into(),
            });
        }
        Ok(())
    }

    /// First interrupt cut: authorize the relationship and borrow the exact ACP owner if present.
    /// The peer supplies its own execution identity; it has no Native execution snapshot.
    pub fn acp_interrupt_target(
        &self,
        directory: Option<&StudioDirectoryState>,
        caller: &str,
        target: &str,
    ) -> Result<Option<Arc<dyn AcpMemberHost>>, ControlError> {
        self.require_descendant(directory, caller, target)?;
        Ok(self
            .members
            .entries
            .get(target)
            .and_then(|entry| match &entry.runtime {
                AgentRuntime::Acp(acp) => Some(acp.clone()),
                AgentRuntime::Native(_) => None,
            }))
    }

    /// Native takes a fresh cut before using Core's exact stop, retaining the original
    /// close/ancestry recheck after the backend probe.
    pub fn native_interrupt_target(
        &self,
        directory: Option<&StudioDirectoryState>,
        caller: &str,
        target: &str,
    ) -> Result<(AgentHost, String), ControlError> {
        if self.close.closing {
            return Err(ControlError::Closed);
        }
        self.require_descendant(directory, caller, target)?;
        let entry = self
            .members
            .entries
            .get(target)
            .ok_or_else(|| ControlError::Missing(target.into()))?;
        let native = entry.native().map_err(|_| ControlError::Closed)?;
        let execution = native
            .thread
            .snapshot()
            .execution
            .ok_or_else(|| ControlError::StaleExecution(target.into()))?;
        Ok((native.thread.clone(), execution.id))
    }
}
