//! The one registry and retained close task of a Session generation.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::{close_storage::CloseStorage, conversation_store::ProjectionBinding};
use any_agent::thread::{AgentHost, ThreadLifecycle};
use futures::{FutureExt, future::BoxFuture};
use std::future::Future;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::{
    AssignmentAdmission, AssignmentSlot, CloseAdmission, CloseLife, SessionId, SessionPhase,
    ThreadAssemblyError,
    close_storage::{NativeStorageAttachment, StorageAttachment},
    members::{SessionBackends, ThreadActivation},
    session_state::{
        NativeActivationAdmission, PreparationSettlement, PreparedResources, Reservation,
        SessionState, await_activation,
    },
    shutdown::{GenerationCloseReport, ShutdownResources, close_generation},
    unpublished_child::UnpublishedChild,
};

pub type SessionCloseReport = Arc<GenerationCloseReport>;

/// The registry owns the actual generation data and retains only the host's prepared
/// installation slots alongside it. Installing them never calls an I/O or lifecycle hook.
#[derive(Debug)]
pub struct GenerationState<H, B: SessionBackends> {
    child_factory: Option<crate::child_factory::ChildFactory<B::NativeCtx>>,
    pub(crate) product: Option<crate::generation_storage::GenerationProduct>,
    pub(crate) observer:
        Option<Arc<dyn crate::generation_observation::NativeAssemblyObserver<B::NativeCtx>>>,
    pub session: SessionState<B>,
    pub storage_attachment: Arc<dyn StorageAttachment>,
    pub host: H,
}

impl<H, B: SessionBackends> GenerationState<H, B> {
    pub fn published_workspace_factory(
        &self,
    ) -> Option<&crate::child_factory::ChildFactory<B::NativeCtx>> {
        self.child_factory.as_ref()
    }

    #[cfg(feature = "test-support")]
    pub fn replace_child_factory_for_test(
        &mut self,
        factory: crate::child_factory::ChildFactory<B::NativeCtx>,
    ) {
        self.child_factory = Some(factory);
    }
}

/// Physical bindings and observation wiring prepared by the host. The Session
/// guard checks lifecycle and membership before permitting any installation.
pub trait HostAssignment<A, B: SessionBackends> {
    fn product(assignment: &A) -> Option<&crate::generation_storage::GenerationProduct>;
    fn child_factory(assignment: &A) -> Option<&crate::child_factory::ChildFactory<B::NativeCtx>>;
    fn observer(
        assignment: &A,
    ) -> Option<&Arc<dyn crate::generation_observation::NativeAssemblyObserver<B::NativeCtx>>>;
    fn fits(&self, assignment: &A) -> bool;
    fn install(&mut self, assignment: &A);
}

pub struct AssignmentGuard<'a, H, B: SessionBackends>(MutexGuard<'a, GenerationState<H, B>>);

impl<H, B: SessionBackends> AssignmentGuard<'_, H, B> {
    fn fits<A>(&self, assignment: &A) -> bool
    where
        H: HostAssignment<A, B>,
    {
        (H::product(assignment).is_none() || self.0.product.is_none())
            && (H::child_factory(assignment).is_none() || self.0.child_factory.is_none())
            && (H::observer(assignment).is_none() || self.0.observer.is_none())
            && self.0.host.fits(assignment)
    }

    #[doc(hidden)]
    pub fn ensure_pre_assembly(&self) -> Result<(), ThreadAssemblyError> {
        self.0.session.require_assignment(true)
    }
}

impl<A, H: HostAssignment<A, B>, B: SessionBackends> AssignmentSlot<A>
    for AssignmentGuard<'_, H, B>
{
    fn admission(&mut self, assignment: &A) -> AssignmentAdmission {
        self.0.session.assignment_admission(self.fits(assignment))
    }

    fn accepts(&mut self, assignment: &A) -> Result<(), ThreadAssemblyError> {
        self.0.session.require_assignment(self.fits(assignment))
    }

    fn commit(&mut self, assignment: &A) {
        self.0.host.install(assignment);
        if let Some(product) = H::product(assignment) {
            self.0.product = Some(product.clone());
        }
        if let Some(observer) = H::observer(assignment) {
            self.0.observer = Some(observer.clone());
        }
        if let Some(factory) = H::child_factory(assignment) {
            self.0.child_factory = Some(factory.clone());
        }
    }

    fn seal_admission(&mut self) {
        self.0.session.seal_execution();
    }
}

