//! One owner installs the executable catalog, model and host binding at a request boundary.
use super::*;
use crate::tool::opaque::{PreparedTools, Registration};
use std::any::Any;

/// Immutable host-owned execution resources. Core neither interprets nor persists them.
#[derive(Clone)]
pub struct RuntimeBinding(Arc<dyn Any + Send + Sync>);

impl RuntimeBinding {
    pub fn new(binding: impl Any + Send + Sync) -> Self {
        Self(Arc::new(binding))
    }

    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

impl std::fmt::Debug for RuntimeBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeBinding")
            .finish_non_exhaustive()
    }
}

/// A read port for the same publication that contains Core's live snapshot. It cannot keep a
/// Thread running and historic snapshots do not retain host resource references.
#[derive(Debug, Clone)]
pub struct RuntimeBindingReader {
    pub(super) snapshots: watch::Receiver<super::subscription::OwnerPublication>,
    pub(super) commands: command_queue::WeakCommandSender,
    pub(super) authorization_dirty: Arc<std::sync::atomic::AtomicBool>,
}

impl RuntimeBindingReader {
    /// Reads the binding while its publication is pinned. The callback must be short and must
    /// not invoke an owner command or reenter this read port.
    pub fn with_binding<T: Any, R>(&self, read: impl FnOnce(Option<&T>) -> R) -> R {
        let publication = self.snapshots.borrow();
        read(publication.binding.as_ref().and_then(RuntimeBinding::get))
    }

    /// Wakes the owner after a host has synchronously revoked an existing authorization.
    pub fn authorization_changed(&self) {
        if self
            .authorization_dirty
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        if let Some(commands) = self.commands.upgrade() {
            let _ = commands.send((super::handle::LoopEvent::RuntimeAuthorizationChanged).into());
        }
    }
}

/// Live receipts for the latest installed package, independent of journal or persistence revisions.
#[derive(Debug, Clone, Default)]
pub struct RuntimeBundleState {
    pub revision: u64,
    pub installed: Option<Arc<str>>,
    pub preparing: Option<Arc<str>>,
    pub preparing_model_identity: Option<Arc<str>>,
    pub model_identity: Option<Arc<str>>,
    pub model_cleanup_failure: Option<Arc<ModelError>>,
}

/// The exact owner and base from which a candidate was prepared.
#[derive(Debug, Clone)]
pub struct RuntimeBundleBase {
    pub(super) epoch: current::RuntimeEpoch,
    pub(super) revision: u64,
    pub extension_inputs: extensions::ExtensionInputs,
}

type RequestTargetFuture = futures::future::BoxFuture<'static, Result<String, ThreadError>>;

/// Host-owned routing policy. Only the host interprets the selector. A refresh can
/// stage a candidate and await opening, but cannot await installation: installation
/// belongs to the owner after the preparation has returned.
#[derive(Clone)]
pub(super) struct RequestPreparation {
    pub(super) selector: String,
    pub(super) prepare: Arc<dyn Fn() -> RequestTargetFuture + Send + Sync>,
}

impl std::fmt::Debug for RequestPreparation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RequestPreparation")
            .field("selector", &self.selector)
            .finish_non_exhaustive()
    }
}

/// Frozen model factory and context policy. Core opens the session before installation.
#[derive(Debug, Clone)]
pub struct RuntimeModel {
    pub(super) identity: String,
    pub(super) factory: crate::model::ModelFactory,
    pub(super) preparation: Option<context_preparation::ContextPreparer>,
}

impl RuntimeModel {
    pub fn new(
        identity: String,
        factory: crate::model::ModelFactory,
        preparation: Option<context_preparation::ContextPreparer>,
    ) -> Self {
        Self {
            identity,
            factory,
            preparation,
        }
    }

    pub fn identity(&self) -> &str {
        &self.identity
    }
}

/// Replacement tools, their corresponding host binding and model-visible runtime facts.
#[derive(Debug)]
pub struct RuntimeTools {
    pub registrations: Vec<Registration>,
    /// Physical resources, including any connection generation or endpoint leases.
    pub binding: RuntimeBinding,
    /// Updates keyed by stable source ID, atomically installed with the catalog and binding.
    /// Omission keeps a source and empty content invalidates it. Supply only model-visible
    /// content here. Equal content preserves the existing prompt prefix across rebinding.
    pub facts: Vec<RuntimeFact>,
}

