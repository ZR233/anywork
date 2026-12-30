//! The synchronous preparation/publication transaction of a Session generation.
//!
//! One transaction owns members, preparations, unpublished children, and close admission.
//! The generation holds its registry lock across these operations; this state takes no
//! additional generation lock.
mod commands;
mod preparations;

use std::{collections::BTreeMap, sync::Arc};

use any_agent::thread::AgentHost;
use pl_studio_protocol::{AgentBackendKind, AgentBinding, AgentThreadIdentity};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    SessionId, ThreadAssemblyError,
    collaboration::ReviewDispatcher,
    directory_state::StudioDirectoryState,
    members::{
        AcpMemberHost, EntryPurpose, EntryRegistry, MemberAdmission, SessionBackends,
        ThreadActivation,
    },
    unpublished_child::UnpublishedChild,
    wake_gate::ParentWakeGate,
    wake_leases::ChildWakeLeases,
};
pub use commands::InterruptTarget;
pub use preparations::{
    ActivationWait, FailedPreparation, NativePreparationHost, Preparation, PreparationSettlement,
    Preparations, PreparedResources, PreparingChild,
};

#[derive(Debug)]
pub struct SessionState<B: SessionBackends> {
    pub members: EntryRegistry<B>,
    pub activation: Preparations<B>,
    pub close: MemberAdmission,
    pub dispatch: ReviewDispatcher,
    pub child_wake_leases: ChildWakeLeases,
    pub parent_wake_gates: BTreeMap<String, ParentWakeGate>,
    unpublished_children: BTreeMap<String, UnpublishedChild<B::NativeCtx>>,
}

impl<B: SessionBackends> Default for SessionState<B> {
    fn default() -> Self {
        Self {
            members: EntryRegistry::default(),
            activation: Preparations::default(),
            close: MemberAdmission::default(),
            dispatch: ReviewDispatcher::default(),
            child_wake_leases: ChildWakeLeases::default(),
            parent_wake_gates: BTreeMap::new(),
            unpublished_children: BTreeMap::new(),
        }
    }
}

type ReleaseReservation = Box<dyn FnOnce(&str) + Send + Sync>;

/// The only continuation of the host's physical factory attempt. Waiters only
/// observe its result; dropping a waiter does not release the reservation.
pub struct Reservation {
    pub id: String,
    release: Option<ReleaseReservation>,
}

impl Reservation {
    fn new(id: &str, release: impl FnOnce(&str) + Send + Sync + 'static) -> Self {
        Self {
            id: id.to_owned(),
            release: Some(Box::new(release)),
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release(&self.id);
        }
    }
}

pub struct ChildReservation {
    reservation: Reservation,
    pub cancellation: CancellationToken,
}

impl std::ops::Deref for ChildReservation {
    type Target = Reservation;

    fn deref(&self) -> &Reservation {
        &self.reservation
    }
}

pub enum NativeActivationAdmission {
    Existing(AgentHost),
    RetireReportReceiver,
    Join(ActivationWait),
    AwaitRegistration,
    Reserve,
}

/// The sender travels with the admitted factory task. It publishes only after
/// the preparation has been released or retained as a failed owner.
pub struct ActivationReceipt(watch::Sender<Option<preparations::ActivationOutcome>>);

impl ActivationReceipt {
    pub fn finish(self, reservation: Reservation, outcome: Result<AgentHost, ThreadAssemblyError>) {
        drop(reservation);
        self.0.send_replace(Some(outcome.map_err(Arc::new)));
    }
}

pub async fn await_activation(
    mut result: ActivationWait,
) -> Result<AgentHost, ThreadAssemblyError> {
    loop {
        if let Some(outcome) = result.borrow_and_update().clone() {
            return outcome.map_err(ThreadAssemblyError::ActivationFailed);
        }
        result
            .changed()
            .await
            .map_err(|_| ThreadAssemblyError::Closed)?;
    }
}

