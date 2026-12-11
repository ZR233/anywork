//! Private serial execution and atomic publication.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClosePurpose {
    Preserve,
    Delete,
}

#[derive(Clone)]
pub(super) struct PendingCall {
    pub(super) context: ContextSnapshot,
    pub(super) model_projection: Option<OpaquePayload>,
    pub(super) turn_id: String,
    pub(super) call: crate::model::ModelToolCall,
    pub(super) executor: crate::tool::opaque::FrozenTool,
    pub(super) parent_call_id: Option<String>,
    pub(super) nested_plan: Option<Arc<crate::tool::opaque::ToolPlan>>,
    pub(super) discovery_plan: Option<crate::tool::opaque::DiscoveryPlan>,
}

pub(super) struct NestedScope {
    pub plan: Arc<crate::tool::opaque::ToolPlan>,
    pub authority: crate::tool::opaque::ExecutionAuthority,
    pub context: crate::context::ContextSnapshot,
    pub model_projection: Option<OpaquePayload>,
    pub invocations: Arc<std::sync::Mutex<Vec<String>>>,
}

pub(super) enum PendingWrite {
    History(Arc<HistoryExport>),
}
impl PendingWrite {
    pub(super) fn effect(&self) -> &Arc<ThreadEffectBatch> {
        match self {
            Self::History(export) => &export.effect,
        }
    }
}

pub(super) struct PendingEffect {
    pub(super) write: PendingWrite,
    /// Encoded byte length of this effect, measured at most once while it stays pending.
    ///
    /// Pressure admission must not re-serialize the whole still-pending queue on every model step:
    /// that made a long Turn quadratic in its commit count. The measurement is memoized here, so an
    /// effect is serialized once no matter how many admission checks observe it, and a Thread with
    /// an attached store (whose queue drains on every publish) never serializes it here at all.
    pub(super) encoded_bytes: Option<u64>,
}

pub(super) struct OwnerIo {
    user_rx: mpsc::Receiver<UserCommand>,
    event_rx: mpsc::Receiver<LoopEvent>,
    pub(super) pressure_updates: Option<watch::Receiver<()>>,
    pub(super) wake_updates: watch::Receiver<u64>,
    pressure_subscribed: bool,
    user_open: bool,
    stop_seen: bool,
    primary_completion: Option<super::execution::PrimaryCompletion>,
}

pub(super) struct Owner {
    pub(super) driver_mode: external::DriverMode,
    pub(super) active: Option<super::execution::ActiveRun>,
    pub(super) primary: Option<super::execution::PrimaryWork>,
    pub(super) lifecycle: super::execution::LifecycleControl,
    pub(super) drain_waiters: Vec<oneshot::Sender<Result<(), ThreadError>>>,
    pub(super) runtime_epoch: current::RuntimeEpoch,
    pub(super) current_call: Option<current::CurrentModelCall>,
    pub(super) current_capture: Option<crate::model::CurrentCaptureHandle>,
    pub(super) current_dirty: watch::Sender<u64>,
    pub(super) current_model_running: bool,
    pub(super) current_snapshot_missing: bool,
    pub(super) is_current_owner: bool,
    pub(super) restored_continuation: Option<super::continuation::RestoredContinuation>,
    pub(super) current_saved_execution: Option<ActiveExecution>,
    pub(super) current_saved_lifecycle: Option<ThreadLifecycle>,
    pub(super) current_task_start_ordinal: u64,
    pub(super) current_retired_previews:
        std::collections::BTreeMap<String, current::SavedToolProgress>,
    pub(super) final_current:
        watch::Sender<Option<Result<current::ThreadCurrent, Arc<current::CurrentError>>>>,
    pub(super) runtime_binding: Option<RuntimeBinding>,
    pub(super) pending_bundle: Option<super::runtime_bundle::PendingBundle>,
    pub(super) bundle_generation: u64,
    pub(super) runtime_model_jobs: usize,
    pub(super) retired_runtime_models: Vec<(DynModelSession, Arc<ModelError>)>,
    pub(super) revoked_runtime_tools: bool,
    pub(super) authorization_dirty: Arc<std::sync::atomic::AtomicBool>,
    pub(super) executing_authorities:
        std::collections::BTreeMap<String, crate::tool::opaque::ExecutionAuthority>,
    pub(super) pending_runtime_facts: std::collections::BTreeMap<String, RuntimeFact>,
    pub(super) context_preparation: Option<context_preparation::ContextPreparer>,
    pub(super) validated_context: Option<std::sync::Weak<[ContextRecord]>>,
    pub(super) compaction_call: Option<context_preparation::CompactionCall>,
    pub(super) pending_context_compactions: Vec<ContextCompactionEvent>,
    pub(super) model_progress: Option<(String, watch::Receiver<crate::model::ModelProgress>)>,
    pub(super) model_members: Option<super::model_members::MemberCall>,
    pub(super) call_events: super::model_calls::CallEvents,
    pub(super) auxiliary_model_calls: std::collections::BTreeMap<String, CancellationToken>,
    pub(super) pending_model_members: Vec<crate::model::ModelCompletedMember>,
    pub(super) pending_model_member_starts: Vec<crate::model::ModelStartedMember>,
    pub(super) pending_model_member_content_available:
        Vec<crate::model::ModelContentAvailableMember>,
    pub(super) pending_model_connection_events: Vec<crate::model::ModelConnectionEvent>,
    pub(super) permission_leases:
        std::collections::BTreeMap<String, crate::tool::opaque::ExecutionAuthority>,
    pub(super) stopping_turn: Option<String>,
    pub(super) stopped_followup: Option<super::continuation::StoppedFollowup>,
    pub(super) turn_admission: Arc<admission::TurnAdmission>,
    /// 第一个原因生效时，旧执行可读取的 inbox 上界。
    pub(super) turn_admission_inbox_through: u64,
    pub(super) driver: input::ExecutionDriver,
    pub(super) task_commands: mpsc::WeakSender<handle::LoopEvent>,
    pub(super) event_bus: events::EventBatch,
    pub(super) api_stats: Arc<super::api_stats::ApiTelemetryBus>,
    pub(super) domain_events: Arc<super::loop_events::LoopEventBus>,
    pub(super) progress_tracker: events::ModelProgressTracker,
    pub(super) completed_tasks: Arc<std::sync::RwLock<task_access::CompletedTaskLedger>>,
    pub(super) background:
        futures::stream::FuturesUnordered<super::tool_execution::ToolExecutionFuture>,
    pub(super) program_clocks: std::collections::BTreeMap<String, super::background::ProgramClock>,
    pub(super) ephemeral_wake_timer: Option<super::wake::WakeTimer>,
    pub(super) wake_registry: Arc<super::wake::WakeRegistry>,
    pub(super) process_delivery: super::process_delivery::ProcessDelivery,
    pub(super) nested_plans: std::collections::BTreeMap<String, NestedScope>,
    pub(super) executions:
        crate::tool::task::ExecutionTasks<super::tool_execution::ToolExecutionCompletion>,
    pub(super) interaction_generation: u64,
    pub(super) nested_interactions: std::collections::BTreeMap<
        String,
        (
            super::tool_execution::ToolExecutionCompletion,
            CancellationToken,
        ),
    >,
    pub(super) interaction_wakes:
        futures::stream::FuturesUnordered<futures::future::BoxFuture<'static, ()>>,
    pub(super) nested_replies:
        std::collections::BTreeMap<String, oneshot::Sender<Result<ToolCompletion, ThreadError>>>,
    pub(super) interrupt: cancellation::InterruptHandle,
    pub(super) id: String,
    pub(super) model: Option<DynModelSession>,
    /// Availability while prepare temporarily borrows the session out of `model`.
    /// Cleared before publishing its result, so poison/close still comes from the session.
    pub(super) capacity: ContextCapacity,
    pub(super) effect_window: Arc<EffectWindow>,
    pub(super) pending_effects: std::collections::VecDeque<PendingEffect>,
    pub(super) memory_history_bytes: u64,
    pub(super) memory_history_evicted: bool,
    pub(super) auxiliary_settlements: Arc<super::model_calls::AuxiliarySettlements>,
    pub(super) cold: Option<cold::StorageHandle>,
    pub(super) cold_error: Option<Arc<cold::ColdStoreError>>,
    /// `(fault_generation, durability fence)` a latched storage fault must be recovered to, fixed
    /// when that generation's fault is first observed. `None` means this owner owes no recovery.
    /// It is captured once so a later admission while paused cannot move the target that "recovery
    /// succeeded" is verified against.
    pub(super) fault_fence: Option<(u64, u64)>,
    /// Fault generation the attached backend itself reported, if the current latch came from it.
    ///
    /// A backend-named generation is only recovered once that backend verifies the generation's own
    /// recovery; a generation this owner latched by itself (its own reliable-output truncation) has
    /// no backend retry to wait for, so its own fixed fence is the proof. Tracking which generation
    /// the backend owns is what keeps an older, already-verified verdict from releasing a newer
    /// fault.
    pub(super) store_fault_generation: Option<u64>,
    /// Newest generation the backend reported as verified-recovered, as a typed value.
    ///
    /// It is the backend's own receipt ([`crate::thread::cold::StoragePressure::recovered_generation`]),
    /// not a second fact source: the owner is the only place that compares it with the fault it is
    /// holding.
    pub(super) verified_recovery_generation: Option<u64>,
    /// Typed storage fault this owner latched itself, independent of the backend's report.
    ///
    /// An in-flight model/tool result that exceeded the reliable retention budget is a fact about
    /// this Thread's own work, not about the backend: a healthy backend report must not clear it
    /// before an explicit resume names the generation it releases.
    pub(super) local_fault: Option<cold::StorageFaultKind>,
    /// Accepted producer output that still has to be stored, keyed by its stable identity.
    ///
    /// One entry per failed capture/archive operation, so two parallel tools that both failed keep
    /// their own obligation instead of one overwriting the other; the pause stays until *every*
    /// entry of the generation is retried and its bytes really stored, so a healthy history write can
    /// never stand in for an archive that failed. Empty for a pure reliable-budget truncation, whose
    /// accepted bytes the reliable writer saves with the fence. Each value carries the fault
    /// generation it was latched under, so a stale retry cannot clear a newer obligation. Live
    /// execution state, never persisted.
    pub(super) output_obligations:
        std::collections::BTreeMap<String, (u64, Arc<dyn cold::OutputRetryObligation>)>,
    /// Completion of the one original output retry in flight; callers own their own waits.
    pub(super) output_retry_active: Option<CancellationToken>,
    pub(super) maintenance: futures::stream::FuturesUnordered<
        futures::future::BoxFuture<'static, super::execution::MaintenanceCompletion>,
    >,
    /// The attached backend cannot be replaced; never reopen its known-closed notification source.
    pub(super) pressure_watch_closed: bool,
    /// Repaired resource references whose committed result is not resident yet, keyed by call id.
    ///
    /// A producer can report its failed archive the moment it happens, so the user may retry before
    /// the operation has finished and committed its result. The reference must not be dropped then:
    /// it is kept here until the result it supplements is committed, and a repeated repair of the
    /// same call and reference never duplicates. It is released by the commit that applies it, so it
    /// is bounded by the operations still finishing, never by history.
    pub(super) pending_output_repairs:
        std::collections::BTreeMap<String, Vec<cold::PendingOutputRepair>>,
    /// Stable identities of obligations this generation already re-stored.
    ///
    /// A producer reports the same failure twice — once through its live channel and again on the
    /// return path — and the return path can arrive *after* the retry already stored the bytes.
    /// Remembering which identities were satisfied keeps that late repeat from re-arming an
    /// obligation the Thread already discharged, so the pause cannot come back for a fact that is
    /// already durable. Bounded by the operations that failed in this generation and cleared when
    /// the generation is released, exactly like the obligations themselves.
    pub(super) satisfied_output_obligations: std::collections::BTreeSet<String>,
    /// Whether the reliable budget could not fund the next operation's live output.
    ///
    /// Nothing was lost, so this is backpressure: admission waits at the storage safety point and
    /// resumes by itself once the budget can hold the quota again.
    pub(super) output_backpressure: bool,
    /// Hysteresis latch of the byte-threshold pressure, so the backpressure above stays a separate
    /// fact instead of being folded into the latch the thresholds own.
    pub(super) threshold_paused: bool,
    /// Live-output quotas held for operations that are still producing a result.
    ///
    /// One entry per in-flight model call or tool call, removed at the same boundary that hands the
    /// result over, so the map is bounded by the number of concurrent operations and never grows
    /// with history.
    pub(super) task_metadata: std::collections::BTreeMap<String, crate::model::OutputBudget>,
    pub(super) operation_budgets:
        std::collections::BTreeMap<String, std::sync::Arc<crate::model::OutputBudget>>,
    /// Owner-owned wakeup every in-flight operation's budget reports its first refusal through.
    ///
    /// A producer charges its output off the owner's stack, so this is how a truncation reaches the
    /// owner the moment it happens: the owner latches the typed fault from `output_refusals` instead
    /// of waiting for the call to return. It is the same fault the release path latches, published by
    /// the same owner, so it is not a second fact source.
    pub(super) output_refusals: tokio::sync::watch::Sender<Option<crate::model::OutputRefusal>>,
    pub(super) output_refusal_rx: tokio::sync::watch::Receiver<Option<crate::model::OutputRefusal>>,
    /// Operations whose transient ceiling is held back until their fact is handed to the queue.
    ///
    /// Bounded by the number of concurrent operations: an entry is added only when a call ended
    /// while the reliable queue still retained its fact, and it is drained at the exact boundary the
    /// queue empties.
    pub(super) deferred_output_releases: std::collections::BTreeSet<String>,
    /// Operation whose reserved output ceiling funds the next effect this owner publishes.
    ///
    /// Set by the call site that is about to commit one of an in-flight operation's own facts, so the
    /// store can transfer exactly that operation's reservation onto the fact instead of charging the
    /// same output twice or spending an unrelated operation's reserved headroom. Consumed by
    /// [`Owner::publish`]; a publish that commits nothing drops it, and the operation's own boundary
    /// then releases its still-untransferred ceiling.
    pub(super) pending_output_claim: Option<String>,
    pub(super) resources: Option<crate::context::ResourceAccess>,
    pub(super) retry_plan: Option<(String, crate::tool::opaque::ToolPlan)>,
    pub(super) published: ThreadSnapshot,
    pub(super) state: ThreadSnapshot,
    pub(super) publish: watch::Sender<super::subscription::OwnerPublication>,
    /// Notification-only frontier of the facts another observer can see.
    ///
    /// It carries a version, never a payload, and it is not a second business bus: only a
    /// reliable Inbox fact, an acknowledgement, a precise settlement, a wake source or an
    /// explicit timer, and the owner's close move it.
    pub(super) delivery: watch::Sender<u64>,
    /// Opaque wake keys the host bound to this owner.
    ///
    /// The owner never learns what a key names; the binding only makes a later settlement
    /// precise instead of a guess.
    pub(super) wake_keys: std::collections::BTreeMap<String, observe::WakeKeyState>,
    /// The registration order of the wake keys, so the registry can release the oldest one
    /// that is no longer live.
    pub(super) wake_key_order: u64,
    /// Inbox sequences whose message asks for an immediate decision.
    ///
    /// Only the host decides this: an ordinary report accumulates in a waiting observation, while
    /// a real interaction or failure breaks the gate.
    pub(super) actionable_sequences: std::collections::BTreeSet<u64>,
    /// The Inbox admission watermark this owner already announced to its observers.
    ///
    /// A reliable Inbox fact becomes visible to another observer only once it is published, so
    /// the frontier moves exactly when that watermark advances.
    pub(super) announced_inbox_sequence: std::cell::Cell<u64>,
    pub(super) tools: crate::tool::opaque::ToolManager,
    pub(super) pending: std::collections::BTreeMap<String, PendingCall>,
}

