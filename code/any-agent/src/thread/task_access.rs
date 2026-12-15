//! Restricted task capabilities; weak commands never keep their Thread alive.
use super::*;
use crate::tool::opaque::{ProcessBootstrap, ToolAuthorization};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Mutex, RwLock, Weak},
};

const COMPLETED_LEDGER_CAPACITY: usize = 256;

/// Bounded in-memory ledger of recently completed tasks and their deliveries.
#[derive(Debug, Default)]
pub(super) struct CompletedTaskLedger {
    order: VecDeque<String>,
    by_id: BTreeMap<String, cold::DurableToolTask>,
    by_call_id: BTreeMap<String, String>,
}

impl CompletedTaskLedger {
    pub(super) fn record(&mut self, task: task::TaskRecord, delivery: Option<ToolDelivery>) {
        if !task.status.is_terminal() {
            return;
        }
        let id = task.id.clone();
        let call_id = task.call_id.clone();
        if let Some(existing) = self.by_id.get_mut(&id) {
            if existing.task == task && existing.delivery.is_none() {
                existing.delivery = delivery;
            }
            return;
        }
        self.order.push_back(id.clone());
        if self.order.len() > COMPLETED_LEDGER_CAPACITY
            && let Some(evicted_id) = self.order.pop_front()
            && let Some(removed) = self.by_id.remove(&evicted_id)
        {
            self.by_call_id.remove(&removed.task.call_id);
        }
        self.by_call_id.insert(call_id, id.clone());
        self.by_id
            .insert(id, cold::DurableToolTask { task, delivery });
    }

    pub(super) fn get(&self, id: &str) -> Option<cold::DurableToolTask> {
        self.by_id
            .get(id)
            .or_else(|| {
                self.by_call_id
                    .get(id)
                    .and_then(|task_id| self.by_id.get(task_id))
            })
            .cloned()
    }
}

/// The invocation owns this guard even if the author retains clones of its TaskAccess.
pub(crate) struct ProcessBootstrapGuard(Arc<Mutex<Option<ProcessBootstrap>>>);

impl Drop for ProcessBootstrapGuard {
    fn drop(&mut self) {
        let bootstrap = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        // Dropping the author's reservation may take its manager's admission lock.
        drop(bootstrap);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TaskReader {
    snapshots: watch::Receiver<super::subscription::OwnerPublication>,
    effect_window: Arc<EffectWindow>,
    completed_tasks: Arc<RwLock<CompletedTaskLedger>>,
    storage: Option<Weak<dyn cold::ErasedStorage>>,
    thread_id: String,
}

impl TaskReader {
    pub(super) fn new(owner: &Owner) -> Self {
        Self {
            snapshots: owner.publish.subscribe(),
            effect_window: owner.effect_window.clone(),
            completed_tasks: owner.completed_tasks.clone(),
            storage: owner
                .cold
                .as_ref()
                .map(|storage| Arc::downgrade(&storage.0)),
            thread_id: owner.id.clone(),
        }
    }

    pub(crate) fn list(&self) -> Vec<task::TaskRecord> {
        self.snapshots.borrow().tasks.values().cloned().collect()
    }

    pub(crate) fn list_including_terminal(&self) -> Vec<task::TaskRecord> {
        let snapshot = self.snapshots.borrow();
        snapshot
            .tasks
            .values()
            .chain(snapshot.terminal_tasks.iter())
            .cloned()
            .collect()
    }

    /// Reads immutable task metadata without consuming a message or result.
    ///
    /// # Errors
    /// Rejects a task not owned by this Thread.
    pub(crate) fn get(&self, id: &str) -> Result<task::TaskRecord, ThreadError> {
        let snapshot = self.snapshots.borrow();
        snapshot
            .tasks
            .get(id)
            .or_else(|| {
                snapshot
                    .terminal_tasks
                    .iter()
                    .find(|record| record.id == id)
            })
            .cloned()
            .ok_or_else(|| ThreadError::TaskNotFound { task_id: id.into() })
    }

    pub(crate) fn preview(&self, id: &str) -> String {
        self.snapshots
            .borrow()
            .tool_progress
            .get(id)
            .map_or_else(String::new, super::background::preview_progress)
    }

    /// Observes an owned task until it stops accepting work. This is a read capability;
    /// it neither controls the target nor consumes events or results.
    fn completed(&self, id: &str) -> Option<cold::DurableToolTask> {
        self.completed_tasks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
    }

    pub(crate) async fn durable<F: std::future::Future<Output = Result<(), ThreadError>>>(
        &self,
        id: &str,
        cancellation: &CancellationToken,
        validate: impl FnOnce() -> F,
    ) -> Result<Option<cold::DurableToolTask>, ThreadError> {
        let cached = self.completed(id);
        if cached.as_ref().is_some_and(|fact| fact.delivery.is_some()) {
            return Ok(cached);
        }
        {
            let snapshot = self.snapshots.borrow();
            if let Some(task) = snapshot
                .tasks
                .get(id)
                .or_else(|| snapshot.tasks.values().find(|task| task.call_id == id))
                && task.status.is_terminal()
                && let Some(delivery) = snapshot
                    .deliveries
                    .iter()
                    .find(|delivery| delivery.call_id == task.call_id)
            {
                return Ok(Some(cold::DurableToolTask {
                    task: task.clone(),
                    delivery: Some(delivery.clone()),
                }));
            }
        }
        if let Some(fact) = recent_effect_fact(&self.effect_window, |effect| {
            let task = effect
                .tasks
                .iter()
                .find(|task| task.status.is_terminal() && (task.id == id || task.call_id == id))?;
            let delivery = effect
                .deliveries
                .iter()
                .find(|delivery| delivery.call_id == task.call_id)?;
            Some(cold::DurableToolTask {
                task: task.clone(),
                delivery: Some(delivery.clone()),
            })
        }) {
            return Ok(Some(fact));
        }
        let Some(storage) = self.storage.as_ref().and_then(Weak::upgrade) else {
            return Ok(cached);
        };
        let saved = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ThreadError::Cancelled),
            read = storage.read_saved_tool_task(&self.thread_id, id) => read,
        };
        validate().await?;
        let saved = saved.map_err(|error| ThreadError::Storage(Arc::new(error)))?;
        if let Some(fact) = &saved {
            let task = &fact.task;
            if (task.id != id && task.call_id != id)
                || task.id != format!("task:{}", task.call_id)
                || !task.status.is_terminal()
                || task.invocation.as_ref().is_some_and(|invocation| {
                    invocation.call_id != task.call_id || invocation.tool_id != task.tool_id
                })
                || fact.delivery.as_ref().is_some_and(|delivery| {
                    delivery.call_id != task.call_id
                        || delivery.tool_id != task.tool_id
                        || task.status != task::TaskStatus::from_outcome(&delivery.outcome)
                        || match &delivery.target {
                            ToolDeliveryTarget::Nested { parent_call_id } => {
                                task.parent_call_id.as_ref() != Some(parent_call_id)
                            }
                            _ => {
                                task.parent_call_id.is_some()
                                    && task.kind != task::TaskKind::Process
                            }
                        }
                })
            {
                return Err(ThreadError::InvalidIdentity);
            }
        }
        Ok(saved.or(cached))
    }
}