impl<B: SessionBackends> SessionState<B> {
    pub fn reserve(
        &mut self,
        id: &str,
        parent: Option<&str>,
        resources: impl FnOnce(
            Option<&UnpublishedChild<B::NativeCtx>>,
        ) -> (PreparedResources<B>, CancellationToken),
        release: impl FnOnce(&str) + Send + Sync + 'static,
    ) -> Result<Reservation, ThreadAssemblyError> {
        if id.is_empty() || parent.is_some_and(|parent| parent.is_empty() || parent == id) {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        self.close.check_reservation(
            &self.members,
            id,
            parent,
            self.activation.is_failed(id),
            self.activation.is_creating(id),
            |parent| {
                self.activation
                    .preparation(parent)
                    .and_then(|entry| entry.parent_id.as_deref())
            },
        )?;
        let (resources, cancellation) = resources(self.unpublished_child(id));
        self.activation.reserve(
            id,
            Preparation {
                resources,
                identity: None,
                settlement: None,
                parent_id: parent.map(str::to_owned),
                cancellation,
                result: None,
            },
        );
        Ok(Reservation::new(id, release))
    }

    pub fn release_reservation(&mut self, id: &str) {
        // The unpublished workspace owns Native preparation resources, not the ACP driver.
        // A failed ACP close must remain joinable even while the workspace is still private.
        let retained_owner = self.members.contains_thread(id)
            || (self.is_unpublished_child(id)
                && matches!(
                    self.preparing_resources(id),
                    Some(PreparedResources::Native(_))
                ));
        self.activation.release_reservation(id, retained_owner);
    }

    /// The physical child owner is retained from admission through publication or cleanup.
    pub fn unpublished_child(&self, id: &str) -> Option<&UnpublishedChild<B::NativeCtx>> {
        self.unpublished_children.get(id)
    }

    pub fn unpublished_children(
        &self,
    ) -> impl Iterator<Item = (&String, &UnpublishedChild<B::NativeCtx>)> {
        self.unpublished_children.iter()
    }

    pub fn is_unpublished_child(&self, id: &str) -> bool {
        self.unpublished_children.contains_key(id)
    }

    /// Retire after private cleanup or after a late ACP directory association takes ownership.
    /// Return the resource owner to let the caller drop it outside the registry lock.
    pub fn retire_unpublished_child(&mut self, id: &str) -> Option<UnpublishedChild<B::NativeCtx>> {
        self.unpublished_children.remove(id)
    }

    #[cfg(feature = "test-support")]
    pub fn insert_unpublished_child_for_test(
        &mut self,
        id: String,
        owner: UnpublishedChild<B::NativeCtx>,
    ) {
        self.unpublished_children.insert(id, owner);
    }

    pub fn is_held(&self, id: &str) -> bool {
        self.activation.is_held(id) || self.is_unpublished_child(id)
    }

    pub fn is_admitted(&self, id: &str) -> bool {
        self.activation.is_admitted(id) || self.is_unpublished_child(id)
    }

    pub fn require_child_caller(
        &self,
        context: &pl_tool::collaboration::control::AgentCallContext,
    ) -> Result<String, ThreadAssemblyError> {
        let caller = self
            .members
            .thread_of(&context.caller)
            .ok_or(ThreadAssemblyError::Closed)?;
        if self.close.is_sealed(caller) || context.cancellation.is_cancelled() {
            return Err(ThreadAssemblyError::Closed);
        }
        let parent = self
            .members
            .get(caller)
            .filter(|entry| entry.is_open())
            .ok_or_else(|| ThreadAssemblyError::Identity(caller.to_owned()))?;
        if parent.identity().parent_agent_id.is_some() {
            return Err(ThreadAssemblyError::ChildDepth);
        }
        Ok(caller.to_owned())
    }

    pub fn require_child_capacity(&self, caller: &str) -> Result<(), ThreadAssemblyError> {
        const MAX_TREE_THREADS: usize = 16;
        let mut occupied = std::collections::BTreeSet::from([caller]);
        occupied.extend(
            self.members
                .iter()
                .filter(|(_, entry)| self.members.membership_parent(entry) == Some(caller))
                .map(|(id, _)| id),
        );
        occupied.extend(
            self.activation
                .preparations()
                .filter(|(_, preparation)| preparation.parent_id.as_deref() == Some(caller))
                .map(|(id, _)| id.as_str()),
        );
        occupied.extend(
            self.activation
                .preparing_children()
                .filter(|(_, preparing)| preparing.parent == caller)
                .map(|(id, _)| id.as_str()),
        );
        occupied.extend(
            self.unpublished_children()
                .filter(|(_, child)| child.parent == caller)
                .map(|(id, _)| id.as_str()),
        );
        if occupied.len() >= MAX_TREE_THREADS {
            return Err(ThreadAssemblyError::ChildCapacity(MAX_TREE_THREADS));
        }
        Ok(())
    }

    pub fn reserve_child(
        &mut self,
        id: &str,
        parent: String,
        cancellation: CancellationToken,
        owner: UnpublishedChild<B::NativeCtx>,
        release: impl FnOnce(&str) + Send + Sync + 'static,
    ) -> ChildReservation {
        self.unpublished_children.insert(id.to_owned(), owner);
        self.activation.admit_child(
            id,
            PreparingChild {
                parent,
                cancellation: cancellation.clone(),
            },
        );
        ChildReservation {
            reservation: Reservation::new(id, release),
            cancellation,
        }
    }

    pub fn release_child_reservation(&mut self, id: &str) {
        self.activation.take_child(id);
    }

    pub fn native_activation(
        &self,
        identity: &ThreadActivation,
    ) -> Result<NativeActivationAdmission, ThreadAssemblyError> {
        use NativeActivationAdmission::*;
        let id = identity.id();
        if self.close.execution_is_sealed() {
            return Err(ThreadAssemblyError::Closed);
        }
        let mut report_receiver = false;
        if let Some(entry) = self.members.get(id) {
            let native = entry.native()?;
            if native.parent_id.as_deref() != identity.parent_id()
                || *entry.identity() != identity.agent
                || entry.binding != identity.binding
            {
                return Err(ThreadAssemblyError::Identity(id.into()));
            }
            report_receiver = native.purpose == EntryPurpose::ReportReceiver;
            if !report_receiver {
                if native.is_executable() {
                    return Ok(Existing(native.thread.clone()));
                }
                if !self.activation.is_creating(id) {
                    return Err(ThreadAssemblyError::Unpublished(id.into()));
                }
            }
        }
        let admission = match self.activation.preparation(id) {
            Some(preparation) if preparation.parent_id.as_deref() == identity.parent_id() => {
                preparation.result.clone().map_or(AwaitRegistration, Join)
            }
            Some(_) => return Err(ThreadAssemblyError::Identity(id.into())),
            None => Reserve,
        };
        Ok(if report_receiver {
            RetireReportReceiver
        } else {
            admission
        })
    }

    pub fn start_activation(
        &mut self,
        id: &str,
    ) -> Result<(ActivationReceipt, ActivationWait, CancellationToken), ThreadAssemblyError> {
        let (publication, result) = watch::channel(None);
        let preparation = self
            .activation
            .preparation_mut(id)
            .ok_or(ThreadAssemblyError::Closed)?;
        preparation.result = Some(result.clone());
        Ok((
            ActivationReceipt(publication),
            result,
            preparation.cancellation.clone(),
        ))
    }

    pub fn retain_activation_rollback(
        &mut self,
        id: &str,
        settlement: PreparationSettlement,
    ) -> CancellationToken {
        let preparation = self
            .activation
            .preparation_mut(id)
            .expect("settlement retains its original preparation");
        preparation.settlement = Some(settlement);
        preparation.cancellation.clone()
    }

    pub fn finish_activation_rollback(
        &mut self,
        id: &str,
        setup: ThreadAssemblyError,
        settled: Result<(), ThreadAssemblyError>,
    ) -> ThreadAssemblyError {
        match settled {
            Ok(()) => {
                self.activation
                    .preparation_mut(id)
                    .expect("settlement retains its original preparation")
                    .settlement = None;
                setup
            }
            Err(cleanup) => ThreadAssemblyError::Cleanup {
                id: id.to_owned(),
                setup: Box::new(setup),
                cleanup: Box::new(cleanup),
            },
        }
    }

    pub fn require_workspace_binding(
        &self,
        id: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), ThreadAssemblyError> {
        if self.close.publication_blocked(id) || cancellation.is_cancelled() || !self.is_held(id) {
            return Err(ThreadAssemblyError::Closed);
        }
        Ok(())
    }

    pub fn publish_native_child(
        &mut self,
        id: &str,
    ) -> Result<Option<UnpublishedChild<B::NativeCtx>>, ThreadAssemblyError> {
        let cancelled = self
            .activation
            .preparing_child(id)
            .is_some_and(|child| child.cancellation.is_cancelled());
        let unpublished = self.is_unpublished_child(id);
        self.close
            .publish_native_child(&mut self.members, id, cancelled, unpublished)?;
        Ok(self.unpublished_children.remove(id))
    }

    pub fn consume_native_activation(
        &mut self,
        directory: Option<&StudioDirectoryState>,
        session: &SessionId,
        thread_id: &str,
    ) -> Result<ThreadActivation, ThreadAssemblyError> {
        let explicit = self.activation.end_publication(thread_id);
        ThreadActivation::resolve_native(explicit, directory, session, thread_id)
    }

    fn preparing_resources(&self, id: &str) -> Option<&PreparedResources<B>> {
        Some(&self.activation.preparation(id)?.resources)
    }

    pub fn native_preparation(&self, id: &str) -> Result<&Arc<B::NativeCtx>, ThreadAssemblyError> {
        self.preparing_resources(id)
            .ok_or(ThreadAssemblyError::Closed)?
            .native()
            .ok_or(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp,
            })
    }