/// An optional idle application transaction installed with the same runtime package.
#[derive(Debug)]
pub struct RuntimeApplication {
    pub instruction_binding: Option<extensions::InstructionRevisionBinding>,
    pub update: extensions::ApplicationUpdate,
    pub context: Option<ReplaceContext>,
}

/// A preflighted configuration awaiting model opening and installation. The host guard is
/// checked at installation and must be a synchronous, nonblocking revision check.
pub struct RuntimeBundle {
    pub base: RuntimeBundleBase,
    /// Host identity for coalescing equivalent pending candidates. Include physical generation
    /// changes here when they can supersede a pending candidate with the same model-visible facts.
    pub desired: Arc<str>,
    pub model: Option<RuntimeModel>,
    pub require_idle: bool,
    /// If this candidate must open a model, keep the next input-driven turn at its start
    /// boundary until the model is installed.
    pub wait_for_model_before_input: bool,
    pub model_context_revision: Option<u64>,
    pub tools: Option<RuntimeTools>,
    pub application: Option<RuntimeApplication>,
    pub is_current: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl std::fmt::Debug for RuntimeBundle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeBundle")
            .field("base", &self.base)
            .field("desired", &self.desired)
            .finish_non_exhaustive()
    }
}

impl RuntimeBundle {
    /// Prepares a standalone owner model using its existing tool catalog.
    pub fn model_only(thread: &AgentHost, snapshot: &ThreadSnapshot, model: RuntimeModel) -> Self {
        Self {
            base: thread.runtime_bundle_base(snapshot),
            desired: Arc::from(model.identity()),
            model: Some(model),
            require_idle: false,
            wait_for_model_before_input: false,
            model_context_revision: None,
            tools: None,
            application: None,
            is_current: Arc::new(|| true),
        }
    }

    fn current(&self) -> bool {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.is_current)()))
            .unwrap_or(false)
    }
}

/// The owner has accepted responsibility for this candidate. A caller may wait for the
/// installation, or continue driving the currently installed package while the candidate waits.
type InstallResult = Result<Arc<ThreadSnapshot>, Arc<ThreadError>>;

#[derive(Debug)]
pub struct RuntimeBundleReceipt(watch::Receiver<InstallState>);

#[derive(Debug, Clone)]
enum InstallState {
    Opening,
    Ready,
    Finished(InstallResult),
}

impl RuntimeBundleReceipt {
    pub(super) fn installation_error(&self) -> Option<Arc<ThreadError>> {
        match &*self.0.borrow() {
            InstallState::Finished(Err(error)) => Some(error.clone()),
            _ => None,
        }
    }

    /// Waits for mandatory model opening without waiting for old tool leases to drain.
    pub async fn prepared(&mut self) -> Result<(), Arc<ThreadError>> {
        loop {
            match self.0.borrow_and_update().clone() {
                InstallState::Opening => (),
                InstallState::Ready => return Ok(()),
                InstallState::Finished(result) => return result.map(|_| ()),
            }
            self.0
                .changed()
                .await
                .map_err(|_| Arc::new(ThreadError::Closed))?;
        }
    }

    pub async fn installed(mut self) -> InstallResult {
        loop {
            if let InstallState::Finished(result) = self.0.borrow_and_update().clone() {
                return result;
            }
            self.0
                .changed()
                .await
                .map_err(|_| Arc::new(ThreadError::Closed))?;
        }
    }
}

pub(super) struct PendingBundle {
    generation: u64,
    update: RuntimeBundle,
    tools: Option<PreparedTools>,
    opening: bool,
    model: Option<DynModelSession>,
    cancel_open: CancellationToken,
    result: watch::Sender<InstallState>,
}

impl Owner {
    pub(super) fn pending_input_model(&self) -> Option<Arc<str>> {
        self.pending_bundle
            .as_ref()
            .filter(|bundle| bundle.update.wait_for_model_before_input)
            .and(self.state.runtime_bundle.preparing_model_identity.clone())
    }

    pub(super) fn has_pending_model_switch(&self) -> bool {
        self.pending_input_model()
            .is_some_and(|model| self.state.runtime_bundle.model_identity.as_ref() != Some(&model))
    }

