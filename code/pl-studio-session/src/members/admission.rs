//! Synchronous execution/publication admission under the generation state lock.
use super::{AcpMemberHost, AgentRuntime, EntryRegistry, SessionBackends};
use crate::{OperationGates, SessionId, ThreadAssemblyError};
use any_agent::thread::{AgentHost, ThreadLifecycle};
use pl_studio_protocol::{AgentBackendKind, AgentThreadIdentity};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Seals and permits shared by execution, reservation, and close. It uses the
/// GenerationRegistry state lock; waiting on a member gate happens outside that lock.
#[derive(Debug, Default)]
pub struct MemberAdmission {
    pub operation_gates: OperationGates,
    pub sealed_agents: BTreeMap<String, usize>,
    pub closing: bool,
    pub(crate) execution_sealed: bool,
}

impl MemberAdmission {
    pub fn execution_is_sealed(&self) -> bool {
        self.execution_sealed || self.closing
    }

    pub fn is_sealed(&self, id: &str) -> bool {
        self.execution_sealed || self.publication_blocked(id)
    }

    pub(crate) fn publication_blocked(&self, id: &str) -> bool {
        self.closing || self.sealed_agents.contains_key(id)
    }

    pub fn check_reservation<'a, B: SessionBackends>(
        &self,
        members: &EntryRegistry<B>,
        id: &str,
        parent: Option<&str>,
        is_failed: bool,
        is_preparing: bool,
        preparing_parent: impl Fn(&str) -> Option<&'a str>,
    ) -> Result<(), ThreadAssemblyError> {
        if self.is_sealed(id)
            || parent.is_some_and(|parent| self.sealed_agents.contains_key(parent))
        {
            return Err(ThreadAssemblyError::Closed);
        }
        if is_failed {
            return Err(ThreadAssemblyError::Unpublished(id.into()));
        }
        if is_preparing || members.contains_thread(id) {
            return Err(ThreadAssemblyError::Identity(id.to_owned()));
        }
        if let Some(parent) = parent {
            let admitted = match members.get(parent) {
                Some(entry) => entry.is_open(),
                None => members.retains_address_of(parent),
            };
            if !admitted {
                return Err(ThreadAssemblyError::Identity(parent.to_owned()));
            }
        }
        let mut cursor = parent;
        let mut visited = BTreeSet::new();
        while let Some(parent) = cursor {
            if parent == id || !visited.insert(parent) {
                return Err(ThreadAssemblyError::Identity(id.to_owned()));
            }
            cursor = members
                .get(parent)
                .and_then(|entry| members.membership_parent(entry))
                .or_else(|| preparing_parent(parent));
        }
        Ok(())
    }

    pub fn retain_directory_identity<B: SessionBackends>(
        &self,
        members: &mut EntryRegistry<B>,
        session: &SessionId,
        identity: &AgentThreadIdentity,
    ) -> Result<(), ThreadAssemblyError> {
        if &identity.session_id != session {
            return Err(ThreadAssemblyError::Identity(
                identity.thread_id.to_string(),
            ));
        }
        if self.execution_is_sealed() {
            return Err(ThreadAssemblyError::Closed);
        }
        members
            .reserve_address(&identity.agent_id, identity.thread_id.as_str())
            .map_err(|_| ThreadAssemblyError::Identity(identity.thread_id.to_string()))
    }

    pub fn ensure_execution_open<B: SessionBackends>(
        &self,
        members: &EntryRegistry<B>,
        id: &str,
    ) -> Result<(), ThreadAssemblyError> {
        let entry = members.get(id);
        // Preserve typed saved-data errors even when closure already sealed admission.
        if let Some(entry) = entry
            && let AgentRuntime::Native(native) = &entry.runtime
            && crate::agent_close::is_explicitly_closed(&native.thread.snapshot()).map_err(
                |source| ThreadAssemblyError::Resource {
                    operation: "read child close intent",
                    source: source.into(),
                },
            )?
        {
            return Err(ThreadAssemblyError::Closed);
        }
        if self.is_sealed(id)
            || !entry.is_some_and(|entry| match &entry.runtime {
                AgentRuntime::Native(native) => native.is_executable(),
                AgentRuntime::Acp(acp) => !acp.is_cancelled() && acp.has_session(),
            })
        {
            return Err(ThreadAssemblyError::Closed);
        }
        Ok(())
    }

    pub fn native_for_execution<B: SessionBackends>(
        &self,
        members: &EntryRegistry<B>,
        id: &str,
    ) -> Option<AgentHost> {
        if self.execution_is_sealed() {
            return None;
        }
        let native = members.get(id)?.native().ok()?;
        native.is_executable().then(|| native.thread.clone())
    }

    pub fn acp_for_control<'a, B: SessionBackends>(
        &self,
        members: &'a EntryRegistry<B>,
        thread_id: &str,
        agent_id: &str,
        instance: u64,
        preparing: bool,
    ) -> Result<&'a Arc<B::AcpThread>, ThreadAssemblyError> {
        if self.is_sealed(thread_id) {
            return Err(ThreadAssemblyError::Closed);
        }
        let entry = members.get(thread_id).ok_or_else(|| {
            if preparing {
                ThreadAssemblyError::Preparing(thread_id.into())
            } else {
                ThreadAssemblyError::Closed
            }
        })?;
        if entry.identity.agent_id.as_str() != agent_id {
            return Err(ThreadAssemblyError::Identity(thread_id.into()));
        }
        match &entry.runtime {
            AgentRuntime::Acp(acp) if acp.instance() == instance && !acp.is_cancelled() => Ok(acp),
            AgentRuntime::Acp(_) => Err(ThreadAssemblyError::Identity(thread_id.into())),
            AgentRuntime::Native(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Native,
            }),
        }
    }
}

impl MemberAdmission {
    /// Execution is published only after the host completes Core binding, storage and observers.
    /// A registered child stays unready until its directory publication is acknowledged.
    pub fn finish_native_installation<B: SessionBackends>(
        &self,
        members: &mut EntryRegistry<B>,
        id: &str,
        ready: bool,
    ) -> Result<(), ThreadAssemblyError> {
        use any_agent::thread::ThreadError;
        if self.closing {
            return Err(ThreadError::Closed.into());
        }
        members
            .get_mut(id)
            .ok_or(ThreadError::Closed)?
            .native_mut()?
            .ready = ready;
        Ok(())
    }

    pub fn publish_native_child<B: SessionBackends>(
        &self,
        members: &mut EntryRegistry<B>,
        id: &str,
        cancelled: bool,
        unpublished: bool,
    ) -> Result<(), ThreadAssemblyError> {
        if self.publication_blocked(id) || cancelled {
            return Err(ThreadAssemblyError::Closed);
        }
        if !unpublished {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        let native = members
            .get_mut(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?
            .native_mut()?;
        if native.thread.snapshot().lifecycle != ThreadLifecycle::Open {
            return Err(ThreadAssemblyError::Closed);
        }
        native.ready = true;
        Ok(())
    }

    pub fn check_acp_child_publication<B: SessionBackends>(
        &self,
        members: &EntryRegistry<B>,
        id: &str,
        cancelled: bool,
    ) -> Result<(), ThreadAssemblyError> {
        if self.publication_blocked(id) || cancelled {
            return Err(ThreadAssemblyError::Closed);
        }
        if !members.get(id).is_some_and(
            |entry| matches!(&entry.runtime, AgentRuntime::Acp(acp) if !acp.is_cancelled()),
        ) {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        Ok(())
    }
}