    pub fn complete_native_installation(&mut self, id: &str) -> Result<bool, ThreadAssemblyError> {
        let ready = !self.is_unpublished_child(id);
        self.close
            .finish_native_installation(&mut self.members, id, ready)?;
        Ok(ready)
    }

    pub fn validate_acp_preparation(
        &self,
        id: &str,
        host: &B::AcpThread,
    ) -> Result<(), ThreadAssemblyError> {
        if self.close.publication_blocked(id) || host.is_cancelled() {
            return Err(ThreadAssemblyError::Closed);
        }
        if !matches!(self.preparing_resources(id),
            Some(PreparedResources::Acp(current)) if std::ptr::eq(Arc::as_ptr(current), host)
        ) {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        Ok(())
    }

    /// Commit the physical member and transfer its private workspace in one transaction.
    /// A root or cold activation cannot consume a new child's reservation.
    pub fn publish_acp(
        &mut self,
        identity: &AgentThreadIdentity,
        binding: AgentBinding,
        host: Arc<B::AcpThread>,
        new_child: bool,
    ) -> Result<Option<UnpublishedChild<B::NativeCtx>>, ThreadAssemblyError> {
        let id = identity.thread_id.as_str();
        self.validate_acp_preparation(id, host.as_ref())?;
        let preparation = self
            .activation
            .preparation(id)
            .filter(|entry| entry.identity.as_ref() == Some(identity))
            .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?;
        if let Some(parent) = preparation.parent_id.as_deref()
            && self.close.publication_blocked(parent)
        {
            return Err(ThreadAssemblyError::Closed);
        }
        match (
            new_child,
            self.activation.preparing_child(id),
            self.unpublished_child(id),
        ) {
            (true, Some(child), Some(workspace))
                if child.parent == workspace.parent
                    && preparation.parent_id.as_ref() == Some(&child.parent)
                    && identity.parent_agent_id.as_ref().is_some_and(|agent| {
                        self.members.thread_of(agent) == Some(child.parent.as_str())
                    }) =>
            {
                if child.cancellation.is_cancelled() {
                    return Err(ThreadAssemblyError::Closed);
                }
            }
            (false, None, None) => {}
            _ => return Err(ThreadAssemblyError::Identity(id.into())),
        }
        self.members
            .register_acp(identity.clone(), binding, host)
            .map_err(|boxed| boxed.1)?;
        Ok(self.unpublished_children.remove(id))
    }

    pub fn seal_execution(&mut self) {
        self.close.execution_sealed = true;
        for entry in self.members.values() {
            if let Ok(native) = entry.native() {
                native.thread.seal_execution_admission();
            }
        }
    }

    pub fn retain_directory_identity(
        &mut self,
        session: &SessionId,
        identity: &AgentThreadIdentity,
    ) -> Result<(), ThreadAssemblyError> {
        self.close
            .retain_directory_identity(&mut self.members, session, identity)
    }

    pub fn cancel_preparations_and_members(&mut self) {
        self.close.closing = true;
        for (_, preparation) in self.activation.preparations() {
            preparation.cancellation.cancel();
        }
        for (_, child) in self.activation.preparing_children() {
            child.cancellation.cancel();
        }
        for entry in self.members.values() {
            entry.cancel();
        }
    }
}

impl<B: SessionBackends> SessionState<B> {
    /// The existing table uses this while holding the generation slot through
    /// preflight and commit. Adapter collisions come from the actual host slots.
    pub fn assignment_admission(&self, host_slots_fit: bool) -> crate::AssignmentAdmission {
        if self.close.execution_is_sealed() {
            return crate::AssignmentAdmission::Skipping;
        }
        match self.require_assignment(host_slots_fit) {
            Ok(()) => crate::AssignmentAdmission::Ready,
            Err(error) => crate::AssignmentAdmission::Rejected(error),
        }
    }

