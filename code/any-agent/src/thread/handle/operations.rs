//! Handle operations submit FIFO commands; only the owner mutates Thread state.
use super::*;

enum InitialState {
    FreshCurrent(Box<current::ThreadCurrent>),
    RestoredCurrent(
        Box<current::ThreadCurrent>,
        Option<super::continuation::RestoredContinuation>,
    ),
}

impl AgentHost {
    /// Takes the latest atomic view and follows commits from the same cursor.
    pub fn observe(&self) -> (AgentSnapshot, CommittedEvents) {
        let mut wakeups = self.snapshots.clone();
        let view = Arc::clone(&wakeups.borrow_and_update().snapshot);
        let snapshot = AgentSnapshot {
            cursor: view.commit_sequence,
            view,
        };
        let events =
            CommittedEvents::new(Arc::clone(&self.effect_window), wakeups, snapshot.cursor);
        (snapshot, events)
    }

    /// Returns whether both handles address the same physical owner incarnation.
    pub fn same_instance(&self, other: &Self) -> bool {
        self.commands.same_queue(&other.commands)
    }

    /// Returns this owner incarnation's observation epoch (distinct from durable `saved_runtime_epoch`).
    pub fn observation_epoch(&self) -> current::RuntimeEpoch {
        self.observation.runtime_epoch()
    }

    /// Returns the `pl-bus` channel key identifying this owner incarnation.
    pub fn execution_key(&self) -> super::super::ThreadExecutionKey {
        self.observation.key().clone()
    }

    /// Registers a domain reader at the same cut as its starting view and sequence.
    pub fn subscribe_events(&self) -> super::super::LoopEventSubscription {
        self.observation.subscribe_events()
    }

    /// Registers an independent, bounded diagnostic transport telemetry reader.
    pub fn subscribe_api_stats(&self) -> super::super::ApiStatsSubscription {
        self.observation.subscribe_api_stats()
    }

    /// Reads the owner's current foreground `ApiLiveSample` synchronously.
    pub fn latest_api_sample(&self) -> Option<Arc<super::super::ApiLiveSample>> {
        self.observation.latest_api_sample()
    }

    /// Registers a `Latest` subscription on `API_LIVE_SAMPLE`.
    /// Call this before [`Self::latest_api_sample`] to avoid missing a concurrent update or clear.
    pub fn subscribe_api_sample(
        &self,
    ) -> Result<pl_bus::Subscription<super::super::ApiLiveSample, pl_bus::Latest>, pl_bus::BusClosed>
    {
        self.observation.subscribe_api_sample()
    }

    /// Releases immutable exports only after the independent history consumer accepted them.
    /// No current save, dirty notification, execution permission or legacy cold fence is advanced.
    /// The retained window can also be released after the physical owner has closed.
    pub fn release_history_through(&self, through: u64) -> Result<(), ThreadError> {
        self.effect_window.release_export_through(through)
    }

    /// Reads a bounded page of the Current owner's original immutable history exports.
    /// The consumer releases them explicitly after its reliable queue accepts ownership.
    pub fn history_export_page(
        &self,
        after: u64,
        limit: std::num::NonZeroUsize,
    ) -> Result<Vec<Arc<HistoryExport>>, ThreadError> {
        self.effect_window.current_page(after, limit.get())
    }

    /// Continues a restored, paused current using the owner's currently configured services.
    /// Saved model parameters remain diagnostic observations; they do not bind the new request.
    pub async fn resume_current(
        &self,
        turn_id: String,
        max_model_steps: ModelStepLimit,
        cancellation: CancellationToken,
    ) -> Result<TurnCompletion, current::CurrentError> {
        if turn_id.is_empty() {
            return Err(current::CurrentError::InvalidIdentity);
        }
        let input = TurnInput {
            attempt_prefix: turn_id.clone(),
            turn_id,
            content: Vec::new(),
            max_model_steps,
            cancellation,
        };
        let (reply, response) = oneshot::channel();
        self.commands
            .send(
                (UserCommand::CurrentResume {
                    epoch: self.runtime_epoch,
                    expected_stop_generation: self.interrupt.stops(),
                    input,
                    reply,
                })
                .into(),
            )
            .map_err(|_| current::CurrentError::Closed)?;
        response.await.map_err(|_| current::CurrentError::Closed)?
    }

    /// Starts one owner with a fresh, exclusively owned model session and a private `pl-bus`.
    ///
    /// # Errors
    /// Rejects an empty Thread identity before spawning the owner.
    pub fn start(id: String, model: DynModelSession) -> Result<Self, ThreadError> {
        let current = current::ThreadCurrent::new(id.clone(), current::RuntimeEpoch::new());
        Self::spawn_owner(
            id,
            Some(model),
            InitialState::FreshCurrent(Box::new(current)),
            false,
            external::DriverMode::Native,
            None,
        )
    }

    /// Starts one owner attached to a caller-owned shared `pl-bus`.
    /// The owner will NOT call `bus.close()` on exit.
    pub fn start_with_bus(
        id: String,
        model: DynModelSession,
        bus: pl_bus::Bus,
    ) -> Result<Self, ThreadError> {
        let current = current::ThreadCurrent::new(id.clone(), current::RuntimeEpoch::new());
        Self::spawn_owner(
            id,
            Some(model),
            InitialState::FreshCurrent(Box::new(current)),
            false,
            external::DriverMode::Native,
            Some(bus),
        )
    }

    /// Starts one fresh Current owner under a new runtime epoch with a private `pl-bus`.
    /// A resource-only owner may install its model later; absence of a model does not make a new object a paused restore.
    pub fn start_current(
        id: String,
        model: Option<DynModelSession>,
    ) -> Result<Self, current::CurrentError> {
        let current = current::ThreadCurrent::new(id.clone(), current::RuntimeEpoch::new());
        Self::spawn_owner(
            id,
            model,
            InitialState::FreshCurrent(Box::new(current)),
            true,
            external::DriverMode::Native,
            None,
        )
        .map_err(|error| current::CurrentError::Owner(Arc::new(error)))
    }

    /// Starts one fresh Current owner attached to a caller-owned shared `pl-bus`.
    /// The owner will NOT call `bus.close()` on exit.
    pub fn start_current_with_bus(
        id: String,
        model: Option<DynModelSession>,
        bus: pl_bus::Bus,
    ) -> Result<Self, current::CurrentError> {
        let current = current::ThreadCurrent::new(id.clone(), current::RuntimeEpoch::new());
        Self::spawn_owner(
            id,
            model,
            InitialState::FreshCurrent(Box::new(current)),
            true,
            external::DriverMode::Native,
            Some(bus),
        )
        .map_err(|error| current::CurrentError::Owner(Arc::new(error)))
    }

    /// Installs only logical current data under a fresh paused owner with a private `pl-bus`.
    /// No history is read, no old terminal facts are synthesized, and no model/tool work starts. Pass `None` to open no session.
    pub fn restore_current(
        current: current::ThreadCurrent,
        model: Option<DynModelSession>,
    ) -> Result<Self, current::CurrentError> {
        Self::restore_current_inner(current, model, None)
    }

    /// Installs only logical current data under a fresh paused owner attached to a caller-owned shared `pl-bus`.
    /// The owner will NOT call `bus.close()` on exit.
    pub fn restore_current_with_bus(
        current: current::ThreadCurrent,
        model: Option<DynModelSession>,
        bus: pl_bus::Bus,
    ) -> Result<Self, current::CurrentError> {
        Self::restore_current_inner(current, model, Some(bus))
    }

