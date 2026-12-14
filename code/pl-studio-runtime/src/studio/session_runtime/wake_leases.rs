//! Runtime adapter for generation-owned child wake leases.

use crate::session::SessionRuntime;
use crate::thread_assembler::Registry;
use any_agent::thread::ThreadLifecycle;
use pl_studio_session::wake_gate::ParentWakeGate;
#[cfg(test)]
pub(crate) use pl_studio_session::wake_leases::ChildWakeBinding;
pub(crate) use pl_studio_session::wake_leases::{AcpRunKey, NativeTerminalSettlement};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

pub(super) fn acp_run_key(run: pl_acp::session::RunId) -> AcpRunKey {
    AcpRunKey::new(run.instance, run.sequence)
}

/// RAII owner of one acquisition.
///
/// Dropping it before binding releases only its own token, so an error, cancellation or early
/// return can never disturb another live Turn of the same child.
#[derive(Debug)]
pub(crate) struct ChildWakeGuard {
    pub(super) ticket: Option<any_agent::thread::WakeTicket>,
    registry: Weak<Registry>,
    child_thread_id: String,
    token: u64,
    armed: bool,
}

impl ChildWakeGuard {
    fn detached(child_thread_id: &str) -> Self {
        Self {
            ticket: None,
            registry: Weak::new(),
            child_thread_id: child_thread_id.to_owned(),
            token: 0,
            armed: false,
        }
    }

    /// Attributes this acquisition to the child inbox sequence it delivered.
    pub(crate) fn bind_native_message(mut self, message_sequence: u64) {
        self.armed = false;
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        let released = {
            let mut state = registry.state();
            state.session.child_wake_leases.bind_native(
                &self.child_thread_id,
                self.token,
                message_sequence,
            )
        };
        drop(released);
    }

    /// Attributes this acquisition to the ACP run it dispatched.
    pub(crate) fn bind_acp_run(mut self, run: AcpRunKey) {
        self.armed = false;
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        let released = {
            let mut state = registry.state();
            state
                .session
                .child_wake_leases
                .bind_acp(&self.child_thread_id, self.token, run)
        };
        drop(released);
    }
}

impl Drop for ChildWakeGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        // Lease release notifies the parent Owner, so it always happens after the state mutex is
        // no longer held.
        let released = {
            let mut state = registry.state();
            state
                .session
                .child_wake_leases
                .remove(&self.child_thread_id, self.token)
        };
        drop(released);
    }
}

impl SessionRuntime {
    /// Acquires one wake lease on a live Native parent and tracks it under a unique token.
    pub(crate) fn acquire_child_wake_lease(
        &self,
        parent_thread_id: &str,
        child_thread_id: &str,
    ) -> ChildWakeGuard {
        let parent_thread = {
            let state = self.0.state();
            if state.session.close.closing {
                return ChildWakeGuard::detached(child_thread_id);
            }
            state
                .session
                .members
                .entries
                .get(parent_thread_id)
                .and_then(|entry| match &entry.runtime {
                    crate::session::AgentRuntime::Native(native)
                        if native.thread.snapshot().lifecycle == ThreadLifecycle::Open =>
                    {
                        Some(native.thread.clone())
                    }
                    _ => None,
                })
        };
        let Some(parent_thread) = parent_thread else {
            return ChildWakeGuard::detached(child_thread_id);
        };
        let lease = match parent_thread.acquire_wake_lease(format!("child:{child_thread_id}")) {
            Ok(lease) => lease,
            Err(error) => {
                tracing::warn!(
                    parent = parent_thread_id,
                    child = child_thread_id,
                    %error,
                    "a live Native parent refused a child wake lease"
                );
                return ChildWakeGuard::detached(child_thread_id);
            }
        };
        let ticket = lease.ticket();
        let token = {
            let mut state = self.0.state();
            if state.session.close.closing {
                drop(state);
                drop(lease);
                return ChildWakeGuard::detached(child_thread_id);
            }
            state
                .session
                .child_wake_leases
                .acquire(parent_thread_id, child_thread_id, lease)
        };
        ChildWakeGuard {
            ticket: Some(ticket),
            registry: Arc::downgrade(&self.0),
            child_thread_id: child_thread_id.to_owned(),
            token,
            armed: true,
        }
    }

    /// Settles the Native deliveries covered by one terminal child Turn.
    pub(crate) fn settle_native_child_wake_leases(
        &self,
        child_thread_id: &str,
        settlement: NativeTerminalSettlement,
    ) {
        let released = {
            let mut state = self.0.state();
            state
                .session
                .child_wake_leases
                .settle_native(child_thread_id, settlement)
        };
        drop(released);
    }

    /// Settles the ACP run whose terminal delivery finished.
    pub(crate) fn settle_acp_child_wake_lease(&self, child_thread_id: &str, run: AcpRunKey) {
        let released = {
            let mut state = self.0.state();
            state
                .session
                .child_wake_leases
                .settle_acp(child_thread_id, run)
        };
        drop(released);
    }

    /// Releases every acquisition of a child that ends or is removed from this session.
    pub(crate) fn release_all_child_wake_leases(&self, child_thread_id: &str) {
        let released = {
            let mut state = self.0.state();
            let released = state.session.child_wake_leases.take_all(child_thread_id);
            // A child that leaves can never satisfy an `All` barrier again; leaving it listed would
            // hold every later sibling report without waking the parent.
            forget_gate_child(&mut state.session.parent_wake_gates, child_thread_id);
            released
        };
        drop(released);
    }

    /// Test-only view of the table's outstanding bindings for one child.
    #[cfg(test)]
    pub(crate) fn child_wake_bindings(&self, child_thread_id: &str) -> Vec<ChildWakeBinding> {
        self.0
            .state()
            .session
            .child_wake_leases
            .outstanding(child_thread_id)
    }

    /// Test-only view of the recorded terminal ACP runs for one child.
    #[cfg(test)]
    pub(crate) fn child_wake_recorded_runs(&self, child_thread_id: &str) -> Vec<AcpRunKey> {
        self.0
            .state()
            .session
            .child_wake_leases
            .recorded_runs(child_thread_id)
    }
}

fn forget_gate_child(gates: &mut BTreeMap<String, ParentWakeGate>, child_thread_id: &str) {
    let parents = gates.keys().cloned().collect::<Vec<_>>();
    for parent in parents {
        let broken = gates.get_mut(&parent).is_some_and(|gate| {
            gate.forget_child(child_thread_id);
            gate.is_any()
        });
        if broken {
            gates.remove(&parent);
        }
    }
}
