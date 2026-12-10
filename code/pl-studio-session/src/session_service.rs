//! The synchronous preparation/publication transaction of a Session generation.
//!
//! Runtime hosts the existing registry lock and calls these operations while holding it.
//! Neither this owner nor its reservation/result slots take a second generation lock.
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
    members::{AcpMemberHost, EntryPurpose, EntryRegistry, MemberAdmission, ThreadActivation},
    wake_gate::ParentWakeGate,
    wake_leases::ChildWakeLeases,
};
pub use preparations::{
    ActivationWait, FailedPreparation, NativePreparationHost, Preparation, PreparationSettlement,
    Preparations, PreparedResources, PreparingChild,
};

#[derive(Debug, Default)]
pub struct SessionService {
    pub members: EntryRegistry,
    pub activation: Preparations,
    pub close: MemberAdmission,
    pub dispatch: ReviewDispatcher,
    pub child_wake_leases: ChildWakeLeases,
    pub parent_wake_gates: BTreeMap<String, ParentWakeGate>,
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

impl SessionService {
    pub fn reserve(
        &mut self,
        id: &str,
        parent: Option<&str>,
        resources: impl FnOnce() -> (PreparedResources, CancellationToken),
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
        let (resources, cancellation) = resources();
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

    pub fn release_reservation(&mut self, id: &str, unpublished: bool) {
        self.activation
            .release_reservation(id, unpublished || self.members.entries.contains_key(id));
    }

    pub fn reserve_child(
        &mut self,
        id: &str,
        parent: String,
        cancellation: CancellationToken,
        release: impl FnOnce(&str) + Send + Sync + 'static,
    ) -> ChildReservation {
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
        if self.close.closing {
            return Err(ThreadAssemblyError::Closed);
        }
        let mut report_receiver = false;
        if let Some(entry) = self.members.entries.get(id) {
            let native = entry.native()?;
            if native.parent_id.as_deref() != identity.parent_id()
                || entry.identity != identity.agent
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
        unpublished_child: bool,
    ) -> Result<(), ThreadAssemblyError> {
        if self.close.is_sealed(id)
            || cancellation.is_cancelled()
            || !(self.activation.is_held(id) || unpublished_child)
        {
            return Err(ThreadAssemblyError::Closed);
        }
        Ok(())
    }

    pub fn publish_native_child(
        &mut self,
        id: &str,
        unpublished: bool,
    ) -> Result<(), ThreadAssemblyError> {
        let cancelled = self
            .activation
            .preparing_child(id)
            .is_some_and(|child| child.cancellation.is_cancelled());
        self.close
            .publish_native_child(&mut self.members, id, cancelled, unpublished)
    }

    pub fn require_acp_child_publication(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let cancelled = self
            .activation
            .preparing_child(id)
            .is_some_and(|child| child.cancellation.is_cancelled());
        self.close
            .check_acp_child_publication(&self.members, id, cancelled)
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

    fn preparing_resources(&self, id: &str) -> Option<&PreparedResources> {
        Some(&self.activation.preparation(id)?.resources)
    }

    pub fn native_preparation(
        &self,
        id: &str,
    ) -> Result<&Arc<dyn NativePreparationHost>, ThreadAssemblyError> {
        self.preparing_resources(id)
            .ok_or(ThreadAssemblyError::Closed)?
            .native()
            .ok_or(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp,
            })
    }

    pub fn complete_native_installation(
        &mut self,
        id: &str,
        unpublished_child: bool,
    ) -> Result<bool, ThreadAssemblyError> {
        let ready = !unpublished_child;
        self.close
            .finish_native_installation(&mut self.members, id, ready)?;
        Ok(ready)
    }

    pub fn validate_acp_preparation(
        &self,
        id: &str,
        host: &dyn AcpMemberHost,
    ) -> Result<(), ThreadAssemblyError> {
        if self.close.is_sealed(id) || host.is_cancelled() {
            return Err(ThreadAssemblyError::Closed);
        }
        if !matches!(self.preparing_resources(id),
            Some(PreparedResources::Acp(current)) if std::ptr::addr_eq(Arc::as_ptr(current), host)
        ) {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        Ok(())
    }

    pub fn publish_acp(
        &mut self,
        identity: &AgentThreadIdentity,
        binding: AgentBinding,
        host: Arc<dyn AcpMemberHost>,
    ) -> Result<AgentThreadIdentity, ThreadAssemblyError> {
        self.validate_acp_preparation(identity.thread_id.as_str(), host.as_ref())?;
        self.members.register_acp(identity.clone(), binding, host);
        Ok(identity.clone())
    }

    pub fn cancel_preparations_and_members(&mut self) {
        self.close.closing = true;
        for (_, preparation) in self.activation.preparations() {
            preparation.cancellation.cancel();
        }
        for (_, child) in self.activation.preparing_children() {
            child.cancellation.cancel();
        }
        for entry in self.members.entries.values() {
            entry.cancel();
        }
    }
}

impl SessionService {
    /// The existing table uses this while holding the generation slot through
    /// preflight and commit. Adapter collisions come from the actual host slots.
    pub fn assignment_admission(
        &self,
        host_slots_fit: bool,
    ) -> crate::AssignmentAdmission<ThreadAssemblyError> {
        if self.close.closing {
            return crate::AssignmentAdmission::Skipping;
        }
        match self.require_assignment(host_slots_fit) {
            Ok(()) => crate::AssignmentAdmission::Ready,
            Err(error) => crate::AssignmentAdmission::Rejected(error),
        }
    }

    pub fn require_assignment(&self, host_slots_fit: bool) -> Result<(), ThreadAssemblyError> {
        if self.close.closing
            || !self.members.entries.is_empty()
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
    ) -> (Option<crate::members::AgentInstance>, ThreadAssemblyError) {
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

    pub fn failed_preparation_is_current(&self, id: &str, failed: &Arc<FailedPreparation>) -> bool {
        self.activation
            .failed(id)
            .is_some_and(|current| Arc::ptr_eq(current, failed))
    }

    pub fn acknowledge_failed_preparation(&mut self, id: &str, failed: &Arc<FailedPreparation>) {
        if self.failed_preparation_is_current(id, failed) {
            self.activation.take_failed(id);
        }
    }
}
