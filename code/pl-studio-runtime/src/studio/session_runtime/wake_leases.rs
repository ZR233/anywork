//! Typed child wake leases owned by one session generation.
//!
//! A Native parent Turn stays parked while a lease it issued to a child is alive. One child can
//! have several live Turns at once (a terminal report settles one delivery while the next
//! `send_message` is already in flight), so the table tracks every acquisition separately instead
//! of keying one lease per child. Each acquisition has a unique token, and only its own owner can
//! release it: a cancelled or failed delivery drops exactly that token, never another Turn's lease.
use super::wake_gate::ParentWakeGate;
use crate::session::SessionRuntime;
use crate::thread_assembler::Registry;
use any_agent::thread::{ThreadLifecycle, WakeLease};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

/// Stable identity of one ACP run: the SDK instance and its sequence inside that instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct AcpRunKey {
    pub(crate) instance: u64,
    pub(crate) sequence: u64,
}

impl AcpRunKey {
    pub(crate) fn new(instance: u64, sequence: u64) -> Self {
        Self { instance, sequence }
    }
}

impl From<pl_acp::session::RunId> for AcpRunKey {
    fn from(run: pl_acp::session::RunId) -> Self {
        Self::new(run.instance, run.sequence)
    }
}

/// Which child Turn one acquisition is expected to settle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildWakeBinding {
    /// Dispatch or delivery is still in progress. A concurrent terminal state of an older Turn
    /// must never release this acquisition.
    InFlight,
    /// Delivered as message `message_sequence` in the child inbox.
    NativeMessage { message_sequence: u64 },
    /// Sent as ACP run `run`.
    AcpRun(AcpRunKey),
}

/// What one terminal Native fact settles for its child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeTerminalSettlement {
    /// The ending Turn owned every child inbox message up to this sequence: the messages it
    /// delivered to its own context, or - when it ended before delivering - the trigger it was
    /// started for. A settled sequence is monotonic, so a replayed bind self-releases.
    Through(u64),
    /// Clear what this child holds right now without claiming any sequence.
    ///
    /// A replayed review decision has no live Turn cut, so it may release the leases it still sees
    /// but must never move the settlement watermark: doing so would silently swallow a later bind.
    DrainExisting,
}

impl NativeTerminalSettlement {
    /// No Turn settled yet; a batch without a terminal report settles nothing.
    pub(crate) fn none() -> Self {
        Self::new(0)
    }

    pub(crate) fn new(settled_message_sequence: u64) -> Self {
        Self::Through(settled_message_sequence)
    }
}

#[derive(Debug)]
pub(crate) struct ChildWakeEntry {
    token: u64,
    #[allow(dead_code)] // Retained as the lease's attribution for diagnostics.
    parent_thread_id: String,
    binding: ChildWakeBinding,
    /// Owned for its `Drop` effect: releasing it is what ends the parent's suspension.
    #[allow(dead_code)]
    lease: WakeLease,
}

#[derive(Debug, Default)]
struct ChildWakeChild {
    /// Terminal runs whose whole delivery finished before their own bind arrived. Also releases a
    /// late bind, and prevents an unrelated late settlement from releasing a newer run.
    acp_delivered_runs: BTreeSet<AcpRunKey>,
    entries: Vec<ChildWakeEntry>,
}

/// Every wake lease this generation issued to a child, grouped by child identity.
#[derive(Debug, Default)]
pub(crate) struct ChildWakeLeases {
    next_token: u64,
    /// Highest Native sequence already settled per child.
    ///
    /// It outlives the child's active entries on purpose: an idempotent replay of an already
    /// consumed message must still release the bind it acquires, so draining the last entry may
    /// never reset this fact. It is removed only when the child leaves the session.
    native_settled_through: BTreeMap<String, u64>,
    children: BTreeMap<String, ChildWakeChild>,
}