    pub fn require_assignment(&self, host_slots_fit: bool) -> Result<(), ThreadAssemblyError> {
        if self.close.execution_is_sealed()
            || !self.members.is_empty()
            || self.activation.has_root_preparations()
            || !host_slots_fit
        {
            return Err(ThreadAssemblyError::Closed);
        }
        Ok(())
    }

    /// A failed installation only releases its member after the original storage and
    /// physical cleanup ACK. If cleanup failed, retain the same member and both errors.
    pub fn rollback_native_installation(
        &mut self,
        id: String,
        setup: ThreadAssemblyError,
        cleanup: Result<(), ThreadAssemblyError>,
    ) -> (
        Option<crate::members::AgentInstance<B>>,
        ThreadAssemblyError,
    ) {
        match cleanup {
            Ok(()) => (self.members.remove_entry(&id), setup),
            Err(cleanup) => (
                None,
                ThreadAssemblyError::Cleanup {
                    id,
                    setup: Box::new(setup),
                    cleanup: Box::new(cleanup),
                },
            ),
        }
    }

    pub fn failed_preparation_is_current(
        &self,
        id: &str,
        failed: &Arc<FailedPreparation<B>>,
    ) -> bool {
        self.activation
            .failed(id)
            .is_some_and(|current| Arc::ptr_eq(current, failed))
    }

