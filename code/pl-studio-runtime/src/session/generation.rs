//! The concrete session generation owner: its reservation and member-level operations.
//!
//! `SessionRuntime` is one generation of the application-wide `SessionTable`. The
//! generation state and its assembly payload types stay with `crate::thread_assembler`;
//! this module owns the generation's own behavior.
use std::sync::Arc;

use any_agent::thread::{AgentHost, ThreadLifecycle};
use pl_studio_session::ThreadAssemblyError;

use super::SessionRuntime;
use crate::thread_assembler::{
    AcpCloseWait, AssignmentGuard, FailedPreparation, Registry, ThreadActivation,
};
#[cfg(test)]
use crate::thread_assembler::{SessionAssignment, StudioChildFactory};

pub(crate) struct Reservation {
    pub(crate) registry: Arc<Registry>,
    pub(crate) id: String,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = self.registry.state();
        let registered_owner = state.members.entries.contains_key(&self.id)
            || state.activation.is_unpublished_child(&self.id);
        state
            .activation
            .release_reservation(&self.id, registered_owner);
        drop(state);
        self.registry.changed.notify_waiters();
    }
}

impl SessionRuntime {
    /// Retains the canonical default Thread address of a cold directory member,
    /// without materializing any execution resources for that member.
    pub(crate) fn retain_directory_identity(
        &self,
        identity: &crate::AgentThreadIdentity,
    ) -> Result<(), ThreadAssemblyError> {
        if &identity.session_id != self.id() {
            return Err(ThreadAssemblyError::Identity(
                identity.thread_id.to_string(),
            ));
        }
        let mut state = self.0.state();
        if state.close.closing {
            return Err(ThreadAssemblyError::Closed);
        }
        state
            .members
            .reserve_address(&identity.agent_id, identity.thread_id.as_str())
            .map_err(|_| ThreadAssemblyError::Identity(identity.thread_id.to_string()))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn arm_parent_wake_gate_all(
        &self,
        parent_thread_id: &str,
        pending_children: std::collections::BTreeSet<String>,
    ) {
        let gate = pl_studio_session::wake_gate::ParentWakeGate::arm_all(pending_children);
        let mut state = self.0.state();
        if gate.is_any() {
            state.parent_wake_gates.remove(parent_thread_id);
        } else {
            state
                .parent_wake_gates
                .insert(parent_thread_id.to_owned(), gate);
        }
    }

    pub(crate) fn should_wake_parent_for_child(
        &self,
        parent_thread_id: &str,
        child_thread_id: &str,
        is_failure: bool,
    ) -> bool {
        let mut state = self.0.state();
        let Some(gate) = state.parent_wake_gates.get_mut(parent_thread_id) else {
            return true;
        };
        let wake = gate.record_child_settled(child_thread_id, is_failure);
        if wake || gate.is_any() {
            state.parent_wake_gates.remove(parent_thread_id);
        }
        wake
    }

    pub(crate) fn break_parent_wake_gate(&self, parent_thread_id: &str) {
        self.0.state().parent_wake_gates.remove(parent_thread_id);
    }

    pub(crate) fn native_resources(
        &self,
        thread: &AgentHost,
    ) -> Result<Arc<crate::session::NativeResources>, ThreadAssemblyError> {
        self.0
            .state()
            .members
            .entries
            .values()
            .find(|entry| {
                entry
                    .native()
                    .is_ok_and(|native| native.thread.same_instance(thread))
            })
            .and_then(|entry| {
                let native = entry.native().ok()?;
                Some(native.resources.clone())
            })
            .ok_or(ThreadAssemblyError::Closed)
    }

    pub(crate) async fn close_failed_preparation(
        &self,
        id: &str,
        wait: AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        let failed = self.0.state().activation.failed(id).cloned();
        let Some(failed) = failed else {
            return Ok(());
        };
        self.settle_retained_failed_preparation(id, failed, wait)
            .await
    }

    async fn settle_retained_failed_preparation(
        &self,
        id: &str,
        failed: Arc<FailedPreparation>,
        wait: AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        // ACP already serializes its own close, including retries. Do not hold the
        // preparation gate while waiting for its persistent coordinator.
        let _permit = match &failed.resources {
            crate::session::PreparedResources::Acp(_) => None,
            crate::session::PreparedResources::Native(_) => Some(failed.gate.lock().await),
        };
        // A waiter can retain an obsolete gate after another retry retired this owner.
        // Keep the qualified owner registered until cleanup ACKs so reserve stays blocked.
        if !self
            .0
            .state()
            .activation
            .failed(id)
            .is_some_and(|current| Arc::ptr_eq(current, &failed))
        {
            return Ok(());
        }
        if let Some(workspace) = &failed.settlement {
            self.settle_failed_activation(id, workspace).await?;
        } else {
            self.close_prepared_resources(id, &failed.resources, wait)
                .await?;
        }
        let mut state = self.0.state();
        if state
            .activation
            .failed(id)
            .is_some_and(|current| Arc::ptr_eq(current, &failed))
        {
            state.activation.take_failed(id);
        }
        Ok(())
    }

    pub(crate) fn resource_scopes(&self) -> Vec<Arc<crate::session::NativeResources>> {
        let state = self.0.state();
        state
            .members
            .entries
            .values()
            .filter_map(|entry| {
                let native = entry.native().ok()?;
                Some(native.resources.clone())
            })
            .chain(
                state
                    .activation
                    .preparations()
                    .filter_map(|(_, preparing)| preparing.resources.native().cloned()),
            )
            .chain(
                state
                    .activation
                    .unpublished_children()
                    .map(|(_, child)| child.workspace.native_resources()),
            )
            .chain(
                state
                    .activation
                    .failures()
                    .filter_map(|(_, failed)| failed.resources.native().cloned()),
            )
            .collect()
    }
    pub(crate) fn hosts(&self, thread_id: &str) -> bool {
        let state = self.0.state();
        state.members.entries.contains_key(thread_id)
            || state.activation.is_held(thread_id)
            || state.activation.is_failed(thread_id)
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_registered_activation(&self, id: &str) {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self
                .0
                .state()
                .activation
                .preparation(id)
                .is_some_and(|preparation| preparation.result.is_some())
            {
                return;
            }
            changed.await;
        }
    }

    /// 取出本次装配预先放入的目录身份。没有目录身份就拒绝，不从 ThreadId 合成 AgentId。
    pub(crate) fn consume_activation(
        &self,
        thread_id: &str,
    ) -> Result<ThreadActivation, ThreadAssemblyError> {
        let mut state = self.0.state();
        let activation = match state.activation.end_publication(thread_id) {
            Some(activation) => activation,
            None => {
                let services = state
                    .agent_services
                    .as_ref()
                    .ok_or_else(|| ThreadAssemblyError::Identity(thread_id.to_owned()))?;
                let (agent, binding, parent_thread_id) = services
                    .events
                    .agent_execution_identity(thread_id)
                    .ok_or_else(|| ThreadAssemblyError::Identity(thread_id.to_owned()))?;
                ThreadActivation {
                    agent,
                    binding,
                    parent_thread_id,
                }
            }
        };
        activation.ensure_native()?;
        if &activation.agent.session_id != self.id() || activation.id() != thread_id {
            return Err(ThreadAssemblyError::Identity(thread_id.to_owned()));
        }
        Ok(activation)
    }

    #[cfg(test)]
    pub(crate) fn install_explicit_activation(&self, activation: ThreadActivation) {
        self.0
            .state()
            .activation
            .begin_publication(activation.id(), activation);
    }

    /// Shared admission order for evaluation, cold activation, user/agent input and close.
    /// Never acquire a lifecycle lock while holding this permit. No model Turn is awaited here.
    pub(crate) async fn agent_operation(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = self.0.state().close.operation_gates.operation_gate(id);
        gate.lock_owned().await
    }

    pub(crate) fn ensure_agent_admission_open(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let state = self.0.state();
        if let Some(entry) = state.members.entries.get(id)
            && let crate::session::AgentRuntime::Native(native) = &entry.runtime
            && crate::studio::agent_close::is_explicitly_closed(&native.thread.snapshot()).map_err(
                |source| ThreadAssemblyError::Resource {
                    operation: "read child close intent",
                    source: source.into(),
                },
            )?
        {
            return Err(ThreadAssemblyError::Closed);
        }
        if state.close.closing
            || state.close.sealed_agents.contains_key(id)
            || !state
                .members
                .entries
                .get(id)
                .is_some_and(|entry| match &entry.runtime {
                    crate::session::AgentRuntime::Native(native) => {
                        native.ready && native.thread.snapshot().lifecycle == ThreadLifecycle::Open
                    }
                    crate::session::AgentRuntime::Acp(acp) => {
                        !acp.cancellation.is_cancelled() && acp.session().is_ok()
                    }
                })
        {
            return Err(ThreadAssemblyError::Closed);
        }
        Ok(())
    }
    /// Installs the product factory before publishing any Thread that can create descendants.
    ///
    /// # Errors
    /// Rejects changes after assembly has begun or shutdown has started.
    #[cfg(test)]
    pub fn set_child_factory(
        &self,
        factory: impl StudioChildFactory,
    ) -> Result<(), ThreadAssemblyError> {
        let assignment = SessionAssignment::child_factory(factory);
        let mut installation = self.lock_assignment();
        if installation.state.close.closing
            || !installation.state.members.entries.is_empty()
            || installation.state.activation.has_root_preparations()
        {
            return Err(ThreadAssemblyError::Closed);
        }
        installation.commit(&assignment);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn test_enter_closing(&self) {
        self.0.enter_closing();
    }

    pub(crate) fn lock_assignment(&self) -> AssignmentGuard<'_> {
        AssignmentGuard::new(self.0.state())
    }

    #[cfg(test)]
    pub(crate) fn test_has_observation(&self) -> bool {
        self.0.state().observation.is_some()
    }

    #[cfg(test)]
    pub(crate) fn test_has_child_factory(&self) -> bool {
        self.0.state().child_factory.is_some()
    }

    /// Returns only fully assembled owners, never partially initialized resources.
    pub fn thread(&self, id: &str) -> Option<AgentHost> {
        let state = self.0.state();
        if state.close.closing {
            return None;
        }
        state
            .members
            .entries
            .get(id)
            .filter(|entry| {
                entry.native().is_ok_and(|native| {
                    native.ready && native.thread.snapshot().lifecycle == ThreadLifecycle::Open
                })
            })
            .and_then(|entry| {
                let native = entry.native().ok()?;
                Some(native.thread.clone())
            })
    }

    /// A resident owner's real state, including an unpublished or retryable closing owner.
    /// Reading this never activates a cold Thread or opens its history.
    pub(crate) fn observed_thread(&self, id: &str) -> Option<AgentHost> {
        self.0.state().members.entries.get(id).and_then(|entry| {
            let native = entry.native().ok()?;
            Some(native.thread.clone())
        })
    }

    /// Returns read-only handles for all published or closing owners, including failed shutdowns.
    pub fn observed_threads(&self) -> Vec<(String, AgentHost)> {
        self.0
            .state()
            .members
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                let native = entry.native().ok()?;
                Some((id.clone(), native.thread.clone()))
            })
            .collect()
    }
}