impl Owner {
    /// Allocates the live identity of the execution this owner is about to run.
    ///
    /// It exists before any Turn record and before the first storage wait, so a stop names this one
    /// generation instead of inferring a target from the newest Turn. UUIDv4 identities are never
    /// reconstructed from a restored Turn or counter. The legacy checkpoint ordinal is still
    /// advanced for its existing consumers, but grants no authority to address a new execution.
    /// Entering the real Turn only fills the Turn reference and moves the phase.
    pub(super) fn begin_execution(
        &mut self,
        reserved_id: Option<String>,
    ) -> Result<(), ThreadError> {
        if self.state.execution.is_some() {
            return Ok(());
        }
        let sequence = self
            .state
            .execution_sequence
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        self.state.execution_sequence = sequence;
        self.state.execution = Some(ActiveExecution {
            id: reserved_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            phase: ExecutionPhase::Preparing,
            turn_id: None,
        });
        self.event_bus.emit(events::CoreEvent::Live(
            events::CoreLiveEvent::RunActivity {
                execution: self.state.execution.clone(),
            },
        ));
        self.publish_snapshot();
        Ok(())
    }

    /// Records that the owned execution really entered its Turn.
    pub(super) fn enter_running_execution(&mut self, turn_id: &str) {
        let changed = match self.state.execution.as_mut() {
            Some(execution) if execution.phase == ExecutionPhase::Stopping => false,
            Some(execution) if execution.turn_id.is_none() => {
                execution.turn_id = Some(turn_id.to_owned());
                execution.phase = ExecutionPhase::Running;
                true
            }
            Some(execution) if execution.turn_id.as_deref() == Some(turn_id) => {
                let changed = execution.phase != ExecutionPhase::Running;
                execution.phase = ExecutionPhase::Running;
                changed
            }
            Some(_) | None => false,
        };
        if changed {
            self.event_bus.emit(events::CoreEvent::Live(
                events::CoreLiveEvent::RunActivity {
                    execution: self.state.execution.clone(),
                },
            ));
            self.publish_snapshot();
        }
    }

    /// Publishes a preparation phase of the live execution, if one exists.
    ///
    /// An accepted stop is latched: a later phase report never overwrites `Stopping` while the
    /// interrupted generation is still settling.
    pub(super) fn note_execution_phase(&mut self, phase: ExecutionPhase) {
        let changed = match self.state.execution.as_mut() {
            Some(execution)
                if execution.phase != phase && execution.phase != ExecutionPhase::Stopping =>
            {
                execution.phase = phase;
                true
            }
            Some(_) | None => false,
        };
        if changed {
            self.event_bus.emit(events::CoreEvent::Live(
                events::CoreLiveEvent::RunActivity {
                    execution: self.state.execution.clone(),
                },
            ));
            self.publish_snapshot();
        }
    }

    pub(super) fn note_execution_waiting(&mut self) {
        let phase = if self.storage_pressure_paused()
            || self.state.persistence.execution_phase
                == cold::StorageExecutionPhase::PausedForStorage
        {
            ExecutionPhase::AwaitingStorage
        } else {
            ExecutionPhase::Waiting
        };
        self.note_execution_phase(phase);
    }

    /// Releases the live execution identity on every exit path of its Turn.
    ///
    /// The owner is serial and owns at most one execution, so the execution this Turn ran is the one
    /// that either already names the Turn or is still preparing for it.
    pub(super) fn finish_execution(&mut self, turn_id: &str) {
        self.finish_execution_with_emit(turn_id, true);
    }

    pub(super) fn finish_execution_with_emit(
        &mut self,
        turn_id: &str,
        emit: bool,
    ) -> Option<String> {
        let owned = self.state.execution.as_ref().is_some_and(|execution| {
            execution.turn_id.is_none() || execution.turn_id.as_deref() == Some(turn_id)
        });
        let ended = owned.then(|| self.state.execution.take().expect("owned execution").id);
        if let Some(execution_id) = &ended {
            if emit {
                self.event_bus.emit(events::CoreEvent::Live(
                    events::CoreLiveEvent::ExecutionEnded {
                        execution_id: execution_id.clone(),
                    },
                ));
                self.publish_snapshot();
            }
            self.settle_drain_waiters();
        }
        ended
    }

    /// Leaves owed work behind as a durable point before a close has to cut it.
    ///
    /// Only a Thread that really has live or queued work forms one, so an idle Thread that finished
    /// normally does not become continuable just because the process is going away. The point is part
    /// of the same checkpoint boundary as the close, so the final saved state says what was still
    /// owed; it is never a reason to start anything by itself.
    pub(super) fn form_host_shutdown(&mut self) {
        // Closing an already-paused Thread, including one still draining from the user's
        // stop, does not mean the host interrupted the user's work.
        if self.driver_mode.is_external()
            || (self
                .state
                .continuation
                .as_ref()
                .is_some_and(|point| point.reason == Some(ContinuationReason::UserStop))
                && self
                    .state
                    .execution
                    .as_ref()
                    .is_none_or(|run| run.phase == ExecutionPhase::Stopping))
        {
            return;
        }
        let source_turn = self
            .state
            .turns
            .iter()
            .rev()
            .find(|turn| turn.state == TurnState::Running)
            .map(|turn| turn.turn_id.clone())
            .or_else(|| {
                self.state
                    .execution
                    .as_ref()
                    .and_then(|execution| execution.turn_id.clone())
            });
        let owed = source_turn.is_some()
            || self.state.execution.is_some()
            || self
                .state
                .attempts
                .last()
                .is_some_and(|attempt| attempt.status == AttemptStatus::Running)
            || self
                .state
                .inputs
                .iter()
                .any(|record| record.state == input::InputState::Pending)
            || self.state.wake_messages_through > self.state.consumed_messages;
        if !owed {
            return;
        }
        let source = source_turn.as_ref().map_or_else(
            || "shutdown".to_owned(),
            |turn_id| format!("turn:{turn_id}"),
        );
        self.form_continuation(ContinuationReason::HostShutdown, source_turn, &source);
    }