    pub fn acknowledge_failed_preparation(&mut self, id: &str, failed: &Arc<FailedPreparation<B>>) {
        if self.failed_preparation_is_current(id, failed) {
            self.activation.take_failed(id);
        }
    }
}

/// Synchronous cancellation signals captured by the closing cut, delivered after the lock releases.
pub struct ShutdownSignals<N: NativePreparationHost> {
    preparing: Vec<CancellationToken>,
    executing: Vec<AgentHost>,
    resources: Vec<Arc<N>>,
}
impl<N: NativePreparationHost> ShutdownSignals<N> {
    pub fn cancel(self) {
        for cancellation in self.preparing {
            cancellation.cancel();
        }
        for thread in self.executing {
            thread.request_shutdown();
        }
        for resources in self.resources {
            resources.cancel_tool_producers();
        }
    }
}

impl<B: SessionBackends> SessionState<B> {
    pub fn prepare_shutdown(&mut self) -> ShutdownSignals<B::NativeCtx> {
        self.close.closing = true;
        for (_, preparation) in self.activation.preparations() {
            preparation.resources.cancel();
        }
        for (_, failed) in self.activation.failures() {
            failed.resources.cancel();
        }
        let preparing = self
            .activation
            .preparing_children()
            .map(|(_, child)| child.cancellation.clone())
            .chain(
                self.activation
                    .preparations()
                    .map(|(_, preparation)| preparation.cancellation.clone()),
            )
            .collect::<Vec<_>>();
        for entry in self.members.values() {
            if let crate::members::AgentRuntime::Acp(acp) = &entry.runtime {
                acp.cancel();
            }
        }
        let executing = self
            .members
            .native_values_mut()
            .map(|native| {
                native.ready = false;
                native.thread.clone()
            })
            .collect::<Vec<_>>();
        let resources = self
            .members
            .values()
            .filter_map(|entry| {
                let native = entry.native().ok()?;
                Some(native.attachment.resources.clone())
            })
            .chain(
                self.activation
                    .preparations()
                    .filter_map(|(_, preparation)| preparation.resources.native().cloned()),
            )
            .chain(
                self.unpublished_children()
                    .map(|(_, child)| child.workspace.native_resources()),
            )
            .chain(
                self.activation
                    .failures()
                    .filter_map(|(_, failed)| failed.resources.native().cloned()),
            )
            .collect::<Vec<_>>();
        ShutdownSignals {
            preparing,
            executing,
            resources,
        }
    }
}
