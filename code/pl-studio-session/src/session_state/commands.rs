//! Collaboration command authority over the existing generation and directory.
use crate::{
    AgentId, SessionId,
    collaboration::ServiceError,
    directory_state::StudioDirectoryState,
    members::{AcpMemberHost, AgentRuntime, EntryPurpose, SessionBackends},
};
use any_agent::thread::{AgentHost, ThreadLifecycle};
use pl_studio_protocol::{AgentBackendKind, AgentThreadIdentity};
use pl_tool::collaboration::control::ControlError;
use std::sync::Arc;

use super::SessionState;

/// Captured under one generation lock. Neither adapter may look up a newer
/// member by id after acquiring this exact physical execution owner.
pub enum InterruptTarget<A> {
    Native {
        thread: AgentHost,
        execution_id: String,
    },
    Acp(Arc<A>),
}

impl<B: SessionBackends> SessionState<B> {
    /// The host compares the original physical binding; Session checks the
    /// published identity and backend-specific eligibility under the same lock.
    pub fn require_control_caller(
        &self,
        identity: &AgentThreadIdentity,
        matches_physical_owner: impl Fn(&AgentRuntime<B>) -> bool,
    ) -> Result<(), ControlError> {
        let id = identity.thread_id.as_str();
        let entry = self
            .members
            .get(id)
            .ok_or_else(|| ControlError::Missing(id.into()))?;
        if self.close.is_sealed(id) || entry.identity() != identity {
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
        self.control_target(directory, session, target)
            .map(|(identity, _)| identity)
    }

    /// A send is narrower than interrupt. Resolve membership and routing
    /// together, before activating anything or touching the remote peer.
    pub fn direct_message_target(
        &self,
        directory: Option<&StudioDirectoryState>,
        caller: &AgentThreadIdentity,
        target: &str,
    ) -> Result<(AgentThreadIdentity, AgentBackendKind), ControlError> {
        let (identity, kind) = self.control_target(directory, &caller.session_id, target)?;
        if identity.parent_agent_id.as_ref() != Some(&caller.agent_id)
            || identity.thread_id == caller.thread_id
        {
            return Err(ControlError::Relationship {
                caller: caller.agent_id.to_string(),
                target: target.into(),
            });
        }
        Ok((identity, kind))
    }

    fn control_target(
        &self,
        directory: Option<&StudioDirectoryState>,
        session: &SessionId,
        target: &str,
    ) -> Result<(AgentThreadIdentity, AgentBackendKind), ControlError> {
        let agent = AgentId::new(target).map_err(ControlError::service)?;
        if let Some(entry) = self.members.get_by_agent(&agent)
            && entry.identity().session_id == *session
        {
            return Ok((entry.identity().clone(), entry.binding.backend()));
        }
        directory
            .and_then(|directory| directory.member_execution(session, &agent))
            .ok_or_else(|| ControlError::Missing(target.into()))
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
                .get(&id)
                .map(|entry| entry.identity().clone())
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

    pub fn interrupt_target(
        &self,
        directory: Option<&StudioDirectoryState>,
        caller: &str,
        target: &str,
    ) -> Result<InterruptTarget<B::AcpThread>, ControlError> {
        self.require_descendant(directory, caller, target)?;
        if self.close.is_sealed(target) {
            return Err(ControlError::Closed);
        }
        let entry = self
            .members
            .get(target)
            .ok_or_else(|| ControlError::Missing(target.into()))?;
        match &entry.runtime {
            AgentRuntime::Acp(acp) if !acp.is_cancelled() => Ok(InterruptTarget::Acp(acp.clone())),
            AgentRuntime::Native(native) if native.ready => {
                let snapshot = native.thread.snapshot();
                if snapshot.lifecycle != ThreadLifecycle::Open
                    || crate::agent_close::is_explicitly_closed(&snapshot)
                        .map_err(|error| ControlError::service(ServiceError(error)))?
                {
                    return Err(ControlError::Closed);
                }
                let execution = snapshot
                    .execution
                    .ok_or_else(|| ControlError::StaleExecution(target.into()))?;
                Ok(InterruptTarget::Native {
                    thread: native.thread.clone(),
                    execution_id: execution.id,
                })
            }
            _ => Err(ControlError::Closed),
        }
    }
}