    pub(super) async fn run(
        mut self,
        user_rx: mpsc::Receiver<UserCommand>,
        event_rx: mpsc::Receiver<LoopEvent>,
    ) {
        let mut io = OwnerIo {
            user_rx,
            event_rx,
            pressure_updates: self.subscribe_pressure(),
            wake_updates: self.wake_registry.subscribe(),
            pressure_subscribed: self.cold.is_some(),
            user_open: true,
            stop_seen: false,
            primary_completion: None,
        };
        loop {
            self.service_ready(&mut io);
            if self.active.is_some() {
                self.execute_run(&mut io).await;
                // Give the completed caller its next turn before admitting more driver work.
                tokio::task::yield_now().await;
                continue;
            }
            let stop_settled = self.continuation_ready();
            self.settle_drain_waiters();
            let ready = if self.lifecycle.is_closing() {
                self.advance_close()
            } else {
                self.install_ready_bundle();
                if self.driver_mode.is_external() || !stop_settled {
                    Ok(false)
                } else {
                    self.start_immediate_work()
                }
            };
            match ready {
                Ok(true) => {
                    tokio::task::yield_now().await;
                    continue;
                }
                Err(error) => self.fail_owner_work(error),
                Ok(false) => (),
            }
            if self.primary.is_some() {
                let completion = self.wait_primary(&mut io).await;
                if let Err(error) = self.finish_close_work(completion) {
                    self.fail_owner_work(error);
                }
                continue;
            }
            let should_exit = match &self.lifecycle {
                super::execution::LifecycleControl::Open => !io.user_open,
                super::execution::LifecycleControl::Closing(machine) => {
                    !io.user_open && machine.paused_on_error
                }
                super::execution::LifecycleControl::Closed => true,
            };
            if should_exit && (!io.user_open || self.final_current.borrow().is_some()) {
                self.handoff_final_current();
                self.domain_events.close();
                self.api_stats.close();
                return;
            }
            self.pump_one(&mut io).await;
        }
    }

    pub(super) fn service_ready(&mut self, io: &mut OwnerIo) {
        self.drain_ready(&mut io.user_rx, &mut io.event_rx);
        io.stop_seen = self
            .interrupt
            .active_token()
            .is_some_and(|token| token.is_cancelled());
        if let Err(error) = self.observe_turn_stop() {
            self.fail_owner_work(error);
        }
        if let Err(error) = self.poll_program_clocks() {
            self.fail_owner_work(error);
        }
        if let Err(error) = self.poll_wake_timers() {
            self.fail_owner_work(error);
        }
        let _ = io.wake_updates.borrow_and_update();
        if self.driver_mode.is_external()
            && let Err(error) = self.prepare_inbox_delivery()
        {
            self.fail_owner_work(error);
        }
        if let Err(error) = self.settle_nested_interactions() {
            self.fail_owner_work(error);
        }
        if !io.pressure_subscribed && self.cold.is_some() {
            io.pressure_updates = self.subscribe_pressure();
            io.pressure_subscribed = true;
            self.admit_cold();
            self.refresh_storage_pressure();
            self.publish_snapshot();
        }
        if self.tools.poll_cleanup() {
            self.publish_snapshot();
        }
        if let Err(error) = self.retire_revoked_runtime_tools() {
            self.fail_owner_work(error);
        }
    }

    pub(super) async fn pump_until<T>(
        &mut self,
        io: &mut OwnerIo,
        mut condition: impl FnMut(&mut Self, &mut OwnerIo) -> Option<T>,
    ) -> T {
        loop {
            self.service_ready(io);
            if let Some(result) = condition(self, io) {
                return result;
            }
            self.pump_one(io).await;
        }
    }

    pub(super) async fn wait_primary(
        &mut self,
        io: &mut OwnerIo,
    ) -> super::execution::PrimaryCompletion {
        // Settle observed completion before servicing later commands or background events.
        loop {
            if let Some(completion) = io.primary_completion.take() {
                return completion;
            }
            self.service_ready(io);
            self.pump_one(io).await;
        }
    }

    async fn pump_one(&mut self, io: &mut OwnerIo) {
        use futures::StreamExt;
        let settlements = Arc::clone(&self.auxiliary_settlements);
        let cancelled = self.interrupt.active_token().filter(|_| !io.stop_seen);
        let wake_deadline = self.next_wake_deadline();
        tokio::select! {
            () = async { match cancelled { Some(token) => token.cancelled().await, None => std::future::pending().await } } => self.publish_snapshot(),
            command = io.user_rx.recv(), if io.user_open => match command {
                Some(command) => self.handle_user_command(command),
                None => { io.user_open = false; self.begin_closing(ClosePurpose::Preserve, None); }
            },
            () = self.turn_admission.released.notified() => {},
            event = io.event_rx.recv(), if !io.event_rx.is_closed() || !io.event_rx.is_empty() => if let Some(event) = event { self.handle_loop_event(event); },
            () = settlements.ready.notified() => {
                if let Err(error) = self.publish() {
                    self.fail_owner_work(error);
                }
            },
            completion = async { match self.primary.as_mut() { Some(work) => (&mut work.future).await, None => std::future::pending().await } } => {
                self.primary = None;
                io.primary_completion = Some(completion);
            },
            Some(completion) = self.background.next(), if !self.background.is_empty() => self.finish_background(completion),
            Some(completion) = self.maintenance.next(), if !self.maintenance.is_empty() => self.finish_maintenance(completion),
            Some(()) = self.interaction_wakes.next(), if !self.interaction_wakes.is_empty() => {},
            Some(wait) = self.process_delivery.dropped.next(), if !self.process_delivery.dropped.is_empty() => {
                if let Err(error) = self.drop_process_wait(wait) { self.fail_owner_work(error); }
            },
            () = async { match wake_deadline { Some(deadline) => tokio::time::sleep_until(deadline).await, None => std::future::pending().await } } => {},
            changed = io.wake_updates.changed() => if changed.is_ok() {
                let _ = io.wake_updates.borrow_and_update();
                // A wake source appeared or disappeared, so the delivery frontier moves.
                self.bump_delivery();
            },
            Some(admission) = async { match self.model_members.as_mut() { Some(call) => call.receiver.recv().await, None => std::future::pending().await } }, if self.model_members.as_ref().is_some_and(|call| !call.receiver.is_closed() || !call.receiver.is_empty()) => self.admit_model_member(admission),
            Some(reply) = async { match self.compaction_call.as_mut() { Some(call) => call.receiver.recv().await, None => std::future::pending().await } }, if self.compaction_call.as_ref().is_some_and(|call| !call.receiver.is_closed() || !call.receiver.is_empty()) => self.admit_context_compaction(reply),
            changed = async { match self.model_progress.as_mut() { Some((_, receiver)) => receiver.changed().await, None => std::future::pending().await } } => {
                if changed.is_ok() {
                    if let Some((attempt_id, receiver)) = &self.model_progress {
                        let progress = receiver.borrow().clone();
                        self.progress_tracker.observe(attempt_id, &progress, &self.event_bus);
                    }
                    self.publish_snapshot();
                } else {
                    if let Some((attempt_id, receiver)) = &self.model_progress {
                        let progress = receiver.borrow().clone();
                        self.progress_tracker.observe(attempt_id, &progress, &self.event_bus);
                        if let Some(call) = self.model_members.as_mut() {
                            call.generation = progress.observation().generation;
                        }
                    }
                    self.progress_tracker.clear(&self.event_bus);
                    self.model_progress = None;
                }
            },
            changed = self.output_refusal_rx.changed() => if changed.is_ok() {
                let refusal = self.output_refusal_rx.borrow_and_update().clone();
                if let Some(refusal) = refusal && self.operation_budgets.contains_key(&refusal.operation_id) { self.latch_output_budget_fault(&refusal.operation_id, refusal.accepted, refusal.limit); }
            },
            () = self.tools.next_cleanup(), if self.tools.has_cleanup() => self.publish_snapshot(),
            changed = async { match io.pressure_updates.as_mut() { Some(updates) => updates.changed().await.is_ok(), None => std::future::pending::<bool>().await } } => {
                if !changed { io.pressure_updates = None; self.pressure_watch_closed = true; }
                self.admit_cold(); self.refresh_storage_pressure();
                if self.cold_error.is_some() { self.state.persistence.resume_required = true; }
                self.publish_snapshot();
            },
        }
    }

    /// Bounded priority drain: Tier 1 user commands always drain before Tier 2 events and ready
    /// background/maintenance completions. The asynchronous poll also gives primary, progress
    /// and storage work a chance to run when a mailbox remains ready.
    fn drain_ready(
        &mut self,
        user_rx: &mut mpsc::Receiver<UserCommand>,
        event_rx: &mut mpsc::Receiver<LoopEvent>,
    ) {
        use futures::{FutureExt, StreamExt};
        const DRAIN_BUDGET: usize = 32;
        let mut drained = 0;
        while drained < DRAIN_BUDGET {
            if let Ok(command) = user_rx.try_recv() {
                self.handle_user_command(command);
            } else if let Ok(event) = event_rx.try_recv() {
                self.handle_loop_event(event);
            } else if let Some(Some(completion)) = self.background.next().now_or_never() {
                self.finish_background(completion);
            } else if let Some(Some(completion)) = self.maintenance.next().now_or_never() {
                self.finish_maintenance(completion);
            } else {
                break;
            }
            drained += 1;
        }
    }