    fn restore_current_inner(
        current: current::ThreadCurrent,
        model: Option<DynModelSession>,
        bus: Option<pl_bus::Bus>,
    ) -> Result<Self, current::CurrentError> {
        let id = current.thread_id.clone();
        let saved_epoch = current.saved_runtime_epoch;
        let saved_point = current.recovery_continuation();
        let current = current.activate_paused(&id)?;
        let continuation =
            saved_point
                .zip(current.state.continuation.as_ref())
                .map(|(saved, live)| super::continuation::RestoredContinuation {
                    saved_epoch,
                    saved_token: saved.id,
                    live_token: live.id.clone(),
                });
        Self::spawn_owner(
            id,
            model,
            InitialState::RestoredCurrent(Box::new(current), continuation),
            true,
            external::DriverMode::Native,
            bus,
        )
        .map_err(|error| current::CurrentError::Owner(Arc::new(error)))
    }

    pub fn start_external(id: String) -> Result<Self, ThreadError> {
        let current = current::ThreadCurrent::new(id.clone(), current::RuntimeEpoch::new());
        Self::spawn_owner(
            id,
            None,
            InitialState::FreshCurrent(Box::new(current)),
            true,
            external::DriverMode::External(Default::default()),
            None,
        )
    }

    /// Starts an external-driver owner attached to a caller-owned shared `pl-bus`.
    /// The owner will NOT call `bus.close()` on exit.
    pub fn start_external_with_bus(id: String, bus: pl_bus::Bus) -> Result<Self, ThreadError> {
        let current = current::ThreadCurrent::new(id.clone(), current::RuntimeEpoch::new());
        Self::spawn_owner(
            id,
            None,
            InitialState::FreshCurrent(Box::new(current)),
            true,
            external::DriverMode::External(Default::default()),
            Some(bus),
        )
    }

    fn spawn_owner(
        id: String,
        model: Option<DynModelSession>,
        initial: InitialState,
        unique_attempt_ids: bool,
        driver_mode: external::DriverMode,
        shared_bus: Option<pl_bus::Bus>,
    ) -> Result<Self, ThreadError> {
        if id.is_empty() {
            return Err(ThreadError::InvalidIdentity);
        }
        let (current, resumed, restored_continuation) = match initial {
            InitialState::FreshCurrent(current) => (current, false, None),
            InitialState::RestoredCurrent(current, continuation) => (current, true, continuation),
        };
        let state = current.state.to_paused_snapshot();
        let published = state.clone();
        let (commands, command_inbox) = command_queue::new();
        let handles_gone = CancellationToken::new();
        let event_bus = super::super::events::EventBatch::default();
        let initial_view = Arc::new(published.clone());
        let observation_epoch = current::RuntimeEpoch::new();
        let (bus, owns_bus) = match shared_bus {
            Some(bus) => (bus, false),
            None => (pl_bus::Bus::new(), true),
        };
        let observation = Arc::new(super::super::observation_bus::OwnerObservationBus::new(
            &id,
            observation_epoch,
            Arc::clone(&initial_view),
            bus,
            owns_bus,
        ));
        let completed_tasks = Arc::new(std::sync::RwLock::new(
            super::super::task_access::CompletedTaskLedger::default(),
        ));
        let interrupt = cancellation::InterruptHandle::default();
        let (publish, snapshots) = watch::channel(super::super::subscription::OwnerPublication {
            snapshot: initial_view,
            binding: None,
        });
        let (delivery, delivery_updates) = watch::channel(0u64);
        let tools = crate::tool::opaque::ToolManager::default();
        let effect_window = Arc::new(EffectWindow::new());
        effect_window.release_through(state.commit_sequence);
        let runtime_epoch = current.saved_runtime_epoch;
        let (final_current, final_current_rx) = watch::channel(None);
        let (published_current, published_current_rx) =
            watch::channel(Err(Arc::new(current::CurrentError::Closed)));
        let (current_dirty, current_dirty_rx) = watch::channel(0);
        let authorization_dirty = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let call_events = super::super::model_calls::CallEvents::default();
        let wake_registry = Arc::new(super::super::wake::WakeRegistry::default());
        let announced_inbox_sequence = state.inbox_sequence;
        let mut owner = Owner {
            cache_scope_id: current.cache_scope_id(),
            driver_mode,
            validated_context: None,
            active: None,
            primary: None,
            lifecycle: crate::thread::execution::LifecycleControl::Open,
            drain_waiters: Vec::new(),
            runtime_epoch,
            current_call: current.model_call,
            model_draft: None,
            published_current,
            current_dirty,
            current_model_running: false,
            current_snapshot_missing: false,
            unique_attempt_ids,
            restored_continuation,
            current_saved_execution: if resumed {
                current.state.execution
            } else {
                None
            },
            current_saved_lifecycle: resumed.then_some(current.state.lifecycle),
            current_task_start_ordinal: current.state.task_start_ordinal,
            current_retired_previews: current.state.tool_previews,
            final_current,
            runtime_binding: None,
            pending_bundle: None,
            bundle_generation: 0,
            runtime_model_jobs: 0,
            retired_runtime_models: Vec::new(),
            revoked_runtime_tools: false,
            authorization_dirty: authorization_dirty.clone(),
            executing_authorities: Default::default(),
            pending_runtime_facts: Default::default(),
            context_preparation: None,
            request_preparation: None,
            compaction_call: None,
            pending_context_compactions: Vec::new(),
            model_progress: None,
            call_events: call_events.clone(),
            auxiliary_settlements: Default::default(),
            auxiliary_model_calls: Default::default(),
            effect_window: effect_window.clone(),
            permission_leases: Default::default(),
            stopping_turn: None,
            stopped_followup: None,
            turn_admission: Default::default(),
            turn_admission_inbox_through: 0,
            driver: if resumed {
                input::ExecutionDriver::Stopped
            } else {
                input::ExecutionDriver::Idle
            },
            interrupt: interrupt.clone(),
            task_commands: commands.downgrade(),
            event_bus,
            observation: Arc::clone(&observation),
            progress_tracker: Default::default(),
            completed_tasks,
            id,
            model,
            state,
            publish,
            tools,
            pending: Default::default(),
            executions: Default::default(),
            nested_replies: Default::default(),
            interaction_generation: 0,
            nested_interactions: Default::default(),
            interaction_wakes: Default::default(),
            program_clocks: Default::default(),
            ephemeral_wake_timer: None,
            wake_registry: Arc::clone(&wake_registry),

            process_delivery: Default::default(),
            nested_plans: Default::default(),
            background: Default::default(),
            capacity: Default::default(),
            pending_effects: Default::default(),
            memory_history_bytes: 0,
            memory_history_evicted: false,
            cold: None,
            cold_error: None,
            fault_fence: None,
            store_fault_generation: None,
            verified_recovery_generation: None,
            local_fault: None,
            output_obligations: Default::default(),
            output_retry_active: None,
            maintenance: Default::default(),
            auxiliary_maintenance: Default::default(),
            pending_output_repairs: Default::default(),
            repair_deliveries: Default::default(),
            satisfied_output_obligations: Default::default(),
            operation_budgets: Default::default(),
            pending_output_claim: None,
            model_members: None,
            pending_model_members: Vec::new(),
            pending_model_member_starts: Vec::new(),
            pending_model_member_content_available: Vec::new(),
            pending_model_connection_events: Vec::new(),
            resources: None,
            retry_plan: None,
            published,
            delivery,
            wake_keys: Default::default(),
            wake_key_order: 0,
            actionable_sequences: Default::default(),
            announced_inbox_sequence: std::cell::Cell::new(announced_inbox_sequence),
        };
        owner.publish()?;
        owner.publish_snapshot();
        // The inbox is not cloneable and only the Owner may close it. Passing it by value means
        // its Drop runs even when the spawned future is dropped before its first poll.
        let owner_task = tokio::spawn(owner.run(command_inbox, handles_gone.clone()));
        // Test-only: remember how this instance's Owner task may be interrupted. A production
        // build spawns exactly the same task and never aborts it.
        #[cfg(test)]
        commands.control().install_owner(owner_task.abort_handle());
        #[cfg(not(test))]
        drop(owner_task);
        let lifetime = Arc::new(HandleLifetime {
            interrupt: interrupt.clone(),
            handles_gone,
            owner_exit: final_current_rx.clone(),
            runtime: tokio::runtime::Handle::current(),
        });
        Ok(Self {
            runtime_epoch,
            final_current: final_current_rx,
            published_current: published_current_rx,
            current_dirty: current_dirty_rx,
            _lifetime: lifetime,
            commands,
            observation,
            call_events,
            interrupt,
            snapshots,
            delivery: delivery_updates,
            authorization_dirty,
            effect_window,
            wake_registry,
        })
    }