impl ChildWakeLeases {
    /// Registers one acquisition and returns its unique token.
    pub(crate) fn acquire(
        &mut self,
        parent_thread_id: &str,
        child_thread_id: &str,
        lease: WakeLease,
    ) -> u64 {
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1);
        self.children
            .entry(child_thread_id.to_owned())
            .or_default()
            .entries
            .push(ChildWakeEntry {
                token,
                parent_thread_id: parent_thread_id.to_owned(),
                binding: ChildWakeBinding::InFlight,
                lease,
            });
        token
    }

    /// Binds an acquisition to the child inbox sequence it delivered.
    ///
    /// A sequence already covered by a settled terminal Turn releases the acquisition immediately:
    /// the very fast child completed before its delivery was attributed, and no later Turn owes it.
    pub(crate) fn bind_native(
        &mut self,
        child_thread_id: &str,
        token: u64,
        message_sequence: u64,
    ) -> Vec<ChildWakeEntry> {
        if message_sequence <= self.settled_through(child_thread_id) {
            return self.remove(child_thread_id, token);
        }
        {
            let Some(child) = self.children.get_mut(child_thread_id) else {
                return Vec::new();
            };
            if let Some(entry) = child.entries.iter_mut().find(|entry| entry.token == token) {
                entry.binding = ChildWakeBinding::NativeMessage { message_sequence };
            }
        }
        self.clear_recorded_runs_without_in_flight(child_thread_id);
        Vec::new()
    }

    /// Binds an acquisition to the ACP run it dispatched.
    ///
    /// A run whose terminal callback already ran releases the acquisition immediately.
    pub(crate) fn bind_acp(
        &mut self,
        child_thread_id: &str,
        token: u64,
        run: AcpRunKey,
    ) -> Vec<ChildWakeEntry> {
        let Some(child) = self.children.get_mut(child_thread_id) else {
            return Vec::new();
        };
        if child.acp_delivered_runs.remove(&run) {
            return self.remove(child_thread_id, token);
        }
        if let Some(entry) = child.entries.iter_mut().find(|entry| entry.token == token) {
            entry.binding = ChildWakeBinding::AcpRun(run);
        }
        self.clear_recorded_runs_without_in_flight(child_thread_id);
        Vec::new()
    }

    /// Releases one acquisition by its own token.
    pub(crate) fn remove(&mut self, child_thread_id: &str, token: u64) -> Vec<ChildWakeEntry> {
        let Some(child) = self.children.get_mut(child_thread_id) else {
            return Vec::new();
        };
        let mut released = Vec::new();
        let mut kept = Vec::with_capacity(child.entries.len());
        for entry in child.entries.drain(..) {
            if entry.token == token {
                released.push(entry);
            } else {
                kept.push(entry);
            }
        }
        child.entries = kept;
        self.clear_recorded_runs_without_in_flight(child_thread_id);
        self.prune(child_thread_id);
        released
    }

    /// Releases exactly the Native deliveries the ending Turn covered.
    pub(crate) fn settle_native(
        &mut self,
        child_thread_id: &str,
        settlement: NativeTerminalSettlement,
    ) -> Vec<ChildWakeEntry> {
        let through = match settlement {
            NativeTerminalSettlement::Through(0) => {
                // A fact that owns no sequence settles nothing and moves no watermark.
                return Vec::new();
            }
            NativeTerminalSettlement::Through(through) => {
                let watermark = self
                    .native_settled_through
                    .entry(child_thread_id.to_owned())
                    .or_insert(0);
                *watermark = (*watermark).max(through);
                *watermark
            }
            NativeTerminalSettlement::DrainExisting => {
                let released = match self.children.get_mut(child_thread_id) {
                    Some(child) => std::mem::take(&mut child.entries),
                    None => Vec::new(),
                };
                self.prune(child_thread_id);
                return released;
            }
        };
        let released = {
            let Some(child) = self.children.get_mut(child_thread_id) else {
                return Vec::new();
            };
            let mut released = Vec::new();
            let mut kept = Vec::with_capacity(child.entries.len());
            for entry in child.entries.drain(..) {
                match entry.binding {
                    ChildWakeBinding::NativeMessage { message_sequence }
                        if message_sequence <= through =>
                    {
                        released.push(entry);
                    }
                    _ => kept.push(entry),
                }
            }
            child.entries = kept;
            released
        };
        self.clear_recorded_runs_without_in_flight(child_thread_id);
        self.prune(child_thread_id);
        released
    }

    /// Releases the ACP run whose terminal delivery finished, and only that run.
    pub(crate) fn settle_acp(
        &mut self,
        child_thread_id: &str,
        run: AcpRunKey,
    ) -> Vec<ChildWakeEntry> {
        let Some(child) = self.children.get_mut(child_thread_id) else {
            return Vec::new();
        };
        let mut released = Vec::new();
        let mut kept = Vec::with_capacity(child.entries.len());
        for entry in child.entries.drain(..) {
            match entry.binding {
                ChildWakeBinding::AcpRun(current) if current == run => released.push(entry),
                _ => kept.push(entry),
            }
        }
        child.entries = kept;
        let unmatched = released.is_empty();
        if unmatched {
            let child = self
                .children
                .get_mut(child_thread_id)
                .expect("the settled child was just updated");
            if child
                .entries
                .iter()
                .any(|entry| entry.binding == ChildWakeBinding::InFlight)
            {
                // The run finished before its own dispatch was attributed; that pending bind is
                // the only consumer of this record.
                child.acp_delivered_runs.insert(run);
            }
        }
        self.clear_recorded_runs_without_in_flight(child_thread_id);
        self.prune(child_thread_id);
        released
    }

    /// Drops recorded ACP runs once this child has no unattributed dispatch left.
    ///
    /// A record only exists to release the bind that is still `InFlight`; once none is left no
    /// later bind can consume it, so keeping it would grow with the session for nothing.
    fn clear_recorded_runs_without_in_flight(&mut self, child_thread_id: &str) {
        if let Some(child) = self.children.get_mut(child_thread_id)
            && !child
                .entries
                .iter()
                .any(|entry| entry.binding == ChildWakeBinding::InFlight)
        {
            child.acp_delivered_runs.clear();
        }
    }

    /// Highest Native sequence already settled for this child.
    fn settled_through(&self, child_thread_id: &str) -> u64 {
        self.native_settled_through
            .get(child_thread_id)
            .copied()
            .unwrap_or(0)
    }

    /// Whether this child owns any tracked acquisition right now.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn tracks(&self, child_thread_id: &str) -> bool {
        self.children.contains_key(child_thread_id)
    }

    /// Takes every acquisition of a child that is leaving the session.
    pub(crate) fn take_all(&mut self, child_thread_id: &str) -> Vec<ChildWakeEntry> {
        self.native_settled_through.remove(child_thread_id);
        let Some(child) = self.children.remove(child_thread_id) else {
            return Vec::new();
        };
        child.entries
    }

    /// Terminal runs recorded in anticipation of their own bind; test observation.
    #[cfg(test)]
    pub(crate) fn recorded_runs(&self, child_thread_id: &str) -> Vec<AcpRunKey> {
        self.children
            .get(child_thread_id)
            .map(|child| child.acp_delivered_runs.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Outstanding acquisitions of one child; test observation of the table's own state.
    #[cfg(test)]
    pub(crate) fn outstanding(&self, child_thread_id: &str) -> Vec<ChildWakeBinding> {
        self.children
            .get(child_thread_id)
            .map(|child| child.entries.iter().map(|entry| entry.binding).collect())
            .unwrap_or_default()
    }

    fn prune(&mut self, child_thread_id: &str) {
        if self
            .children
            .get(child_thread_id)
            .is_some_and(|child| child.entries.is_empty() && child.acp_delivered_runs.is_empty())
        {
            self.children.remove(child_thread_id);
        }
    }
}

/// RAII owner of one acquisition.
///
/// Dropping it before binding releases only its own token, so an error, cancellation or early
/// return can never disturb another live Turn of the same child.
#[derive(Debug)]
pub(crate) struct ChildWakeGuard {
    registry: Weak<Registry>,
    child_thread_id: String,
    token: u64,
    armed: bool,
}

impl ChildWakeGuard {
    fn detached(child_thread_id: &str) -> Self {
        Self {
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
            state
                .child_wake_leases
                .bind_native(&self.child_thread_id, self.token, message_sequence)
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
            if state.close.closing {
                return ChildWakeGuard::detached(child_thread_id);
            }
            state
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
        let token = {
            let mut state = self.0.state();
            if state.close.closing {
                drop(state);
                drop(lease);
                return ChildWakeGuard::detached(child_thread_id);
            }
            state
                .child_wake_leases
                .acquire(parent_thread_id, child_thread_id, lease)
        };
        ChildWakeGuard {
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
                .child_wake_leases
                .settle_native(child_thread_id, settlement)
        };
        drop(released);
    }

    /// Settles the ACP run whose terminal delivery finished.
    pub(crate) fn settle_acp_child_wake_lease(&self, child_thread_id: &str, run: AcpRunKey) {
        let released = {
            let mut state = self.0.state();
            state.child_wake_leases.settle_acp(child_thread_id, run)
        };
        drop(released);
    }

    /// Releases every acquisition of a child that ends or is removed from this session.
    pub(crate) fn release_all_child_wake_leases(&self, child_thread_id: &str) {
        let released = {
            let mut state = self.0.state();
            let released = state.child_wake_leases.take_all(child_thread_id);
            // A child that leaves can never satisfy an `All` barrier again; leaving it listed would
            // hold every later sibling report without waking the parent.
            forget_gate_child(&mut state.parent_wake_gates, child_thread_id);
            released
        };
        drop(released);
    }

    /// Test-only view of the table's outstanding bindings for one child.
    #[cfg(test)]
    pub(crate) fn child_wake_bindings(&self, child_thread_id: &str) -> Vec<ChildWakeBinding> {
        self.0
            .state()
            .child_wake_leases
            .outstanding(child_thread_id)
    }

    /// Test-only view of the recorded terminal ACP runs for one child.
    #[cfg(test)]
    pub(crate) fn child_wake_recorded_runs(&self, child_thread_id: &str) -> Vec<AcpRunKey> {
        self.0
            .state()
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
