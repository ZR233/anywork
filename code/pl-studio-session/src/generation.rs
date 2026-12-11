//! The one registry and retained close task of a Session generation.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use any_agent::thread::AgentHost;
use futures::{FutureExt, future::BoxFuture};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{
    AssignmentAdmission, AssignmentSlot, CloseAdmission, CloseLife, SessionId, SessionPhase,
    ThreadAssemblyError,
    close_storage::{NativeStorageAttachment, StorageAttachment},
    members::ThreadActivation,
    session_state::{
        NativeActivationAdmission, NativePreparationHost, PreparationSettlement, PreparedResources,
        Reservation, SessionState, await_activation,
    },
    shutdown::{ShutdownResources, close_generation},
    unpublished_child::UnpublishedChild,
};

pub type SessionCloseReport = Arc<Vec<(String, Arc<ThreadAssemblyError>)>>;

/// The registry owns the actual generation data and retains only the host's prepared
/// installation slots alongside it. Installing them never calls an I/O or lifecycle hook.
#[derive(Debug)]
pub struct GenerationState<H> {
    pub session: SessionState,
    pub storage_attachment: Arc<dyn StorageAttachment>,
    pub host: H,
}

/// Physical bindings and observation wiring prepared by the host. The Session
/// guard checks lifecycle and membership before permitting any installation.
pub trait HostAssignment<A> {
    fn fits(&self, assignment: &A) -> bool;
    fn install(&mut self, assignment: &A);
}

pub struct AssignmentGuard<'a, H>(MutexGuard<'a, GenerationState<H>>);

impl<H> AssignmentGuard<'_, H> {
    #[doc(hidden)]
    pub fn ensure_pre_assembly(&self) -> Result<(), ThreadAssemblyError> {
        self.0.session.require_assignment(true)
    }
}

impl<A, H: HostAssignment<A>> AssignmentSlot<A, ThreadAssemblyError> for AssignmentGuard<'_, H> {
    fn admission(&mut self, assignment: &A) -> AssignmentAdmission<ThreadAssemblyError> {
        self.0
            .session
            .assignment_admission(self.0.host.fits(assignment))
    }

    fn accepts(&mut self, assignment: &A) -> Result<(), ThreadAssemblyError> {
        self.0
            .session
            .require_assignment(self.0.host.fits(assignment))
    }

    fn commit(&mut self, assignment: &A) {
        self.0.host.install(assignment);
    }
}

/// Owns one session identity, its single member/activation transaction lock, and its single
/// shared close completion. None of these can be recreated by a suspended waiter or an observer.
#[derive(Debug)]
pub struct GenerationRegistry<H> {
    id: SessionId,
    state: Mutex<GenerationState<H>>,
    pub changed: Notify,
    life: Mutex<CloseLife<SessionCloseReport>>,
}

impl<H> GenerationRegistry<H> {
    pub fn open(id: SessionId) -> Self
    where
        H: Default,
    {
        Self {
            id,
            state: Mutex::new(GenerationState {
                session: SessionState::default(),
                storage_attachment: Arc::new(NativeStorageAttachment),
                host: H::default(),
            }),
            changed: Notify::new(),
            life: Mutex::new(CloseLife::open()),
        }
    }

    pub fn id(&self) -> &SessionId {
        &self.id
    }

    pub fn state(&self) -> MutexGuard<'_, GenerationState<H>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn lock_assignment(&self) -> AssignmentGuard<'_, H> {
        AssignmentGuard(self.state())
    }

    fn life(&self) -> MutexGuard<'_, CloseLife<SessionCloseReport>> {
        self.life.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn phase(&self) -> SessionPhase {
        self.life().phase()
    }

    #[doc(hidden)]
    pub fn enter_closing(&self) {
        self.life().enter_closing();
    }
}

impl<H> GenerationRegistry<H> {
    /// Admit or join the real generation close. A cancelled observer leaves the task and
    /// original report with this registry; a completed failure permits another attempt.
    pub async fn close_session(
        self: &Arc<Self>,
        resources: impl ShutdownResources<Error = ThreadAssemblyError> + Send + Sync + 'static,
    ) -> SessionCloseReport
    where
        H: Send + 'static,
    {
        let completion = {
            let mut life = self.life();
            match life.admit() {
                CloseAdmission::Running(completion) => completion,
                CloseAdmission::Closed(report) => return report,
                CloseAdmission::Start => {
                    self.state().session.seal_execution();
                    let owner = Arc::clone(self);
                    let task = tokio::spawn(async move {
                        let report: SessionCloseReport = Arc::new(
                            close_generation(&resources)
                                .await
                                .into_iter()
                                .map(|(id, error)| (id, Arc::new(error)))
                                .collect(),
                        );
                        // Publish normal terminal state even if every waiter left.
                        owner.life().publish(report.clone(), report.is_empty());
                        report
                    });
                    let registry = Arc::downgrade(self);
                    let id = self.id.as_str().to_owned();
                    let completion = async move {
                        let report = match task.await {
                            Ok(report) => report,
                            Err(source) => Arc::new(vec![(
                                id,
                                Arc::new(ThreadAssemblyError::Resource {
                                    operation: "join session close task",
                                    source: Box::new(source),
                                }),
                            )]),
                        };
                        if let Some(registry) = registry.upgrade() {
                            registry.life().publish(report.clone(), report.is_empty());
                        }
                        report
                    }
                    .boxed()
                    .shared();
                    life.install(completion.clone());
                    completion
                }
            }
        };
        completion.await
    }
}