    /// Closes only when the owner atomically observes no active or pending work.
    ///
    /// # Errors
    /// Returns actual resource or persistence failures; a failed close remains retryable.
    pub async fn close_if_idle(&self) -> Result<bool, ThreadError> {
        if self.snapshot().lifecycle == ThreadLifecycle::Closed {
            return Ok(true);
        }
        let (admitted, admission) = oneshot::channel();
        let (completion, outcome) = oneshot::channel();
        self.commands
            .send(
                (UserCommand::BeginIdleClose {
                    admitted,
                    completion,
                })
                .into(),
            )
            .map_err(|_| ThreadError::Closed)?;
        if !admission.await.map_err(|_| ThreadError::Closed)? {
            return Ok(false);
        }
        outcome.await.map_err(|_| ThreadError::Closed)??;
        Ok(true)
    }

    /// Stops the current Turn after atomically checking its expected identity and pauses queued execution.
    /// Passing no identity stops whichever Turn the owner is currently executing.
    ///
    /// # Errors
    /// Returns `InvalidIdentity` when another Turn is active, or `Closed` when the owner has exited.
    pub async fn interrupt_turn(&self, expected: Option<String>) -> Result<bool, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::InterruptTurn { expected, reply }).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Interrupts exactly the named execution, including one that is still preparing.
    ///
    /// The owner compares the identity with the execution it really owns, so a superseded identity
    /// answers [`ThreadError::InvalidIdentity`] instead of stopping whatever runs now. Accepting the
    /// stop pauses the queue and forms the continuation point the settled execution leaves behind;
    /// an active native wait retains its plan. The receipt only proves acceptance, and callers observe the
    /// execution leaving the snapshot.
    ///
    /// # Errors
    /// Returns `InvalidIdentity` when no execution carries the identity, or `Closed` when the owner
    /// is no longer reachable.
    pub async fn interrupt_execution(
        &self,
        expected_execution_id: String,
    ) -> Result<bool, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(
                (UserCommand::InterruptExecution {
                    expected: expected_execution_id,
                    reply,
                })
                .into(),
            )
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// 按身份取消正在准备或运行的执行，保留队列及其驱动状态。
    ///
    /// `true` 表示 owner 已请求取消。通过执行快照观察退出；已在停止的执行返回 `false`。
    ///
    /// # Errors
    /// 身份已过期或不匹配时返回 [`ThreadError::InvalidIdentity`]，也可能返回任务清理错误
    /// 或 [`ThreadError::Closed`]。
    pub async fn cancel_execution(
        &self,
        expected_execution_id: String,
    ) -> Result<bool, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(
                (UserCommand::CancelExecution {
                    expected: expected_execution_id,
                    reply,
                })
                .into(),
            )
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Pauses queued execution, stops any active or preparing execution, and waits until idle.
    ///
    /// # Errors
    /// Returns [`ThreadError::Closed`] when the owner has already closed.
    pub async fn drain_execution(&self) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::DrainExecution(reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Cancels the named executing Turn while preserving the queue's paused/running policy.
    /// A completed identity or an input waiting for admission returns false without cancelling
    /// that pending admission. Hosts can therefore drain a closed Turn gate without losing inputs.
    ///
    /// # Errors
    /// Returns task cleanup errors or `Closed` when the owner is no longer reachable.
    pub async fn cancel_running_turn(&self, expected: String) -> Result<bool, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::CancelRunningTurn { expected, reply }).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Cancels only the currently active execution generation without closing the Thread.
    /// Returns false when there is no active model/tool/Turn command.
    pub fn interrupt(&self) -> bool {
        self.interrupt.interrupt()
    }

    /// Rejects new execution without cancelling the active Turn or closing delivery.
    pub fn seal_execution_admission(&self) {
        self.interrupt.seal_execution_admission();
    }

    /// Signals global shutdown without waiting for commands, storage or resource joins.
    ///
    /// Cancels the active generation and independent background tools. Unlike [`Self::close`], this
    /// does not close the owner or publish a terminal fact: hosts must still call `close` and await
    /// its result. New execution is rejected; existing results and terminal producers
    /// remain owned until the normal close path drains them.
    pub fn request_shutdown(&self) {
        self.interrupt.request_shutdown();
    }

    /// Replaces the model of an idle standalone Thread through its package installation.
    pub async fn replace_model(
        &self,
        factory: crate::model::ModelFactory,
    ) -> Result<(), ThreadError> {
        let snapshot = self.snapshot();
        let model = RuntimeModel::new(uuid::Uuid::new_v4().to_string(), factory, None);
        let mut update = RuntimeBundle::model_only(self, &snapshot, model);
        update.require_idle = true;
        self.apply_runtime_update(update)
            .await?
            .installed()
            .await
            .map(|_| ())
            .map_err(|error| match &*error {
                ThreadError::Model(error) => ThreadError::Model(error.clone()),
                ThreadError::Closed => ThreadError::Closed,
                ThreadError::InputRequiresIdle => ThreadError::InputRequiresIdle,
                ThreadError::StaleRuntimeBundle => ThreadError::StaleRuntimeBundle,
                _ => ThreadError::RuntimeInstallation(error),
            })
    }

    /// Installs a policy before admitting new work; running requests keep their frozen policy.
    /// # Errors
    /// Rejects a closed owner.
    pub async fn set_context_preparation(
        &self,
        preparation: Option<context_preparation::ContextPreparer>,
    ) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::ContextPreparation(preparation, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Checks a host selector at each new model request, including tool continuations.
    /// The callback must return the requested model identity, staging any necessary
    /// replacement on this owner. Never await installation or hold a strong owner handle.
    ///
    /// # Errors
    /// Rejects an active or closing owner.
    pub async fn set_model_request_preparation<F, Fut>(
        &self,
        selector: &str,
        prepare: F,
    ) -> Result<(), ThreadError>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<String, ThreadError>> + Send + 'static,
    {
        let preparation = runtime_bundle::RequestPreparation {
            selector: selector.to_owned(),
            prepare: Arc::new(move || Box::pin(prepare())),
        };
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::RequestPreparation(preparation, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Installs the resource service lease captured by subsequent prepared model calls.
    ///
    /// # Errors
    /// Rejects a closed or closing owner.
    pub async fn set_resources(
        &self,
        resources: crate::context::ResourceAccess,
    ) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::Resources(resources, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Commits application state and its model-visible facts in one atomic checkpoint.
    ///
    /// # Errors
    /// Rejects version conflicts or invalid facts without applying either half of the update.
    pub async fn update_application(
        &self,
        update: extensions::ApplicationUpdate,
    ) -> Result<ThreadSnapshot, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::Application(update, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Atomically mutates producer-owned opaque records without projecting them into model context.
    /// Services an active owner through its mailbox, including while a tool awaits a message whose
    /// delivery first needs this marker. This does not start model or tool execution.
    ///
    /// # Errors
    /// Rejects stale revisions, invalid identities, overflow or a closed Thread without partial writes.
    pub async fn mutate_extensions(
        &self,
        mutations: Vec<extensions::ExtensionMutation>,
    ) -> Result<std::collections::BTreeMap<String, extensions::ExtensionRecord>, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::MutateExtensions(mutations, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Registers a durable auxiliary model call before sending its first request.
    pub async fn begin_auxiliary_model_call(
        &self,
        turn_id: Option<String>,
    ) -> Result<ModelCallPort, crate::model::ModelMemberError> {
        use crate::model::ModelMemberError;
        let (reply, response) = oneshot::channel();
        self.commands
            .send(
                (LoopEvent::OpenAuxiliaryModel {
                    caller: None,
                    turn_id,
                    reply,
                })
                .into(),
            )
            .map_err(|_| ModelMemberError::Closed)?;
        response.await.map_err(|_| ModelMemberError::Closed)?
    }

    /// Installs the owner's process-scoped API call consumer.
    pub fn install_api_call_sink(&self, sink: Arc<dyn ApiCallEventSink>) {
        self.call_events.get_or_init(|| sink);
    }

    /// Accepts a message idempotently; context is delivered only with a later model admission.
    ///
    /// # Errors
    /// Rejects changed content under an existing ID, invalid identities or a closed owner.
    pub async fn send_message(&self, message: inbox::ThreadMessage) -> Result<u64, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::Message(message, inbox::MessageWake::None, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Acquires an RAII wake lease keeping any active Turn suspended while host-owned work runs.
    ///
    /// # Errors
    /// Rejects closed Threads before issuing a lease.
    pub fn acquire_wake_lease(
        &self,
        label: impl Into<String>,
    ) -> Result<super::wake::WakeLease, ThreadError> {
        if self.snapshot().lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        Ok(self.wake_registry.acquire(label.into()))
    }

    /// Delivers a runtime message and wakes an already-active Turn without resuming a paused Thread.
    ///
    /// # Errors
    /// Rejects conflicting identities, invalid identities or a closed owner.
    pub async fn send_message_wake_if_active(
        &self,
        message: inbox::ThreadMessage,
    ) -> Result<u64, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::Message(message, inbox::MessageWake::ActiveTurnOnly, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Accepts a message and commits its producer-owned records in the same owner publication.
    /// This does not request execution. A host can retain an explicit admission marker until its
    /// independent Current save succeeds, even after the bounded message ledger retires the ID.
    ///
    /// # Errors
    /// Rejects conflicting message identities, stale extension revisions and closed owners before
    /// applying either mutation.
    pub async fn send_message_with_extensions(
        &self,
        message: inbox::ThreadMessage,
        mutations: Vec<extensions::ExtensionMutation>,
    ) -> Result<u64, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(
                (LoopEvent::MessageWithExtensions {
                    message,
                    mutations,
                    reply,
                })
                .into(),
            )
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Delivers a runtime message and durably requests execution if it remains unconsumed.
    /// A message consumed by an already active Turn does not trigger a second invocation.
    ///
    /// # Errors
    /// Rejects conflicting identities or a closed owner before message acceptance.
    pub async fn send_message_and_resume(
        &self,
        message: inbox::ThreadMessage,
        options: input::InputDriverOptions,
    ) -> Result<u64, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::Message(message, inbox::MessageWake::Resume(options), reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Wakes an already accepted, still unconsumed message without admitting another copy.
    /// Returns false if the message has since been consumed. The host must first prove the
    /// identity and sequence against durable history; an unknown pending identity fails closed.
    ///
    /// # Errors
    /// Rejects closed owners and pending identities that do not match the accepted message.
    pub async fn wake_accepted_message(
        &self,
        id: &str,
        sequence: u64,
        options: input::InputDriverOptions,
    ) -> Result<bool, ThreadError> {
        self.wake_accepted_message_with_policy(id, sequence, inbox::MessageWake::Resume(options))
            .await
    }

    /// Wakes an already accepted, still unconsumed message only if a Turn is currently active.
    /// When the Thread is idle or paused, the message remains silently in the inbox until the
    /// next explicit input or resume.
    ///
    /// # Errors
    /// Rejects closed owners and pending identities that do not match the accepted message.
    pub async fn wake_accepted_message_if_active(
        &self,
        id: &str,
        sequence: u64,
    ) -> Result<bool, ThreadError> {
        self.wake_accepted_message_with_policy(id, sequence, inbox::MessageWake::ActiveTurnOnly)
            .await
    }

    async fn wake_accepted_message_with_policy(
        &self,
        id: &str,
        sequence: u64,
        wake: inbox::MessageWake,
    ) -> Result<bool, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(
                (LoopEvent::WakeAcceptedMessage {
                    id: id.to_owned(),
                    sequence,
                    wake,
                    reply,
                })
                .into(),
            )
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Accepts a parent-authored message and continues immediately.
    /// Duplicate identities return the original receipt without restarting execution.
    ///
    /// # Errors
    /// Rejects conflicting identities, pending interactions and unavailable admission.
    pub async fn send_message_and_continue(
        &self,
        message: inbox::ThreadMessage,
        options: input::InputDriverOptions,
    ) -> Result<u64, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::ContinueMessage(message, options, None, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Continues with a message while retaining its exact receipt in a caller-owned extension.
    /// A repeat reads that receipt before checking new admission or interrupting current work.
    /// The caller deletes the record after its original delivery obligation is settled.
    ///
    /// # Errors
    /// Rejects changed receipt identities and the same admission failures as
    /// [`Self::send_message_and_continue`].
    pub async fn send_message_and_continue_with_receipt(
        &self,
        message: inbox::ThreadMessage,
        options: input::InputDriverOptions,
        receipt_extension_id: String,
    ) -> Result<u64, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(
                (UserCommand::ContinueMessage(message, options, Some(receipt_extension_id), reply))
                    .into(),
            )
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Waits for a committed task result; cancelling this wait does not cancel the task.
    ///
    /// # Errors
    /// Rejects unknown tasks, missing terminal deliveries, cancelled waits or a lost owner.
    pub async fn wait_task(
        &self,
        id: &str,
        cancellation: CancellationToken,
    ) -> Result<ToolDelivery, ThreadError> {
        let mut snapshots = self.snapshots.clone();
        loop {
            if cancellation.is_cancelled() {
                return Err(ThreadError::Cancelled);
            }
            {
                let snapshot = snapshots.borrow_and_update();
                let task = snapshot
                    .tasks
                    .get(id)
                    .or_else(|| {
                        snapshot
                            .terminal_tasks
                            .iter()
                            .find(|record| record.id == id)
                    })
                    .ok_or(ThreadError::InvalidIdentity)?;

                if task.status.is_terminal() {
                    // A settled result is committed history: read the resident queue while the result
                    // is still owed to model context, otherwise the exact committed delivery from the
                    // bounded live effect window. Older results are the host's calls reader.
                    let call_id = task.call_id.as_str();
                    if let Some(delivery) = snapshot
                        .deliveries
                        .iter()
                        .find(|delivery| delivery.call_id == call_id)
                    {
                        return Ok(delivery.clone());
                    }
                    return recent_effect_fact(&self.effect_window, |effect| {
                        effect
                            .deliveries
                            .iter()
                            .rev()
                            .find(|delivery| delivery.call_id == call_id)
                            .cloned()
                    })
                    .ok_or(ThreadError::InvalidOutput);
                }
            }
            tokio::select! {
                _ = cancellation.cancelled() => return Err(ThreadError::Cancelled),
                changed = snapshots.changed() => changed.map_err(|_| ThreadError::Closed)?,
            }
        }
    }

    /// Requests cancellation of this owner's task without waiting for physical completion.
    ///
    /// # Errors
    /// Rejects unknown task identities or an unavailable owner.
    pub async fn cancel_task(
        &self,
        id: String,
    ) -> Result<task::TaskCancellationReceipt, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::CancelTask(id, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Resolves one live execution permission without decoding its prompt payload.
    ///
    /// # Errors
    /// Rejects new decisions for stale revisions, expired tasks and replaced policies.
    /// An identical terminal decision only returns its saved receipt; it never grants a new execution lease.
    pub async fn resolve_execution_permission(
        &self,
        resolution: permissions::PermissionResolution,
    ) -> Result<permissions::PermissionRecord, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::ResolvePermission(resolution, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Records an opaque host interaction idempotently without parsing its contents.
    ///
    /// # Errors
    /// Rejects identity conflicts or a closed owner.
    pub async fn request_interaction(
        &self,
        request: interactions::InteractionRequest,
    ) -> Result<interactions::InteractionRecord, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::RequestInteraction(request, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Resolves an interaction and commits its actual context atomically.
    ///
    /// # Errors
    /// Rejects stale or terminal interactions, invalid context and pending tool batches.
    pub async fn resolve_interaction(
        &self,
        resolution: interactions::InteractionResolution,
    ) -> Result<interactions::InteractionRecord, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::ResolveInteraction(resolution, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Cancels a pending interaction and atomically appends its cancellation context.
    /// Repeating the same successful command returns the original terminal record.
    ///
    /// # Errors
    /// Rejects stale revisions, answered interactions, pending tool batches or a closed owner.
    pub async fn cancel_interaction(
        &self,
        cancellation: interactions::InteractionCancellation,
    ) -> Result<interactions::InteractionRecord, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::CancelInteraction(cancellation, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Sets admission limits for subsequent prepared calls.
    ///
    /// # Errors
    /// Returns an unavailable or closing owner.
    pub async fn set_capacity(&self, capacity: ContextCapacity) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::Capacity(capacity, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Captures the owner generation and installed revision.
    pub fn runtime_bundle_base(&self, snapshot: &ThreadSnapshot) -> RuntimeBundleBase {
        RuntimeBundleBase {
            epoch: self.runtime_epoch,
            revision: snapshot.runtime_bundle.revision,
            extension_inputs: Default::default(),
        }
    }

    /// Reads the active execution binding from Core's own snapshot publication.
    pub fn runtime_binding(&self) -> RuntimeBindingReader {
        RuntimeBindingReader {
            snapshots: self.snapshots.clone(),
            commands: self.commands.downgrade(),
            authorization_dirty: self.authorization_dirty.clone(),
        }
    }

    /// Transfers a candidate and its cleanup obligations to this owner. The receipt resolves
    /// at installation. An admitted request can keep using the currently installed package.
    /// Cancelling while awaiting mailbox admission retires the untransferred candidate.
    pub async fn apply_runtime_update(
        &self,
        mut update: RuntimeBundle,
    ) -> Result<RuntimeBundleReceipt, ThreadError> {
        let registrations = update
            .tools
            .as_mut()
            .map(|tools| std::mem::take(&mut tools.registrations))
            .unwrap_or_default();
        self.transfer_tools(registrations, |batch, reply| {
            LoopEvent::InstallRuntimeBundle(Box::new(update), batch, reply)
        })
        .await
    }

    /// Replaces this Thread's registry atomically. Pending calls keep their frozen executors.
    ///
    /// # Errors
    /// Rejects duplicate registrations or a closed owner.
    pub async fn register_tools(
        &self,
        tools: Vec<crate::tool::opaque::Registration>,
    ) -> Result<(), ThreadError> {
        self.transfer_tools(tools, LoopEvent::RegisterTools).await
    }

    /// Retries retained tool cleanup failures without replacing the current catalog.
    /// Completion and original errors are observed through `ThreadSnapshot::tool_cleanup`.
    ///
    /// # Errors
    /// Returns `Closed` when the owner no longer accepts operations.
    pub async fn retry_tool_cleanup(&self) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::RetryToolCleanup(reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Transfers unused candidates to this owner for asynchronous cleanup, without installing them.
    ///
    /// # Errors
    /// Returns owner errors; a failed transfer returns retained cleanup through `RejectedTools`.
    pub async fn retire_tools(
        &self,
        tools: Vec<crate::tool::opaque::Registration>,
    ) -> Result<(), ThreadError> {
        self.transfer_tools(tools, LoopEvent::RetireTools).await
    }

    async fn transfer_tools<T: Send + 'static>(
        &self,
        tools: Vec<crate::tool::opaque::Registration>,
        command: impl FnOnce(
            crate::tool::opaque::RegistrationBatch,
            oneshot::Sender<Result<T, ThreadError>>,
        ) -> LoopEvent,
    ) -> Result<T, ThreadError> {
        let batch = crate::tool::opaque::RegistrationBatch::new(tools);
        let (reply, response) = oneshot::channel();
        let command = command(batch.clone(), reply);
        let (completion, wait) = oneshot::channel();
        let commands = self.commands.clone();
        let runtime = tokio::runtime::Handle::current();
        tokio::spawn(async move {
            // Successful enqueue transfers ownership to the Owner. Caller drop after this
            // boundary must not abandon the receipt or the registration cleanup.
            let result = if completion.is_closed() {
                Err(ThreadError::Cancelled)
            } else {
                match commands.send(command.into()) {
                    Ok(()) => response.await.unwrap_or(Err(ThreadError::Closed)),
                    Err(_) => Err(ThreadError::Closed),
                }
            };
            let result = finish_tool_transfer(batch, result).await;
            let _ = completion.send(ToolTransferCompletion {
                result: Some(result),
                runtime,
            });
        });
        wait.await
            .map_err(|_| ThreadError::Closed)?
            .result
            .take()
            .expect("tool transfer delivers its receipt once")
    }

    /// Queues the latest facts per source for the next model preparation boundary.
    /// Acceptance never mutates an already admitted model input or waits for the Turn to end.
    /// Pending facts are ephemeral; the host must resupply them after cold activation.
    ///
    /// # Errors
    /// Rejects empty or duplicate source identities and a closing owner.
    pub async fn queue_runtime_facts(&self, facts: Vec<RuntimeFact>) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::QueueRuntimeFacts(facts, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Atomically updates only the supplied runtime fact sources, preserving all others.
    /// Empty content clears that source; an empty patch changes no source.
    ///
    /// # Errors
    /// Rejects duplicate or empty sources, pending tool calls, revision overflow and a closed owner.
    pub async fn patch_runtime_facts(
        &self,
        facts: Vec<RuntimeFact>,
    ) -> Result<ContextSnapshot, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::PatchRuntimeFacts(facts, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Supplies the complete current runtime fact set. Unchanged content is not appended again.
    /// Omitted known sources receive an invalidation record with runtime attribution.
    ///
    /// # Errors
    /// Rejects duplicate or empty source identities, revision overflow and a closed owner.
    pub async fn update_facts(
        &self,
        facts: Vec<RuntimeFact>,
    ) -> Result<ContextSnapshot, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::UpdateFacts(facts, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Forces one idle reduction using the installed preparer, preserving input and tool history.
    /// # Errors
    /// Rejects stale context, busy/closed owners, cancellation and unsuccessful compaction.
    pub async fn compact_context(
        &self,
        expected_revision: u64,
        cancellation: CancellationToken,
    ) -> Result<ContextSnapshot, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::CompactContext(expected_revision, cancellation, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Replaces context after a successful host transformation, retaining both versions.
    /// Tool executors cannot invoke this operation through their restricted CallContext.
    ///
    /// # Errors
    /// Rejects stale revisions, duplicate records, pending tool calls or a closed owner.
    pub async fn replace_context(
        &self,
        replacement: ReplaceContext,
    ) -> Result<ContextSnapshot, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::ReplaceContext(replacement, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Installs the unidirectional persistence channel link (outbound commits + lock-free signal).
    /// Current capture is independent of History. Normal close waits for already-incurred model
    /// settlements. The host drains the remaining History exports separately.
    pub async fn attach_history(
        &self,
        store: super::super::history_sink::ThreadPersistenceLink,
    ) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::AttachHistory(store, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Continues new model/tool admission after a hard storage fault was recovered.
    pub async fn resume_storage(&self, generation: u64) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::ResumeStorage { generation, reply }).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Re-runs the accepted output the current storage fault owes, without releasing the pause.
    pub async fn retry_output_storage(&self) -> Result<(), ThreadError> {
        loop {
            let (reply, response) = oneshot::channel();
            self.commands
                .send((LoopEvent::RetryOutputStorage(reply)).into())
                .map_err(|_| ThreadError::Closed)?;
            match response.await.map_err(|_| ThreadError::Closed)? {
                super::cold::OutputRetryReply::Finished(result) => return result,
                super::cold::OutputRetryReply::Waiting(finished) => finished.cancelled().await,
            }
        }
    }

    /// Checks storage health without blocking live execution on database durability.
    pub async fn flush(&self) -> Result<(), ThreadError> {
        if self.durably_released() {
            return Ok(());
        }
        let (reply, response) = oneshot::channel();
        if self
            .commands
            .send((UserCommand::Flush(reply)).into())
            .is_err()
        {
            return self.settled_flush();
        }
        match response.await {
            Ok(result) => result,
            Err(_) => self.settled_flush(),
        }
    }

    /// Reports whether the owner was released after its physical close settled.
    fn durably_released(&self) -> bool {
        self.snapshot().lifecycle == ThreadLifecycle::Closed
    }

    fn settled_flush(&self) -> Result<(), ThreadError> {
        if self.durably_released() {
            Ok(())
        } else {
            Err(ThreadError::Closed)
        }
    }

    /// Subscribes to immutable live snapshots without granting mutation or lifecycle authority.
    pub fn subscribe(&self) -> ThreadSubscription {
        ThreadSubscription {
            snapshots: self.snapshots.clone(),
            initial: true,
        }
    }

    /// Returns every commit still retained by the transient live effect window.
    ///
    /// # Errors
    /// This in-memory read currently cannot fail.
    pub async fn effects(&self) -> Result<Vec<Arc<ThreadEffectBatch>>, ThreadError> {
        Ok(self.effect_window.retained())
    }

    /// Returns the first effect sequence the live window can still serve.
    pub fn effect_window_start(&self) -> Option<u64> {
        self.effect_window.start()
    }

    /// Returns the last atomic commit without waiting for an in-flight model operation.
    pub fn snapshot(&self) -> ThreadSnapshot {
        self.snapshots.borrow().snapshot.as_ref().clone()
    }

    /// Borrows the last immutable owner publication without cloning its contents.
    pub fn snapshot_shared(&self) -> Arc<ThreadSnapshot> {
        self.snapshots.borrow().snapshot.clone()
    }

    /// Runs a bounded model/tool loop without interleaving another submitted Turn.
    ///
    /// # Errors
    /// Returns model/admission/cancellation errors; committed tool failures remain available to the next step.
    pub async fn run_turn(&self, input: TurnInput) -> Result<TurnCompletion, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::Turn(input, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Retries the latest failed attempt with the exact admitted context and frozen executors.
    ///
    /// # Errors
    /// Rejects changed context, revoked/changed tool declarations, completed source attempts and reused IDs.
    pub async fn retry_attempt(
        &self,
        source: String,
        attempt: String,
        cancellation: CancellationToken,
    ) -> Result<ModelStepOutput, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(
                (LoopEvent::Retry {
                    source,
                    attempt,
                    cancellation,
                    reply,
                })
                .into(),
            )
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Submits a model step to the serial owner.
    ///
    /// # Errors
    /// Returns admission, model or output-validation failures. Admitted failures remain in history.
    pub async fn step(&self, input: StepInput) -> Result<ModelStepOutput, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::Step(input, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Registers an instance-owned resource before admitting work that uses it.
    /// Catalog replacements do not affect this registration.
    ///
    /// Returns `Closed` once shutdown has sealed registration; the caller retains responsibility
    /// for the rejected resource.
    pub fn register_owned_resource(
        &self,
        resource: Arc<dyn ThreadResource>,
    ) -> Result<(), ThreadError> {
        self.interrupt.register_owned_resource(resource)
    }

    /// Seals and cancels instance-owned resources while leaving the actor open for host
    /// preservation work. This does not await physical exit or release retained data.
    /// Call [`Self::close`] to join the resources and finish closing the actor.
    pub fn begin_owned_resource_shutdown(&self) {
        self.interrupt.begin_owned_resource_shutdown();
    }

    /// Stops and joins instance-owned resources without closing the actor or releasing
    /// retained data. A host can use this on a failed preservation preflight, while
    /// keeping the original actor available to retry its storage handoff.
    pub async fn stop_and_join_owned_resources(&self) {
        self.begin_owned_resource_shutdown();
        self.interrupt.join_owned_resources().await;
    }

    /// Releases retained resources after a preserving close and the host's archival handoff.
    /// An invocation before the owner has finished closing does not release anything.
    pub async fn release_owned_resources(&self) {
        if self.final_current.borrow().is_some() {
            self.interrupt.release_owned_resources().await;
        }
    }

    /// Drains accepted commands and closes the model. Owned captures remain available until
    /// [`Self::release_owned_resources`] or the last handle is dropped.
    /// A failed close keeps the owner available.
    ///
    /// # Errors
    /// Returns model close failure or an unavailable owner.
    pub async fn close(&self) -> Result<(), ThreadError> {
        self.close_with_purpose(crate::thread::owner::ClosePurpose::Preserve)
            .await
    }

    /// Stops and joins owned work without forming a recovery stop or flushing cold storage.
    ///
    /// The caller must already have sealed writes and retained responsibility for deleting this
    /// Thread's durable content. Failed resource cleanup keeps the owner available for retry.
    ///
    /// # Errors
    /// Returns resource close failure or an unavailable owner.
    pub async fn close_for_deletion(&self) -> Result<(), ThreadError> {
        let result = self
            .close_with_purpose(crate::thread::owner::ClosePurpose::Delete)
            .await;
        // Also cover an upgrade racing the final transition of an earlier preserving close.
        self.release_owned_resources().await;
        result
    }

    /// Seals deletion and cancels running work before the host joins its other producers.
    ///
    /// This only requests shutdown. The caller must still await [`Self::close_for_deletion`] to
    /// release the real model, tool and task owners, including retryable cleanup failures.
    pub fn prepare_close_for_deletion(&self) {
        self.interrupt.begin_delete();
    }

    async fn close_with_purpose(
        &self,
        purpose: crate::thread::owner::ClosePurpose,
    ) -> Result<(), ThreadError> {
        match purpose {
            crate::thread::owner::ClosePurpose::Preserve => self.interrupt.begin_close(),
            crate::thread::owner::ClosePurpose::Delete => self.interrupt.begin_delete(),
        }
        let (reply, response) = oneshot::channel();
        let result = async {
            self.commands
                .send((UserCommand::Close(purpose, reply)).into())
                .map_err(|_| ThreadError::Closed)?;
            response.await.map_err(|_| ThreadError::Closed)?
        }
        .await;
        if result.is_err() {
            // A retryable Core failure can pause the close machine before JoinTasks. The
            // underlying resources must still be stopped without consuming Preserve captures.
            self.interrupt.join_owned_resources().await;
        }
        result
    }
}

struct ToolTransferCompletion<T> {
    result: Option<Result<T, ThreadError>>,
    runtime: tokio::runtime::Handle,
}

impl<T> Drop for ToolTransferCompletion<T> {
    fn drop(&mut self) {
        if let Some(Err(ThreadError::RejectedTools(mut cleanup))) = self.result.take() {
            self.runtime.spawn(async move {
                crate::tool::opaque::retry_abandoned_close(
                    "tool transfer",
                    &mut cleanup,
                    |tools| Box::pin(tools.retry_close()),
                )
                .await;
            });
        }
    }
}

async fn finish_tool_transfer<T>(
    batch: crate::tool::opaque::RegistrationBatch,
    result: Result<T, ThreadError>,
) -> Result<T, ThreadError> {
    if let Some(tools) = batch.take() {
        let rejection = result.err().unwrap_or(ThreadError::Closed);
        return match crate::tool::opaque::close_rejected(tools).await {
            Ok(()) => Err(rejection),
            Err(error) => Err(ThreadError::RejectedTools(Box::new(
                error.with_rejection(rejection),
            ))),
        };
    }
    result
}

#[cfg(test)]
mod tool_transfer_tests {
    use super::*;
    use crate::binding::{ToolCallPolicy, TypedTool, prepare_registration, prepare_tool};
    use crate::tool::opaque::{Registration, RuntimeTool};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Notify;

    struct Candidate {
        count: AtomicUsize,
        closes: mpsc::UnboundedSender<usize>,
        failures: usize,
        release: Option<Arc<Notify>>,
    }

    impl TypedTool for Candidate {
        const NAME: &'static str = "update_candidate";
        const DESCRIPTION: &'static str = "Candidate cleanup probe";
        type Args = std::collections::BTreeMap<String, serde_json::Value>;
        type Context = ();
        type Output = ();
        type Error = std::io::Error;

        async fn execute(&self, _: Self::Args, _: ()) -> Result<(), Self::Error> {
            unreachable!("candidate is never executed")
        }

        async fn close(&self) -> Result<(), Self::Error> {
            let attempt = self.count.fetch_add(1, Ordering::Relaxed) + 1;
            self.closes.send(attempt).unwrap();
            if let Some(release) = &self.release {
                release.notified().await;
            }
            if attempt <= self.failures {
                return Err(std::io::Error::other("retry close"));
            }
            Ok(())
        }
    }

    fn candidate(
        failures: usize,
        release: Option<Arc<Notify>>,
    ) -> (Registration, mpsc::UnboundedReceiver<usize>) {
        let (closes, attempts) = mpsc::unbounded_channel();
        let binding = prepare_tool::<Candidate>().unwrap();
        let tool = prepare_registration(
            Candidate::NAME,
            binding.definition(),
            ToolCallPolicy::DirectOnly,
        )
        .unwrap()
        .attach(RuntimeTool::new(binding.attach(Candidate {
            count: AtomicUsize::new(0),
            closes,
            failures,
            release,
        })));
        (tool, attempts)
    }

    fn bundle(host: &AgentHost, tool: Registration) -> RuntimeBundle {
        RuntimeBundle {
            base: host.runtime_bundle_base(&host.snapshot()),
            desired: Arc::from("candidate"),
            model: None,
            require_idle: false,
            wait_for_model_before_input: false,
            model_context_revision: None,
            tools: Some(RuntimeTools {
                registrations: vec![tool],
                binding: RuntimeBinding::new(()),
                facts: Vec::new(),
            }),
            application: None,
            is_current: Arc::new(|| true),
        }
    }

    /// Takes the whole batch the fake owner would swap out, or `None` when the shared buffer is
    /// empty. Every call is the test barrier for a send that already happened.
    ///
    /// The fake owner only ever has one command in flight, so a batch that holds more than one
    /// command fails the test instead of silently dropping the rest: a dropped command would skip
    /// exactly the receipts and candidate cleanups these tests exist to observe.
    async fn next_command(inbox: &mut command_queue::CommandInbox) -> Option<OwnerCommand> {
        inbox.wait_ready().await;
        try_next_command(inbox)
    }

    fn try_next_command(inbox: &mut command_queue::CommandInbox) -> Option<OwnerCommand> {
        let mut taken = Vec::new();
        inbox.take_all(&mut taken);
        assert!(
            taken.len() <= 1,
            "the fake owner must see one command at a time, but {} are pending",
            taken.len()
        );
        taken.pop()
    }

    /// Lets every already spawned task finish its ready work without guessing any duration.
    async fn settle_tasks() {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_runtime_update_retires_the_original_candidate_before_admission() {
        let mut host = AgentHost::start_current("queued-transfer".into(), None).unwrap();
        let (sender, mut inbox) = command_queue::new();
        let (reply, _response) = oneshot::channel();
        assert!(
            sender
                .send((LoopEvent::RetryToolCleanup(reply)).into())
                .is_ok()
        );
        let original = std::mem::replace(&mut host.commands, sender);

        let (tool, mut attempts) = candidate(2, None);
        let mut transfer = Box::pin(host.apply_runtime_update(bundle(&host, tool)));
        // Polling once spawns the cleanup task but the single-thread runtime never polls it
        // before this task yields: the test barrier holds the task before its first send.
        assert!(futures::poll!(&mut transfer).is_pending());
        let Some(OwnerCommand::Runtime(command)) = try_next_command(&mut inbox) else {
            panic!("expected the original runtime command");
        };
        assert!(matches!(*command, LoopEvent::RetryToolCleanup(_)));
        assert!(attempts.try_recv().is_err());
        drop(transfer);

        tokio::time::timeout(Duration::from_secs(5), async {
            for expected in 1..=3 {
                assert_eq!(attempts.recv().await, Some(expected));
            }
        })
        .await
        .unwrap();
        settle_tasks().await;
        assert!(
            attempts.try_recv().is_err(),
            "the rejected candidate must not release a fourth time"
        );
        assert!(
            try_next_command(&mut inbox).is_none(),
            "a caller dropped before send must never enqueue its command"
        );
        host.commands = original;
        host.close().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn runtime_update_settles_once_after_enqueue_when_the_caller_drops() {
        let mut host = AgentHost::start_current("settled-transfer".into(), None).unwrap();
        let (sender, mut inbox) = command_queue::new();
        let original = std::mem::replace(&mut host.commands, sender);

        let (tool, mut attempts) = candidate(0, None);
        let mut transfer = Box::pin(host.apply_runtime_update(bundle(&host, tool)));
        assert!(futures::poll!(&mut transfer).is_pending());
        // Receiving the command is the enqueue barrier: the successful send already happened.
        let command = tokio::time::timeout(Duration::from_secs(5), next_command(&mut inbox))
            .await
            .unwrap()
            .expect("the cleanup task enqueues the runtime command");
        let OwnerCommand::Runtime(command) = command else {
            panic!("expected the runtime command");
        };
        let LoopEvent::InstallRuntimeBundle(_, batch, reply) = *command else {
            panic!("expected the runtime bundle installation");
        };

        // The caller disappears after the successful send; ownership already moved to the owner.
        drop(transfer);
        settle_tasks().await;
        assert!(
            attempts.try_recv().is_err(),
            "after a successful enqueue the cleanup task must await the owner result"
        );

        // The fake owner takes the candidate from the shared batch exactly once.
        let tools = batch
            .take()
            .expect("the owner receives the candidate tools");
        assert!(
            batch.take().is_none(),
            "a RegistrationBatch hands its tools over exactly once"
        );
        crate::tool::opaque::close_rejected(tools)
            .await
            .expect("the candidate closes cleanly");
        assert_eq!(attempts.try_recv().ok(), Some(1));
        assert!(
            attempts.try_recv().is_err(),
            "the candidate is released exactly once"
        );

        // Settling the owner refusal late must not release the already retired candidate again.
        assert!(reply.send(Err(ThreadError::Closed)).is_ok());
        settle_tasks().await;
        assert!(
            attempts.try_recv().is_err(),
            "the late owner result must not trigger a second release"
        );
        assert!(try_next_command(&mut inbox).is_none());
        host.commands = original;
        host.close().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn runtime_update_send_failure_retires_the_candidate_exactly_once() {
        let mut host = AgentHost::start_current("closed-transfer".into(), None).unwrap();
        let (sender, inbox) = command_queue::new();
        // Closing the receiver rejects every command synchronously; no owner will see it.
        drop(inbox);
        let original = std::mem::replace(&mut host.commands, sender);
        let (tool, mut attempts) = candidate(0, None);
        let mut transfer = Box::pin(host.apply_runtime_update(bundle(&host, tool)));
        let result = tokio::time::timeout(Duration::from_secs(5), &mut transfer)
            .await
            .expect("a closed receiver refuses the send without blocking");
        assert!(
            matches!(result, Err(ThreadError::Closed)),
            "a failed send keeps the closed error: {result:?}"
        );
        assert_eq!(attempts.try_recv().ok(), Some(1));
        settle_tasks().await;
        assert!(
            attempts.try_recv().is_err(),
            "the failed send releases the candidate exactly once"
        );
        drop(transfer);
        host.commands = original;
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn cloned_handles_share_one_queue_and_a_restored_owner_is_a_new_instance() {
        let host = AgentHost::start_current("same-queue".into(), None).unwrap();
        let cloned = host.clone();
        assert!(host.same_instance(&cloned));
        assert!(host.commands.same_queue(&cloned.commands));

        let other = AgentHost::start_current("another-queue".into(), None).unwrap();
        assert!(!host.same_instance(&other));
        assert!(!host.commands.same_queue(&other.commands));

        // Rebuilding the same Thread identity from its exported state creates a new owner
        // incarnation with its own queue, never a second handle to the original queue.
        let saved = host.export_state().await.unwrap();
        let restored = AgentHost::restore_current(saved.into_current(), None).unwrap();
        assert!(!host.same_instance(&restored));
        assert!(!host.commands.same_queue(&restored.commands));
        assert!(restored.same_instance(&restored.clone()));

        host.close().await.unwrap();
        other.close().await.unwrap();
        restored.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_late_candidate_keeps_its_cleanup_when_the_registry_is_closing() {
        let host = AgentHost::start_current("closing-transfer".into(), None).unwrap();
        let release = Arc::new(Notify::new());
        let (installed, mut installed_closes) = candidate(0, Some(release.clone()));
        host.register_tools(vec![installed]).await.unwrap();
        let closing = host.clone();
        let closing = tokio::spawn(async move { closing.close().await });
        tokio::time::timeout(Duration::from_secs(5), async {
            assert_eq!(installed_closes.recv().await, Some(1));
            for register in [false, true] {
                let (tool, mut attempts) = candidate(1, None);
                let result = if register {
                    host.register_tools(vec![tool]).await
                } else {
                    host.retire_tools(vec![tool]).await
                };
                let Err(ThreadError::RejectedTools(mut cleanup)) = result else {
                    panic!("closing must return the original candidate for retry: {result:?}");
                };
                assert!(matches!(cleanup.rejection(), Some(ThreadError::Closed)));
                cleanup.retry_close().await.unwrap();
                assert_eq!(attempts.try_recv().unwrap(), 1);
                assert_eq!(attempts.try_recv().unwrap(), 2);
            }
            release.notify_one();
            closing.await.unwrap().unwrap();
        })
        .await
        .unwrap();
    }
}

#[cfg(test)]
mod idle_close_tests {
    use super::*;

    #[tokio::test]
    async fn idle_close_keeps_its_result_after_the_owner_exits() {
        let thread = AgentHost::start_current("idle-close".into(), None).unwrap();
        let mut close = std::pin::pin!(thread.close_if_idle());
        assert!(futures::poll!(&mut close).is_pending());

        // Let the owner accept the idle close and exit before its caller resumes.
        thread.commands.exited().cancelled().await;
        assert!(close.await.unwrap());
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    }
}

#[cfg(test)]
mod history_handoff_tests {
    use super::*;

    #[tokio::test]
    async fn history_handoff_can_finish_before_current_snapshot_is_published() {
        let handle =
            AgentHost::start_current("history-publication-race".into(), None).expect("fresh owner");
        let snapshot = handle.snapshot();
        let sequence = snapshot.commit_sequence + 1;
        // Owner::publish exposes the export before publish_snapshot. Hold that
        // exact gap without adding a hook to the production owner or public API.
        let mut published = snapshot.clone();
        published.commit_sequence = sequence;
        let export = Arc::new(HistoryExport::new(
            Arc::new(ThreadEffectBatch {
                thread_id: "history-publication-race".into(),
                sequence,
                ..Default::default()
            }),
            published,
            None,
        ));
        handle.effect_window.push_current(export.clone());
        assert_eq!(handle.snapshot().commit_sequence, snapshot.commit_sequence);
        let demand = std::num::NonZeroUsize::new(1).unwrap();
        let page = handle
            .history_export_page(snapshot.commit_sequence, demand)
            .expect("published export");
        assert!(Arc::ptr_eq(&page[0], &export));
        handle
            .release_history_through(sequence)
            .expect("accepted history handoff");
        handle
            .release_history_through(sequence)
            .expect("idempotent release");
        assert!(
            handle
                .history_export_page(sequence, demand)
                .expect("released cut")
                .is_empty()
        );
        assert!(handle.release_history_through(sequence + 1).is_err());
        assert!(handle.history_export_page(sequence + 1, demand).is_err());
        handle.close().await.expect("close owner");
    }
}