    fn handle_user_command(&mut self, command: UserCommand) {
        if self.driver_mode.is_external()
            && matches!(
                command,
                UserCommand::CurrentResume { .. }
                    | UserCommand::Turn(_, _)
                    | UserCommand::Resume(_, _, _, _)
                    | UserCommand::ContinueMessage(_, _, _, _)
                    | UserCommand::SubmitInput(_, _, _)
                    | UserCommand::DrivePending(_, _)
            )
        {
            command.reject_with(ThreadError::InvalidDriver);
            return;
        }
        if self.interrupt.is_closing()
            && matches!(
                command,
                UserCommand::CurrentResume { .. }
                    | UserCommand::Turn(_, _)
                    | UserCommand::ResolveInteraction(_, _)
                    | UserCommand::CancelInteraction(_, _)
            )
        {
            command.reject();
            return;
        }
        match command {
            UserCommand::SubmitExternal(call, cursor, observer, reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(self.admit_external(call, cursor, observer));
                }
            }
            UserCommand::DiscoverExternal(input, reply) => {
                let _ = reply.send(self.discover_external(input));
            }
            UserCommand::InspectObservation(request, query, cancellation, reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(self.inspect_observation(&request, query, &cancellation));
                }
            }
            UserCommand::PublishExternalReport(message, settlements, actionable, reply) => {
                let _ = reply.send(self.publish_external_report(message, settlements, actionable));
            }
            UserCommand::BindWakeKey(key, reply) => {
                let _ = reply.send(self.bind_wake_key(&key));
            }
            UserCommand::ReleaseWakeKey(key, reply) => {
                let _ = reply.send(self.release_wake_key(&key));
            }
            UserCommand::SettleWakeKey(key, status, reference, reply) => {
                let _ = reply.send(self.settle_wake_key(&key, status, reference));
            }
            UserCommand::ExternalEventOriginal(sequence, reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(self.external_event_original(sequence));
                }
            }
            UserCommand::StopExternalScope(scope, reply) => {
                let _ = reply.send(self.stop_external_scope(scope));
            }
            UserCommand::ExternalTaskReader(key, reply) => {
                let _ = reply.send(self.external_task_reader(key.as_deref()));
            }
            UserCommand::CurrentResume {
                epoch,
                expected_stop_generation,
                input,
                reply,
            } => match self.prepare_current_resume(epoch, expected_stop_generation, input) {
                Ok((input, admission)) => {
                    match self.start_run_with_execution(
                        input,
                        super::execution::RunReply::Current(reply),
                        None,
                        None,
                        Some(admission),
                    ) {
                        Err((error, reply)) => reply.reject(error),
                        Ok(()) => self.active.as_mut().unwrap().restored = true,
                    }
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            },
            UserCommand::ResolveInteraction(resolution, reply) => {
                let _ = reply.send(self.resolve_interaction(resolution));
            }
            UserCommand::CancelInteraction(cancellation, reply) => {
                let _ = reply.send(self.cancel_interaction(cancellation));
            }
            UserCommand::ResolvePermission(resolution, reply) => {
                let _ = reply.send(self.resolve_execution_permission(resolution));
            }
            UserCommand::ContinueMessage(message, options, receipt, reply) => {
                let _ = reply.send(self.continue_message(message, options, receipt.as_deref()));
            }
            UserCommand::Resume(request, options, saved_epoch, reply) => {
                let _ = reply.send(self.resume(request, options, saved_epoch));
            }
            UserCommand::InterruptTurn { expected, reply } => {
                let running_turn = self
                    .state
                    .turns
                    .iter()
                    .rev()
                    .find(|turn| turn.state == TurnState::Running)
                    .map(|turn| turn.turn_id.clone())
                    .or_else(|| self.stopping_turn.clone())
                    .or_else(|| self.active.as_ref().map(|run| run.input.turn_id.clone()))
                    .or_else(|| {
                        self.state
                            .execution
                            .as_ref()
                            .and_then(|execution| execution.turn_id.clone())
                    });
                let result = match expected {
                    Some(expected) => match running_turn {
                        Some(turn_id) if expected != turn_id => Err(ThreadError::InvalidIdentity),
                        Some(_) => self.apply_execution_stop(super::execution::StopScope::Turn),
                        None => Ok(false),
                    },
                    None => self.apply_execution_stop(super::execution::StopScope::Turn),
                };
                let _ = reply.send(result);
            }
            UserCommand::InterruptExecution { expected, reply } => {
                let result = self.interrupt_execution(&expected);
                let _ = reply.send(result);
            }
            UserCommand::CancelExecution { expected, reply } => {
                let _ = reply.send(self.cancel_execution(&expected));
            }
            UserCommand::CancelRunningTurn { expected, reply } => {
                let running = self
                    .state
                    .turns
                    .iter()
                    .any(|turn| turn.state == TurnState::Running && turn.turn_id == expected);
                let result = if running {
                    self.cancel_active_turn(&expected)
                } else {
                    Ok(false)
                };
                let _ = reply.send(result);
            }
            UserCommand::HoldTurnAdmission(reply) => {
                let _ = reply.send(self.hold_turn_admission());
            }
            UserCommand::SubmitInput(input, drive, reply) => {
                let result = self.admit_input(input, drive);
                let _ = reply.send(result);
            }
            UserCommand::DiscardInput(id, reply) => {
                let _ = reply.send(self.discard_input(&id));
            }
            UserCommand::DrivePending(options, reply) => {
                let _ = reply.send(self.drive_pending(options));
            }
            UserCommand::PauseExecution(reply) => {
                self.pause_execution();
                let _ = reply.send(());
            }
            UserCommand::DrainExecution(reply) => {
                self.request_drain_execution(reply);
            }
            UserCommand::CancelTask(id, reply) => {
                let _ = reply.send(self.cancel_task(&id));
            }
            UserCommand::Flush(reply) => self.start_flush(reply),
            UserCommand::BeginIdleClose {
                admitted,
                completion,
            } => {
                let idle = matches!(self.lifecycle, super::execution::LifecycleControl::Open)
                    && self.active.is_none()
                    && !self
                        .state
                        .turns
                        .iter()
                        .any(|turn| turn.state == TurnState::Running)
                    && !self
                        .state
                        .inputs
                        .iter()
                        .any(|record| record.state == input::InputState::Pending)
                    && !self
                        .state
                        .tasks
                        .values()
                        .any(|task| !task.status.is_terminal())
                    && !self
                        .state
                        .interactions
                        .values()
                        .any(|record| record.state == interactions::InteractionState::Pending)
                    && !self
                        .state
                        .permissions
                        .values()
                        .any(|record| record.state == permissions::PermissionState::Pending)
                    && !self
                        .state
                        .inbox
                        .iter()
                        .any(|record| record.sequence > self.state.consumed_messages)
                    && self.pending.is_empty()
                    && self.pending_effects.is_empty()
                    && self.output_obligations.is_empty()
                    && self.pending_output_repairs.is_empty()
                    && self.operation_budgets.is_empty()
                    && !self.state.persistence.resume_required
                    && self.cold_error.is_none()
                    && !self.cold.as_ref().is_some_and(|store| {
                        let status = store.idle_status(&self.id);
                        status.reclaimable_thread_bytes != Some(status.pressure.thread_bytes)
                            || status.pressure.durable_sequence < self.state.commit_sequence
                            || status.pressure.error.is_some()
                    });
                if idle {
                    self.begin_closing(ClosePurpose::Preserve, Some(completion));
                }
                let _ = admitted.send(idle);
            }
            UserCommand::Turn(input, reply) => {
                if let Err((error, reply)) =
                    self.start_run(input, super::execution::RunReply::Turn(reply), None)
                {
                    reply.reject(error);
                }
            }
            UserCommand::Close(purpose, reply) => {
                self.begin_closing(purpose, Some(reply));
            }
        }
    }

    fn handle_loop_event(&mut self, event: LoopEvent) {
        if self.driver_mode.is_external()
            && matches!(
                event,
                LoopEvent::Step(_, _)
                    | LoopEvent::Retry { .. }
                    | LoopEvent::CompactContext(_, _, _)
                    | LoopEvent::InstallRuntimeBundle(_, _, _)
                    | LoopEvent::Message(
                        _,
                        inbox::MessageWake::ActiveTurnOnly | inbox::MessageWake::Resume(_),
                        _,
                    )
                    | LoopEvent::WakeAcceptedMessage { .. }
            )
        {
            event.reject();
            return;
        }
        if self.interrupt.is_closing()
            && matches!(
                event,
                LoopEvent::ContextPreparation(_, _)
                    | LoopEvent::RequestInteraction(_, _)
                    | LoopEvent::Application(_, _)
                    | LoopEvent::Resources(_, _)
                    | LoopEvent::Retry { .. }
                    | LoopEvent::AttachHistory(_, _)
                    | LoopEvent::Capacity(_, _)
                    | LoopEvent::PatchRuntimeFacts(_, _)
                    | LoopEvent::UpdateFacts(_, _)
                    | LoopEvent::CompactContext(_, _, _)
                    | LoopEvent::ReplaceContext(_, _)
                    | LoopEvent::Step(_, _)
            )
        {
            event.reject();
            return;
        }
        match event {
            LoopEvent::ReadCurrent { captured, reply } => {
                let _ = reply.send(self.read_current(captured));
            }
            LoopEvent::ReadResume(request, reply) => {
                let _ = reply.send(self.read_resume(&request));
            }
            LoopEvent::InvokeNested {
                caller,
                executor,
                tool_id,
                arguments,
                cancellation,
                reply,
            } => match self.begin_nested(caller, executor, tool_id, arguments, cancellation, false)
            {
                Ok(receipt) => {
                    self.nested_replies.insert(receipt.id, reply);
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            },
            LoopEvent::SpawnNested {
                caller,
                executor,
                tool_id,
                arguments,
                cancellation,
                reply,
            } => {
                if !reply.is_closed() {
                    let _ = reply.send(self.begin_nested(
                        caller,
                        executor,
                        tool_id,
                        arguments,
                        cancellation,
                        true,
                    ));
                }
            }
            LoopEvent::AuthorizeProcess {
                caller,
                executor,
                tool_id,
                reply,
            } => {
                let _ = reply.send(self.authorize_process_read(&caller, &executor, &tool_id));
            }
            LoopEvent::RegisterProcessWait {
                caller,
                executor,
                target,
                domain,
                dropped,
                reply,
            } => {
                let _ = reply.send(self.register_process_wait(
                    caller,
                    &executor,
                    target,
                    domain.as_deref(),
                    dropped,
                ));
            }
            LoopEvent::ObserveProcessTerminal {
                caller,
                executor,
                observation,
                reply,
            } => {
                self.observe_process_terminal(&caller, executor, observation, reply);
            }
            LoopEvent::AttachProcessObservationPersistence { persistence, reply } => {
                let _ = reply.send(self.attach_process_observation_persistence(persistence));
            }
            LoopEvent::CommitProcessObservation(commit) => self.commit_process_observation(commit),
            LoopEvent::AdmitProcessObservationSave { save, reply } => {
                self.admit_process_observation_save(&save, reply);
            }
            LoopEvent::FinishProcessObservationSave {
                save,
                result,
                reply,
            } => {
                let _ = reply.send(self.finish_process_observation_save(&save, result));
            }
            LoopEvent::CancelProcess {
                caller,
                executor,
                target,
                domain,
                reply,
            } => {
                let _ =
                    reply.send(self.cancel_process(&caller, &executor, &target, domain.as_deref()));
            }
            LoopEvent::InstallRuntimeBundle(update, batch, reply) => {
                let result = if self.interrupt.is_closing()
                    || self.state.lifecycle != ThreadLifecycle::Open
                {
                    Err(ThreadError::Closed)
                } else {
                    self.queue_runtime_bundle(*update, batch.take().unwrap_or_default())
                };
                let _ = reply.send(result);
            }
            LoopEvent::RuntimeAuthorizationChanged => {
                if let Err(error) = self.retire_revoked_runtime_tools() {
                    self.fail_owner_work(error);
                }
            }
            LoopEvent::RegisterTools(batch, reply) => {
                let result = if self.state.lifecycle == ThreadLifecycle::Open
                    && !self.interrupt.is_closing()
                {
                    let tools = batch.take().unwrap_or_default();
                    self.tools.retain_candidates(&tools);
                    let result = self
                        .tools
                        .replace(tools)
                        .and_then(|()| self.revoke_stale_permissions());
                    result.and_then(|()| self.publish())
                } else {
                    Err(ThreadError::Closed)
                };
                if result.is_err() {
                    self.publish_snapshot();
                }
                let _ = reply.send(result);
            }
            LoopEvent::RetryToolCleanup(reply) => {
                self.tools.retry_cleanup();
                self.retry_retired_runtime_models();
                self.publish_snapshot();
                let _ = reply.send(Ok(()));
            }
            LoopEvent::RetireTools(batch, reply) => {
                let result = if self.state.lifecycle == ThreadLifecycle::Open
                    && !self.interrupt.is_closing()
                {
                    let tools = batch.take().unwrap_or_default();
                    self.tools.retain_candidates(&tools);
                    drop(tools);
                    self.publish_snapshot();
                    Ok(())
                } else {
                    Err(ThreadError::Closed)
                };
                let _ = reply.send(result);
            }
            LoopEvent::QueueRuntimeFacts(facts, reply) => {
                let _ = reply.send(self.queue_runtime_facts(facts));
            }
            LoopEvent::ToolProgress {
                caller,
                executor,
                update,
                reply,
            } => {
                let result = self.report_tool_progress(caller, executor, update);
                let _ = reply.send(result);
            }
            LoopEvent::ToolExecutionMetadata {
                caller,
                executor,
                execution,
                reply,
            } => {
                let result = self.report_tool_execution_metadata(caller, executor, execution);
                let _ = reply.send(result);
            }
            LoopEvent::ToolOutputStorageFault {
                caller,
                executor,
                fault,
                reply,
            } => {
                let result = self.report_tool_output_storage_fault(caller, executor, fault);
                let _ = reply.send(result);
            }
            LoopEvent::RequestPermission {
                caller,
                authority,
                payload,
                reply,
            } => {
                let _ = reply.send(self.request_execution_permission(caller, authority, payload));
            }
            LoopEvent::OpenAuxiliaryModel {
                caller,
                turn_id,
                reply,
            } => {
                let _ = reply.send(self.open_auxiliary_model_call(caller, turn_id));
            }
            LoopEvent::RecordTaskObservation {
                caller,
                payload,
                reply,
            } => {
                let running = self
                    .state
                    .tasks
                    .get(&caller)
                    .is_some_and(|task| !task.status.is_terminal());
                let id = format!("tool-observation:{}", payload.format());
                let result = if running {
                    let expected_revision =
                        self.state.extensions.get(&id).map(|record| record.revision);
                    self.mutate_extensions(vec![extensions::ExtensionMutation::Put {
                        id,
                        expected_revision,
                        payload,
                    }])
                    .map(|_| ())
                } else {
                    Err(ThreadError::TaskAccessExpired)
                };
                let _ = reply.send(result);
            }
            LoopEvent::ValidateExecution {
                caller,
                executor,
                discovery,
                reply,
            } => {
                let result = if self.state.lifecycle != ThreadLifecycle::Open
                    || self.interrupt.is_closing()
                {
                    Err(ThreadError::Closed)
                } else if !self.executing_authorities.contains_key(&caller)
                    || self
                        .executions
                        .token(&caller)
                        .is_some_and(|token| token.is_cancelled())
                {
                    Err(ThreadError::TaskAccessExpired)
                } else if !executor.remains_authorized(&self.tools) {
                    Err(ThreadError::ToolPermissionRevoked)
                } else if self
                    .state
                    .tasks
                    .get(&caller)
                    .is_some_and(|task| task.kind == task::TaskKind::Process)
                    && let Some(error) = &self.cold_error
                {
                    Err(ThreadError::Storage(error.clone()))
                } else {
                    Ok(discovery
                        .map(|plan| plan.catalog(&self.tools))
                        .unwrap_or_else(|| Arc::from([])))
                };
                let _ = reply.send(result);
            }
            LoopEvent::ToolCancelTask {
                caller,
                authorization,
                target,
                reply,
            } => {
                let result = if self
                    .executions
                    .token(&caller)
                    .is_none_or(|token| token.is_cancelled())
                {
                    Err(ThreadError::TaskAccessExpired)
                } else if !self
                    .tools
                    .permits_task_cancellation("task", authorization.as_ref())
                {
                    Err(ThreadError::TaskAccessDenied)
                } else if self
                    .state
                    .tasks
                    .get(&target)
                    .or_else(|| {
                        self.state
                            .terminal_tasks
                            .iter()
                            .find(|task| task.id == target)
                    })
                    .is_some_and(|task| task.kind != task::TaskKind::Program)
                {
                    Err(ThreadError::TaskNotFound { task_id: target })
                } else {
                    self.cancel_task(&target)
                };
                let _ = reply.send(result);
            }
            LoopEvent::RetryHistoryAdmission(reply) => {
                let _ = reply.send(self.retry_history_admission());
            }
            LoopEvent::ResumeStorage { generation, reply } => {
                let result = if self.interrupt.is_closing() {
                    Err(ThreadError::Closed)
                } else {
                    self.resume_storage(generation)
                };
                let _ = reply.send(result);
            }
            LoopEvent::RetryOutputStorage(reply) => {
                self.start_output_retry(reply);
            }
            LoopEvent::Message(message, wake, reply) => {
                let result = if self.interrupt.is_closing() {
                    Err(ThreadError::Closed)
                } else {
                    self.receive_message(message, wake, None)
                };
                let _ = reply.send(result);
            }
            LoopEvent::MessageWithExtensions {
                message,
                mutations,
                reply,
            } => {
                let result = if self.interrupt.is_closing() {
                    Err(ThreadError::Closed)
                } else {
                    self.receive_message_with_extensions(message, mutations)
                };
                let _ = reply.send(result);
            }
            LoopEvent::MutateExtensions(mutations, reply) => {
                let result = if self.interrupt.is_closing() {
                    Err(ThreadError::Closed)
                } else {
                    self.mutate_extensions(mutations)
                };
                let _ = reply.send(result);
            }
            LoopEvent::WakeAcceptedMessage {
                id,
                sequence,
                wake,
                reply,
            } => {
                let _ = reply.send(self.wake_accepted_message(&id, sequence, wake));
            }
            LoopEvent::ContextPreparation(preparation, reply) => {
                self.context_preparation = preparation;
                let _ = reply.send(Ok(()));
            }
            LoopEvent::RequestInteraction(request, reply) => {
                let _ = reply.send(self.request_interaction(request));
            }
            LoopEvent::Application(update, reply) => {
                let _ = reply.send(self.update_application(update));
            }
            LoopEvent::Resources(resources, reply) => {
                let result = if self.state.lifecycle == ThreadLifecycle::Open {
                    if !self
                        .resources
                        .as_ref()
                        .is_some_and(|current| current.same_service(&resources))
                    {
                        self.retry_plan = None;
                    }
                    self.resources = Some(resources);
                    Ok(())
                } else {
                    Err(ThreadError::Closed)
                };
                let _ = reply.send(result);
            }
            LoopEvent::Retry {
                source,
                attempt,
                cancellation,
                reply,
            } => {
                self.schedule_retry(source, attempt, cancellation, reply);
            }
            LoopEvent::AttachHistory(store, reply) => {
                let result = if self.cold.is_some() || self.state.lifecycle != ThreadLifecycle::Open
                {
                    Err(ThreadError::InvalidIdentity)
                } else if self.memory_history_evicted {
                    Err(ThreadError::HistoryAlreadyEvicted)
                } else {
                    self.cold = Some(store.into_storage());
                    self.memory_history_bytes = 0;
                    self.admit_cold();
                    self.publish_snapshot();
                    Ok(())
                };
                let _ = reply.send(result);
            }
            LoopEvent::Capacity(capacity, reply) => {
                let result = if self.state.lifecycle == ThreadLifecycle::Open {
                    self.capacity = capacity;
                    Ok(())
                } else {
                    Err(ThreadError::Closed)
                };
                let _ = reply.send(result);
            }
            LoopEvent::PatchRuntimeFacts(facts, reply) => {
                let _ = reply.send(self.patch_runtime_facts(facts));
            }
            LoopEvent::UpdateFacts(facts, reply) => {
                let _ = reply.send(self.update_facts(facts));
            }
            LoopEvent::CompactContext(revision, cancellation, reply) => {
                self.schedule_compaction(revision, cancellation, reply);
            }
            LoopEvent::ReplaceContext(replacement, reply) => {
                let _ = reply.send(self.replace_context(replacement));
            }
            LoopEvent::Step(input, reply) => {
                self.schedule_step(input, None, super::execution::RunReply::Step(reply));
            }
        }
    }

    /// Subscribes to the attached backend's storage-change notification.
    ///
    /// `None` while no store is attached: there is no storage fact to wait on then, so the idle loop
    /// arms nothing instead of polling.
    pub(super) fn subscribe_pressure(&self) -> Option<watch::Receiver<()>> {
        if self.pressure_watch_closed {
            return None;
        }
        self.cold
            .as_ref()
            .and_then(|store| store.subscribe_pressure(&self.id))
    }

    pub(super) fn publish_snapshot(&self) {
        // A reliable Inbox fact is now visible to every observer, so the delivery frontier
        // moves. A publication that carries no new fact never moves it.
        let announced = self.announced_inbox_sequence.get();
        if self.state.inbox_sequence != announced {
            self.announced_inbox_sequence.set(self.state.inbox_sequence);
            self.bump_delivery();
        }
        let mut snapshot = self.state.clone();
        // A synchronous queue refusal is observable as soon as the accepted fact is published.
        // The pressure-watch arm may run later than this publication and its mailbox reply.
        snapshot.persistence.pressure_paused = self.storage_pressure_paused();
        snapshot.tool_cleanup = self.tools.cleanup_state();
        snapshot.tool_progress.retain(|id, _| {
            snapshot.lifecycle == ThreadLifecycle::Open
                && snapshot
                    .tasks
                    .get(id)
                    .is_some_and(|task| !task.status.is_terminal())
        });
        // 正在被取消或关闭的尝试不产生任何可确认的速度：这类快照保留观察到的内容与失败
        // 观察，但撤销整组 live 用量与耗时，消费者因此回退到 canonical 成对样本。门控在
        // 每次发布时重新计算，所以随后到达的在途观察也无法把这个代次的 pair 复活。
        //
        let live_measurement_withdrawn = self.stopping_turn.is_some()
            || self.interrupt.is_closing()
            || self.interrupt.active_cancelled();
        snapshot.execution_followup_pending = self.stopped_followup.is_some();
        snapshot.model_progress = self
            .model_progress
            .as_ref()
            .filter(|(id, _)| {
                snapshot.attempts.last().is_some_and(|attempt| {
                    &attempt.attempt_id == id && attempt.status == AttemptStatus::Running
                })
            })
            .map(|(id, receiver)| {
                let mut progress = receiver.borrow().clone();
                if live_measurement_withdrawn {
                    progress.withdraw_live_usage();
                }
                crate::model::ActiveModelProgress {
                    attempt_id: id.clone(),
                    progress,
                }
            });
        snapshot.input_execution = if let Some(error) = self.driver.error() {
            input::InputExecution::Failed {
                error: error.clone(),
            }
        } else if let Some(turn_id) = &self.stopping_turn {
            input::InputExecution::Interrupting {
                turn_id: Some(turn_id.clone()),
            }
        } else if self
            .state
            .execution
            .as_ref()
            .is_some_and(|execution| execution.phase == ExecutionPhase::Stopping)
        {
            input::InputExecution::Interrupting {
                turn_id: self
                    .state
                    .execution
                    .as_ref()
                    .and_then(|execution| execution.turn_id.clone()),
            }
        } else if let Some(input_id) = self.active.as_ref().and_then(|run| {
            run.primary_input_id
                .clone()
                .or_else(|| run.current_step_inputs.first().cloned())
        }) {
            input::InputExecution::Running { input_id }
        } else if self.driver.options().is_some()
            && self.state.lifecycle == ThreadLifecycle::Open
            && !self.interrupt.is_closing()
        {
            input::InputExecution::Ready
        } else {
            input::InputExecution::Paused
        };
        snapshot.model_available = self.model.as_ref().map_or(
            self.primary
                .as_ref()
                .is_some_and(|work| work.model_available),
            DynModelSession::is_available,
        );

        snapshot.observation_revision = self
            .publish
            .borrow()
            .observation_revision
            .checked_add(1)
            .expect("Thread observation revision exhausted");
        let snapshot = Arc::new(snapshot);
        self.domain_events
            .publish(Arc::clone(&snapshot), self.event_bus.take_pending());
        self.publish
            .send_replace(super::subscription::OwnerPublication {
                snapshot,
                binding: self.runtime_binding.clone(),
            });
        self.mark_current_dirty();
    }

    pub(super) fn mark_current_dirty(&self) {
        self.current_dirty.send_modify(|revision| {
            *revision = revision
                .checked_add(1)
                .expect("current dirty revision exhausted");
        });
    }

    pub(super) fn publish(&mut self) -> Result<(), ThreadError> {
        self.publish_primary()?;
        if self.interrupt.is_deleting() {
            return Ok(());
        }
        // The repair supplements a result that must already be committed. Keep it in its
        // own effect so the snapshot of the original result never includes the supplement.
        if self.flush_pending_output_repairs() {
            self.publish_once()?;
        }
        Ok(())
    }

    /// Publishes the effect carrying this mutation and returns its exact sequence.
    pub(super) fn publish_primary(&mut self) -> Result<Option<u64>, ThreadError> {
        // Reserve both resource cuts before consuming effect buffers, claims or sequence numbers.
        let revision = self.state.interaction_collection_revision_for(
            &self.published,
            &self.state.interactions,
            &self.state.permissions,
        )?;
        if self.interrupt.is_deleting() {
            // Deletion still publishes real execution/resource state to resident waiters, but
            // never creates a new cold-store obligation for the content being removed.
            self.state.interaction_collection_revision = revision;
            self.published = self.state.clone();
            self.publish_snapshot();
            return Ok(None);
        }
        if self.retry_plan.as_ref().is_some_and(|(id, plan)| {
            !self.state.attempts.last().is_some_and(|attempt| {
                &attempt.attempt_id == id
                    && match attempt.status {
                        AttemptStatus::Running => true,
                        AttemptStatus::Failed | AttemptStatus::Cancelled => {
                            attempt.input_revision == self.state.context.revision
                                && plan.retry_compatible(&self.tools.freeze())
                        }
                        _ => false,
                    }
            })
        }) {
            self.retry_plan = None;
        }
        let previous = self.state.commit_sequence;
        self.publish_once()?;
        Ok((self.state.commit_sequence > previous).then_some(self.state.commit_sequence))
    }

    /// Commits the resident facts as exactly one effect batch and emits `CoreEvent::Durable`.
    fn publish_once(&mut self) -> Result<(), ThreadError> {
        let history_progress = self.state.tool_progress.clone();
        let revision = self.state.interaction_collection_revision_for(
            &self.published,
            &self.state.interactions,
            &self.state.permissions,
        )?;
        for (id, progress) in &self.state.tool_progress {
            if let Some(task) = self.state.tasks.get(id)
                && (self.state.lifecycle != ThreadLifecycle::Open || task.status.is_terminal())
            {
                self.current_retired_previews.insert(
                    task.call_id.clone(),
                    current::SavedToolProgress::capture(self.runtime_epoch, progress),
                );
            }
        }
        self.state.tool_progress.retain(|id, _| {
            self.state.lifecycle == ThreadLifecycle::Open
                && self
                    .state
                    .tasks
                    .get(id)
                    .is_some_and(|task| !task.status.is_terminal())
        });
        let sequence = self.state.commit_sequence.saturating_add(1);
        let Some(effect) = ThreadEffectBatch::between(
            &self.id,
            &self.published,
            &self.state,
            sequence,
            super::model_members::MemberEffects {
                completed: std::mem::take(&mut self.pending_model_members).into(),
                started: std::mem::take(&mut self.pending_model_member_starts).into(),
                content_available: std::mem::take(&mut self.pending_model_member_content_available),
                connections: std::mem::take(&mut self.pending_model_connection_events).into(),
                auxiliary_settlements: self.auxiliary_settlements.take(),
            },
            std::mem::take(&mut self.pending_context_compactions).into(),
        ) else {
            self.pending_output_claim = None;
            return Ok(());
        };
        let mut output_claim = self.pending_output_claim.take();
        let mut encoded_bytes = None;
        if let Some(budget) = output_claim
            .as_ref()
            .and_then(|operation| self.operation_budgets.get(operation))
            .filter(|budget| budget.tracks_member_claims())
        {
            let funded = crate::model::encoded_member_bytes(&effect)
                .map_err(|source| cold::ColdStoreError {
                    source: Box::new(source),
                })
                .and_then(|bytes| {
                    encoded_bytes = Some(bytes);
                    budget.register_output_claim(bytes)
                });
            if funded.is_err() {
                output_claim = None;
            }
        }
        let effect = Arc::new(effect);
        self.state.interaction_collection_revision = revision;
        self.state.commit_sequence = sequence;
        if let Some(store) = &self.cold {
            store.fold_usage(&mut self.state.usage_summary, &effect);
        } else {
            super::usage::fold_effect(&mut self.state.usage_summary, &effect);
        }
        // Only newly committed terminal revisions belong here. Republishing unrelated work must
        // never overwrite an original delivery after retain_live_facts has pruned it.
        {
            let mut ledger = self
                .completed_tasks
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for task in effect.tasks.iter() {
                if task.status.is_terminal() {
                    let delivery = effect
                        .deliveries
                        .iter()
                        .find(|d| d.call_id == task.call_id)
                        .cloned();
                    ledger.record(task.clone(), delivery);
                }
            }
        }
        let mut history_state = self.state.clone();
        history_state.tool_progress = history_progress;
        history_state.model_progress =
            self.model_progress
                .as_ref()
                .map(|(id, receiver)| crate::model::ActiveModelProgress {
                    attempt_id: id.clone(),
                    progress: receiver.borrow().clone(),
                });
        let export = Arc::new(HistoryExport {
            effect,
            state: history_state,
            output_claim,
        });
        self.retain_live_facts()?;
        self.published = self.state.clone();
        self.effect_window.push_current(export.clone());
        self.pending_effects.push_back(PendingEffect {
            write: PendingWrite::History(export.clone()),
            encoded_bytes,
        });
        self.bound_memory_history();
        self.event_bus.emit(events::CoreEvent::Durable(Arc::new(
            events::CoreCommitEvent {
                thread_id: self.id.clone(),
                sequence,
                export: export.clone(),
            },
        )));
        self.admit_cold();
        self.publish_snapshot();
        if tracing::enabled!(target: "any_agent::program_terminal_evidence", tracing::Level::TRACE)
        {
            for task in export.effect.tasks.iter().filter(|task| {
                task.kind == task::TaskKind::Program
                    && task.external_epoch == Some(self.runtime_epoch)
                    && task.origin_program_id.is_none()
                    && task.status.is_terminal()
                    && export
                        .effect
                        .deliveries
                        .iter()
                        .any(|d| d.call_id == task.call_id)
            }) {
                tracing::trace!(
                    target: "any_agent::program_terminal_evidence",
                    record_json = %serde_json::json!({
                        "kind": "acp_wait_fact",
                        "version": 1,
                        "fact": "programTerminalPublished",
                        "taskId": task.id,
                        "status": task.status,
                    }),
                    "external_program_terminal_published"
                );
            }
        }
        Ok(())
    }

    fn bound_memory_history(&mut self) {
        const MAX_BATCHES: usize = 512;
        const MAX_BYTES: u64 = 16 * 1024 * 1024;

        if !self.is_current_owner || self.cold.is_some() {
            return;
        }
        let newest = self.pending_effects.back_mut().expect("just published");
        let bytes = *newest.encoded_bytes.get_or_insert_with(|| {
            newest
                .write
                .effect()
                .encode()
                .map_or(MAX_BYTES, |payload| payload.content().len() as u64)
        });
        self.memory_history_bytes = self.memory_history_bytes.saturating_add(bytes);
        while self.pending_effects.len() > MAX_BATCHES
            || (self.pending_effects.len() > 1 && self.memory_history_bytes > MAX_BYTES)
        {
            let retired = self.pending_effects.pop_front().expect("nonempty history");
            self.memory_history_bytes -= retired.encoded_bytes.expect("weighed on publication");
            self.memory_history_evicted = true;
            self.effect_window
                .release_through(retired.write.effect().sequence);
        }
    }

    fn retain_live_facts(&mut self) -> Result<(), ThreadError> {
        self.state.retain_live_facts()?;
        self.current_retired_previews.retain(|call_id, _| {
            self.state
                .tasks
                .values()
                .any(|task| &task.call_id == call_id)
        });
        Ok(())
    }

    /// Names the reservation that funds the facts the next [`Owner::publish`] commits.
    ///
    /// An in-flight model/tool call holds a reliable output ceiling (see
    /// [`Owner::reserve_operation_budget`]) that funds *everything* that call commits on this
    /// owner's stack — its task/attempt lifecycle rows as well as the eventual result. Naming the
    /// operation here is what lets the reliable channel take those bytes over from that one ceiling:
    /// without it a routine intermediate row (a task turning `Running`) would have to fit unrelated
    /// free headroom and could be refused — and latched as a storage fault — while the very ceiling
    /// reserved for it sat unused. The claim is consumed by exactly one publish, so a commit that
    /// turns out to produce no fact simply drops it.
    pub(super) fn claim_output(&mut self, operation: impl Into<String>) {
        self.pending_output_claim = Some(operation.into());
    }
}