impl<H> Drop for GenerationRegistry<H> {
    fn drop(&mut self) {
        self.state().session.cancel_preparations_and_members();
    }
}

pub enum NativeActivation {
    Ready(AgentHost),
    RetireReportReceiver,
    Prepare(Reservation),
}

impl<H: Send + 'static> GenerationRegistry<H> {
    /// Register the paused Native Core and exact storage/lease before any setup callback.
    pub fn register_native_entry(
        &self,
        spec: &mut crate::native_assembly::StudioThreadSpec,
        activation: ThreadActivation,
        attach_current: impl FnOnce(&H) -> bool,
    ) -> Result<(AgentHost, Arc<dyn NativePreparationHost>), ThreadAssemblyError> {
        // The paused owner receives the entire physical package before its admission or
        // observation becomes visible. Its retirement path also owns failed candidates.
        let thread = crate::native_resources::open_paused_native(&spec.id, spec.current.take())?;
        let resources = self.state().session.native_preparation(&spec.id)?.clone();
        let mut state = self.state();
        // The factory's History writer already exists, even if Core setup fails before attach.
        // Retain the exact binding now, without polling its History/Current attachment.
        let close_storage = spec.history_sink.as_ref().map(|storage| {
            crate::close_storage::CloseStorage::execution(
                state.storage_attachment.clone(),
                thread.clone(),
                storage.clone(),
                attach_current(&state.host),
            )
        });
        state.session.members.register_paused_native(
            spec.id.clone(),
            activation,
            thread.clone(),
            spec.execution,
            spec.parent_id.clone(),
            crate::members::NativeMemberAttachment {
                resources: resources.clone(),
                workspace_usage: spec.workspace_usage.take(),
                close_storage,
            },
        );
        Ok((thread, resources))
    }

    pub fn reserve_member(
        self: &Arc<Self>,
        id: &str,
        parent: Option<&str>,
        resources: impl FnOnce(Option<&UnpublishedChild>) -> (PreparedResources, CancellationToken),
    ) -> Result<Reservation, ThreadAssemblyError> {
        let owner = self.clone();
        self.state()
            .session
            .reserve(id, parent, resources, move |id| {
                owner.state().session.release_reservation(id);
                owner.changed.notify_waiters();
            })
    }

    /// Coalesces control-plane admission. The report receiver has its own storage close and
    /// must be really retired before the caller re-enters admission.
    pub async fn admit_native_activation(
        self: &Arc<Self>,
        identity: &ThreadActivation,
        allocate: impl Fn() -> Arc<dyn NativePreparationHost>,
    ) -> Result<NativeActivation, ThreadAssemblyError> {
        identity.ensure_native()?;
        if &identity.agent.session_id != self.id() {
            return Err(ThreadAssemblyError::Identity(identity.id().to_owned()));
        }
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let admission = self.state().session.native_activation(identity)?;
            match admission {
                NativeActivationAdmission::Existing(thread) => {
                    return Ok(NativeActivation::Ready(thread));
                }
                NativeActivationAdmission::RetireReportReceiver => {
                    return Ok(NativeActivation::RetireReportReceiver);
                }
                NativeActivationAdmission::Join(result) => {
                    return await_activation(result).await.map(NativeActivation::Ready);
                }
                NativeActivationAdmission::AwaitRegistration => {
                    changed.await;
                    continue;
                }
                NativeActivationAdmission::Reserve => {}
            }
            match self.reserve_member(identity.id(), identity.parent_id(), |unpublished| {
                let physical = unpublished
                    .map(|child| child.workspace.native_resources())
                    .unwrap_or_else(&allocate);
                (
                    PreparedResources::Native(physical),
                    CancellationToken::new(),
                )
            }) {
                Ok(reservation) => return Ok(NativeActivation::Prepare(reservation)),
                Err(ThreadAssemblyError::Identity(_))
                    if {
                        let state = self.state();
                        state.session.activation.is_creating(identity.id())
                            || state.session.members.entries.contains_key(identity.id())
                    } =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Runs the admitted preparation exactly once, independently of callers waiting for it.
    /// Failure retains and settles the original rollback before publishing the original result.
    pub async fn run_native_activation(
        self: &Arc<Self>,
        reservation: Reservation,
        run: impl for<'a> FnOnce(
            &'a Reservation,
            CancellationToken,
        ) -> BoxFuture<'a, Result<AgentHost, ThreadAssemblyError>>
        + Send
        + 'static,
        rollback: PreparationSettlement,
    ) -> Result<AgentHost, ThreadAssemblyError> {
        let (publication, result, cancellation) =
            self.state().session.start_activation(&reservation.id)?;
        self.changed.notify_waiters();
        let owner = self.clone();
        tokio::spawn(async move {
            let id = reservation.id.as_str();
            let outcome =
                std::panic::AssertUnwindSafe(async { run(&reservation, cancellation).await })
                    .catch_unwind()
                    .await
                    .unwrap_or(Err(ThreadAssemblyError::ActivationPanicked));
            let outcome = match outcome {
                Ok(thread) => Ok(thread),
                Err(setup) => {
                    let cancellation = owner
                        .state()
                        .session
                        .retain_activation_rollback(id, rollback.clone());
                    cancellation.cancel();
                    let settled = std::panic::AssertUnwindSafe(rollback.settle())
                        .catch_unwind()
                        .await
                        .unwrap_or(Err(ThreadAssemblyError::ActivationPanicked));
                    Err(owner
                        .state()
                        .session
                        .finish_activation_rollback(id, setup, settled))
                }
            };
            publication.finish(reservation, outcome);
        });
        await_activation(result).await
    }
}