/// Thread-local task reads and explicitly granted controls for one running tool call.
#[derive(Debug, Clone)]
pub struct TaskAccess {
    executor: crate::tool::opaque::ExecutionAuthority,
    authorization: Option<crate::tool::opaque::ToolAuthorization>,
    pub(crate) reader: TaskReader,
    cancellation: CancellationToken,
    commands: mpsc::WeakSender<handle::LoopEvent>,
    caller: String,
    may_cancel: bool,
    nested_catalog: Arc<[NestedToolDeclaration]>,
    process_bootstrap: Option<Arc<Mutex<Option<ProcessBootstrap>>>>,
    pub(super) nested_invocations: Arc<std::sync::Mutex<Vec<String>>>,
}

/// One frozen binding visible to nested invocations, with its host declaration.
#[derive(Debug, Clone)]
pub struct NestedToolDeclaration {
    pub declaration: ModelToolDeclaration,
    pub parallel: bool,
    pub execution: crate::tool::opaque::ExecutionMode,
}
impl TaskAccess {
    /// Ask while the invocation is running, without completing or replaying it.
    /// Dropping this future withdraws the pending request.
    ///
    /// # Errors
    /// The caller must still be running with the interaction capability.
    pub async fn interact(
        &self,
        payload: OpaquePayload,
    ) -> Result<interactions::InteractionResponse, ThreadError> {
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let cancellation = self.cancellation.child_token();
        let _withdraw = cancellation.clone().drop_guard();
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::LiveInteraction {
                caller: self.caller.clone(),
                authority: self.executor.clone(),
                payload,
                cancellation,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        let answer = response.await.map_err(|_| ThreadError::Closed)??;
        self.validate_execution().await?;
        Ok(answer)
    }

    /// Owner-assigned identity of the invocation holding this capability.
    /// Reading it neither creates a task nor grants additional control permission.
    pub fn current_task_id(&self) -> &str {
        &self.caller
    }

    /// Transfers this Process invocation's original reservation to its authorized author once.
    /// Other calls and the context used during policy evaluation have no reservation.
    pub fn take_process_bootstrap(&self) -> Option<ProcessBootstrap> {
        let slot = self.process_bootstrap.as_ref()?;
        let mut bootstrap = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.cancellation.is_cancelled() {
            return None;
        }
        bootstrap.take()
    }

    pub(crate) fn offer_process_bootstrap(
        &mut self,
        bootstrap: ProcessBootstrap,
    ) -> ProcessBootstrapGuard {
        let slot = Arc::new(Mutex::new(Some(bootstrap)));
        self.process_bootstrap = Some(Arc::clone(&slot));
        ProcessBootstrapGuard(slot)
    }

    pub(crate) async fn wait_process_durable(&self, fence: u64) -> Result<(), ThreadError> {
        if self.reader.storage.is_none() {
            return Ok(());
        }
        let mut snapshots = self.reader.snapshots.clone();
        loop {
            let (durable, failed) = {
                let snapshot = snapshots.borrow_and_update();
                self.ensure_running(&snapshot)?;
                (
                    snapshot.persistence.durable_sequence >= fence,
                    snapshot.persistence.error.is_some(),
                )
            };
            if failed {
                self.validate_execution().await?;
            }
            if durable {
                return Ok(());
            }
            tokio::select! {
                biased;
                () = self.cancellation.cancelled() => return Err(ThreadError::Cancelled),
                changed = snapshots.changed() => changed.map_err(|_| ThreadError::Closed)?,
            }
        }
    }

    pub(crate) fn with_nested_plan(
        mut self,
        plan: Option<Arc<crate::tool::opaque::ToolPlan>>,
    ) -> Self {
        self.nested_catalog = plan
            .as_ref()
            .map(|plan| {
                plan.nested()
                    .map(|(tool, parallel)| NestedToolDeclaration {
                        declaration: tool.declaration().clone(),
                        parallel,
                        execution: tool.execution_mode(),
                    })
                    .collect::<Vec<_>>()
                    .into()
            })
            .unwrap_or_else(|| Arc::from([]));
        self
    }
    pub fn nested_tools(&self) -> Vec<NestedToolDeclaration> {
        self.nested_catalog.to_vec()
    }
    /// Owner-assigned identities of this invocation's admitted children, in submission order.
    /// This derived index contains no executors or grants.
    pub fn nested_call_ids(&self) -> Vec<String> {
        self.nested_invocations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    /// Dispatches through the original owner. No executor or grant crosses this capability.
    /// A committed terminal fact includes failed and cancelled outcomes. An error means the call
    /// could not be admitted or its completion could not be obtained from the owner.
    pub async fn call_nested(
        &self,
        tool_id: String,
        arguments: OpaquePayload,
        cancellation: CancellationToken,
    ) -> Result<ToolCompletion, ThreadError> {
        if self.nested_catalog.is_empty() {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::InvokeNested {
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                tool_id,
                arguments,
                cancellation,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }
    /// Admits a detached Process using the frozen Spawned binding.
    pub async fn spawn_nested(
        &self,
        tool_id: String,
        arguments: OpaquePayload,
    ) -> Result<task::TaskReceipt, ThreadError> {
        let cancellation = self.cancellation.child_token();
        let _admission = cancellation.clone().drop_guard();
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::SpawnNested {
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                tool_id,
                arguments,
                cancellation,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Waits for every admitted child to settle, even after the program was cancelled.
    pub async fn drain_nested(&self) -> Result<(), ThreadError> {
        let mut snapshots = self.reader.snapshots.clone();
        loop {
            if !snapshots.borrow_and_update().tasks.values().any(|task| {
                matches!(&task.lifetime_owner, task::LifetimeOwner::Program(id) if id == &self.caller)
                    && !task.status.is_terminal()
            }) {
                return Ok(());
            }
            snapshots.changed().await.map_err(|_| ThreadError::Closed)?;
        }
    }
    pub(super) fn new(
        owner: &Owner,
        caller: &str,
        executor: &crate::tool::opaque::FrozenTool,
        cancellation: CancellationToken,
    ) -> Self {
        let permissions = executor.task_permissions();
        Self {
            executor: executor.authority(),
            authorization: permissions.authorization,
            reader: TaskReader::new(owner),
            cancellation,
            commands: owner.task_commands.clone(),
            caller: format!("task:{caller}"),
            may_cancel: permissions.cancel,
            nested_catalog: Arc::from([]),
            process_bootstrap: None,
            nested_invocations: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// Publishes an opaque execution receipt through the reliable Thread effect queue.
    /// The host folds each committed receipt into durable accounting; it never changes model context.
    ///
    /// # Errors
    /// Rejects completed callers and closed owners. Cancellation or revoked execution permission does
    /// not reject an already incurred receipt; this operation grants no execution permission.
    pub async fn record_observation(&self, payload: OpaquePayload) -> Result<(), ThreadError> {
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::RecordTaskObservation {
                caller: self.caller.clone(),
                payload,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Registers a durable model review bound to this running task's Thread and Turn.
    pub async fn begin_model_review(
        &self,
    ) -> Result<ModelCallPort, crate::model::ModelMemberError> {
        use crate::model::ModelMemberError;
        let (reply, response) = oneshot::channel();
        self.commands
            .upgrade()
            .ok_or(ModelMemberError::Closed)?
            .send(handle::LoopEvent::OpenAuxiliaryModel {
                caller: Some(self.caller.clone()),
                turn_id: None,
                reply,
            })
            .await
            .map_err(|_| ModelMemberError::Closed)?;
        response.await.map_err(|_| ModelMemberError::Closed)?
    }

    /// Revalidates this caller's frozen execution authority with its original owner.
    ///
    /// # Errors
    /// Rejects expired or revoked invocations and a closed owner.
    pub async fn validate_execution(&self) -> Result<(), ThreadError> {
        self.validate_execution_with_discovery(None)
            .await
            .map(|_| ())
    }

    pub(crate) async fn validate_execution_with_discovery(
        &self,
        discovery: Option<crate::tool::opaque::DiscoveryPlan>,
    ) -> Result<Arc<[crate::tool::opaque::ToolCatalogEntry]>, ThreadError> {
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::ValidateExecution {
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                discovery,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Requests one execution decision for this exact running call and waits without consuming context.
    ///
    /// # Errors
    /// Rejects expired or revoked callers, cancellation, conflicting repeated prompts and closed owners.
    pub async fn request_execution_permission(
        &self,
        payload: OpaquePayload,
        cancellation: CancellationToken,
    ) -> Result<permissions::PermissionDecision, ThreadError> {
        if cancellation.is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::RequestPermission {
                caller: self.caller.clone(),
                authority: self.executor.clone(),
                payload,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        let record = response.await.map_err(|_| ThreadError::Closed)??;
        let mut snapshots = self.reader.snapshots.clone();
        loop {
            if cancellation.is_cancelled() {
                return Err(ThreadError::Cancelled);
            }
            {
                let snapshot = snapshots.borrow_and_update();
                self.ensure_running(&snapshot)?;
                let current = snapshot
                    .permissions
                    .get(&record.id)
                    .ok_or(ThreadError::InvalidIdentity)?;
                match current.state {
                    permissions::PermissionState::Allowed => {
                        return Ok(permissions::PermissionDecision::Allow);
                    }
                    permissions::PermissionState::Denied => {
                        return Ok(permissions::PermissionDecision::Deny);
                    }
                    permissions::PermissionState::Cancelled => return Err(ThreadError::Cancelled),
                    permissions::PermissionState::Pending => {}
                }
            }
            tokio::select! {
                _ = cancellation.cancelled() => return Err(ThreadError::Cancelled),
                changed = snapshots.changed() => changed.map_err(|_| ThreadError::Closed)?,
            }
        }
    }

    /// Reports one increment of this running call's live output without committing history or model
    /// context.
    ///
    /// The producer sends only what changed — one chunk for an append, or the whole bounded window
    /// when it rolled over — and the owner charges the resulting accepted total against the call's
    /// reliable output quota before it accepts the increment. A refused increment therefore leaves
    /// the accepted output exactly as it was, and the producer never keeps a second full copy of the
    /// output it is streaming.
    ///
    /// # Errors
    /// Rejects an output identity or total beyond the live bound, an expired or revoked executor
    /// and a closed owner.
    pub async fn report_output(
        &self,
        update: crate::model::ToolProgressUpdate,
    ) -> Result<(), ThreadError> {
        self.ensure_running(&self.reader.snapshots.borrow())?;
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::ToolProgress {
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                update,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Publishes the confirmed execution target through the live observation and Current ports.
    ///
    /// Repeating the same report is idempotent. Text output has its own limits and part versions.
    ///
    /// # Errors
    /// Rejects an empty domain, a different second report, an expired or revoked executor,
    /// and a closed owner.
    pub async fn report_execution_metadata(
        &self,
        execution: crate::model::ToolExecutionMetadata,
    ) -> Result<(), ThreadError> {
        self.ensure_running(&self.reader.snapshots.borrow())?;
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::ToolExecutionMetadata {
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                execution,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Reports that this running call's accepted output could not be stored.
    ///
    /// A capture write or archive failure is a fact about accepted output, not about the call's final
    /// result, so the tool reports it through this reliable, bounded channel as soon as it happens:
    /// the owner latches the typed fault — and blocks other model/tool admission — before the call
    /// returns, instead of only when `execute` unwinds. The fault keeps its
    /// [`cold::OutputRetryObligation`], so the pause stays until that exact obligation is retried and
    /// its bytes really stored; a healthy history write cannot stand in for it.
    ///
    /// # Errors
    /// Rejects an expired or revoked executor and a closed owner; the latch itself is idempotent.
    pub async fn report_output_storage_fault(
        &self,
        fault: Arc<cold::OutputStorageFault>,
    ) -> Result<(), ThreadError> {
        self.ensure_running(&self.reader.snapshots.borrow())?;
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::ToolOutputStorageFault {
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                fault,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Lists this Thread's immutable task metadata in stable task-identity order.
    /// Reading does not consume messages, authorize cancellation or keep the owner alive.
    pub fn list(&self) -> Vec<task::TaskRecord> {
        self.reader.list()
    }
    pub fn get(&self, id: &str) -> Result<task::TaskRecord, ThreadError> {
        self.reader.get(id)
    }

    pub async fn observe_task_stop(&self, id: &str) -> Result<(), ThreadError> {
        let mut snapshots = self.reader.snapshots.clone();
        loop {
            {
                let snapshot = snapshots.borrow_and_update();
                self.ensure_running(&snapshot)?;
                let target = snapshot
                    .tasks
                    .get(id)
                    .or_else(|| snapshot.terminal_tasks.iter().find(|task| task.id == id))
                    .ok_or_else(|| ThreadError::TaskNotFound { task_id: id.into() })?;
                if target.status.is_terminal() || target.cancel_requested {
                    return Ok(());
                }
            }
            tokio::select! {
                _ = self.cancellation.cancelled() => return Err(ThreadError::Cancelled),
                changed = snapshots.changed() => changed.map_err(|_| ThreadError::Closed)?,
            }
        }
    }

    /// Reads a terminal result; `None` means execution has not committed a terminal state.
    ///
    /// # Errors
    /// Rejects unknown tasks or an inconsistent terminal result reference.
    pub fn result(&self, id: &str) -> Result<Option<ToolDelivery>, ThreadError> {
        let snapshot = self.reader.snapshots.borrow();
        self.ensure_running(&snapshot)?;
        let task = snapshot
            .tasks
            .get(id)
            .or_else(|| {
                snapshot
                    .terminal_tasks
                    .iter()
                    .find(|record| record.id == id)
            })
            .ok_or_else(|| ThreadError::TaskNotFound { task_id: id.into() })?;

        if !task.status.is_terminal() {
            return Ok(None);
        }
        if let Some(delivery) = self
            .reader
            .completed(id)
            .filter(|fact| fact.task.id == id)
            .and_then(|fact| fact.delivery)
        {
            return Ok(Some(delivery));
        }
        // A result still owed to model context is resident. Unsaved results remain in the
        // reliable effect window and older results are accessible through `durable`.
        let call_id = task.call_id.as_str();
        if let Some(delivery) = snapshot
            .deliveries
            .iter()
            .find(|delivery| delivery.call_id == call_id)
        {
            return Ok(Some(delivery.clone()));
        }
        match recent_effect_fact(&self.reader.effect_window, |effect| {
            effect
                .deliveries
                .iter()
                .rev()
                .find(|delivery| delivery.call_id == call_id)
                .cloned()
        }) {
            Some(delivery) => Ok(Some(delivery)),
            None => Err(ThreadError::InvalidOutput),
        }
    }

    /// Reads a terminal task and its original delivery from the live window or attached History.
    /// A missing identity remains unknown. No execution or delivery is repeated.
    pub async fn durable(&self, id: &str) -> Result<Option<cold::DurableToolTask>, ThreadError> {
        self.validate_execution().await?;
        self.reader
            .durable(id, &self.cancellation, || self.validate_execution())
            .await
    }

    /// Requests cancellation only while the granted caller task is still active.
    ///
    /// # Errors
    /// Rejects missing permission, expired callers, unknown targets or a closed owner.
    pub async fn cancel(&self, id: String) -> Result<task::TaskCancellationReceipt, ThreadError> {
        if !self.may_cancel {
            return Err(ThreadError::TaskAccessDenied);
        }
        self.validate_execution().await?;
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::ToolCancelTask {
                caller: self.caller.clone(),
                authorization: self.authorization.clone(),
                target: id.clone(),
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        match response.await.map_err(|_| ThreadError::Closed)? {
            Ok(receipt) => Ok(receipt),
            // The owner's terminal task ledger is bounded, so a finished task that left it is
            // adjudicated from the durable task lifecycle instead of being reported as unknown.
            // A durable terminal row is already finished, and a recorded cancellation request is
            // already requested: neither answer revives the task nor starts new work.
            Err(ThreadError::TaskNotFound { .. }) => {
                match self.durable(&id).await? {
                    Some(fact)
                        if fact.task.id == id
                            && fact.task.kind == task::TaskKind::Program
                            && fact.task.status.is_terminal() =>
                    {
                        Ok(task::TaskCancellationReceipt::AlreadyFinished)
                    }
                    Some(fact)
                        if fact.task.id == id
                            && fact.task.kind == task::TaskKind::Program
                            && fact.task.cancel_requested =>
                    {
                        Ok(task::TaskCancellationReceipt::AlreadyRequested)
                    }
                    // A still-running task the owner does not know about is a real inconsistency:
                    // report it instead of inventing a cancellation receipt.
                    _ => Err(ThreadError::TaskNotFound { task_id: id }),
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn authorize_process(&self, tool_id: &str) -> Result<(), ThreadError> {
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::AuthorizeProcess {
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                tool_id: tool_id.to_owned(),
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Lists current Process records permitted by the frozen bindings of the calling Program
    /// or of the Program that invoked this tool.
    pub async fn list_processes(
        &self,
        domain: Option<&str>,
    ) -> Result<Vec<task::TaskRecord>, ThreadError> {
        self.validate_execution().await?;
        let mut tasks = Vec::new();
        let mut allowed = BTreeMap::new();
        for task in self
            .list()
            .into_iter()
            .filter(|task| super::process_delivery::validate_target(task, domain).is_ok())
        {
            let authorized = match allowed.get(&task.tool_id) {
                Some(allowed) => *allowed,
                None => {
                    let authorized = match self.authorize_process(&task.tool_id).await {
                        Ok(()) => true,
                        Err(ThreadError::ToolPermissionRevoked) => false,
                        Err(error) => return Err(error),
                    };
                    allowed.insert(task.tool_id.clone(), authorized);
                    authorized
                }
            };
            if authorized {
                tasks.push(task);
            }
        }
        tasks
            .sort_unstable_by(|a, b| (a.started_sequence, &a.id).cmp(&(b.started_sequence, &b.id)));
        Ok(tasks)
    }

    pub async fn process(
        &self,
        id: &str,
        domain: Option<&str>,
    ) -> Result<task::TaskRecord, ThreadError> {
        let record = match self.get(id) {
            Ok(record) => record,
            Err(ThreadError::TaskNotFound { .. }) => self
                .durable(id)
                .await?
                .filter(|fact| fact.task.id == id)
                .map(|fact| fact.task)
                .ok_or_else(|| ThreadError::TaskNotFound {
                    task_id: id.to_owned(),
                })?,
            Err(error) => return Err(error),
        };
        self.authorize_process(&record.tool_id).await?;
        super::process_delivery::validate_target(&record, domain)?;
        Ok(record)
    }

    /// Reads a committed capture supplement through the calling Program's original authority.
    pub async fn repaired_process_capture(
        &self,
        pid: &str,
        domain: Option<&str>,
        stream: cold::ProcessCaptureStream,
    ) -> Result<Option<cold::ProcessCaptureRepair>, ThreadError> {
        let task = self.process(pid, domain).await?;
        if !task.status.is_terminal() {
            return Err(ThreadError::TaskNotAvailable);
        }
        self.validate_execution().await?;
        let Some(storage) = self.reader.storage.as_ref().and_then(Weak::upgrade) else {
            return Ok(None);
        };
        let repair = tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => return Err(ThreadError::Cancelled),
            read = storage.read_saved_process_capture(&self.reader.thread_id, &task.call_id, stream) => read,
        }.map_err(|error| ThreadError::Storage(Arc::new(error)))?;
        self.validate_execution().await?;
        self.authorize_process(&task.tool_id).await?;
        if repair.as_ref().is_some_and(|repair| {
            repair.pid != task.id
                || repair.call_id != task.call_id
                || repair.stream != stream
                || task.process_domain.as_deref() != Some(repair.domain.as_str())
        }) {
            return Err(ThreadError::InvalidIdentity);
        }
        Ok(repair)
    }

    pub async fn cancel_process(
        &self,
        id: &str,
        domain: Option<&str>,
    ) -> Result<task::TaskCancellationReceipt, ThreadError> {
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::CancelProcess {
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                target: id.to_owned(),
                domain: domain.map(str::to_owned),
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        match response.await.map_err(|_| ThreadError::Closed)? {
            Err(ThreadError::TaskNotFound { .. })
                if self.process(id, domain).await?.status.is_terminal() =>
            {
                Ok(task::TaskCancellationReceipt::AlreadyFinished)
            }
            other => other,
        }
    }

    /// Waits for a committed process terminal result, without taking its execution lifetime.
    pub async fn wait_terminal(
        &self,
        id: &str,
        domain: Option<&str>,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<ProcessWait, ThreadError> {
        self.wait_terminal_with_lifetime(id, domain, deadline, CancellationToken::new())
            .await
    }

    /// Registers the calling frame's lifetime with the Owner before waiting for
    /// the process. Closing that frame releases only its own wait registration.
    pub async fn wait_terminal_with_lifetime(
        &self,
        id: &str,
        domain: Option<&str>,
        deadline: Option<tokio::time::Instant>,
        token: CancellationToken,
    ) -> Result<ProcessWait, ThreadError> {
        let dropped = token.clone().drop_guard();
        let commands = self.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::RegisterProcessWait {
                bounded: deadline.is_some(),
                caller: self.caller.clone(),
                executor: self.executor.clone(),
                target: id.to_owned(),
                domain: domain.map(str::to_owned),
                dropped: token.clone(),
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        let observation = match response.await.map_err(|_| ThreadError::Closed)? {
            Ok(observation) => Some(observation),
            Err(ThreadError::TaskNotFound { .. }) => {
                self.process(id, domain).await?;
                None
            }
            Err(error) => return Err(error),
        };
        let mut snapshots = self.reader.snapshots.clone();
        loop {
            let (record, closed) = {
                let snapshot = snapshots.borrow_and_update();
                let record = snapshot
                    .tasks
                    .get(id)
                    .or_else(|| snapshot.terminal_tasks.iter().find(|task| task.id == id))
                    .cloned();
                (record, snapshot.lifecycle != ThreadLifecycle::Open)
            };
            if closed {
                return Err(ThreadError::Closed);
            }
            if let Some(record) = record.filter(|task| !task.status.is_terminal()) {
                if deadline.is_some_and(|deadline| deadline <= tokio::time::Instant::now()) {
                    return Ok(ProcessWait::TimedOut(Box::new(record)));
                }
            } else {
                let fact = self
                    .durable(id)
                    .await?
                    .filter(|fact| fact.task.id == id)
                    .ok_or(ThreadError::TaskNotAvailable)?;
                self.authorize_process(&fact.task.tool_id).await?;
                super::process_delivery::validate_target(&fact.task, domain)?;
                let delivery = fact.delivery.ok_or(ThreadError::TaskNotAvailable)?;
                return Ok(ProcessWait::Terminal(Box::new(ProcessObservation {
                    task: fact.task,
                    delivery,
                    observation,
                    domain_authorization: None,
                    access: self.clone(),
                    dropped,
                })));
            }
            tokio::select! {
                biased;
                () = token.cancelled() => return Err(ThreadError::Cancelled),
                () = self.cancellation.cancelled() => return Err(ThreadError::Cancelled),
                result = snapshots.changed() => result.map_err(|_| ThreadError::Closed)?,
                () = async { match deadline { Some(deadline) => tokio::time::sleep_until(deadline).await, None => std::future::pending().await } } => {},
            }
        }
    }

    fn ensure_running(&self, snapshot: &ThreadSnapshot) -> Result<(), ThreadError> {
        if self
            .authorization
            .as_ref()
            .is_some_and(|authority| !authority.is_active())
        {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        if snapshot
            .tasks
            .get(&self.caller)
            .is_some_and(|task| !task.status.is_terminal())
        {
            Ok(())
        } else {
            Err(ThreadError::TaskAccessExpired)
        }
    }
}

/// A settled Process or the last observation at the waiter's own deadline.
#[derive(Debug)]
pub enum ProcessWait {
    Terminal(Box<ProcessObservation>),
    TimedOut(Box<task::TaskRecord>),
}

/// Terminal delivery offered to one live Lua observer. Dropping it releases only this wait.
#[derive(Debug)]
pub struct ProcessObservation {
    task: task::TaskRecord,
    delivery: ToolDelivery,
    observation: Option<u64>,
    domain_authorization: Option<ToolAuthorization>,
    access: TaskAccess,
    dropped: tokio_util::sync::DropGuard,
}

impl ProcessObservation {
    pub fn task(&self) -> &task::TaskRecord {
        &self.task
    }
    pub fn delivery(&self) -> &ToolDelivery {
        &self.delivery
    }

    /// Releases this exact wait registration when its Lua frame closes. The
    /// observation future can remain in the VM until a later garbage collection.
    pub fn wait_lifetime(&self) -> CancellationToken {
        self.dropped.token().clone()
    }

    /// Constrains receipt of this result to the supplied domain lease. Bind the original
    /// PID's grant before handing the observation to the caller. Additional grants narrow it.
    pub fn bind_domain_authorization(&mut self, grant: ToolAuthorization) {
        self.domain_authorization = Some(match self.domain_authorization.take() {
            Some(original) if original.same_instance(&grant) => original,
            Some(original) => original.guarded_by(&grant),
            None => grant,
        });
    }

    /// Confirms that the result is ready to return to Lua.
    ///
    /// The Owner revalidates the binding and, with a Current writer attached, waits for the
    /// writer to commit a recoverable copy before offering the verdict. Only the successful
    /// receiver consumes the pending notice for subsequent Current saves.
    pub async fn observed(self) -> Result<(), ThreadError> {
        self.observed_with_handoff(None).await
    }

    /// The Lua runner keeps its installed return frame alive through the selected
    /// wait's irreversible write, even if cancellation stops evaluation.
    pub async fn observed_with_handoff(
        self,
        handoffs: Option<&Arc<tokio::sync::RwLock<()>>>,
    ) -> Result<(), ThreadError> {
        self.observe_installed(handoffs, None).await
    }

    /// The VM holds this Program's write guard during each poll. The writer holds
    /// a read guard from the exact wait's seal through its definitive outcome.
    pub async fn observed_in_frame(
        self,
        handoffs: &Arc<tokio::sync::RwLock<()>>,
        running: &Arc<tokio::sync::RwLock<bool>>,
    ) -> Result<(), ThreadError> {
        self.observe_installed(Some(handoffs), Some(running)).await
    }

    async fn observe_installed(
        self,
        handoffs: Option<&Arc<tokio::sync::RwLock<()>>>,
        running: Option<&Arc<tokio::sync::RwLock<bool>>>,
    ) -> Result<(), ThreadError> {
        use super::process_delivery::{CommitOutcome, CommitResult, CommitWait};
        let wait = |mut done: watch::Receiver<CommitResult>| async move {
            let result = done
                .wait_for(Option::is_some)
                .await
                .map_err(|_| ThreadError::Closed)?;
            result
                .as_ref()
                .expect("confirmed verdict")
                .clone()
                .map_err(ThreadError::Storage)
        };
        loop {
            let commit = tokio::select! {
                biased;
                () = self.access.cancellation.cancelled() => return Err(ThreadError::Cancelled),
                result = self.confirm_observed(handoffs, running) => result?,
            };
            match commit {
                None => return Ok(()),
                Some(CommitWait::Receiver(done)) => {
                    return match wait(done).await? {
                        CommitOutcome::Saved => Ok(()),
                        CommitOutcome::Abandoned => Err(ThreadError::Cancelled),
                    };
                }
                Some(CommitWait::Other(done, authorization)) => {
                    let outcome = tokio::select! {
                        biased;
                        () = self.access.cancellation.cancelled() => return Err(ThreadError::Cancelled),
                        result = wait(done) => result?,
                    };
                    if authorization.is_some_and(|grant| !grant.is_active()) {
                        return Err(ThreadError::ToolPermissionRevoked);
                    }
                    self.validate_receiver()?;
                    if matches!(outcome, CommitOutcome::Saved) {
                        return Ok(());
                    }
                    // The previous candidate lost its frame before seal. Compete
                    // for the original notice again with this wait's own identity.
                }
            }
        }
    }

    async fn confirm_observed(
        &self,
        handoffs: Option<&Arc<tokio::sync::RwLock<()>>>,
        running: Option<&Arc<tokio::sync::RwLock<bool>>>,
    ) -> Result<Option<super::process_delivery::CommitWait>, ThreadError> {
        let Some(observation) = self.observation else {
            self.access.authorize_process(&self.task.tool_id).await?;
            self.validate_receiver()?;
            return Ok(None);
        };
        let commands = self.access.commands.upgrade().ok_or(ThreadError::Closed)?;
        let (reply, response) = oneshot::channel();
        commands
            .send(handle::LoopEvent::ObserveProcessTerminal {
                caller: self.access.caller.clone(),
                executor: self.access.executor.clone(),
                observation,
                reply,
            })
            .await
            .map_err(|_| ThreadError::Closed)?;
        let receipt = response.await.map_err(|_| ThreadError::Closed)??;
        // The Current receipt names the original call. A live terminal cache hit
        // can precede History's commit of that call. Wait outside the PID lock.
        if let Some(fence) = receipt.original_fence {
            self.access.wait_process_durable(fence).await?;
        }
        let permit = commands.reserve().await.map_err(|_| ThreadError::Closed)?;
        receipt.receive(
            self,
            current::ProcessReceiver {
                program: self.access.caller.clone(),
                wait: observation,
            },
            permit,
            handoffs,
            running,
        )
    }

    pub(super) fn validate_receiver(&self) -> Result<(), ThreadError> {
        if self.access.cancellation.is_cancelled() || self.dropped.token().is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
        self.access
            .ensure_running(&self.access.reader.snapshots.borrow())?;
        if self
            .domain_authorization
            .as_ref()
            .is_some_and(|grant| !grant.is_active())
        {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        Ok(())
    }
}