    pub(super) fn pending_model_receipt(&self, identity: &str) -> Option<RuntimeBundleReceipt> {
        let pending = self.pending_bundle.as_ref()?;
        (self.pending_input_model().as_deref() == Some(identity))
            .then(|| RuntimeBundleReceipt(pending.result.subscribe()))
    }

    pub(super) fn pending_input_model_generation(&self) -> Option<u64> {
        let pending = self.pending_bundle.as_ref()?;
        (pending.update.wait_for_model_before_input && pending.update.model.is_some())
            .then_some(pending.generation)
    }

    pub(super) fn bind_input_to_runtime_candidate(&mut self, input_id: &str) -> bool {
        let Some(generation) = self.pending_input_model_generation() else {
            return false;
        };
        Arc::make_mut(&mut self.state.input_installations).insert(
            input_id.to_owned(),
            input::InputInstallation::Waiting { generation },
        );
        true
    }

    pub(super) fn input_waits_for_runtime_candidate(&self, input_id: &str) -> bool {
        matches!(
            self.state.input_installations.get(input_id),
            Some(input::InputInstallation::Waiting { .. })
        )
    }

    pub(super) fn queue_runtime_bundle(
        &mut self,
        update: RuntimeBundle,
        registrations: Vec<Registration>,
    ) -> Result<RuntimeBundleReceipt, ThreadError> {
        let result = self.stage_runtime_bundle(update, &registrations);
        if result.is_err() {
            self.tools.retain_candidates(&registrations);
        }
        drop(registrations);
        self.publish_snapshot();
        result
    }

    fn stage_runtime_bundle(
        &mut self,
        mut update: RuntimeBundle,
        registrations: &[Registration],
    ) -> Result<RuntimeBundleReceipt, ThreadError> {
        self.check_runtime_base(&update)?;
        if update.desired.is_empty() || update.tools.is_none() && update.model.is_none() {
            return Err(ThreadError::InvalidIdentity);
        }
        let tools = update
            .tools
            .as_ref()
            .map(|_| PreparedTools::new(registrations))
            .transpose()?;
        if update
            .model
            .as_ref()
            .is_some_and(|model| model.identity.is_empty())
        {
            return Err(ThreadError::InvalidIdentity);
        }
        let factory = update
            .model
            .as_ref()
            .filter(|model| {
                self.state.runtime_bundle.model_identity.as_deref() != Some(model.identity.as_str())
                    || !self.model.as_ref().map_or_else(
                        || {
                            self.primary
                                .as_ref()
                                .is_some_and(|work| work.model_available)
                        },
                        DynModelSession::is_available,
                    )
            })
            .map(|model| model.factory.clone());
        let generation = self
            .bundle_generation
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        self.bundle_generation = generation;
        self.reject_pending_bundle(ThreadError::StaleRuntimeBundle);
        let opening = factory.is_some();
        // The host may have sampled model availability before the current request started.
        // Reusing the live model must not tie inputs to this candidate's installation.
        update.wait_for_model_before_input &= opening;
        let (result, receiver) = watch::channel(if opening {
            InstallState::Opening
        } else {
            InstallState::Ready
        });
        let cancel_open = self.interrupt.background_token();
        if let Some(factory) = factory {
            let cancel = cancel_open.clone();
            self.runtime_model_jobs += 1;
            self.maintenance.push(Box::pin(async move {
                // Opening has no cancellable model-session handle yet. Once started, let it
                // finish and return the real session to its owner even if superseded.
                let result = if cancel.is_cancelled() {
                    Err(ThreadError::Cancelled)
                } else {
                    factory
                        .open_session()
                        .await
                        .map_err(|error| ThreadError::Model(Arc::new(error)))
                };
                super::execution::MaintenanceCompletion::RuntimeModelOpened { generation, result }
            }));
        }
        self.state.runtime_bundle.preparing = Some(update.desired.clone());
        self.state.runtime_bundle.preparing_model_identity = update
            .model
            .as_ref()
            .map(|model| Arc::from(model.identity.as_str()));
        self.pending_bundle = Some(PendingBundle {
            generation,
            update,
            tools,
            opening,
            model: None,
            cancel_open,
            result,
        });
        Ok(RuntimeBundleReceipt(receiver))
    }

