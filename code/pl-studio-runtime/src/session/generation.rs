//! Runtime adapters for the Session generation: physical retirement and service installation.

use crate::session::PreparedResourcesExt;
use std::sync::Arc;

use any_agent::thread::AgentHost;
use pl_studio_session::ThreadAssemblyError;

use super::SessionRuntime;
use crate::thread_assembler::{AcpCloseWait, AssignmentGuard, FailedPreparation, ThreadActivation};
#[cfg(test)]
use crate::thread_assembler::{SessionAssignment, StudioChildFactory};
#[cfg(test)]
use pl_studio_session::AssignmentSlot;

impl SessionRuntime {
    /// Retains the canonical default Thread address of a cold directory member,
    /// without materializing any execution resources for that member.
    pub(crate) fn retain_directory_identity(
        &self,
        identity: &crate::AgentThreadIdentity,
    ) -> Result<(), ThreadAssemblyError> {
        self.0
            .state()
            .session
            .retain_directory_identity(self.id(), identity)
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
            state.session.parent_wake_gates.remove(parent_thread_id);
        } else {
            state
                .session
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
        let Some(gate) = state.session.parent_wake_gates.get_mut(parent_thread_id) else {
            return true;
        };
        let wake = gate.record_child_settled(child_thread_id, is_failure);
        if wake || gate.is_any() {
            state.session.parent_wake_gates.remove(parent_thread_id);
        }
        wake
    }

    pub(crate) fn break_parent_wake_gate(&self, parent_thread_id: &str) {
        self.0
            .state()
            .session
            .parent_wake_gates
            .remove(parent_thread_id);
    }

    pub(crate) fn native_resources(
        &self,
        thread: &AgentHost,
    ) -> Result<Arc<crate::session::NativeResources>, ThreadAssemblyError> {
        self.0
            .state()
            .session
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
                Some(crate::session::native_preparation_scope(
                    &native.attachment.resources,
                ))
            })
            .ok_or(ThreadAssemblyError::Closed)
    }

    pub(crate) async fn close_failed_preparation(
        &self,
        id: &str,
        wait: AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        let failed = self.0.state().session.activation.failed(id).cloned();
        let Some(failed) = failed else {
            return Ok(());
        };
        self.settle_retained_failed_preparation(id, failed, wait)
            .await
    }

    pub(crate) async fn settle_retained_failed_preparation(
        &self,
        id: &str,
        failed: Arc<FailedPreparation>,
        wait: AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        // An obsolete waiter can retain the old gate even after another retry
        // retired this owner. Keep the qualified owner registered until ACK.
        let _permit = failed.retry_gate().await;
        if !self
            .0
            .state()
            .session
            .failed_preparation_is_current(id, &failed)
        {
            return Ok(());
        }
        if let Some(workspace) = &failed.settlement {
            workspace.settle().await?;
        } else {
            self.close_prepared_resources(id, &failed.resources, wait)
                .await?;
        }
        self.0
            .state()
            .session
            .acknowledge_failed_preparation(id, &failed);
        Ok(())
    }

    pub(crate) fn resource_scopes(&self) -> Vec<Arc<crate::session::NativeResources>> {
        let state = self.0.state();
        state
            .session
            .members
            .entries
            .values()
            .filter_map(|entry| {
                let native = entry.native().ok()?;
                Some(crate::session::native_preparation_scope(
                    &native.attachment.resources,
                ))
            })
            .chain(
                state
                    .session
                    .activation
                    .preparations()
                    .filter_map(|(_, preparing)| preparing.resources.native_scope()),
            )
            .chain(state.session.unpublished_children().map(|(_, child)| {
                crate::session::native_preparation_scope(&child.workspace.native_resources())
            }))
            .chain(
                state
                    .session
                    .activation
                    .failures()
                    .filter_map(|(_, failed)| failed.resources.native_scope()),
            )
            .collect()
    }
    pub(crate) fn hosts(&self, thread_id: &str) -> bool {
        let state = self.0.state();
        state.session.members.entries.contains_key(thread_id)
            || state.session.is_held(thread_id)
            || state.session.activation.is_failed(thread_id)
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
                .session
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
        let crate::thread_assembler::State { session, host, .. } = &mut *state;
        session.consume_native_activation(
            host.agent_services
                .as_ref()
                .map(|services| &*services.events),
            self.id(),
            thread_id,
        )
    }

    #[cfg(test)]
    pub(crate) fn install_explicit_activation(&self, activation: ThreadActivation) {
        let id = activation.id().to_owned();
        self.0
            .state()
            .session
            .activation
            .begin_publication(&id, activation);
    }

    /// Shared admission order for evaluation, cold activation, user/agent input and close.
    /// Never acquire a lifecycle lock while holding this permit. No model Turn is awaited here.
    pub(crate) async fn agent_operation(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = self
            .0
            .state()
            .session
            .close
            .operation_gates
            .operation_gate(id);
        gate.lock_owned().await
    }

    pub(crate) fn ensure_agent_admission_open(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let state = self.0.state();
        state
            .session
            .close
            .ensure_execution_open(&state.session.members, id)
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
        installation.ensure_pre_assembly()?;
        installation.commit(&assignment);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn test_enter_closing(&self) {
        self.0.enter_closing();
    }

    pub(crate) fn lock_assignment(&self) -> AssignmentGuard<'_> {
        self.0.lock_assignment()
    }

    #[cfg(test)]
    pub(crate) fn test_has_observation(&self) -> bool {
        self.0.state().host.observation.is_some()
    }

    #[cfg(test)]
    pub(crate) fn test_has_child_factory(&self) -> bool {
        self.0.state().host.child_factory.is_some()
    }

    /// Returns only fully assembled owners, never partially initialized resources.
    pub fn thread(&self, id: &str) -> Option<AgentHost> {
        let state = self.0.state();
        state
            .session
            .close
            .native_for_execution(&state.session.members, id)
    }

    /// A resident owner's real state, including an unpublished or retryable closing owner.
    /// Reading this never activates a cold Thread or opens its history.
    pub(crate) fn observed_thread(&self, id: &str) -> Option<AgentHost> {
        self.0.state().session.members.observed_thread(id)
    }

    /// Returns read-only handles for all published or closing owners, including failed shutdowns.
    pub fn observed_threads(&self) -> Vec<(String, AgentHost)> {
        self.0.state().session.members.observed_threads()
    }
}