#[cfg(test)]
mod close_tests {
    use super::ClosePurpose;
    use crate::thread::native_tests::{install, install_idle_controls};
    use crate::{
        context::{ContextContent, OpaquePayload},
        model::{
            DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput,
            ModelToolCall, PreparedModelCall,
        },
        thread::{
            AgentHost, HistoryExport, ModelStepLimit, ThreadError, ThreadLifecycle, TurnInput,
            UsageSummary,
            cold::{
                ColdStoreError, StorageAdmissionBackpressure, StorageIdleStatus, StoragePressure,
            },
            history_sink::{HistorySink, HistorySinkHandle},
            input::{InputPurpose, ThreadInput},
        },
        tool::{
            ToolOutput,
            opaque::{CallContext, ProcessAdmission, ProcessBootstrap, Registration, ToolError},
        },
    };
    use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
    use std::sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    };
    use tokio_util::sync::CancellationToken;

    struct BackgroundModel {
        issued: bool,
        closed: Arc<AtomicUsize>,
    }

    impl ModelSession for BackgroundModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let tool_calls = if std::mem::replace(&mut self.issued, true) {
                vec![]
            } else {
                vec![ModelToolCall {
                    presentation_contract: None,
                    rejection: None,
                    call_id: "held-call".into(),
                    tool_id: "run_code".into(),
                    arguments: OpaquePayload::new(
                        "application/json",
                        1,
                        r#"{"code":"launch held process","wakeIntervalMs":-1}"#,
                    )
                    .unwrap(),
                }]
            };
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: vec![ContextContent::Text {
                        text: "background work accepted".into(),
                    }],
                    tool_calls,
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            self.closed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[derive(Debug, Default)]
    struct HeldTool {
        started: CancellationToken,
        cancelled: CancellationToken,
        release: CancellationToken,
        joined: AtomicBool,
        close_attempts: AtomicUsize,
    }

    struct HeldToolInstance(Arc<HeldTool>);

    impl Tool for HeldToolInstance {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
                ToolDefinition::text("held", "Text tool for thread close tests")
                    .expect("valid definition")
            });
            &DEFINITION
        }

        async fn execute(
            &self,
            _: OpaquePayload,
            context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            context
                .tasks
                .as_ref()
                .unwrap()
                .take_process_bootstrap()
                .expect("reserved process")
                .into_reservation::<()>()
                .unwrap();
            self.0.started.cancel();
            context.cancellation.cancelled().await;
            self.0.cancelled.cancel();
            self.0.release.cancelled().await;
            self.0.joined.store(true, Ordering::SeqCst);
            Err(ToolError::new(ThreadError::Cancelled))
        }

        async fn close(&self) -> Result<(), ToolError> {
            assert!(self.0.joined.load(Ordering::SeqCst));
            if self.0.close_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(ToolError::new(std::io::Error::other(
                    "resource close failed once",
                )));
            }
            Ok(())
        }
    }

    #[derive(Debug)]
    struct FinalExportPause {
        entered: tokio::sync::oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }

    #[derive(Debug, Default)]
    struct SaveProbe {
        admitted: AtomicU64,
        durable: AtomicU64,
        admissions: AtomicUsize,
        fail_admit: AtomicBool,
        block_backpressure: AtomicBool,
        final_export_pause: std::sync::Mutex<Option<FinalExportPause>>,
    }

    impl HistorySink for Arc<SaveProbe> {
        fn fold_usage(
            &self,
            summary: &mut UsageSummary,
            effect: &crate::thread::ThreadEffectBatch,
        ) {
            crate::thread::usage::fold_effect(summary, effect);
        }
        fn reserve_observed_item(&self, _: &str, _: &str, _: &str) -> Result<(), ColdStoreError> {
            Ok(())
        }
        fn reserve_operation_output(
            &self,
            _: &str,
            _: &str,
            max: u64,
        ) -> Result<u64, ColdStoreError> {
            Ok(max)
        }
        fn charge_operation_output(&self, _: &str, _: &str, _: u64) -> Result<(), ColdStoreError> {
            Ok(())
        }
        fn release_operation_output(&self, _: &str, _: &str) {}
        fn subscribe_pressure(&self, _: &str) -> Option<tokio::sync::watch::Receiver<()>> {
            None
        }
        fn admit(&self, _: &str, export: Arc<HistoryExport>) -> Result<(), ColdStoreError> {
            if export.state.lifecycle == ThreadLifecycle::Closed {
                let pause = self.final_export_pause.lock().unwrap().take();
                if let Some(pause) = pause {
                    let _ = pause.entered.send(());
                    let _ = pause.release.recv();
                }
            }
            self.admissions.fetch_add(1, Ordering::SeqCst);
            if self.block_backpressure.load(Ordering::SeqCst) {
                return Err(ColdStoreError {
                    source: Box::new(StorageAdmissionBackpressure("queue full".into())),
                });
            }
            if self.fail_admit.load(Ordering::SeqCst) {
                return Err(ColdStoreError {
                    source: Box::new(std::io::Error::other(
                        "final save must be skipped for deletion",
                    )),
                });
            }
            let seq = export.effect.sequence;
            self.admitted.fetch_max(seq, Ordering::SeqCst);
            self.durable.fetch_max(seq, Ordering::SeqCst);
            Ok(())
        }
        fn pressure(&self, _: &str) -> StoragePressure {
            StoragePressure {
                durable_sequence: self.durable.load(Ordering::SeqCst),
                ..Default::default()
            }
        }
        fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
            StorageIdleStatus {
                pressure: self.pressure(thread_id),
                reclaimable_thread_bytes: Some(0),
            }
        }
    }

    async fn close(thread: &AgentHost, purpose: ClosePurpose) -> Result<(), ThreadError> {
        match purpose {
            ClosePurpose::Preserve => thread.close().await,
            ClosePurpose::Delete => thread.close_for_deletion().await,
        }
    }

    async fn exercise_close(purpose: ClosePurpose) {
        let model_closed = Arc::new(AtomicUsize::new(0));
        let thread = AgentHost::start(
            "close-purpose".into(),
            DynModelSession::new(BackgroundModel {
                issued: false,
                closed: model_closed.clone(),
            }),
        )
        .unwrap();
        let store = Arc::new(SaveProbe::default());
        thread
            .attach_history(HistorySinkHandle::new(store.clone()))
            .await
            .unwrap();
        let tool = Arc::new(HeldTool::default());
        let instance = HeldToolInstance(tool.clone());
        let registration =
            Registration::prepare("held".into(), instance.definition().clone(), false).unwrap();
        install(
            &thread,
            |_, context| async move {
                let receipt = context
                    .tasks
                    .unwrap()
                    .spawn_nested("held".into(), OpaquePayload::text("held"))
                    .await
                    .map_err(ToolError::new)?;
                Ok(ToolOutput::json(
                    serde_json::json!({"output": receipt.id, "error": null}),
                ))
            },
            vec![
                registration
                    .attach(ToolHandle::new(instance))
                    .with_process_spawn(ProcessAdmission::new(
                        |_| Ok("workspace".into()),
                        |_, domain| Ok(ProcessBootstrap::new(domain.to_owned(), ())),
                    )),
            ],
        )
        .await;
        thread
            .run_turn(TurnInput {
                turn_id: "background".into(),
                attempt_prefix: "attempt".into(),
                content: vec![ContextContent::Text {
                    text: "start background work".into(),
                }],
                max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        tool.started.cancelled().await;
        thread
            .submit_input(
                ThreadInput {
                    id: "queued-before-close".into(),
                    purpose: InputPurpose::Message,
                    payload: OpaquePayload::text("pending work"),
                    context: vec![ContextContent::Text {
                        text: "pending work".into(),
                    }],
                },
                None,
            )
            .await
            .unwrap();
        assert!(thread.snapshot().continuation.is_none());
        let admissions = store.admissions.load(Ordering::SeqCst);
        store.fail_admit.store(true, Ordering::SeqCst);
        let mut closing = Box::pin(close(&thread, purpose));
        tokio::select! {
            result = &mut closing => panic!("close skipped the real task join: {result:?}"),
            () = tool.cancelled.cancelled() => {}
        }
        assert!(!tool.joined.load(Ordering::SeqCst));
        assert!(futures::poll!(&mut closing).is_pending());
        tool.release.cancel();
        assert!(closing.await.is_err(), "first resource close must fail");
        assert!(tool.joined.load(Ordering::SeqCst));
        assert_eq!(model_closed.load(Ordering::SeqCst), 1);

        match purpose {
            ClosePurpose::Delete => {
                close(&thread, purpose).await.unwrap();
                assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
                assert!(thread.snapshot().continuation.is_none());
            }
            ClosePurpose::Preserve => {
                assert!(
                    close(&thread, purpose).await.is_err(),
                    "save failure is retained"
                );
                assert!(store.admissions.load(Ordering::SeqCst) > admissions);
                assert!(thread.snapshot().continuation.is_some());
                store.fail_admit.store(false, Ordering::SeqCst);
                close(&thread, purpose).await.unwrap();
            }
        }
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
        assert!(tool.close_attempts.load(Ordering::SeqCst) >= 2);
        assert_eq!(model_closed.load(Ordering::SeqCst), 1);
        assert!(matches!(
            close(&thread, purpose).await,
            Err(ThreadError::Closed)
        ));
    }

    #[tokio::test]
    async fn deletion_close_joins_background_and_retries_resources_without_final_save() {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            exercise_close(ClosePurpose::Delete),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn preserving_close_joins_background_and_retains_final_save_failure() {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            exercise_close(ClosePurpose::Preserve),
        )
        .await
        .unwrap();
    }

    struct ActiveModel {
        started: CancellationToken,
        call_dropped: Arc<AtomicBool>,
        closing: CancellationToken,
        release: CancellationToken,
        closed: Arc<AtomicBool>,
    }

    struct CallDrop(Arc<AtomicBool>);
    impl Drop for CallDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl ModelSession for ActiveModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let started = self.started.clone();
            let dropped = self.call_dropped.clone();
            Ok(PreparedModelCall::new(async move {
                let _call = CallDrop(dropped);
                started.cancel();
                request.cancellation.cancelled().await;
                Err(ModelError {
                    context_recovery: None,
                    kind: crate::model::ModelFailureKind::Cancelled,
                    details: None,
                    usage: Box::default(),
                    source: None,
                })
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            assert!(self.call_dropped.load(Ordering::SeqCst));
            self.closing.cancel();
            self.release.cancelled().await;
            self.closed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    async fn exercise_active_turn_close(purpose: ClosePurpose) {
        let started = CancellationToken::new();
        let closing = CancellationToken::new();
        let release = CancellationToken::new();
        let call_dropped = Arc::new(AtomicBool::new(false));
        let model_closed = Arc::new(AtomicBool::new(false));
        let thread = AgentHost::start(
            "active-close".into(),
            DynModelSession::new(ActiveModel {
                started: started.clone(),
                call_dropped: call_dropped.clone(),
                closing: closing.clone(),
                release: release.clone(),
                closed: model_closed.clone(),
            }),
        )
        .unwrap();
        install_idle_controls(&thread).await;
        let store = Arc::new(SaveProbe::default());
        thread
            .attach_history(HistorySinkHandle::new(store.clone()))
            .await
            .unwrap();
        let running = {
            let thread = thread.clone();
            tokio::spawn(async move {
                thread
                    .run_turn(TurnInput {
                        turn_id: "still-running".into(),
                        attempt_prefix: "active-attempt".into(),
                        content: vec![ContextContent::Text {
                            text: "execute".into(),
                        }],
                        max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
                        cancellation: CancellationToken::new(),
                    })
                    .await
            })
        };
        started.cancelled().await;
        assert!(thread.snapshot().execution.is_some());
        let admissions = store.admissions.load(Ordering::SeqCst);
        store.fail_admit.store(true, Ordering::SeqCst);
        let mut closing_thread = Box::pin(close(&thread, purpose));
        tokio::select! {
            result = &mut closing_thread => panic!("close skipped model cleanup: {result:?}"),
            () = closing.cancelled() => {}
        }
        assert!(call_dropped.load(Ordering::SeqCst));
        assert!(!model_closed.load(Ordering::SeqCst));
        assert!(futures::poll!(&mut closing_thread).is_pending());
        assert!(matches!(
            running.await.unwrap(),
            Err(ThreadError::Cancelled)
        ));
        assert_eq!(
            thread.snapshot().continuation.is_some(),
            purpose == ClosePurpose::Preserve
        );
        release.cancel();
        let result = closing_thread.await;
        assert!(model_closed.load(Ordering::SeqCst));
        match purpose {
            ClosePurpose::Delete => {
                result.unwrap();
                assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
                assert!(thread.snapshot().continuation.is_none());
            }
            ClosePurpose::Preserve => {
                assert!(result.is_err());
                assert!(store.admissions.load(Ordering::SeqCst) > admissions);
                let continuation = thread.snapshot().continuation.clone().unwrap();
                assert_eq!(
                    continuation.reason,
                    Some(crate::thread::ContinuationReason::HostShutdown)
                );
                store.fail_admit.store(false, Ordering::SeqCst);
                thread.close().await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn deletion_close_cancels_active_model_without_recovery_or_final_flush() {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            exercise_active_turn_close(ClosePurpose::Delete),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn preserving_close_cancels_active_model_with_host_shutdown_and_final_flush() {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            exercise_active_turn_close(ClosePurpose::Preserve),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn deletion_seal_releases_an_existing_preservation_wait_without_confirming_it() {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let thread = AgentHost::start_current("blocked-flush".into(), None).unwrap();
            let store = Arc::new(SaveProbe {
                block_backpressure: AtomicBool::new(true),
                ..Default::default()
            });
            thread
                .attach_history(HistorySinkHandle::new(store.clone()))
                .await
                .unwrap();
            thread
                .submit_input(
                    ThreadInput {
                        id: "owed-before-flush".into(),
                        purpose: InputPurpose::Message,
                        payload: OpaquePayload::text("unsaved input"),
                        context: vec![ContextContent::Text {
                            text: "unsaved input".into(),
                        }],
                    },
                    None,
                )
                .await
                .unwrap();
            let admissions = store.admissions.load(Ordering::SeqCst);
            thread.prepare_close_for_deletion();
            thread.close_for_deletion().await.unwrap();
            assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
            assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_supersedes_preserve_sample_during_program_flush() {
        let program = AgentHost::start_external("delete-during-program-flush".into()).unwrap();
        let sink = Arc::new(SaveProbe::default());
        program
            .attach_history(HistorySinkHandle::new(sink.clone()))
            .await
            .unwrap();

        let (entered, flushing) = tokio::sync::oneshot::channel();
        let (release, release_rx) = std::sync::mpsc::channel();
        *sink.final_export_pause.lock().unwrap() = Some(FinalExportPause {
            entered,
            release: release_rx,
        });
        let closer = {
            let program = program.clone();
            tokio::spawn(async move { program.close().await })
        };
        let reached = tokio::time::timeout(std::time::Duration::from_secs(5), flushing).await;
        if !matches!(reached, Ok(Ok(()))) {
            drop(release);
            panic!("Program did not enter its preserving final export: {reached:?}");
        }
        // This is the real close's final export. The actor already sampled Preserve
        // and is synchronously admitting that export before check_flush_health.
        // Seal deletion from the other worker without admitting a second close waiter.
        program.prepare_close_for_deletion();
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), closer)
            .await
            .expect("the same Program close must settle")
            .expect("Program close task panicked")
            .expect("deletion is not an unexpected Closed error");
        assert_eq!(program.snapshot().lifecycle, ThreadLifecycle::Closed);
    }

    #[derive(Debug)]
    struct AdmissionRetryProbe {
        rejected: AtomicBool,
        admissions: AtomicUsize,
        durable: AtomicU64,
        changes: tokio::sync::watch::Sender<()>,
    }

    impl HistorySink for Arc<AdmissionRetryProbe> {
        fn fold_usage(&self, _: &mut UsageSummary, _: &crate::thread::ThreadEffectBatch) {}
        fn reserve_observed_item(&self, _: &str, _: &str, _: &str) -> Result<(), ColdStoreError> {
            Ok(())
        }
        fn reserve_operation_output(
            &self,
            _: &str,
            _: &str,
            max: u64,
        ) -> Result<u64, ColdStoreError> {
            Ok(max)
        }
        fn charge_operation_output(&self, _: &str, _: &str, _: u64) -> Result<(), ColdStoreError> {
            Ok(())
        }
        fn release_operation_output(&self, _: &str, _: &str) {}
        fn subscribe_pressure(&self, _: &str) -> Option<tokio::sync::watch::Receiver<()>> {
            Some(self.changes.subscribe())
        }
        fn admit(&self, _: &str, export: Arc<HistoryExport>) -> Result<(), ColdStoreError> {
            self.admissions.fetch_add(1, Ordering::SeqCst);
            if self.rejected.load(Ordering::SeqCst) {
                return Err(ColdStoreError {
                    source: Box::new(StorageAdmissionBackpressure("first batch delayed".into())),
                });
            }
            self.durable.store(export.effect.sequence, Ordering::SeqCst);
            Ok(())
        }
        fn pressure(&self, _: &str) -> StoragePressure {
            StoragePressure {
                durable_sequence: self.durable.load(Ordering::SeqCst),
                ..Default::default()
            }
        }
        fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
            StorageIdleStatus {
                pressure: self.pressure(thread_id),
                reclaimable_thread_bytes: Some(0),
            }
        }
    }

    async fn pressure_after_close_seal(purpose: ClosePurpose) {
        let thread = AgentHost::start_current("pressure-close-seal".into(), None).unwrap();
        let store = Arc::new(AdmissionRetryProbe {
            rejected: AtomicBool::new(true),
            admissions: AtomicUsize::new(0),
            durable: AtomicU64::new(0),
            changes: tokio::sync::watch::channel(()).0,
        });
        thread
            .attach_history(HistorySinkHandle::new(store.clone()))
            .await
            .unwrap();
        thread
            .submit_input(
                ThreadInput {
                    id: "rejected-batch".into(),
                    purpose: InputPurpose::Message,
                    payload: OpaquePayload::text("pending deletion"),
                    context: vec![],
                },
                None,
            )
            .await
            .unwrap();
        let before = thread.snapshot();
        let admissions = store.admissions.load(Ordering::SeqCst);
        assert!(
            admissions > 0,
            "the first batch must really have been offered"
        );
        let mut updates = thread.subscribe();
        let mut preserving_close = Box::pin(thread.close());
        match purpose {
            ClosePurpose::Delete => thread.prepare_close_for_deletion(),
            ClosePurpose::Preserve => assert!(futures::poll!(&mut preserving_close).is_pending()),
        }
        store.rejected.store(false, Ordering::SeqCst);
        store.changes.send_replace(());
        // Await the owner's real publication, rather than assuming a scheduler delay.
        loop {
            let update = updates.next().await.expect("pressure observation");
            if update.observation_revision > before.observation_revision {
                break;
            }
        }
        if purpose == ClosePurpose::Delete {
            assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
            assert_eq!(
                thread.snapshot().persistence.admitted_sequence,
                before.persistence.admitted_sequence
            );
            assert_eq!(store.durable.load(Ordering::SeqCst), 0);
            assert_eq!(
                thread.snapshot().persistence.durable_sequence,
                before.persistence.durable_sequence
            );
        } else {
            assert!(store.admissions.load(Ordering::SeqCst) > admissions);
            assert!(store.durable.load(Ordering::SeqCst) > 0);
        }
        match purpose {
            ClosePurpose::Delete => thread.close_for_deletion().await.unwrap(),
            ClosePurpose::Preserve => preserving_close.await.unwrap(),
        }
        if purpose == ClosePurpose::Delete {
            assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
            assert_eq!(store.durable.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn deletion_pressure_seal_does_not_readmit_a_rejected_pending_batch() {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            pressure_after_close_seal(ClosePurpose::Delete),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn preserving_pressure_seal_still_retries_a_rejected_pending_batch() {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            pressure_after_close_seal(ClosePurpose::Preserve),
        )
        .await
        .unwrap();
    }

    struct PreparingModel {
        entered: CancellationToken,
        release: CancellationToken,
    }

    impl ModelSession for PreparingModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.entered.cancel();
            tokio::select! {
                () = self.release.cancelled() => {}
                () = request.cancellation.cancelled() => {
                    return Err(ModelError {
                        context_recovery: None,
                        kind: crate::model::ModelFailureKind::Cancelled,
                        details: None,
                        usage: Box::default(),
                        source: None,
                    });
                }
            }
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: vec![],
                    tool_calls: vec![],
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn drain_execution_stops_preparing_turn_before_turn_record_exists() {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let entered = CancellationToken::new();
            let release = CancellationToken::new();
            let thread = AgentHost::start(
                "drain-preparing".into(),
                DynModelSession::new(PreparingModel {
                    entered: entered.clone(),
                    release: release.clone(),
                }),
            )
            .unwrap();
            install_idle_controls(&thread).await;
            let running = tokio::spawn({
                let thread = thread.clone();
                async move {
                    thread
                        .run_turn(TurnInput {
                            turn_id: "prep-turn".into(),
                            attempt_prefix: "prep".into(),
                            content: vec![ContextContent::Text { text: "hi".into() }],
                            max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                            cancellation: CancellationToken::new(),
                        })
                        .await
                }
            });
            entered.cancelled().await;
            assert!(thread.snapshot().execution.is_some());
            thread.drain_execution().await.unwrap();
            assert!(thread.snapshot().execution.is_none());
            assert!(matches!(
                running.await.unwrap(),
                Err(ThreadError::Cancelled)
            ));
            thread.close().await.unwrap();
        })
        .await
        .unwrap();
    }

    struct FailModelCloseOnce {
        attempts: Arc<AtomicUsize>,
        first_failed: CancellationToken,
    }

    impl ModelSession for FailModelCloseOnce {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: vec![],
                    tool_calls: vec![],
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            if self.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                self.first_failed.cancel();
                return Err(ModelError {
                    context_recovery: None,
                    kind: crate::model::ModelFailureKind::Unavailable,
                    details: None,
                    usage: Box::default(),
                    source: None,
                });
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn concurrent_close_coalesces_upgrades_to_delete_and_allows_observation_while_closing() {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let model_attempts = Arc::new(AtomicUsize::new(0));
            let first_failed = CancellationToken::new();
            let thread = AgentHost::start(
                "coalesce-close".into(),
                DynModelSession::new(FailModelCloseOnce {
                    attempts: model_attempts.clone(),
                    first_failed: first_failed.clone(),
                }),
            )
            .unwrap();
            let c1 = tokio::spawn({
                let thread = thread.clone();
                async move { thread.close().await }
            });
            first_failed.cancelled().await;
            assert!(c1.await.unwrap().is_err());
            assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closing);

            let observer = thread.subscribe_events();
            assert_eq!(observer.view.lifecycle, ThreadLifecycle::Closing);

            // Retry with concurrent Preserve + Delete upgrade coalesces cleanly.
            let c2 = tokio::spawn({
                let thread = thread.clone();
                async move { thread.close().await }
            });
            let c3 = tokio::spawn({
                let thread = thread.clone();
                async move { thread.close_for_deletion().await }
            });
            c2.await.unwrap().unwrap();
            c3.await.unwrap().unwrap();
            assert_eq!(model_attempts.load(Ordering::SeqCst), 2);
            assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
        })
        .await
        .unwrap();
    }
}