    fn check_runtime_base(&self, update: &RuntimeBundle) -> Result<(), ThreadError> {
        if self.interrupt.is_closing() || self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        if update.base.epoch != self.runtime_epoch
            || update.base.revision != self.state.runtime_bundle.revision
            || update
                .base
                .extension_inputs
                .validate(&self.state.extensions)
                .is_err()
            || !update.current()
        {
            return Err(ThreadError::StaleRuntimeBundle);
        }
        if update.require_idle || update.application.is_some() {
            self.ensure_idle()?;
        }
        if let Some(expected) = update.model_context_revision
            && self.state.context.revision != expected
        {
            return Err(ThreadError::ContextConflict {
                expected,
                actual: self.state.context.revision,
            });
        }
        Ok(())
    }

    pub(super) fn finish_runtime_model_open(
        &mut self,
        generation: u64,
        result: Result<DynModelSession, ThreadError>,
    ) {
        self.runtime_model_jobs -= 1;
        let Some(pending) = self
            .pending_bundle
            .as_mut()
            .filter(|pending| pending.generation == generation)
        else {
            if let Ok(model) = result {
                self.retire_runtime_model(model);
            }
            return;
        };
        match result {
            Ok(model) => {
                pending.opening = false;
                pending.model = Some(model);
                pending.result.send_replace(InstallState::Ready);
            }
            Err(error) => self.reject_pending_bundle(error),
        }
    }

    pub(super) fn reject_pending_bundle(&mut self, error: ThreadError) {
        if let Some(mut pending) = self.pending_bundle.take() {
            let error = Arc::new(error);
            pending.cancel_open.cancel();
            if let Some(tools) = pending.tools.take() {
                tools.retire(&mut self.tools);
            }
            if let Some(model) = pending.model.take() {
                self.retire_runtime_model(model);
            }
            self.state.runtime_bundle.preparing = None;
            self.state.runtime_bundle.preparing_model_identity = None;
            self.settle_input_installations(pending.generation, Some(&error));
            if let Some(run) = self.active.as_mut()
                && run.waiting_for_runtime == Some(pending.generation)
                && !run.is_turn_cancelled(self.interrupt.is_closing())
            {
                run.fault
                    .get_or_insert_with(|| ThreadError::RuntimeInstallation(error.clone()));
            }
            self.publish_snapshot();
            pending
                .result
                .send_replace(InstallState::Finished(Err(error)));
        }
    }

    fn settle_input_installations(
        &mut self,
        generation: u64,
        error: Option<&Arc<ThreadError>>,
    ) -> bool {
        if self.interrupt.is_closing() || self.state.input_installations.is_empty() {
            return false;
        }
        let assigned = self
            .active
            .as_ref()
            .and_then(|run| run.primary_input_id.as_deref());
        let mut changed = false;
        Arc::make_mut(&mut self.state.input_installations).retain(|id, installation| {
            if !matches!(installation, input::InputInstallation::Waiting { generation: pending }
                if *pending == generation)
            {
                return true;
            }
            if let Some(error) = error {
                // An assigned input publishes its failure alongside the original Turn terminal.
                if Some(id.as_str()) != assigned {
                    *installation = input::InputInstallation::Failed(error.clone());
                    changed = true;
                }
                true
            } else {
                changed = true;
                false
            }
        });
        changed
    }