/// Owns one session identity, its single member/activation transaction lock, and its single
/// shared close completion. None of these can be recreated by a suspended waiter or an observer.
#[derive(Debug)]
pub struct GenerationRegistry<H, B: SessionBackends> {
    id: SessionId,
    state: Mutex<GenerationState<H, B>>,
    pub changed: Notify,
    life: Mutex<CloseLife<SessionCloseReport>>,
}

impl<H, B: SessionBackends> GenerationRegistry<H, B> {
    pub fn open(id: SessionId) -> Self
    where
        H: Default,
    {
        Self {
            id,
            state: Mutex::new(GenerationState {
                child_factory: None,
                product: None,
                observer: None,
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

    pub fn state(&self) -> MutexGuard<'_, GenerationState<H, B>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn lock_assignment(&self) -> AssignmentGuard<'_, H, B> {
        AssignmentGuard(self.state())
    }

    #[cfg(feature = "test-support")]
    pub fn install_observer_for_test(
        &self,
        observer: Arc<dyn crate::generation_observation::NativeAssemblyObserver<B::NativeCtx>>,
    ) -> Result<(), ThreadAssemblyError> {
        let mut state = self.state();
        state.session.require_assignment(state.observer.is_none())?;
        state.observer = Some(observer);
        Ok(())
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

impl<H, B: SessionBackends> GenerationRegistry<H, B> {
    /// Admit or join the real generation close. A cancelled observer leaves the task and
    /// original report with this registry; a completed failure permits another attempt.
    pub async fn close_session(
        self: &Arc<Self>,
        resources: impl ShutdownResources + Send + 'static,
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
                    let prior = life.last.clone();
                    let task = tokio::spawn(async move {
                        let mut current = close_generation(owner.id(), &resources).await;
                        if let Some(prior) = prior {
                            current.include_retired(&prior);
                        }
                        let report = Arc::new(current);
                        // Publish even if every waiter left. Retired owners are
                        // never restarted merely because a durable error survives.
                        owner.life().publish(report.clone(), report.all_released());
                        report
                    });
                    let registry = Arc::downgrade(self);
                    let id = self.id.clone();
                    let completion = async move {
                        let report = match task.await {
                            Ok(report) => report,
                            Err(source) => Arc::new(GenerationCloseReport::task_failed(
                                &id,
                                ThreadAssemblyError::PreparationWorker(source),
                            )),
                        };
                        if let Some(registry) = registry.upgrade() {
                            registry
                                .life()
                                .publish(report.clone(), report.all_released());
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

impl<H, B: SessionBackends> Drop for GenerationRegistry<H, B> {
    fn drop(&mut self) {
        self.state().session.cancel_preparations_and_members();
    }
}

pub enum NativeActivation {
    Ready(AgentHost),
    RetireReportReceiver,
    Prepare(Reservation),
}

impl<H: Send + 'static, B: SessionBackends> GenerationRegistry<H, B> {
    /// Register the paused Native Core and exact storage/lease before any setup callback.
    pub fn register_native_entry(
        &self,
        spec: &mut crate::native_assembly::StudioThreadSpec,
        activation: ThreadActivation,
    ) -> Result<(AgentHost, Arc<B::NativeCtx>), ThreadAssemblyError> {
        // The paused owner receives the entire physical package before its admission or
        // observation becomes visible. Its retirement path also owns failed candidates.
        let bus = self
            .state()
            .product
            .as_ref()
            .map(|product| product.directory.bus().clone());
        let thread =
            crate::native_resources::open_paused_native(&spec.id, spec.current.take(), bus)?;
        let resources = self.state().session.native_preparation(&spec.id)?.clone();
        let mut state = self.state();
        // The factory's History writer already exists, even if Core setup fails before attach.
        // Retain the exact binding now, without polling its History/Current attachment.
        let close_storage = spec.history_sink.as_ref().map(|storage| {
            crate::close_storage::CloseStorage::execution(
                state.storage_attachment.clone(),
                thread.clone(),
                storage.clone(),
                state.product.is_some(),
            )
        });
        if state.session.close.execution_is_sealed() {
            thread.seal_execution_admission();
        }
        if activation.agent.thread_id.as_str() != spec.id {
            return Err(ThreadAssemblyError::Identity(spec.id.clone()));
        }
        let registered = state.session.members.register_paused_native(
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
        if let Err(boxed) = registered {
            let (rejected, error) = *boxed;
            drop(state);
            drop(rejected);
            return Err(error);
        }
        Ok((thread, resources))
    }

    pub fn reserve_member(
        self: &Arc<Self>,
        id: &str,
        parent: Option<&str>,
        resources: impl FnOnce(
            Option<&UnpublishedChild<B::NativeCtx>>,
        ) -> (PreparedResources<B>, CancellationToken),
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
        allocate: impl Fn() -> Arc<B::NativeCtx>,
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
                            || state.session.members.contains_thread(identity.id())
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

impl<H, B: SessionBackends> GenerationRegistry<H, B> {
    /// The per-member gate orders close, evaluation, retained activation and input.
    /// Never wait while holding the generation lock.
    pub async fn agent_operation(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = self
            .state()
            .session
            .close
            .operation_gates
            .operation_gate(id);
        gate.lock_owned().await
    }

    pub fn try_agent_operation(&self, id: &str) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let gate = self
            .state()
            .session
            .close
            .operation_gates
            .operation_gate(id);
        gate.try_lock_owned().ok()
    }
    pub fn broadcast_close_cancellation(&self) {
        let signals = self.state().session.prepare_shutdown();
        signals.cancel();
    }

    /// 全局最终 ACK：等待**全部**已准入的 `creating`/`preparing_children` owner 真实排空。
    ///
    /// 与独立树关闭并发进行，不是前置 barrier；但 close_session 成功返回前必须等到它完成，避免仍在
    /// 清理/持有资源的准备 owner 被误判为已停（否则严格关闭会停 writer / 关库 / 发布 `Stopped`）。
    /// 取消已广播，`closing` 保证不会新增准备 owner，因此集合只会收缩。
    pub async fn await_all_preparations_drained(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let drained = {
                let state = self.state();
                !state.session.activation.has_live_preparations()
            };
            if drained {
                break;
            }
            changed.await;
        }
    }

    /// 等待并只等待某个节点的自身依赖型准备过程排空。
    ///
    /// 覆盖两类真实依赖：节点**自身**的创建准备（`creating`/`preparing_children` 含该 id），以及
    /// 节点**子项**的创建准备（`creating` 的 parent/`preparing_children` 的 parent 指向该 id）。
    /// 取消已由 `close_session` 会话内广播；这里只在该节点确有对应准备过程时等待其真实离开注册表，不等待
    /// 任何其他分支或全局集合。`closing`/`entry.native_mut()?.ready =false` 保证等待期间不会产生新的子过程。
    pub async fn await_own_preparations_drained(&self, id: &str) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let blocked = {
                let state = self.state();
                state.session.activation.is_creating(id)
                    || state.session.activation.is_preparing_child(id)
                    || state
                        .session
                        .activation
                        .preparations()
                        .any(|(_, preparation)| preparation.parent_id.as_deref() == Some(id))
                    || state
                        .session
                        .activation
                        .preparing_children()
                        .any(|(_, child)| child.parent == id)
            };
            if !blocked {
                break;
            }
            changed.await;
        }
    }
}

impl<H: Send + 'static, B: SessionBackends> GenerationRegistry<H, B> {
    pub fn bind_workspace_preparation(
        self: &Arc<Self>,
        workspace: &crate::workspace_preparation::WorkspacePreparationOwner<B::NativeCtx>,
        id: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), ThreadAssemblyError> {
        let registry = Arc::downgrade(self);
        let member = id.to_owned();
        let cancellation = cancellation.clone();
        workspace.install_binding_gate(id, move |handoff| {
            let registry = registry.upgrade().ok_or(ThreadAssemblyError::Closed)?;
            let state = registry.state();
            state
                .session
                .require_workspace_binding(&member, &cancellation)?;
            handoff()
        })
    }

    /// Admits exactly the spec prepared for the frozen activation; opaque factory output
    /// cannot choose its parent or replace the selected root delegation.
    pub fn begin_native_publication(
        &self,
        identity: &ThreadActivation,
        spec: &crate::native_assembly::StudioThreadSpec,
        delegation: Option<pl_studio_protocol::DelegationSettings>,
        cancellation: &CancellationToken,
    ) -> Result<(), ThreadAssemblyError> {
        if spec.id.as_str() != identity.id() || spec.parent_id.as_deref() != identity.parent_id() {
            return Err(ThreadAssemblyError::Identity(spec.id.clone()));
        }
        if let Some(selection) = delegation
            && spec.frozen_delegation()? != selection
        {
            return Err(ThreadAssemblyError::Identity(
                "prepared root delegation differs from its preflight".into(),
            ));
        }
        if cancellation.is_cancelled() {
            return Err(ThreadAssemblyError::Closed);
        }
        self.state()
            .session
            .activation
            .begin_publication(identity.id(), identity.clone());
        Ok(())
    }

    pub fn end_native_publication(&self, id: &str) {
        self.state().session.activation.end_publication(id);
    }
}

impl<H, B: SessionBackends> GenerationRegistry<H, B> {
    pub fn retain_directory_identity(
        &self,
        identity: &pl_studio_protocol::AgentThreadIdentity,
    ) -> Result<(), ThreadAssemblyError> {
        self.state()
            .session
            .retain_directory_identity(self.id(), identity)
    }

    pub fn require_member_execution_open(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let state = self.state();
        state
            .session
            .close
            .ensure_execution_open(&state.session.members, id)
    }

    pub fn observed_thread(&self, id: &str) -> Option<AgentHost> {
        self.state().session.members.observed_thread(id)
    }

    pub fn native_thread(&self, id: &str) -> Option<AgentHost> {
        let state = self.state();
        state
            .session
            .close
            .native_for_execution(&state.session.members, id)
    }

    pub fn retained_close_storage_binding(&self, id: &str) -> Option<Arc<ProjectionBinding>> {
        let state = self.state();
        match state
            .session
            .members
            .get(id)?
            .native()
            .ok()?
            .attachment
            .close_storage
            .as_ref()?
        {
            CloseStorage::Execution { binding, .. } => binding.clone(),
            CloseStorage::Initialized(binding)
            | CloseStorage::Attached(binding)
            | CloseStorage::Attaching { binding, .. } => Some(binding.clone()),
            CloseStorage::Pending { .. } => None,
        }
    }

    /// Evicts a leaf only after core atomically seals idle admission and saves its final facts.
    ///
    /// # Errors
    /// Retains an unpublished closing owner when resource release or persistence fails.
    pub async fn evict_idle_native<F: Future<Output = Result<(), ThreadAssemblyError>>>(
        &self,
        id: &str,
        finish_close: impl FnOnce(tokio::sync::OwnedMutexGuard<()>) -> F,
    ) -> Result<bool, ThreadAssemblyError> {
        if self.phase() != SessionPhase::Open {
            return Ok(false);
        }
        // If any operation (activation, prompt, interaction, close) holds this member's gate,
        // the member is active — skip immediately without touching `ready`.
        let Some(operation) = self.try_agent_operation(id) else {
            return Ok(false);
        };
        let candidate =
            {
                let state = self.state();
                if state.session.members.get(id).is_some_and(|entry| {
                    matches!(entry.runtime, crate::members::AgentRuntime::Acp(_))
                }) {
                    return Ok(false);
                }
                if state.session.activation.is_creating(id)
                    || state.session.members.get(id).is_some_and(|entry| {
                        entry.native().is_ok_and(|native| {
                            entry.identity().parent_agent_id.is_some()
                                && native.thread.snapshot().lifecycle != ThreadLifecycle::Closed
                        })
                    })
                    || state
                        .session
                        .members
                        .values()
                        .any(|entry| state.session.members.membership_parent(entry) == Some(id))
                    || state
                        .session
                        .activation
                        .preparations()
                        .any(|(_, entry)| entry.parent_id.as_deref() == Some(id))
                    || state
                        .session
                        .activation
                        .preparing_children()
                        .any(|(_, entry)| entry.parent == id)
                    || state
                        .session
                        .unpublished_children()
                        .any(|(_, entry)| entry.parent == id)
                {
                    return Ok(false);
                }
                state.session.members.get(id).and_then(|entry| {
                    let native = entry.native().ok()?;
                    Some(native.thread.clone())
                })
            };
        let Some(thread) = candidate else {
            return Ok(true);
        };
        // Do NOT clear `native.ready` before `close_if_idle()` succeeds: `any-agent` atomically
        // verifies idleness and transitions to Closed. Leaving `ready` intact prevents spurious
        // Closed errors for busy sessions and makes cancellation completely harmless.
        let closing = thread.snapshot().lifecycle != ThreadLifecycle::Open;
        if !closing
            && !thread.close_if_idle().await?
            && thread.snapshot().lifecycle == ThreadLifecycle::Open
        {
            return Ok(false);
        }
        finish_close(operation).await?;
        Ok(true)
    }
}

impl<H: Send + 'static, B: SessionBackends> GenerationRegistry<H, B> {
    pub fn child_factory(
        &self,
        context: &pl_tool::collaboration::control::AgentCallContext,
    ) -> Result<crate::child_factory::ChildFactory<B::NativeCtx>, ThreadAssemblyError> {
        let state = self.state();
        state.session.require_child_caller(context)?;
        state
            .child_factory
            .clone()
            .ok_or(ThreadAssemblyError::Closed)
    }

    pub fn reserve_child(
        self: &Arc<Self>,
        context: &pl_tool::collaboration::control::AgentCallContext,
        allocate: impl FnOnce() -> Arc<B::NativeCtx>,
    ) -> Result<
        (
            crate::child_factory::ChildFactory<B::NativeCtx>,
            crate::session_state::ChildReservation,
        ),
        ThreadAssemblyError,
    > {
        let mut state = self.state();
        let parent = state.session.require_child_caller(context)?;
        let factory = state
            .child_factory
            .clone()
            .ok_or(ThreadAssemblyError::Closed)?;
        state.session.require_child_capacity(&parent)?;
        let id = pl_studio_protocol::new_id("thread");
        // The child must not inherit cancellation of this individual model tool call.
        let cancellation = CancellationToken::new();
        let workspace = crate::workspace_preparation::WorkspacePreparationOwner::new(allocate());
        self.bind_workspace_preparation(&workspace, &id, &cancellation)?;
        let child = factory.unpublished(parent.clone(), workspace);
        let registry = self.clone();
        let reservation =
            state
                .session
                .reserve_child(&id, parent, cancellation, child, move |id| {
                    registry.state().session.release_child_reservation(id);
                    registry.changed.notify_waiters();
                });
        Ok((factory, reservation))
    }
}

impl<H, B: SessionBackends> GenerationRegistry<H, B> {
    pub async fn close_published_resources(
        &self,
        id: &str,
        incarnation: &Arc<()>,
    ) -> Result<(), ThreadAssemblyError> {
        let cleanup = {
            let state = self.state();
            if state.session.is_unpublished_child(id) {
                return Ok(());
            }
            state
                .session
                .members
                .get(id)
                .filter(|entry| {
                    entry.native().is_ok_and(|native| {
                        entry.identity().parent_agent_id.is_some()
                            && Arc::ptr_eq(&native.incarnation, incarnation)
                    })
                })
                .and_then(|entry| {
                    let native = entry.native().ok()?;
                    Some(native.cleanup.clone())
                })
        };
        let Some(cleanup) = cleanup else {
            return Ok(());
        };
        let _permit = cleanup.acquire().await;
        let resource = {
            let state = self.state();
            state
                .session
                .members
                .get(id)
                .filter(|entry| {
                    entry.native().is_ok_and(|native| {
                        !native.published_resources_closed
                            && Arc::ptr_eq(&native.incarnation, incarnation)
                    })
                })
                .and_then(|entry| {
                    let disposition = entry
                        .native()
                        .ok()?
                        .workspace_disposition
                        .unwrap_or_default();
                    state
                        .published_workspace_factory()
                        .cloned()
                        .map(|factory| (factory, disposition))
                })
        };
        if let Some((factory, disposition)) = resource {
            factory.close_published(id, disposition).await?;
            if let Some(native) = self.state().session.members.native_mut(id)
                && Arc::ptr_eq(&native.incarnation, incarnation)
            {
                native.published_resources_closed = true;
            }
        }
        Ok(())
    }
}

impl<H, B: SessionBackends> GenerationRegistry<H, B> {
    pub fn consume_native_activation(
        &self,
        id: &str,
    ) -> Result<ThreadActivation, ThreadAssemblyError> {
        let mut state = self.state();
        let GenerationState {
            session, product, ..
        } = &mut *state;
        session.consume_native_activation(
            product.as_ref().map(|product| &product.directory),
            self.id(),
            id,
        )
    }

    /// Member readiness and the synchronous tool notification share the original transaction.
    pub fn complete_native_installation(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let mut state = self.state();
        if state.session.complete_native_installation(id)?
            && let Some(product) = &state.product
        {
            product.publish_native_tools(id);
        }
        Ok(())
    }

    pub fn publish_native_child(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let mut state = self.state();
        let unpublished = state.session.publish_native_child(id)?;
        if let Some(product) = &state.product {
            product.publish_native_tools(id);
        }
        drop(state);
        drop(unpublished);
        Ok(())
    }

    #[cfg(feature = "test-support")]
    pub fn install_product_for_test(
        &self,
        host: H,
        product: crate::generation_storage::GenerationProduct,
    ) -> Result<(), ThreadAssemblyError> {
        let mut state = self.state();
        state.session.require_assignment(state.product.is_none())?;
        state.host = host;
        state.product = Some(product);
        Ok(())
    }
}