    pub(super) fn install_ready_bundle(&mut self) {
        let Some(pending) = self.pending_bundle.as_ref() else {
            return;
        };
        if pending.opening || self.primary.is_some() {
            return;
        }
        if let Err(error) = self.check_runtime_base(&pending.update) {
            self.reject_pending_bundle(error);
            return;
        }
        if let Some(tools) = pending.tools.as_ref() {
            if !tools.is_authorized() {
                self.reject_pending_bundle(ThreadError::ToolPermissionRevoked);
                return;
            }
            // Wait only for explicitly revoked authorizations and their executor cleanup to drain.
            // Already-started tasks whose authorization leases remain active keep their frozen
            // executors and settle on this owner without blocking new models or future tool catalogs.
            if self.tools.has_pending_revoked_cleanup()
                || self
                    .executing_authorities
                    .values()
                    .any(|authority| !authority.authorization_active())
                || self
                    .pending
                    .values()
                    .any(|call| !call.executor.authorization_active())
                || self
                    .nested_plans
                    .values()
                    .any(|scope| !scope.plan.all_authorized())
            {
                return;
            }
        }
        let Some(revision) = self.state.runtime_bundle.revision.checked_add(1) else {
            self.reject_pending_bundle(ThreadError::RevisionExhausted);
            return;
        };
        let mut state = self.state.clone();
        let mut pending = self.pending_bundle.take().expect("ready bundle");
        let fact_changes = pending
            .update
            .tools
            .as_mut()
            .map(|tools| std::mem::take(&mut tools.facts))
            .unwrap_or_default();
        let changes = if let Some(application) = pending.update.application.take() {
            self.stage_reconfiguration(
                &mut state,
                application.update,
                application.context,
                application.instruction_binding,
                fact_changes,
            )
        } else if fact_changes.is_empty() {
            Ok(())
        } else {
            facts::stage_fact_changes(&mut state, fact_changes).map(|_| ())
        };
        if let Err(error) = changes {
            self.pending_bundle = Some(pending);
            self.reject_pending_bundle(error);
            return;
        }
        if let Some(tools) = pending.tools.take() {
            self.tools.install(tools);
            self.runtime_binding = pending.update.tools.take().map(|tools| tools.binding);
            self.revoked_runtime_tools = false;
            self.retry_plan = None;
        }
        if let Some(update) = pending.update.model.take() {
            if let Some(model) = pending.model.take()
                && let Some(previous) = self.model.replace(model)
            {
                self.retire_runtime_model(previous);
            }
            state.runtime_bundle.model_identity = Some(Arc::from(update.identity.as_str()));
            self.context_preparation = update.preparation;
            self.retry_plan = None;
        }
        state.runtime_bundle.revision = revision;
        state.runtime_bundle.installed = Some(pending.update.desired);
        state.runtime_bundle.preparing = None;
        state.runtime_bundle.preparing_model_identity = None;
        self.state = state;
        let before = self.state.commit_sequence;
        let committed = self.publish().map_err(Arc::new);
        let inputs_changed =
            self.settle_input_installations(pending.generation, committed.as_ref().err());
        if inputs_changed || self.state.commit_sequence == before {
            self.publish_snapshot();
        }
        let result = committed.map(|()| Arc::new(self.state.clone()));
        if let Some(run) = self.active.as_mut()
            && run.waiting_for_runtime == Some(pending.generation)
        {
            run.waiting_for_runtime = None;
            if let Err(error) = &result {
                run.fault
                    .get_or_insert_with(|| ThreadError::RuntimeInstallation(error.clone()));
            }
        }
        pending.result.send_replace(InstallState::Finished(result));
    }

    pub(super) fn retire_revoked_runtime_tools(&mut self) -> Result<(), ThreadError> {
        if !self
            .authorization_dirty
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return Ok(());
        }
        let retired_catalog = self.tools.retire_revoked();
        let revoked = self
            .executing_authorities
            .iter()
            .filter(|(_, authority)| !authority.authorization_active())
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let has_stale_permissions = self
            .permission_leases
            .values()
            .any(|authority| !authority.authorization_active());
        if !retired_catalog && revoked.is_empty() && !has_stale_permissions {
            return Ok(());
        }
        self.revoked_runtime_tools = true;
        self.retry_plan = None;
        self.revoke_stale_permissions()?;
        for id in revoked {
            self.cancel_task(&id)?;
        }
        self.publish()?;
        self.publish_snapshot();
        Ok(())
    }

    fn retire_runtime_model(&mut self, mut model: DynModelSession) {
        self.runtime_model_jobs += 1;
        self.maintenance.push(Box::pin(async move {
            let result = model.close().await;
            super::execution::MaintenanceCompletion::RetiredRuntimeModel { model, result }
        }));
    }

    pub(super) fn finish_retired_runtime_model(
        &mut self,
        model: DynModelSession,
        result: Result<(), ModelError>,
    ) {
        self.runtime_model_jobs -= 1;
        if let Err(error) = result {
            let error = Arc::new(error);
            self.state.runtime_bundle.model_cleanup_failure = Some(error.clone());
            self.retired_runtime_models.push((model, error));
            self.publish_snapshot();
        }
    }

    pub(super) fn retry_retired_runtime_models(&mut self) {
        self.state.runtime_bundle.model_cleanup_failure = None;
        for (model, _) in std::mem::take(&mut self.retired_runtime_models) {
            self.retire_runtime_model(model);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::{ToolCallPolicy, TypedTool, prepare_registration, prepare_tool};
    use crate::model::{Model, ModelFactory, ModelFailureKind};
    use crate::thread::handle::{LoopEvent, OwnerCommand};
    use crate::tool::opaque::{Registration, RuntimeTool, ToolAuthorization};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::{sync::Mutex, time::Duration};
    use tokio::sync::Notify;

    #[derive(Clone, Default)]
    struct HeldOpen {
        entered: Arc<Notify>,
        finish: Arc<Notify>,
    }

    impl Model for HeldOpen {
        async fn open_session(&self) -> Result<DynModelSession, ModelError> {
            self.entered.notify_one();
            self.finish.notified().await;
            Err(ModelError {
                context_recovery: None,
                kind: ModelFailureKind::Unavailable,
                details: None,
                usage: Box::default(),
                source: None,
            })
        }
    }

    fn candidate(host: &AgentHost, name: &str, model: HeldOpen) -> RuntimeBundle {
        let mut bundle = RuntimeBundle::model_only(
            host,
            &host.snapshot(),
            RuntimeModel::new(name.into(), ModelFactory::new(model), None),
        );
        bundle.wait_for_model_before_input = true;
        bundle
    }

    fn input(id: &str) -> input::ThreadInput {
        input::ThreadInput {
            id: id.into(),
            purpose: input::InputPurpose::Queued,
            payload: OpaquePayload::text(id),
            context: vec![ContextContent::Text { text: id.into() }],
        }
    }

    macro_rules! revocable_probe {
        ($probe:ident, $build:ident, $name:literal) => {
            struct $probe {
                closes: Arc<AtomicUsize>,
            }

            impl TypedTool for $probe {
                const NAME: &'static str = $name;
                const DESCRIPTION: &'static str = "Authorization retirement probe";
                type Args = std::collections::BTreeMap<String, serde_json::Value>;
                type Context = ();
                type Output = ();
                type Error = std::io::Error;

                async fn execute(&self, _: Self::Args, _: ()) -> Result<(), Self::Error> {
                    unreachable!("a revocable probe is never executed")
                }

                async fn close(&self) -> Result<(), Self::Error> {
                    self.closes.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            }

            fn $build(authorization: &ToolAuthorization, closes: Arc<AtomicUsize>) -> Registration {
                let binding = prepare_tool::<$probe>().unwrap();
                prepare_registration(
                    $probe::NAME,
                    binding.definition(),
                    ToolCallPolicy::DirectOnly,
                )
                .unwrap()
                .attach(RuntimeTool::new(binding.attach($probe { closes })))
                .guard_authorization(authorization)
            }
        };
    }

    revocable_probe!(AlphaProbe, revocable_alpha, "alpha_probe");
    revocable_probe!(BetaProbe, revocable_beta, "beta_probe");
    revocable_probe!(GammaProbe, revocable_gamma, "gamma_probe");

    fn take_commands(inbox: &mut super::super::command_queue::CommandInbox) -> Vec<OwnerCommand> {
        let mut taken = Vec::new();
        inbox.take_all(&mut taken);
        taken
    }

    fn reader_fixture(
        host: &AgentHost,
    ) -> (
        RuntimeBindingReader,
        Arc<AtomicBool>,
        super::super::command_queue::CommandSender,
        super::super::command_queue::CommandInbox,
    ) {
        let snapshot = Arc::new(host.snapshot());
        let (_publications, publications) =
            tokio::sync::watch::channel(super::super::subscription::OwnerPublication {
                snapshot,
                binding: None,
            });
        let (sender, inbox) = super::super::command_queue::new();
        let dirty = Arc::new(AtomicBool::new(false));
        let reader = RuntimeBindingReader {
            snapshots: publications,
            commands: sender.downgrade(),
            authorization_dirty: dirty.clone(),
        };
        (reader, dirty, sender, inbox)
    }

    #[tokio::test]
    async fn assigned_installation_failure_does_not_fail_another_candidates_waiter() {
        assert_waiter_keeps_its_own_candidate(false).await;
    }

    #[tokio::test]
    async fn first_restored_turn_does_not_lose_another_candidates_waiter() {
        assert_waiter_keeps_its_own_candidate(true).await;
    }

    async fn assert_waiter_keeps_its_own_candidate(restored: bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            let host = AgentHost::start_current("candidate-queue".into(), None).unwrap();
            let host = if restored {
                let saved = host.export_state().await.unwrap();
                host.close().await.unwrap();
                AgentHost::restore_current(saved.into_current(), None).unwrap()
            } else {
                host
            };
            let first = HeldOpen::default();
            let second = HeldOpen::default();
            let first_receipt = host
                .apply_runtime_update(candidate(&host, "first", first.clone()))
                .await
                .unwrap();
            first.entered.notified().await;
            let drive = Some(input::InputDriverOptions {
                max_model_steps: ModelStepLimit::Unlimited,
            });
            host.submit_input(input("assigned"), drive).await.unwrap();
            let mut snapshots = host.subscribe();
            loop {
                let snapshot = snapshots.next().await.unwrap();
                if snapshot.execution.is_some() {
                    assert!(snapshot.turns.is_empty());
                    break;
                }
            }

            let mut update = candidate(&host, "second", second.clone());
            let (_, mut commits) = host.observe();
            let mailbox = host.commands.clone();
            let (reply, accepted) = tokio::sync::oneshot::channel();
            let reply = Mutex::new(Some(reply));
            // The owner drains this input after staging the second candidate and before
            // finishing the Turn assigned to the first candidate.
            update.is_current = Arc::new(move || {
                if let Some(reply) = reply.lock().unwrap().take() {
                    assert!(
                        mailbox
                            .send(
                                (UserCommand::SubmitInput(input("next"), drive, Vec::new(), reply))
                                    .into()
                            )
                            .is_ok()
                    );
                }
                true
            });
            let second_receipt = host.apply_runtime_update(update).await.unwrap();
            accepted.await.unwrap().unwrap();
            let stale = first_receipt.installed().await.unwrap_err();
            first.finish.notify_one();
            second.entered.notified().await;

            loop {
                let snapshot = snapshots.next().await.unwrap();
                if let Some(input::InputInstallation::Failed(error)) =
                    snapshot.input_installations.get("assigned")
                {
                    assert!(Arc::ptr_eq(error, &stale));
                    assert!(matches!(
                        snapshot.input_installations.get("next"),
                        Some(input::InputInstallation::Waiting { .. })
                    ));
                    assert!(!matches!(
                        snapshot.input_execution,
                        input::InputExecution::Failed { .. }
                    ));
                    if restored {
                        assert!(matches!(
                            snapshot.input_execution,
                            input::InputExecution::Paused
                        ));
                    }
                    break;
                }
            }
            loop {
                let commit = commits.next().await.unwrap().unwrap();
                if let Some(turn) = &commit.effect.turn
                    && turn.input_id.as_deref() == Some("assigned")
                {
                    assert_ne!(turn.state, TurnState::Running);
                    assert_eq!(turn.model_steps, 0);
                    break;
                }
            }

            second.finish.notify_one();
            let failure = second_receipt.installed().await.unwrap_err();
            loop {
                let snapshot = snapshots.next().await.unwrap();
                if let Some(input::InputInstallation::Failed(error)) =
                    snapshot.input_installations.get("next")
                {
                    assert!(Arc::ptr_eq(error, &failure));
                    break;
                }
            }
            host.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn paused_owner_authorization_notifications_coalesce_into_one_dirty_wakeup() {
        let host = AgentHost::start_current("authorization-coalesce".into(), None).unwrap();
        let (reader, dirty, _sender, mut inbox) = reader_fixture(&host);
        // The owner cannot run while this task stays synchronous, so repeated host notifications
        // arrive as one burst against the still-dirty flag.
        for _ in 0..3 {
            reader.authorization_changed();
        }
        assert!(dirty.load(Ordering::Acquire));
        let taken = take_commands(&mut inbox);
        assert_eq!(
            taken.len(),
            1,
            "a paused owner receives exactly one dirty wakeup for the whole burst"
        );
        let OwnerCommand::Runtime(command) = taken.into_iter().next().unwrap() else {
            panic!("expected the runtime authorization event");
        };
        assert!(matches!(*command, LoopEvent::RuntimeAuthorizationChanged));

        // More notifications while the flag is still dirty add no further wakeup.
        for _ in 0..1_000 {
            reader.authorization_changed();
        }
        assert!(take_commands(&mut inbox).is_empty());

        // The owner clears the flag before scanning real authorizations. A change landing after
        // swap(false), while that scan runs, must post its own wakeup and stay dirty.
        assert!(dirty.swap(false, Ordering::AcqRel));
        reader.authorization_changed();
        assert!(dirty.load(Ordering::Acquire));
        let post_scan = take_commands(&mut inbox);
        assert_eq!(
            post_scan.len(),
            1,
            "the old wakeup must not swallow a change in the scan window"
        );
        let OwnerCommand::Runtime(command) = post_scan.into_iter().next().unwrap() else {
            panic!("expected the runtime authorization event");
        };
        assert!(matches!(*command, LoopEvent::RuntimeAuthorizationChanged));

        // A change recorded before swap(false) needs no payload: the scan reads real authority.
        assert!(dirty.swap(false, Ordering::AcqRel));
        assert!(!dirty.load(Ordering::Acquire));
        host.close().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn authorization_notifications_ignore_a_closed_queue_and_a_dead_weak_reference() {
        let host = AgentHost::start_current("authorization-closed".into(), None).unwrap();
        let (reader, dirty, sender, inbox) = reader_fixture(&host);
        // The owner closed the queue while a strong sender is still alive.
        drop(inbox);
        reader.authorization_changed();
        assert!(dirty.load(Ordering::Acquire));
        assert!(
            reader.commands.upgrade().is_some(),
            "the allocation is alive while a strong sender remains"
        );
        // A failed send is final: it neither retries nor clears the dirty state.
        assert!(dirty.swap(false, Ordering::AcqRel));
        // Once every strong sender is gone the weak reference cannot upgrade.
        drop(sender);
        assert!(reader.commands.upgrade().is_none());
        reader.authorization_changed();
        assert!(dirty.load(Ordering::Acquire));

        // The same no-op behavior after closing a real owner.
        let closed = AgentHost::start_current("authorization-host-closed".into(), None).unwrap();
        let reader = closed.runtime_binding();
        closed.close().await.unwrap();
        reader.authorization_changed();
        assert_eq!(closed.snapshot().lifecycle, ThreadLifecycle::Closed);
        drop(closed);
        reader.authorization_changed();
        assert!(reader.commands.upgrade().is_none());
        host.close().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn latest_revocations_are_retired_from_the_owner_scan_state() {
        let host = AgentHost::start_current("authorization-latest".into(), None).unwrap();
        let read = host.runtime_binding();
        let alpha = ToolAuthorization::unique();
        let beta = ToolAuthorization::unique();
        let alpha_closes = Arc::new(AtomicUsize::new(0));
        let beta_closes = Arc::new(AtomicUsize::new(0));
        host.register_tools(vec![
            revocable_alpha(&alpha, alpha_closes.clone()),
            revocable_beta(&beta, beta_closes.clone()),
        ])
        .await
        .unwrap();

        // Both revocations land before the owner runs, and the second notification coalesces
        // into the first. The scan must still reflect the latest authorization state.
        alpha.revoke();
        read.authorization_changed();
        beta.revoke();
        read.authorization_changed();
        assert_eq!(alpha_closes.load(Ordering::SeqCst), 0);
        assert_eq!(beta_closes.load(Ordering::SeqCst), 0);
        let mut snapshots = host.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = snapshots.next().await.unwrap();
                if snapshot.tool_cleanup.pending == 0
                    && snapshot.tool_cleanup.failures.is_empty()
                    && alpha_closes.load(Ordering::SeqCst) == 1
                    && beta_closes.load(Ordering::SeqCst) == 1
                {
                    break;
                }
            }
        })
        .await
        .expect("one dirty wakeup retires both revoked executors");

        // A later revocation after the scan already settled posts another dirty wakeup and is
        // reflected on resume as well.
        let gamma = ToolAuthorization::unique();
        let gamma_closes = Arc::new(AtomicUsize::new(0));
        host.register_tools(vec![revocable_gamma(&gamma, gamma_closes.clone())])
            .await
            .unwrap();
        gamma.revoke();
        read.authorization_changed();
        let mut snapshots = host.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = snapshots.next().await.unwrap();
                if snapshot.tool_cleanup.pending == 0
                    && snapshot.tool_cleanup.failures.is_empty()
                    && gamma_closes.load(Ordering::SeqCst) == 1
                {
                    break;
                }
            }
        })
        .await
        .expect("a revocation after the previous scan is reflected too");
        assert_eq!(alpha_closes.load(Ordering::SeqCst), 1);
        assert_eq!(beta_closes.load(Ordering::SeqCst), 1);
        host.close().await.unwrap();
    }
}
