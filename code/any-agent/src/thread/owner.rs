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

pub(super) struct OwnerIo {
    commands: command_queue::CommandInbox,
    handles_gone: CancellationToken,
    wake_sleep: std::pin::Pin<Box<tokio::time::Sleep>>,
    wake_sleep_deadline: Option<tokio::time::Instant>,
    pub(super) signal_updates: Option<watch::Receiver<history_sink::StorageSignal>>,
    pub(super) wake_updates: watch::Receiver<u64>,
    signal_subscribed: bool,
    handles_alive: bool,
    wake_open: bool,
    stop_seen: bool,
}

enum AdvanceOutcome {
    Continue,
    Yield,
    Wait,
    OwnerClosed,
}

enum OwnerEvent {
    TurnCancelled,
    /// The shared business buffer holds at least one command; the loop swaps it at the top.
    CommandsReady,
    HandlesGone,
    PrimaryCompleted(Box<super::execution::PrimaryCompletion>),
    ModelMember(crate::model::ModelMemberAdmission),
    CompactionReply(context_preparation::CompactionAdmission),
    TurnAdmissionReleased,
    AuxiliarySettlementReady,
    BackgroundCompleted(Box<super::tool_execution::ToolExecutionCompletion>),
    MaintenanceCompleted(super::execution::MaintenanceCompletion),
    AuxiliaryMaintenanceCompleted(String),
    InteractionWake,
    ProcessWaitDropped(u64),
    WakeRegistryChanged(bool),
    WakeTimerElapsed,
    ModelProgressChanged(bool),
    PreviewDue,
    ToolCleanupReady,
    StorageSignalChanged(bool),
}

pub(super) struct Owner {
    pub(super) driver_mode: external::DriverMode,
    pub(super) active: Option<super::execution::ActiveRun>,
    pub(super) primary: Option<super::execution::PrimaryWork>,
    pub(super) lifecycle: super::execution::LifecycleControl,
    pub(super) drain_waiters: Vec<oneshot::Sender<Result<(), ThreadError>>>,
    pub(super) runtime_epoch: current::RuntimeEpoch,
    pub(super) current_call: Option<current::CurrentModelCall>,
    pub(super) model_draft: Option<crate::model::ModelDraft>,
    pub(super) published_current: watch::Sender<current::CurrentPublication>,
    pub(super) current_dirty: watch::Sender<u64>,
    pub(super) current_model_running: bool,
    pub(super) current_snapshot_missing: bool,
    pub(super) unique_attempt_ids: bool,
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
    pub(super) request_preparation: Option<runtime_bundle::RequestPreparation>,
    pub(super) context_preparation: Option<context_preparation::ContextPreparer>,
    pub(super) validated_context: Option<crate::context::ContextRecords>,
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
    pub(super) task_commands: command_queue::WeakCommandSender,
    pub(super) pending_events: std::cell::RefCell<events::PendingEvents>,
    pub(super) observation: Arc<super::observation_bus::OwnerObservation>,
    pub(super) preview_deadline: std::cell::Cell<Option<tokio::time::Instant>>,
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
    pub(super) nested_interactions:
        std::collections::BTreeMap<String, (interactions::ParkedInteraction, CancellationToken)>,
    pub(super) interaction_wakes:
        futures::stream::FuturesUnordered<futures::future::BoxFuture<'static, ()>>,
    pub(super) nested_replies:
        std::collections::BTreeMap<String, oneshot::Sender<Result<ToolCompletion, ThreadError>>>,
    pub(super) interrupt: cancellation::InterruptHandle,
    pub(super) id: String,
    pub(super) cache_scope_id: crate::model::CacheScopeId,
    pub(super) model: Option<DynModelSession>,
    /// Availability while prepare temporarily borrows the session out of `model`.
    /// Cleared before publishing its result, so poison/close still comes from the session.
    pub(super) capacity: ContextCapacity,
    pub(super) effect_window: Arc<EffectWindow>,
    pub(super) pending_effects: std::collections::VecDeque<Arc<HistoryExport>>,
    pub(super) memory_history_bytes: u64,
    pub(super) memory_history_evicted: bool,
    pub(super) auxiliary_settlements: Arc<super::model_calls::AuxiliarySettlements>,
    pub(super) cold: Option<history_sink::ThreadPersistenceLink>,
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
    /// It is the backend's own receipt ([`crate::thread::history_sink::StorageSignal::recovered_generation`]),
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
    pub(super) auxiliary_maintenance:
        futures::stream::FuturesUnordered<futures::future::BoxFuture<'static, String>>,
    /// Delivery IDs retained until recovery when a repair can outlive the terminal ledger.
    pub(super) repair_deliveries: std::collections::BTreeSet<String>,
    /// Repaired resource references whose committed result is not resident yet, keyed by call id.
    pub(super) pending_output_repairs:
        std::collections::BTreeMap<String, Vec<cold::PendingOutputRepair>>,
    /// Stable identities of obligations this generation already re-stored.
    pub(super) satisfied_output_obligations: std::collections::BTreeSet<String>,
    /// Local in-memory output ceilings held for in-flight model or tool invocations.
    pub(super) operation_budgets:
        std::collections::BTreeMap<String, std::sync::Arc<crate::model::OutputBudget>>,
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
        self.pending_events
            .get_mut()
            .live
            .push(events::CoreLiveEvent::RunActivity {
                execution: self.state.execution.clone(),
            });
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
            self.pending_events
                .get_mut()
                .live
                .push(events::CoreLiveEvent::RunActivity {
                    execution: self.state.execution.clone(),
                });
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
            self.pending_events
                .get_mut()
                .live
                .push(events::CoreLiveEvent::RunActivity {
                    execution: self.state.execution.clone(),
                });
            self.publish_snapshot();
        }
    }

    pub(super) fn note_execution_waiting(&mut self) {
        let phase = if self.state.persistence.execution_phase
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
                self.pending_events
                    .get_mut()
                    .live
                    .push(events::CoreLiveEvent::ExecutionEnded {
                        execution_id: execution_id.clone(),
                    });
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
        commands: command_queue::CommandInbox,
        handles_gone: CancellationToken,
    ) {
        let mut io = self.open_owner_io(commands, handles_gone);
        // Reused across rounds so a busy queue keeps both buffers' capacity.
        let mut batch: Vec<OwnerCommand> = Vec::new();
        // Test-only: records when this future drops its local batch, including on abort.
        #[cfg(test)]
        let _batch_probe = io.commands.batch_probe();
        loop {
            self.settle_ready_primary(&mut io);
            self.accept_command_batch(&mut io, &mut batch).await;
            self.reconcile_ready_events(&mut io);
            self.maybe_preempt_sampling();
            match self.advance_execution(&io) {
                AdvanceOutcome::Continue => continue,
                AdvanceOutcome::Yield => tokio::task::yield_now().await,
                AdvanceOutcome::Wait => {
                    let event = self.next_event(&mut io, true).await;
                    self.apply_event(&mut io, event);
                }
                AdvanceOutcome::OwnerClosed => break,
            }
        }
        self.finish_owner(&mut io);
    }

    fn open_owner_io(
        &self,
        commands: command_queue::CommandInbox,
        handles_gone: CancellationToken,
    ) -> OwnerIo {
        OwnerIo {
            commands,
            handles_gone,
            wake_sleep: Box::pin(tokio::time::sleep_until(tokio::time::Instant::now())),
            wake_sleep_deadline: None,
            signal_updates: self
                .cold
                .as_ref()
                .map(history_sink::ThreadPersistenceLink::subscribe_signal),
            wake_updates: self.wake_registry.subscribe(),
            signal_subscribed: self.cold.is_some(),
            handles_alive: true,
            wake_open: true,
            stop_seen: false,
        }
    }

    async fn accept_command_batch(&mut self, io: &mut OwnerIo, batch: &mut Vec<OwnerCommand>) {
        // Test-only: park before the swap so a test can fill the shared buffer completely.
        #[cfg(test)]
        io.commands.test_before_take().await;
        // One swap per round: everything written before it belongs to this round, and
        // anything written while the batch is processed waits for the next round.
        let traced = tracing::enabled!(tracing::Level::TRACE).then(std::time::Instant::now);
        let initial = if traced.is_some() {
            io.commands.pending_len()
        } else {
            0
        };
        #[cfg(test)]
        let swap_started = io.commands.phase_start(command_queue::OwnerPhase::Swap);
        io.commands.take_all(batch);
        #[cfg(test)]
        io.commands
            .phase_record(command_queue::OwnerPhase::Swap, swap_started);
        let actual = batch.len();
        #[cfg(test)]
        if actual > 0 {
            io.commands.test_record_swap(actual, batch.capacity());
        }
        if traced.is_some() {
            tracing::trace!(
                initial,
                actual,
                elapsed_us = 0_u64,
                reason = "begin",
                "command_batch_started"
            );
        }
        // The guard owns the batch from the swap on: an abort at `test_after_swap` (no command
        // applied yet) or at `consume_budget` must reject the rest with `Closed` instead of
        // dropping them. The guard lives in its own scope, so it is dropped before the batch
        // the next round reuses, and a normally exhausted batch stays empty with its capacity
        // intact.
        {
            let mut guard = command_queue::CommandBatchGuard::new(batch);
            #[cfg(test)]
            if actual > 0 {
                io.commands.test_after_swap().await;
            }
            while let Some(command) = guard.take_next() {
                #[cfg(test)]
                io.commands.test_before_apply(&command);
                #[cfg(test)]
                let apply_started = io.commands.phase_start(command_queue::OwnerPhase::Apply);
                self.apply_command(io, command);
                #[cfg(test)]
                io.commands
                    .phase_record(command_queue::OwnerPhase::Apply, apply_started);
                // Test-only: park right after one command reached `apply_command`.
                #[cfg(test)]
                io.commands.test_after_apply().await;
                tokio::task::consume_budget().await;
            }
        }
        #[cfg(test)]
        io.commands.test_record_batch_retained(batch.capacity());
        if let Some(started) = traced {
            tracing::trace!(
                initial,
                actual,
                elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
                reason = if actual == 0 { "empty" } else { "exhausted" },
                "command_batch_finished"
            );
        }
    }

    fn reconcile_ready_events(&mut self, io: &mut OwnerIo) {
        use futures::FutureExt;
        if let Some(event) = self.next_event(io, false).now_or_never() {
            self.apply_event(io, event);
        }
        self.observe_handle_release(io);
        #[cfg(test)]
        let reconcile_started = io
            .commands
            .phase_start(command_queue::OwnerPhase::Reconcile);
        self.reconcile_post_events(io);
        #[cfg(test)]
        io.commands
            .phase_record(command_queue::OwnerPhase::Reconcile, reconcile_started);
    }

    fn advance_execution(&mut self, io: &OwnerIo) -> AdvanceOutcome {
        #[cfg(test)]
        let advance_started = io.commands.phase_start(command_queue::OwnerPhase::Advance);
        let outcome = self.advance(io);
        #[cfg(test)]
        io.commands
            .phase_record(command_queue::OwnerPhase::Advance, advance_started);
        outcome
    }

    fn finish_owner(&mut self, io: &mut OwnerIo) {
        io.commands.close_and_reject();
        self.handoff_final_current();
        self.observation.close();
    }

    fn advance(&mut self, io: &OwnerIo) -> AdvanceOutcome {
        if self.active.is_some() {
            return match self.advance_run() {
                super::execution::RunAdvance::Continue => AdvanceOutcome::Continue,
                super::execution::RunAdvance::Yield => AdvanceOutcome::Yield,
                super::execution::RunAdvance::Wait => AdvanceOutcome::Wait,
            };
        }
        if self.primary.is_some() {
            return AdvanceOutcome::Wait;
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
                if self.active.is_some() {
                    AdvanceOutcome::Continue
                } else {
                    AdvanceOutcome::Yield
                }
            }
            Err(error) => {
                self.fail_owner_work(error);
                AdvanceOutcome::Continue
            }
            Ok(false) => {
                if self.primary.is_some() {
                    return AdvanceOutcome::Wait;
                }
                let should_exit = match &self.lifecycle {
                    super::execution::LifecycleControl::Open => !io.handles_alive,
                    super::execution::LifecycleControl::Closing(machine) => {
                        !io.handles_alive && machine.paused_on_error
                    }
                    super::execution::LifecycleControl::Closed => true,
                };
                if should_exit && (!io.handles_alive || self.final_current.borrow().is_some()) {
                    AdvanceOutcome::OwnerClosed
                } else {
                    AdvanceOutcome::Wait
                }
            }
        }
    }

    fn sync_wake_updates(&mut self, io: &mut OwnerIo) {
        if io.wake_open && io.wake_updates.has_changed().unwrap_or(false) {
            self.apply_wake_update(io);
        }
    }

    fn apply_wake_update(&mut self, io: &mut OwnerIo) {
        let _ = io.wake_updates.borrow_and_update();
        // A wake source appeared or disappeared, so the delivery frontier moves.
        self.bump_delivery();
    }

    fn settle_ready_primary(&mut self, io: &mut OwnerIo) {
        use futures::FutureExt;
        if let Some(completion) = self
            .primary
            .as_mut()
            .and_then(|work| (&mut work.future).now_or_never())
        {
            self.apply_event(io, OwnerEvent::PrimaryCompleted(Box::new(completion)));
        }
    }

    /// Settles one already-taken command with its original validation, publication, cleanup and
    /// receipt timing. The transport only decides which round delivers it.
    fn apply_command(&mut self, io: &mut OwnerIo, command: OwnerCommand) {
        match command {
            OwnerCommand::User(command) => {
                // Business-state boundary: settle an already-completed primary operation before a
                // concurrently-delivered user command mutates state.
                self.settle_ready_primary(io);
                self.handle_user_command(*command);
            }
            OwnerCommand::Runtime(event) => self.handle_loop_event(*event),
        }
    }

    fn observe_handle_release(&mut self, io: &mut OwnerIo) {
        // Only the explicit handle-release token means every host clone is gone; the business
        // queue has no EOF of its own because background senders may outlive the hosts.
        if io.handles_alive && io.handles_gone.is_cancelled() {
            io.handles_alive = false;
            self.begin_closing(ClosePurpose::Preserve, None);
        }
    }

    fn reconcile_post_events(&mut self, io: &mut OwnerIo) {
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
        self.sync_wake_updates(io);
        // A due Program tick is an Inbox fact for both drivers: a native request frozen later
        // must see the tick as an accepted message, and an external driver must be offered it.
        if let Err(error) = self.prepare_inbox_delivery() {
            self.fail_owner_work(error);
        }
        if let Err(error) = self.settle_nested_interactions() {
            self.fail_owner_work(error);
        }
        if !io.signal_subscribed && self.cold.is_some() {
            io.signal_updates = self
                .cold
                .as_ref()
                .map(history_sink::ThreadPersistenceLink::subscribe_signal);
            io.signal_subscribed = true;
            self.admit_cold();
            self.sync_storage_signal();
            self.publish_snapshot();
        }
        if self.tools.poll_cleanup() {
            self.publish_snapshot();
        }
        if let Err(error) = self.retire_revoked_runtime_tools() {
            self.fail_owner_work(error);
        }
    }

    async fn next_event(&mut self, io: &mut OwnerIo, include_commands: bool) -> OwnerEvent {
        use futures::StreamExt;
        let settlements = Arc::clone(&self.auxiliary_settlements);
        let cancelled = self.interrupt.active_token().filter(|_| !io.stop_seen);
        let preview_deadline = self.preview_deadline.get();
        let wake_deadline = self.next_wake_deadline();
        let deadline = wake_deadline.into_iter().chain(preview_deadline).min();
        if let Some(deadline) = deadline
            && io.wake_sleep_deadline != Some(deadline)
        {
            io.wake_sleep.as_mut().reset(deadline);
            io.wake_sleep_deadline = Some(deadline);
        } else if deadline.is_none() {
            io.wake_sleep_deadline = None;
        }
        let has_model_members = self
            .model_members
            .as_ref()
            .is_some_and(|call| !call.receiver.is_closed() || !call.receiver.is_empty());
        let has_compaction_call = self
            .compaction_call
            .as_ref()
            .is_some_and(|call| !call.receiver.is_closed() || !call.receiver.is_empty());
        tokio::select! {
            () = async {
                match cancelled {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending().await,
                }
            }, if cancelled.is_some() => OwnerEvent::TurnCancelled,
            () = io.commands.wait_ready(), if include_commands => OwnerEvent::CommandsReady,
            () = io.handles_gone.cancelled(), if io.handles_alive => OwnerEvent::HandlesGone,
            completion = async {
                match self.primary.as_mut() {
                    Some(work) => (&mut work.future).await,
                    None => std::future::pending().await,
                }
            }, if self.primary.is_some() => OwnerEvent::PrimaryCompleted(Box::new(completion)),
            Some(admission) = async {
                match self.model_members.as_mut() {
                    Some(call) => call.receiver.recv().await,
                    None => std::future::pending().await,
                }
            }, if has_model_members => OwnerEvent::ModelMember(admission),
            Some(reply) = async {
                match self.compaction_call.as_mut() {
                    Some(call) => call.receiver.recv().await,
                    None => std::future::pending().await,
                }
            }, if has_compaction_call => OwnerEvent::CompactionReply(reply),
            () = self.turn_admission.released.notified() => OwnerEvent::TurnAdmissionReleased,
            () = settlements.ready.notified() => OwnerEvent::AuxiliarySettlementReady,
            Some(completion) = self.background.next(), if !self.background.is_empty() => {
                OwnerEvent::BackgroundCompleted(Box::new(completion))
            }
            Some(completion) = self.maintenance.next(), if !self.maintenance.is_empty() => {
                OwnerEvent::MaintenanceCompleted(completion)
            }
            Some(attempt) = self.auxiliary_maintenance.next(), if !self.auxiliary_maintenance.is_empty() => {
                OwnerEvent::AuxiliaryMaintenanceCompleted(attempt)
            }
            Some(()) = self.interaction_wakes.next(), if !self.interaction_wakes.is_empty() => {
                OwnerEvent::InteractionWake
            }
            Some(wait) = self.process_delivery.dropped.next(), if !self.process_delivery.dropped.is_empty() => {
                OwnerEvent::ProcessWaitDropped(wait)
            }
            changed = io.wake_updates.changed(), if io.wake_open => {
                OwnerEvent::WakeRegistryChanged(changed.is_ok())
            }
            () = io.wake_sleep.as_mut(), if deadline.is_some() => {
                io.wake_sleep_deadline = None;
                if deadline == wake_deadline {
                    OwnerEvent::WakeTimerElapsed
                } else {
                    OwnerEvent::PreviewDue
                }
            },
            changed = async {
                match self.model_progress.as_mut() {
                    Some((_, receiver)) => receiver.changed().await.is_ok(),
                    None => std::future::pending::<bool>().await,
                }
            }, if self.model_progress.is_some() => OwnerEvent::ModelProgressChanged(changed),
            () = self.tools.next_cleanup(), if self.tools.has_cleanup() => OwnerEvent::ToolCleanupReady,
            changed = async {
                match io.signal_updates.as_mut() {
                    Some(updates) => updates.changed().await.is_ok(),
                    None => std::future::pending::<bool>().await,
                }
            }, if io.signal_updates.is_some() => OwnerEvent::StorageSignalChanged(changed),
            event = std::future::pending::<OwnerEvent>() => event,
        }
    }

    /// Settles one event without moving validation or receipt boundaries into the transport.
    fn apply_event(&mut self, io: &mut OwnerIo, event: OwnerEvent) {
        match event {
            OwnerEvent::TurnCancelled => {
                io.stop_seen = true;
                self.publish_snapshot();
            }
            // Nothing is moved out here; the loop top swaps the whole batch.
            OwnerEvent::CommandsReady => {}
            OwnerEvent::HandlesGone => self.observe_handle_release(io),
            OwnerEvent::PrimaryCompleted(completion) => {
                self.primary = None;
                if self.active.is_some() {
                    self.handle_run_primary_completion(*completion);
                } else if let Err(error) = self.finish_close_work(*completion) {
                    self.fail_owner_work(error);
                }
            }
            OwnerEvent::ModelMember(admission) => {
                self.admit_model_member(admission);
                self.observe_sampling_content();
            }
            OwnerEvent::CompactionReply(reply) => self.admit_context_compaction(reply),
            OwnerEvent::TurnAdmissionReleased | OwnerEvent::InteractionWake => {}
            OwnerEvent::AuxiliarySettlementReady => {
                if let Err(error) = self.publish() {
                    self.fail_owner_work(error);
                }
            }
            OwnerEvent::BackgroundCompleted(completion) => self.finish_background(*completion),
            OwnerEvent::MaintenanceCompleted(completion) => self.finish_maintenance(completion),
            OwnerEvent::AuxiliaryMaintenanceCompleted(attempt) => {
                self.finish_maintenance(
                    super::execution::MaintenanceCompletion::RetireAuxiliaryModel(attempt),
                );
            }
            OwnerEvent::ProcessWaitDropped(wait) => {
                if let Err(error) = self.drop_process_wait(wait) {
                    self.fail_owner_work(error);
                }
            }
            OwnerEvent::WakeRegistryChanged(ok) => {
                if ok {
                    self.apply_wake_update(io);
                } else {
                    io.wake_open = false;
                }
            }
            OwnerEvent::WakeTimerElapsed => {
                if let Err(error) = self.poll_program_clocks() {
                    self.fail_owner_work(error);
                }
                if let Err(error) = self.poll_wake_timers() {
                    self.fail_owner_work(error);
                }
            }
            OwnerEvent::ModelProgressChanged(ok) => self.accept_model_progress(ok),
            OwnerEvent::PreviewDue => self.publish_observation(),
            OwnerEvent::ToolCleanupReady => self.publish_observation(),
            OwnerEvent::StorageSignalChanged(ok) => {
                if !ok {
                    io.signal_updates = None;
                }
                self.admit_cold();
                self.sync_storage_signal();
                self.publish_observation();
            }
        }
    }

    /// Admission and steering see every change immediately. Only redundant
    /// display publications in the same generation can wait.
    fn accept_model_progress(&mut self, open: bool) {
        self.observe_sampling_content();
        if !open {
            self.finish_model_progress();
            return;
        }
        let Some((id, receiver)) = &self.model_progress else {
            return;
        };
        let boundary = {
            let current = receiver.borrow();
            let published = self.publish.borrow();
            published.model_progress.as_ref().is_none_or(|last| {
                last.attempt_id != *id
                    || last.progress.observation().generation != current.observation().generation
                    || last.progress.observation().recovery != current.observation().recovery
                    || (last.progress.parts().is_empty() && !current.parts().is_empty())
            })
        };
        if boundary {
            self.publish_observation();
        } else {
            self.schedule_preview(std::time::Duration::from_millis(24));
        }
    }

    pub(super) fn finish_model_progress(&mut self) {
        if let Some((attempt_id, receiver)) = self.model_progress.take() {
            let progress = receiver.borrow().clone();
            if let Some(call) = self.model_members.as_mut() {
                call.generation = progress.observation().generation;
            }
            self.pending_events.get_mut().terminal = Some(crate::model::ActiveModelProgress {
                attempt_id,
                progress,
            });
        }
    }

    pub(super) fn schedule_preview(&self, interval: std::time::Duration) {
        let now = tokio::time::Instant::now();
        let deadline = self
            .preview_deadline
            .get()
            .map_or(now + interval, |d| d.min(now + interval));
        if deadline <= now {
            self.publish_observation();
        } else {
            self.preview_deadline.set(Some(deadline));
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
                    && !self.cold.as_ref().is_some_and(|link| {
                        let signal = link.current_signal();
                        !signal.idle_reclaimable
                            || signal.durable_sequence < self.state.commit_sequence
                            || signal.fault.is_some()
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
                    | LoopEvent::CompactContext(_, _, _)
                    | LoopEvent::Retry { .. }
                    | LoopEvent::RequestPreparation(_, _)
                    | LoopEvent::InstallRuntimeBundle(_, _, _)
                    | LoopEvent::Message(
                        _,
                        inbox::MessageWake::ActiveTurnOnly | inbox::MessageWake::Resume(_),
                        _,
                    )
                    | LoopEvent::WakeAcceptedMessage { .. }
            )
        {
            event.reject_with(ThreadError::InvalidDriver);
            return;
        }
        if self.interrupt.is_closing()
            && matches!(
                event,
                LoopEvent::RequestPreparation(_, _)
                    | LoopEvent::ContextPreparation(_, _)
                    | LoopEvent::RequestInteraction(_, _)
                    | LoopEvent::Application(_, _)
                    | LoopEvent::Resources(_, _)
                    | LoopEvent::Retry { .. }
                    | LoopEvent::AttachHistory(_, _)
                    | LoopEvent::Capacity(_, _)
                    | LoopEvent::PatchRuntimeFacts(_, _)
                    | LoopEvent::UpdateFacts(_, _)
                    | LoopEvent::ReplaceContext(_, _)
                    | LoopEvent::CompactContext(_, _, _)
                    | LoopEvent::Step(_, _)
            )
        {
            event.reject_with(ThreadError::Closed);
            return;
        }
        match event {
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
                bounded,
                caller,
                executor,
                target,
                domain,
                dropped,
                reply,
            } => {
                let _ = reply.send(self.register_process_wait(
                    bounded,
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
            LoopEvent::LiveInteraction {
                caller,
                authority,
                payload,
                cancellation,
                reply,
            } => {
                self.park_live_interaction(caller, authority, payload, cancellation, reply);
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
                } else if !executor.authorization_active() {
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
            LoopEvent::RequestPreparation(preparation, reply) => {
                let result = self
                    .ensure_idle()
                    .map(|()| self.request_preparation = Some(preparation));
                let _ = reply.send(result);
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
                    self.cold = Some(store);
                    self.memory_history_bytes = 0;
                    self.admit_cold();
                    self.sync_storage_signal();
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
            LoopEvent::ReplaceContext(replacement, reply) => {
                let _ = reply.send(self.replace_context(replacement));
            }
            LoopEvent::CompactContext(revision, cancellation, reply) => {
                self.schedule_compaction(revision, cancellation, reply);
            }
            LoopEvent::Step(input, reply) => {
                self.schedule_step(input, None, super::execution::RunReply::Step(reply));
            }
        }
    }

    pub(super) fn publish_snapshot(&self) {
        self.mark_current_dirty();
        self.publish_observation();
    }

    pub(super) fn publish_observation(&self) {
        self.announce_inbox_delivery();
        self.preview_deadline.set(None);
        let withdrawn = self.stopping_turn.is_some()
            || self.interrupt.is_closing()
            || self.interrupt.active_cancelled();
        let snapshot = Arc::new(self.observation_snapshot(withdrawn));
        if withdrawn || snapshot.execution.is_none() {
            self.observation.clear_active_api_sample();
        }
        self.observation
            .publish_events(Arc::clone(&snapshot), self.pending_events.take());
        self.publish
            .send_replace(super::subscription::OwnerPublication {
                snapshot,
                binding: self.runtime_binding.clone(),
            });
    }

    fn announce_inbox_delivery(&self) {
        // A reliable Inbox fact is now visible to every observer, so the delivery frontier
        // moves. A publication that carries no new fact never moves it.
        let announced = self.announced_inbox_sequence.get();
        if self.state.inbox_sequence != announced {
            self.announced_inbox_sequence.set(self.state.inbox_sequence);
            self.bump_delivery();
        }
    }

    /// Freeze the producer once. Both the incremental projector and the
    /// subscription baseline will use this exact snapshot.
    fn observation_snapshot(&self, live_measurement_withdrawn: bool) -> ThreadSnapshot {
        let mut snapshot = self.state.clone();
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
        snapshot.input_execution = self.input_execution();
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
        snapshot
    }

    fn input_execution(&self) -> input::InputExecution {
        if let Some(error) = self.driver.error() {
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
        }
    }

    pub(super) fn mark_current_dirty(&self) {
        self.publish_current();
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

    /// Commits the resident facts as exactly one effect batch and records its live summary.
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
        let effect = Arc::new(effect);
        self.state.interaction_collection_revision = revision;
        self.state.commit_sequence = sequence;
        super::usage::fold_effect(&mut self.state.usage_summary, &effect);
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
        if !self.output_obligations.is_empty() {
            self.repair_deliveries.extend(
                effect
                    .deliveries
                    .iter()
                    .map(|delivery| delivery.call_id.clone()),
            );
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
        let export = HistoryExport::new(effect, history_state, self.pending_output_claim.take());
        if let Some(attempt) = &export.effect.attempt
            && matches!(attempt.outcome, super::AttemptOutcome::Running)
            && let Some(budget) = self.operation_budgets.get(&attempt.attempt_id)
            && let Some(bytes) = export.encoded_effect_bytes()
        {
            budget.observe_input(bytes);
        }
        let export = Arc::new(export);
        self.retain_live_facts()?;
        self.published = self.state.clone();
        self.effect_window.push_current(export.clone());
        self.pending_effects.push_back(export.clone());
        self.bound_memory_history();
        self.pending_events.get_mut().commit = Some(export.effect.as_ref().into());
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

        if self.cold.is_some() {
            return;
        }
        let newest = self.pending_effects.back().expect("just published");
        let bytes = newest.retained_bytes().unwrap_or(MAX_BYTES);
        self.memory_history_bytes = self.memory_history_bytes.saturating_add(bytes);
        while self.pending_effects.len() > MAX_BATCHES
            || (self.pending_effects.len() > 1 && self.memory_history_bytes > MAX_BYTES)
        {
            let retired = self.pending_effects.pop_front().expect("nonempty history");
            self.memory_history_bytes -= retired.retained_bytes().unwrap_or(MAX_BYTES);
            self.memory_history_evicted = true;
            self.effect_window.release_through(retired.effect.sequence);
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
            AgentHost, ModelStepLimit, ThreadError, ThreadLifecycle, TurnInput,
            cold::{ColdStoreError, StorageFaultKind},
            history_sink::{StorageFaultReport, StorageSignal, ThreadPersistenceLink},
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
    struct SaveProbe {
        admitted: AtomicU64,
        durable: AtomicU64,
        admissions: AtomicUsize,
        signal: tokio::sync::watch::Sender<StorageSignal>,
    }

    impl SaveProbe {
        fn attach() -> (Arc<Self>, ThreadPersistenceLink) {
            let (link, mut commits, signal) = ThreadPersistenceLink::channel();
            let probe = Arc::new(Self {
                admitted: AtomicU64::new(0),
                durable: AtomicU64::new(0),
                admissions: AtomicUsize::new(0),
                signal,
            });
            let worker = Arc::clone(&probe);
            tokio::spawn(async move {
                while let Some(export) = commits.recv().await {
                    let seq = export.effect.sequence;
                    worker.admissions.fetch_add(1, Ordering::SeqCst);
                    worker.admitted.fetch_max(seq, Ordering::SeqCst);
                    worker.durable.fetch_max(seq, Ordering::SeqCst);
                    worker.signal.send_modify(|s| {
                        s.durable_sequence = s.durable_sequence.max(seq);
                        s.idle_reclaimable = true;
                    });
                }
            });
            (probe, link)
        }

        fn set_fault(&self, fault: bool) {
            self.signal.send_modify(|s| {
                s.fault = fault.then(|| StorageFaultReport {
                    kind: StorageFaultKind::WriteFailed,
                    generation: 1,
                    error: Arc::new(ColdStoreError {
                        source: Box::new(std::io::Error::other(
                            "final save must be skipped for deletion",
                        )),
                    }),
                });
            });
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
        let (store, link) = SaveProbe::attach();
        thread.attach_history(link).await.unwrap();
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
        let target_seq = thread.snapshot().commit_sequence;
        while store.admitted.load(Ordering::SeqCst) < target_seq {
            tokio::task::yield_now().await;
        }
        let admissions = store.admissions.load(Ordering::SeqCst);
        store.set_fault(true);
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
                let target_seq = thread.snapshot().commit_sequence;
                while store.admitted.load(Ordering::SeqCst) < target_seq {
                    tokio::task::yield_now().await;
                }
                assert!(store.admissions.load(Ordering::SeqCst) > admissions);
                assert!(thread.snapshot().continuation.is_some());
                store.set_fault(false);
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
        let (store, link) = SaveProbe::attach();
        thread.attach_history(link).await.unwrap();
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
        let target_seq = thread.snapshot().commit_sequence;
        while store.admitted.load(Ordering::SeqCst) < target_seq {
            tokio::task::yield_now().await;
        }
        let admissions = store.admissions.load(Ordering::SeqCst);
        store.set_fault(true);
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
                let target_seq = thread.snapshot().commit_sequence;
                while store.admitted.load(Ordering::SeqCst) < target_seq {
                    tokio::task::yield_now().await;
                }
                assert!(store.admissions.load(Ordering::SeqCst) > admissions);
                let continuation = thread.snapshot().continuation.clone().unwrap();
                assert_eq!(
                    continuation.reason,
                    Some(crate::thread::ContinuationReason::HostShutdown)
                );
                store.set_fault(false);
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
    async fn deletion_seal_ignores_faulted_storage_signal_and_closes_cleanly() {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let thread = AgentHost::start_current("faulted-delete".into(), None).unwrap();
            let (store, link) = SaveProbe::attach();
            thread.attach_history(link).await.unwrap();
            thread
                .submit_input(
                    ThreadInput {
                        id: "owed-before-delete".into(),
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
            let target_seq = thread.snapshot().commit_sequence;
            while store.admitted.load(Ordering::SeqCst) < target_seq {
                tokio::task::yield_now().await;
            }
            let admissions = store.admissions.load(Ordering::SeqCst);
            store.set_fault(true);
            thread.prepare_close_for_deletion();
            thread.close_for_deletion().await.unwrap();
            assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
            assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn preserving_close_fails_on_storage_fault_signal_and_succeeds_after_recovery() {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let thread = AgentHost::start_current("faulted-preserve".into(), None).unwrap();
            let (store, link) = SaveProbe::attach();
            thread.attach_history(link).await.unwrap();
            thread
                .submit_input(
                    ThreadInput {
                        id: "owed-before-preserve".into(),
                        purpose: InputPurpose::Message,
                        payload: OpaquePayload::text("pending save"),
                        context: vec![],
                    },
                    None,
                )
                .await
                .unwrap();
            store.set_fault(true);
            assert!(thread.close().await.is_err());
            assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closing);
            store.set_fault(false);
            thread.close().await.unwrap();
            assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
        })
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

#[cfg(test)]
mod command_loop_tests {
    use super::*;
    use crate::thread::native_tests::install_idle_controls;
    use crate::{
        model::{ModelSession, PreparedModelCall},
        thread::input::{InputPurpose, ThreadInput},
        tool::{
            ToolOutput,
            opaque::{CallContext, Registration, ToolError},
        },
    };
    use futures::FutureExt;
    use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::{
            Arc, LazyLock,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    type ExtensionReply =
        oneshot::Sender<Result<BTreeMap<String, extensions::ExtensionRecord>, ThreadError>>;

    /// A business command whose reply shows exactly which earlier commands the Owner had already
    /// applied, so one receipt proves FIFO order, no skipping and no early take.
    fn probe_put(id: &str, reply: ExtensionReply) -> OwnerCommand {
        LoopEvent::MutateExtensions(
            vec![extensions::ExtensionMutation::Put {
                id: id.to_owned(),
                expected_revision: None,
                payload: OpaquePayload::text("probe"),
            }],
            reply,
        )
        .into()
    }

    fn applied_keys(records: &BTreeMap<String, extensions::ExtensionRecord>) -> BTreeSet<String> {
        records.keys().cloned().collect()
    }

    struct BlockingModel {
        started: CancellationToken,
    }

    impl ModelSession for BlockingModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let started = self.started.clone();
            Ok(PreparedModelCall::new(async move {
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
            Ok(())
        }
    }

    struct BlockingCloseModel {
        entered: CancellationToken,
        release: CancellationToken,
    }

    impl ModelSession for BlockingCloseModel {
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
            self.entered.cancel();
            self.release.cancelled().await;
            Ok(())
        }
    }

    #[tokio::test]
    async fn commands_appended_while_a_batch_is_processed_wait_for_the_next_round() {
        const GROUP_A: usize = 24;
        let thread = AgentHost::start_current("batch-boundary".into(), None).unwrap();
        let mut receipts = Vec::with_capacity(GROUP_A);
        for index in 0..GROUP_A {
            let (reply, receipt) = oneshot::channel();
            thread
                .commands
                .send(probe_put(&format!("a-{index}"), reply))
                .unwrap();
            receipts.push(receipt);
        }

        // The first receipt proves the Owner already swapped this batch and started applying it.
        let first = (&mut receipts[0]).await.unwrap().unwrap();
        let expected: BTreeSet<String> = std::iter::once("a-0".to_owned()).collect();
        assert_eq!(applied_keys(&first), expected);

        // Append the second group while the Owner is still inside the batch it swapped.
        let (reply, second) = oneshot::channel();
        thread.commands.send(probe_put("b", reply)).unwrap();

        for (index, receipt) in receipts.iter_mut().enumerate().skip(1) {
            let records = receipt.await.unwrap().unwrap();
            let expected = (0..=index)
                .map(|applied| format!("a-{applied}"))
                .collect::<BTreeSet<_>>();
            assert_eq!(
                applied_keys(&records),
                expected,
                "reply {index} must see exactly the commands applied before it"
            );
        }

        let records = second.await.unwrap().unwrap();
        let mut expected = (0..GROUP_A)
            .map(|applied| format!("a-{applied}"))
            .collect::<BTreeSet<_>>();
        expected.insert("b".to_owned());
        assert_eq!(
            applied_keys(&records),
            expected,
            "the appended group must only be applied after the batch it did not belong to"
        );

        thread.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_parked_owner_wakes_on_the_first_command_and_drains_the_whole_burst() {
        const BURST: usize = 32;
        let thread = AgentHost::start_current("wait-wake".into(), None).unwrap();
        // One round trip proves the Owner is running and parked again on its native wait.
        let (reply, receipt) = oneshot::channel();
        thread
            .commands
            .send(LoopEvent::RetryToolCleanup(reply).into())
            .unwrap();
        receipt.await.unwrap().unwrap();

        let mut receipts = Vec::with_capacity(BURST);
        for index in 0..BURST {
            let (reply, receipt) = oneshot::channel();
            thread
                .commands
                .send(probe_put(&format!("burst-{index}"), reply))
                .unwrap();
            receipts.push(receipt);
        }

        for (index, receipt) in receipts.iter_mut().enumerate() {
            let records = receipt.await.unwrap().unwrap();
            let expected = (0..=index)
                .map(|applied| format!("burst-{applied}"))
                .collect::<BTreeSet<_>>();
            assert_eq!(
                applied_keys(&records),
                expected,
                "a woken Owner must drain the burst in order without skipping or repeating"
            );
        }

        thread.close().await.unwrap();
    }

    #[tokio::test]
    async fn releasing_a_partial_handle_set_keeps_the_owner_open_and_the_last_handle_closes_it() {
        let thread = AgentHost::start_current("handle-release".into(), None).unwrap();
        let commands = thread.commands.clone();
        let final_current = thread.final_current.clone();
        let second = thread.clone();
        let third = thread.clone();

        drop(second);
        // A partial release is not the host leaving: the Owner must still serve commands.
        let (reply, receipt) = oneshot::channel();
        commands
            .send(LoopEvent::RetryToolCleanup(reply).into())
            .unwrap();
        receipt.await.unwrap().unwrap();
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Open);

        drop(third);
        drop(thread);
        tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
            .await
            .expect("the last handle release must end the Owner");
        assert!(
            final_current.borrow().is_some(),
            "the Owner must hand off a final Current when the last handle is released"
        );
    }

    #[tokio::test]
    async fn a_retained_background_sender_does_not_keep_an_idle_owner_alive() {
        let thread = AgentHost::start_current("retained-idle".into(), None).unwrap();
        let commands = thread.commands.clone();
        let final_current = thread.final_current.clone();
        drop(thread);

        tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
            .await
            .expect("a retained background sender must not keep the Owner alive");
        assert!(final_current.borrow().is_some());

        // The queue itself is closed, so a later send comes back to its own sender.
        let (reply, _receipt) = oneshot::channel();
        assert!(
            commands
                .send(LoopEvent::RetryToolCleanup(reply).into())
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_retained_background_sender_does_not_keep_a_backlogged_owner_alive() {
        const BACKLOG: usize = 512;
        let thread = AgentHost::start_current("retained-backlog".into(), None).unwrap();
        let commands = thread.commands.clone();
        let final_current = thread.final_current.clone();
        let mut receipts = Vec::with_capacity(BACKLOG);
        for _ in 0..BACKLOG {
            let (reply, receipt) = oneshot::channel();
            commands
                .send(LoopEvent::RetryToolCleanup(reply).into())
                .unwrap();
            receipts.push(receipt);
        }
        drop(thread);

        tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
            .await
            .expect("a backlog must not keep the Owner alive");
        assert!(final_current.borrow().is_some());

        // Every receipt has a result or an explicit close; none may be left disconnected.
        for receipt in receipts {
            let outcome = tokio::time::timeout(Duration::from_secs(10), receipt)
                .await
                .expect("every receipt must settle")
                .expect("no receipt may be left disconnected");
            assert!(matches!(outcome, Ok(()) | Err(ThreadError::Closed)));
        }
    }

    /// A background task may keep its own command sender after every host handle is gone; that
    /// sender must not keep a running Owner alive, not even with a model step in flight.
    #[tokio::test]
    async fn a_retained_background_sender_does_not_keep_a_running_owner_alive() {
        let started = CancellationToken::new();
        let thread = AgentHost::start(
            "retained-running".into(),
            DynModelSession::new(BlockingModel {
                started: started.clone(),
            }),
        )
        .unwrap();
        install_idle_controls(&thread).await;
        // The retained background sender, plus a turn taken straight from the queue: awaiting a
        // host handle would keep that handle, and its lifetime token, alive for the whole turn.
        let commands = thread.commands.clone();
        let final_current = thread.final_current.clone();
        let (reply, receipt) = oneshot::channel();
        thread
            .commands
            .send(
                UserCommand::Turn(
                    TurnInput {
                        turn_id: "running".into(),
                        attempt_prefix: "attempt".into(),
                        content: vec![ContextContent::Text { text: "go".into() }],
                        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                        cancellation: CancellationToken::new(),
                    },
                    reply,
                )
                .into(),
            )
            .expect("the fixture queue stays open");
        tokio::time::timeout(Duration::from_secs(10), started.cancelled())
            .await
            .expect("the submitted turn must reach the model");
        drop(thread);

        tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
            .await
            .expect("a running Turn must not keep the Owner alive");
        assert!(final_current.borrow().is_some());

        let result = tokio::time::timeout(Duration::from_secs(10), receipt)
            .await
            .expect("the accepted turn must settle")
            .expect("the Owner answers the turn it took");
        assert!(matches!(result, Err(ThreadError::Cancelled)));
    }

    #[tokio::test]
    async fn internal_settlement_still_runs_while_the_owner_is_closing() {
        let entered = CancellationToken::new();
        let release = CancellationToken::new();
        let thread = AgentHost::start(
            "closing-settlement".into(),
            DynModelSession::new(BlockingCloseModel {
                entered: entered.clone(),
                release: release.clone(),
            }),
        )
        .unwrap();
        let closing = tokio::spawn({
            let thread = thread.clone();
            async move { thread.close().await }
        });
        entered.cancelled().await;
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closing);

        // An internal settlement command must still be answered while the close machine runs.
        let (reply, receipt) = oneshot::channel();
        thread
            .commands
            .send(LoopEvent::RetryToolCleanup(reply).into())
            .unwrap();
        assert!(receipt.await.unwrap().is_ok());

        release.cancel();
        closing.await.unwrap().unwrap();
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    }

    #[tokio::test]
    async fn concurrent_close_waiters_all_settle_once_and_a_delete_upgrade_joins_them() {
        let entered = CancellationToken::new();
        let release = CancellationToken::new();
        let thread = AgentHost::start(
            "close-waiters".into(),
            DynModelSession::new(BlockingCloseModel {
                entered: entered.clone(),
                release: release.clone(),
            }),
        )
        .unwrap();
        let first = tokio::spawn({
            let thread = thread.clone();
            async move { thread.close().await }
        });
        entered.cancelled().await;

        // Both extra waiters are enqueued while the close machine is still parked, so they join
        // the same machine instead of racing its exit.
        let (second_reply, second) = oneshot::channel();
        thread
            .commands
            .send(UserCommand::Close(ClosePurpose::Preserve, second_reply).into())
            .unwrap();
        let (third_reply, third) = oneshot::channel();
        thread
            .commands
            .send(UserCommand::Close(ClosePurpose::Delete, third_reply).into())
            .unwrap();

        release.cancel();
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        third.await.unwrap().unwrap();
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    }

    #[tokio::test]
    async fn close_if_idle_and_a_concurrent_submit_cannot_both_win() {
        let thread = AgentHost::start_current("idle-close-race".into(), None).unwrap();
        let idle = tokio::spawn({
            let thread = thread.clone();
            async move { thread.close_if_idle().await }
        });
        let submitted = tokio::spawn({
            let thread = thread.clone();
            async move {
                thread
                    .submit_input(
                        ThreadInput {
                            id: "race-input".into(),
                            purpose: InputPurpose::Message,
                            payload: OpaquePayload::text("race"),
                            context: vec![ContextContent::Text {
                                text: "race".into(),
                            }],
                        },
                        None,
                    )
                    .await
            }
        });
        let idle = idle.await.unwrap();
        let submitted = submitted.await.unwrap();

        assert!(
            !(matches!(idle, Ok(true)) && submitted.is_ok()),
            "an admitted idle close and an accepted input must not both win"
        );
        if thread.snapshot().lifecycle != ThreadLifecycle::Closed {
            thread.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_closed_owner_exits_instead_of_spinning_and_returns_later_commands() {
        let thread = AgentHost::start_current("no-spin".into(), None).unwrap();
        let commands = thread.commands.clone();
        thread.close().await.unwrap();

        tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
            .await
            .expect("a closed Owner must return instead of spinning");

        // The queue is closed, so later commands come back to their sender untouched.
        let (reply, mut receipt) = oneshot::channel();
        let returned = commands
            .send(LoopEvent::RetryToolCleanup(reply).into())
            .unwrap_err();
        assert!(matches!(returned, OwnerCommand::Runtime(_)));
        assert!((&mut receipt).now_or_never().is_none());
    }

    #[derive(Debug, Default)]
    struct CountingTool {
        closes: Arc<AtomicUsize>,
    }

    struct CountingToolInstance(Arc<CountingTool>);

    impl Tool for CountingToolInstance {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
                ToolDefinition::text("counting", "Counts its own resource release")
                    .expect("valid definition")
            });
            &DEFINITION
        }

        async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::text("ok".into()))
        }

        async fn close(&self) -> Result<(), ToolError> {
            self.0.closes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn registered_tool_resources_are_released_exactly_once() {
        let probe = Arc::new(CountingTool::default());
        let instance = CountingToolInstance(Arc::clone(&probe));
        let registration =
            Registration::prepare("counting".into(), instance.definition().clone(), false).unwrap();
        let thread = AgentHost::start_current("release-once".into(), None).unwrap();
        thread
            .register_tools(vec![registration.attach(ToolHandle::new(instance))])
            .await
            .unwrap();

        thread.close().await.unwrap();
        assert_eq!(probe.closes.load(Ordering::SeqCst), 1);

        // A repeated close reports the closed queue and never releases the resources again.
        let _ = thread.close().await;
        assert_eq!(probe.closes.load(Ordering::SeqCst), 1);
    }

    /// What one queued command's receipt shows once its batch is gone.
    #[derive(Debug)]
    enum Settled {
        Applied,
        Rejected(ThreadError),
        /// The sender was dropped without an answer: exactly the leak the batch guard prevents.
        Disconnected,
        Pending,
    }

    /// Watches one receipt. Each observer is called once, so a second settlement cannot hide.
    type Observer = Box<dyn FnMut() -> Settled>;

    fn observer<T: 'static>(mut receipt: oneshot::Receiver<Result<T, ThreadError>>) -> Observer {
        // `try_recv` instead of polling: every poll of a `oneshot` spends the task's coop budget,
        // so a loop over a thousand receipts read `Pending` past the first 128.
        Box::new(move || match receipt.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => Settled::Pending,
            Ok(Ok(_)) => Settled::Applied,
            Ok(Err(error)) => Settled::Rejected(error),
            Err(oneshot::error::TryRecvError::Closed) => Settled::Disconnected,
        })
    }

    /// A command that carries its own position, so one receipt proves the FIFO order.
    fn plain(index: usize) -> (OwnerCommand, Observer) {
        let (reply, receipt) = oneshot::channel();
        let command: OwnerCommand = if index.is_multiple_of(2) {
            LoopEvent::ResumeStorage {
                generation: index as u64,
                reply,
            }
            .into()
        } else {
            UserCommand::BindWakeKey(format!("probe-{index}"), reply).into()
        };
        (command, observer(receipt))
    }

    /// The resource-bearing commands a host hands over with a transfer lease.
    enum TransferKind {
        Register,
        Retire,
        Bundle,
    }

    /// The sender-side lease production keeps until its receipt lands.
    struct Transfer {
        index: usize,
        batch: crate::tool::opaque::RegistrationBatch,
        probe: Arc<CountingTool>,
    }

    fn counting_registration() -> (Registration, Arc<CountingTool>) {
        let probe = Arc::new(CountingTool::default());
        let instance = CountingToolInstance(Arc::clone(&probe));
        let registration =
            Registration::prepare("counting".into(), instance.definition().clone(), false).unwrap();
        (registration.attach(ToolHandle::new(instance)), probe)
    }

    fn transfer_command(
        index: usize,
        kind: TransferKind,
        host: &AgentHost,
    ) -> (OwnerCommand, Observer, Transfer) {
        let (registration, probe) = counting_registration();
        let batch = crate::tool::opaque::RegistrationBatch::new(vec![registration]);
        let (command, watch): (OwnerCommand, Observer) = match kind {
            TransferKind::Register => {
                let (reply, receipt) = oneshot::channel();
                (
                    LoopEvent::RegisterTools(batch.clone(), reply).into(),
                    observer(receipt),
                )
            }
            TransferKind::Retire => {
                let (reply, receipt) = oneshot::channel();
                (
                    LoopEvent::RetireTools(batch.clone(), reply).into(),
                    observer(receipt),
                )
            }
            TransferKind::Bundle => {
                let (reply, receipt) = oneshot::channel();
                let bundle = RuntimeBundle {
                    base: host.runtime_bundle_base(&host.snapshot()),
                    desired: Arc::from("guard"),
                    model: None,
                    require_idle: false,
                    wait_for_model_before_input: false,
                    model_context_revision: None,
                    tools: None,
                    application: None,
                    is_current: Arc::new(|| true),
                };
                (
                    LoopEvent::InstallRuntimeBundle(Box::new(bundle), batch.clone(), reply).into(),
                    observer(receipt),
                )
            }
        };
        (
            command,
            watch,
            Transfer {
                index,
                batch,
                probe,
            },
        )
    }

    /// Stands in for the synchronous `apply_command`: it answers the command it was handed and
    /// takes what an applied transfer owns, exactly like an open owner.
    fn apply_queued(index: usize, command: OwnerCommand, installed: &mut Vec<Vec<Registration>>) {
        match command {
            OwnerCommand::Runtime(event) => match *event {
                LoopEvent::ResumeStorage { generation, reply } => {
                    assert_eq!(
                        generation, index as u64,
                        "the guard must hand commands out in FIFO order"
                    );
                    let _ = reply.send(Ok(()));
                }
                LoopEvent::RegisterTools(batch, reply) | LoopEvent::RetireTools(batch, reply) => {
                    installed.push(batch.take().expect("an applied transfer takes its tools"));
                    let _ = reply.send(Ok(()));
                }
                other => panic!("unexpected runtime command at {index}: {other:?}"),
            },
            OwnerCommand::User(command) => match *command {
                UserCommand::BindWakeKey(key, reply) => {
                    assert_eq!(
                        key,
                        format!("probe-{index}"),
                        "the guard must hand commands out in FIFO order"
                    );
                    let _ = reply.send(Ok(()));
                }
                other => panic!("unexpected host command at {index}: {other:?}"),
            },
        }
    }

    #[tokio::test]
    async fn an_aborted_batch_rejects_every_command_it_never_applied() {
        const COMMANDS: usize = 1000;
        const REGISTER: usize = 10;
        const RETIRE: usize = 400;
        const BUNDLE: usize = 900;

        for applied in [1_usize, COMMANDS / 2] {
            let host = AgentHost::start_current("batch-guard-abort".into(), None).unwrap();
            let (sender, mut inbox) = command_queue::new();
            let mut observers: Vec<Observer> = Vec::with_capacity(COMMANDS);
            let mut transfers: Vec<Transfer> = Vec::new();
            for index in 0..COMMANDS {
                let mut transfer = None;
                let (command, watch) = match index {
                    REGISTER => {
                        let (command, watch, owned) =
                            transfer_command(index, TransferKind::Register, &host);
                        transfer = Some(owned);
                        (command, watch)
                    }
                    RETIRE => {
                        let (command, watch, owned) =
                            transfer_command(index, TransferKind::Retire, &host);
                        transfer = Some(owned);
                        (command, watch)
                    }
                    BUNDLE => {
                        let (command, watch, owned) =
                            transfer_command(index, TransferKind::Bundle, &host);
                        transfer = Some(owned);
                        (command, watch)
                    }
                    _ => plain(index),
                };
                sender.send(command).expect("the fixture queue stays open");
                observers.push(watch);
                if let Some(owned) = transfer {
                    transfers.push(owned);
                }
            }

            let mut batch: Vec<OwnerCommand> = Vec::with_capacity(COMMANDS);
            inbox.take_all(&mut batch);
            assert_eq!(batch.len(), COMMANDS);
            let swapped_capacity = batch.capacity();

            let mut installed: Vec<Vec<Registration>> = Vec::new();
            {
                let mut guard = command_queue::CommandBatchGuard::new(&mut batch);
                for index in 0..applied {
                    let command = guard
                        .take_next()
                        .expect("the guard still holds the queued commands");
                    apply_queued(index, command, &mut installed);
                    // `run` awaits `consume_budget` right here, so an abort at this point leaves
                    // every later command to the guard's Drop.
                }
                // The next command is still the guard's duty: nothing settled it yet.
                assert!(
                    matches!((*observers[applied])(), Settled::Pending),
                    "an aborted Owner still owes the command after its applied prefix"
                );
            }
            assert!(
                batch.is_empty(),
                "the dropped guard handed the batch back without a command"
            );
            assert_eq!(
                batch.capacity(),
                swapped_capacity,
                "the loop must keep reusing the swapped buffer instead of reallocating"
            );

            // The guard settles receipts only: it takes no transfer lease and releases no tool.
            for transfer in &transfers {
                assert_eq!(
                    transfer.probe.closes.load(Ordering::SeqCst),
                    0,
                    "the guard must not release the tools of command {}",
                    transfer.index
                );
            }

            // Nothing is lost and nothing is settled twice: an applied command keeps its own
            // answer, and every unapplied one is refused with `Closed` instead of a disconnect.
            for (index, watch) in observers.iter_mut().enumerate() {
                let settled = (*watch)();
                if index < applied {
                    assert!(
                        matches!(settled, Settled::Applied),
                        "applied command {index} shows {settled:?}"
                    );
                } else {
                    assert!(
                        matches!(settled, Settled::Rejected(ThreadError::Closed)),
                        "unapplied command {index} must be refused with Closed, not {settled:?}"
                    );
                }
            }

            // The cleanup a refused transfer still owns on its own side.
            for transfer in &transfers {
                if transfer.index < applied {
                    assert!(
                        transfer.batch.take().is_none(),
                        "an applied transfer already handed its tools over"
                    );
                    continue;
                }
                let tools = transfer
                    .batch
                    .take()
                    .expect("a refused transfer keeps its tools for its own cleanup");
                assert!(
                    transfer.batch.take().is_none(),
                    "a RegistrationBatch hands its tools over exactly once"
                );
                crate::tool::opaque::close_rejected(tools)
                    .await
                    .expect("the refused candidate closes cleanly");
            }

            // The registry releases what an applied transfer installed, exactly once.
            for tools in installed {
                crate::tool::opaque::close_rejected(tools)
                    .await
                    .expect("the installed tools close cleanly");
            }
            for transfer in &transfers {
                assert_eq!(
                    transfer.probe.closes.load(Ordering::SeqCst),
                    1,
                    "command {} must release its tools exactly once",
                    transfer.index
                );
            }

            host.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_fully_applied_batch_is_recycled_without_rejecting_anything() {
        const COMMANDS: usize = 1000;
        let (sender, mut inbox) = command_queue::new();
        let mut observers: Vec<Observer> = Vec::with_capacity(COMMANDS);
        for index in 0..COMMANDS {
            let (command, watch) = plain(index);
            sender.send(command).expect("the fixture queue stays open");
            observers.push(watch);
        }

        let mut batch: Vec<OwnerCommand> = Vec::with_capacity(4096);
        inbox.take_all(&mut batch);
        let swapped_capacity = batch.capacity();
        let mut installed: Vec<Vec<Registration>> = Vec::new();
        {
            let mut guard = command_queue::CommandBatchGuard::new(&mut batch);
            for index in 0..COMMANDS {
                let command = guard
                    .take_next()
                    .expect("the guard holds every queued command");
                apply_queued(index, command, &mut installed);
            }
            assert!(
                guard.take_next().is_none(),
                "a fully applied batch owes nothing"
            );
        }
        assert!(batch.is_empty(), "the recycled buffer holds no command");
        assert_eq!(
            batch.capacity(),
            swapped_capacity,
            "the loop must keep reusing the swapped buffer instead of reallocating"
        );
        assert!(installed.is_empty(), "a plain command owns no resource");

        for (index, watch) in observers.iter_mut().enumerate() {
            let settled = (*watch)();
            assert!(
                matches!(settled, Settled::Applied),
                "command {index} must stay applied, not {settled:?}"
            );
        }
    }

    /// How many commands the test queues before it lets the Owner swap them all at once.
    const ABORT_PENDING: usize = 1000;
    /// The small group that only arrives after the Owner already swapped its batch.
    const ABORT_LATE: usize = 3;

    /// A light command with its own receipt, so one settlement proves whether the Owner applied it.
    fn light(index: usize) -> (OwnerCommand, Observer) {
        let (reply, receipt) = oneshot::channel();
        (
            UserCommand::BindWakeKey(format!("abort-{index}"), reply).into(),
            observer(receipt),
        )
    }

    /// A real host transfer: production `AgentHost` API, production cleanup task, and a probe on
    /// the tool's own release.
    struct HostTransfer {
        probe: Arc<CountingTool>,
        task: tokio::task::JoinHandle<Result<(), ThreadError>>,
    }

    fn runtime_bundle_with(host: &AgentHost, tool: Registration) -> RuntimeBundle {
        RuntimeBundle {
            base: host.runtime_bundle_base(&host.snapshot()),
            desired: Arc::from("abort"),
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

    fn spawn_transfer(host: &AgentHost, kind: TransferKind) -> HostTransfer {
        let (registration, probe) = counting_registration();
        let host = host.clone();
        let task = tokio::spawn(async move {
            match kind {
                TransferKind::Register => host.register_tools(vec![registration]).await,
                TransferKind::Retire => host.retire_tools(vec![registration]).await,
                TransferKind::Bundle => host
                    .apply_runtime_update(runtime_bundle_with(&host, registration))
                    .await
                    .map(|_| ()),
            }
        });
        HostTransfer { probe, task }
    }

    /// Waits until the shared buffer holds `expected` commands. It advances the runtime instead
    /// of guessing a duration, and the Owner stays parked at its own gate while it runs.
    async fn wait_for_pending(commands: &command_queue::CommandSender, expected: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while commands.pending_len() < expected {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the queued commands reach the shared buffer");
    }

    async fn settle_cleanup_tasks() {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }

    /// Interrupts the real Owner task while it still owns the rest of its own swapped batch.
    ///
    /// Every gate is a `Notify` barrier, never a sleep: the Owner parks before the swap until the
    /// whole backlog is queued, and parks again right after it applied `abort_after` commands.
    async fn abort_the_owner_mid_batch(abort_after: usize, drop_a_caller: bool) {
        let host = AgentHost::start_current("owner-abort".into(), None).unwrap();
        // Nothing yielded yet on this current-thread runtime, so both gates are installed before
        // the Owner task's first poll.
        host.commands.control().park_before_take();
        host.commands.control().park_after_apply(abort_after);

        // The applied prefix: light commands whose own receipts prove what the Owner really took.
        let mut batch: Vec<(usize, Observer)> = Vec::with_capacity(ABORT_PENDING);
        for index in 0..abort_after {
            let (command, watch) = light(index);
            host.commands
                .send(command)
                .expect("the fixture queue stays open");
            batch.push((index, watch));
        }

        // The suffix the Owner never reaches mixes plain commands with real host transfers. Every
        // transfer sits after the abort point, so no applied command owns a resource here.
        let mut transfers: Vec<HostTransfer> = Vec::new();
        let suffix_end = ABORT_PENDING - usize::from(drop_a_caller);
        for index in abort_after..suffix_end {
            match index - abort_after {
                1 => transfers.push(spawn_transfer(&host, TransferKind::Register)),
                2 => transfers.push(spawn_transfer(&host, TransferKind::Retire)),
                3 => transfers.push(spawn_transfer(&host, TransferKind::Bundle)),
                _ => {
                    let (command, watch) = light(index);
                    host.commands
                        .send(command)
                        .expect("the fixture queue stays open");
                    batch.push((index, watch));
                }
            }
        }

        // One transfer whose caller disappears after its own successful enqueue.
        let dropped_caller = if drop_a_caller {
            let (registration, probe) = counting_registration();
            let mut transfer = Box::pin(host.register_tools(vec![registration]));
            assert!(
                futures::poll!(&mut transfer).is_pending(),
                "a transfer waits for the receipt it does not have yet"
            );
            Some((probe, transfer))
        } else {
            None
        };

        wait_for_pending(&host.commands, ABORT_PENDING).await;
        assert_eq!(
            host.commands.pending_len(),
            ABORT_PENDING,
            "the parked Owner has not taken a single command yet"
        );
        let dropped_probe = dropped_caller.as_ref().map(|(probe, _)| Arc::clone(probe));
        drop(dropped_caller);

        host.commands.control().release_before_take();
        tokio::time::timeout(
            Duration::from_secs(10),
            host.commands.control().wait_after_apply_parked(),
        )
        .await
        .expect("the Owner parks right after its applied prefix");
        assert_eq!(
            host.commands.pending_len(),
            0,
            "the Owner really swapped the whole backlog out of the shared buffer"
        );
        if let Some(owed) = batch.iter().position(|(index, _)| *index >= abort_after) {
            let (_, watch) = &mut batch[owed];
            assert!(
                matches!((*watch)(), Settled::Pending),
                "the local batch still owes the command after the applied prefix"
            );
        }

        // A small group that only arrives after the swap: the closed inbox, not the local guard,
        // must refuse it.
        let mut late: Vec<Observer> = Vec::with_capacity(ABORT_LATE);
        for offset in 0..ABORT_LATE {
            let (command, watch) = light(ABORT_PENDING + offset);
            host.commands
                .send(command)
                .expect("the queue stays open while the Owner is parked");
            late.push(watch);
        }
        assert_eq!(
            host.commands.pending_len(),
            ABORT_LATE,
            "a command sent after the swap waits in the shared buffer"
        );

        host.commands.control().abort_owner();
        tokio::time::timeout(Duration::from_secs(10), host.commands.exited().cancelled())
            .await
            .expect("the interrupted Owner closes its inbox");

        // Production cleans up every refused transfer; the test never releases a tool itself.
        for transfer in &mut transfers {
            let result = tokio::time::timeout(Duration::from_secs(10), &mut transfer.task)
                .await
                .expect("every cleanup task finishes")
                .expect("no cleanup task panics");
            assert!(
                matches!(result, Err(ThreadError::Closed)),
                "a refused transfer reports the closed owner: {result:?}"
            );
        }
        if let Some(probe) = &dropped_probe {
            tokio::time::timeout(Duration::from_secs(10), async {
                while probe.closes.load(Ordering::SeqCst) == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("a transfer whose caller dropped still releases its tools");
        }
        settle_cleanup_tasks().await;

        // Nothing is lost and nothing is settled twice: the applied prefix keeps its own answer
        // and every unapplied command is refused with an explicit `Closed`.
        for (index, watch) in batch.iter_mut() {
            let settled = (*watch)();
            if *index < abort_after {
                assert!(
                    matches!(settled, Settled::Applied),
                    "applied command {index} shows {settled:?}"
                );
            } else {
                assert!(
                    matches!(settled, Settled::Rejected(ThreadError::Closed)),
                    "unapplied command {index} must be refused with Closed, not {settled:?}"
                );
            }
        }
        for (offset, watch) in late.iter_mut().enumerate() {
            let settled = (*watch)();
            assert!(
                matches!(settled, Settled::Rejected(ThreadError::Closed)),
                "late command {offset} must be refused by the closed inbox, not {settled:?}"
            );
        }

        for transfer in &transfers {
            assert_eq!(
                transfer.probe.closes.load(Ordering::SeqCst),
                1,
                "a refused transfer releases its tools exactly once"
            );
        }
        if let Some(probe) = &dropped_probe {
            assert_eq!(
                probe.closes.load(Ordering::SeqCst),
                1,
                "a transfer whose caller dropped releases its tools exactly once"
            );
        }

        // The queue is closed, so a later send comes back to its own sender untouched.
        let (reply, mut receipt) = oneshot::channel();
        let returned = host
            .commands
            .send(UserCommand::BindWakeKey("after-close".into(), reply).into())
            .expect_err("a closed queue refuses a new command");
        assert!(matches!(returned, OwnerCommand::User(_)));
        assert!((&mut receipt).now_or_never().is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_interrupted_owner_rejects_the_rest_of_its_batch_after_one_command() {
        tokio::time::timeout(Duration::from_secs(60), abort_the_owner_mid_batch(1, false))
            .await
            .expect("the interrupted Owner settles everything it owed");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_interrupted_owner_rejects_the_rest_of_its_batch_mid_batch() {
        tokio::time::timeout(
            Duration::from_secs(60),
            abort_the_owner_mid_batch(500, false),
        )
        .await
        .expect("the interrupted Owner settles everything it owed");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_interrupted_owner_still_cleans_up_a_transfer_whose_caller_dropped() {
        tokio::time::timeout(Duration::from_secs(60), abort_the_owner_mid_batch(1, true))
            .await
            .expect("the interrupted Owner settles everything it owed");
    }

    /// Interrupts the real Owner at the after-swap gate, before it applied a single command.
    ///
    /// The batch guard owns the whole swapped batch from the swap on, so an abort here must reject
    /// every command of that batch with an explicit `Closed` and release every transfer's tools
    /// exactly once, instead of leaving the receipts disconnected. The same gate without an abort
    /// must leave the loop healthy for the next round.
    async fn abort_the_owner_at_the_after_swap_gate() {
        let host = AgentHost::start_current("owner-abort-before-apply".into(), None).unwrap();
        // Nothing yielded yet on this current-thread runtime, so both gates are installed before
        // the Owner task's first poll.
        host.commands.control().park_before_take();
        host.commands.control().park_after_swap();

        // One swapped batch that mixes light commands with all three resource-bearing protocols.
        // No command here is ever applied, so none of them owns a resource when the abort lands.
        let mut batch: Vec<(usize, Observer)> = Vec::with_capacity(ABORT_PENDING);
        let mut transfers: Vec<HostTransfer> = Vec::with_capacity(3);
        for index in 0..ABORT_PENDING {
            match index {
                1 => transfers.push(spawn_transfer(&host, TransferKind::Register)),
                2 => transfers.push(spawn_transfer(&host, TransferKind::Retire)),
                3 => transfers.push(spawn_transfer(&host, TransferKind::Bundle)),
                _ => {
                    let (command, watch) = light(index);
                    host.commands
                        .send(command)
                        .expect("the fixture queue stays open");
                    batch.push((index, watch));
                }
            }
        }

        wait_for_pending(&host.commands, ABORT_PENDING).await;
        assert_eq!(
            host.commands.pending_len(),
            ABORT_PENDING,
            "the parked Owner has not taken a single command yet"
        );

        host.commands.control().release_before_take();
        tokio::time::timeout(
            Duration::from_secs(10),
            host.commands.control().wait_after_swap_parked(),
        )
        .await
        .expect("the Owner parks right after swapping the whole batch");
        assert_eq!(
            host.commands.pending_len(),
            0,
            "the Owner really swapped the whole backlog out of the shared buffer"
        );
        let swapped = host.commands.control().loop_stats();
        assert_eq!(swapped.swaps, 1, "the backlog took exactly one swap");
        assert_eq!(swapped.last_swap_len, ABORT_PENDING);
        assert_eq!(
            swapped.applied, 0,
            "the after-swap gate parks the Owner before its first applied command"
        );
        let (first_index, first_watch) = batch
            .first_mut()
            .expect("the swapped batch still holds the light commands");
        assert!(
            matches!((*first_watch)(), Settled::Pending),
            "the guard still owes the swapped batch, starting with command {first_index}"
        );

        // A small group that only arrives after the swap: the closed inbox, not the local guard,
        // must refuse it.
        let mut late: Vec<Observer> = Vec::with_capacity(ABORT_LATE);
        for offset in 0..ABORT_LATE {
            let (command, watch) = light(ABORT_PENDING + offset);
            host.commands
                .send(command)
                .expect("the queue stays open while the Owner is parked");
            late.push(watch);
        }
        assert_eq!(
            host.commands.pending_len(),
            ABORT_LATE,
            "a command sent after the swap waits in the shared buffer"
        );

        host.commands.control().abort_owner();
        tokio::time::timeout(Duration::from_secs(10), host.commands.exited().cancelled())
            .await
            .expect("the interrupted Owner closes its inbox");

        // Production cleans up every refused transfer; the test never releases a tool itself.
        for transfer in &mut transfers {
            let result = tokio::time::timeout(Duration::from_secs(10), &mut transfer.task)
                .await
                .expect("every cleanup task finishes")
                .expect("no cleanup task panics");
            assert!(
                matches!(result, Err(ThreadError::Closed)),
                "a refused transfer reports the closed owner: {result:?}"
            );
        }
        settle_cleanup_tasks().await;

        // Nothing is applied, nothing is lost and nothing is settled twice: the abort leaves the
        // whole swapped batch to the guard, which refuses every command with `Closed`.
        assert_eq!(
            host.commands.control().loop_stats().applied,
            0,
            "an abort before the first apply never applies a command"
        );
        for (index, watch) in batch.iter_mut() {
            let settled = (*watch)();
            assert!(
                matches!(settled, Settled::Rejected(ThreadError::Closed)),
                "swapped command {index} must be refused with Closed, not {settled:?}"
            );
        }
        for (offset, watch) in late.iter_mut().enumerate() {
            let settled = (*watch)();
            assert!(
                matches!(settled, Settled::Rejected(ThreadError::Closed)),
                "late command {offset} must be refused by the closed inbox, not {settled:?}"
            );
        }
        for transfer in &transfers {
            assert_eq!(
                transfer.probe.closes.load(Ordering::SeqCst),
                1,
                "a refused transfer releases its tools exactly once"
            );
        }

        // The queue is closed, so a later send comes back to its own sender untouched.
        let (reply, mut receipt) = oneshot::channel();
        let returned = host
            .commands
            .send(UserCommand::BindWakeKey("after-close".into(), reply).into())
            .expect_err("a closed queue refuses a new command");
        assert!(matches!(returned, OwnerCommand::User(_)));
        assert!((&mut receipt).now_or_never().is_none());

        // The same gate without an abort keeps the loop healthy: releasing it applies its batch,
        // and the following round still swaps and answers a fresh command.
        let control = AgentHost::start_current("owner-after-swap-release".into(), None).unwrap();
        control.commands.control().park_after_swap();
        let mut released = Vec::with_capacity(4);
        for index in 0..4 {
            let (reply, receipt) = oneshot::channel();
            control
                .commands
                .send(UserCommand::BindWakeKey(format!("released-{index}"), reply).into())
                .expect("the control queue stays open");
            released.push(receipt);
        }
        wait_for_pending(&control.commands, 4).await;
        tokio::time::timeout(
            Duration::from_secs(10),
            control.commands.control().wait_after_swap_parked(),
        )
        .await
        .expect("the control Owner parks right after its swap");
        control.commands.control().release_after_swap();
        for (index, receipt) in released.into_iter().enumerate() {
            let answer = tokio::time::timeout(Duration::from_secs(10), receipt)
                .await
                .expect("a released batch command is answered");
            assert!(
                matches!(answer, Ok(Ok(()))),
                "released command {index} must be applied exactly once: {answer:?}"
            );
        }
        let (reply, receipt) = oneshot::channel();
        control
            .commands
            .send(UserCommand::BindWakeKey("next-round".into(), reply).into())
            .expect("the control queue stays open for the next round");
        let answer = tokio::time::timeout(Duration::from_secs(10), receipt)
            .await
            .expect("the next round answers its own command");
        assert!(
            matches!(answer, Ok(Ok(()))),
            "the next round must apply its command: {answer:?}"
        );
        assert_eq!(
            control.commands.control().loop_stats().swaps,
            2,
            "the next round took its own swap"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_interrupted_owner_rejects_the_swapped_batch_before_any_command_is_applied() {
        tokio::time::timeout(
            Duration::from_secs(60),
            abort_the_owner_at_the_after_swap_gate(),
        )
        .await
        .expect("the interrupted Owner settles everything it owed");
    }

    /// One mixed lightweight command of the backlog diagnostics with its own receipt.
    ///
    /// `ResumeStorage` is a no-op while no storage recovery is pending; `BindWakeKey` cycles over
    /// 64 keys so the wake registry stays bounded even for a 100000-command backlog.
    fn diagnostic_command(
        index: usize,
    ) -> (OwnerCommand, oneshot::Receiver<Result<(), ThreadError>>) {
        let (reply, receipt) = oneshot::channel();
        let command: OwnerCommand = if index.is_multiple_of(2) {
            LoopEvent::ResumeStorage {
                generation: index as u64,
                reply,
            }
            .into()
        } else {
            UserCommand::BindWakeKey(format!("diag-{}", index % 64), reply).into()
        };
        (command, receipt)
    }

    fn diagnostic_command_body_bytes(command: &OwnerCommand) -> usize {
        match command {
            OwnerCommand::User(command) => match &**command {
                UserCommand::BindWakeKey(key, _) => key.len(),
                _ => 0,
            },
            OwnerCommand::Runtime(_) => 0,
        }
    }

    fn print_stage(stage: &str, count: usize, logical_bytes: usize, extra: &str) {
        println!(
            "report=owner_phase_accounting stage={stage} count={count} logical_body_bytes={logical_bytes} note=logical_payload_bytes_are_not_allocator_rss {extra}"
        );
    }

    struct StageRow {
        stage: &'static str,
        count: usize,
        logical_bytes: usize,
    }

    /// Snapshot-derived phase accounting. Bodies are counted once per stable identity; the
    /// lightweight fixture keeps no model history, so its ledgers hold identities only.
    fn snapshot_stage_rows(host: &AgentHost) -> Vec<StageRow> {
        let snapshot = host.snapshot();
        let mut input_ids = std::collections::HashSet::new();
        let mut input_bytes = 0_usize;
        let mut pending_inputs = 0_usize;
        for record in snapshot.inputs.iter() {
            if record.state == crate::thread::input::InputState::Pending {
                pending_inputs += 1;
            }
            if input_ids.insert(record.input.id.clone()) {
                input_bytes += record.input.payload.byte_len();
            }
        }
        let mut inbox_ids = std::collections::HashSet::new();
        let mut inbox_bytes = 0_usize;
        for record in snapshot.inbox.iter() {
            if inbox_ids.insert(record.message.id.clone()) {
                inbox_bytes += record.message.payload.byte_len();
            }
        }
        vec![
            StageRow {
                stage: "accepted_unconsumed_inputs",
                count: pending_inputs,
                logical_bytes: input_bytes,
            },
            StageRow {
                stage: "accepted_unconsumed_inbox",
                count: snapshot.inbox.len(),
                logical_bytes: inbox_bytes,
            },
            StageRow {
                stage: "wake_messages_unconsumed",
                count: usize::try_from(
                    snapshot
                        .wake_messages_through
                        .saturating_sub(snapshot.consumed_messages),
                )
                .unwrap_or(usize::MAX),
                logical_bytes: 0,
            },
            StageRow {
                stage: "running_tasks",
                count: snapshot.tasks.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "running_execution",
                count: usize::from(snapshot.execution.is_some()),
                logical_bytes: 0,
            },
            StageRow {
                stage: "running_turns",
                count: snapshot.turns.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "unfinished_attempts",
                count: snapshot.attempts.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "business_slots_permissions",
                count: snapshot.permissions.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "business_slots_extensions",
                count: snapshot.extensions.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "business_slots_interactions",
                count: snapshot.interactions.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "business_slots_runtime_facts",
                count: snapshot.runtime_facts.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "history_cache_live_calls",
                count: snapshot.live_calls.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "history_cache_attempt_ids",
                count: snapshot.attempt_ids.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "history_cache_terminal_inputs",
                count: snapshot.terminal_inputs.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "history_cache_consumed_message_identities",
                count: snapshot.consumed_message_identities.len(),
                logical_bytes: 0,
            },
            StageRow {
                stage: "history_cache_deliveries",
                count: snapshot.deliveries.len(),
                logical_bytes: 0,
            },
        ]
    }

    fn print_snapshot_stage_rows(host: &AgentHost, source: &str) {
        for row in snapshot_stage_rows(host) {
            print_stage(row.stage, row.count, row.logical_bytes, source);
        }
    }

    fn assert_idle_snapshot(host: &AgentHost) {
        let snapshot = host.snapshot();
        assert!(snapshot.inputs.is_empty(), "the fixture submits no inputs");
        assert!(
            snapshot.inbox.is_empty(),
            "the fixture submits no inbox messages"
        );
        assert!(
            snapshot.tasks.is_empty(),
            "the fixture starts no background tasks"
        );
        assert!(snapshot.turns.is_empty(), "the fixture runs no turns");
        assert!(
            snapshot.attempts.is_empty(),
            "the fixture runs no model attempts"
        );
        assert!(
            snapshot.execution.is_none(),
            "the fixture owns no execution"
        );
        assert!(
            snapshot.permissions.is_empty(),
            "the fixture holds no business permission slot"
        );
        assert_eq!(
            snapshot.wake_messages_through, snapshot.consumed_messages,
            "every accepted message is consumed"
        );
    }

    async fn owner_command_backlog_case(count: usize) {
        let host = AgentHost::start_current("owner-command-backlog".into(), None).unwrap();
        host.commands.control().park_before_take();
        host.commands.control().park_after_apply(count);

        let mut receipts = Vec::with_capacity(count);
        let mut logical_bytes = 0_usize;
        for index in 0..count {
            let (command, receipt) = diagnostic_command(index);
            logical_bytes += diagnostic_command_body_bytes(&command);
            host.commands
                .send(command)
                .expect("the backlog queue stays open while the Owner is parked");
            receipts.push(receipt);
        }
        let pending = host.commands.pending_buffer_stats();
        assert_eq!(
            pending.len, count,
            "the parked Owner takes nothing before the gate release"
        );
        assert_eq!(host.commands.pending_len(), count);
        print_stage(
            "unsent",
            0,
            logical_bytes,
            "all commands were constructed and sent synchronously before the release",
        );
        print_stage(
            "shared_pending",
            pending.len,
            logical_bytes,
            &format!(
                "capacity={} capacity_times_size_of_owner_command={} size_of_owner_command={}",
                pending.capacity,
                pending.owner_command_bytes(),
                std::mem::size_of::<OwnerCommand>()
            ),
        );
        print_stage(
            "pending_receipts",
            receipts.len(),
            0,
            "the test fixture holds every unsettled oneshot receiver",
        );
        print_snapshot_stage_rows(&host, "from_thread_snapshot_while_owner_parked");

        let release_at = Instant::now();
        host.commands.control().release_before_take();
        let last = receipts
            .pop()
            .expect("a non-empty backlog has a last receipt");
        let answer = tokio::time::timeout(Duration::from_secs(60), last)
            .await
            .expect("the Owner drains the whole backlog within the test timeout");
        match answer {
            Ok(Ok(())) => {}
            other => panic!("the last command must be applied exactly once: {other:?}"),
        }
        let recovery = release_at.elapsed();
        tokio::time::timeout(
            Duration::from_secs(30),
            host.commands.control().wait_after_apply_parked(),
        )
        .await
        .expect("the Owner parks right after applying the whole first batch");
        let stats = host.commands.control().loop_stats();
        assert_eq!(
            stats.swaps, 1,
            "one swap must cover the entire queued backlog"
        );
        assert_eq!(
            stats.last_swap_len, count,
            "the first batch must carry every queued command"
        );
        assert_eq!(stats.max_swap_len, count);
        assert_eq!(stats.applied, count);
        assert_eq!(
            host.commands.pending_len(),
            0,
            "the swap moved every command out of the shared buffer"
        );
        for (index, receipt) in receipts.iter_mut().enumerate() {
            match receipt.try_recv() {
                Ok(Ok(())) => {}
                other => panic!("command {index} must be answered exactly once: {other:?}"),
            }
        }
        println!(
            "report=owner_command_backlog commands={count} swaps={} first_batch={} max_swapped_capacity={} peak_shared_len={} peak_shared_capacity={} shared_capacity_bytes={} local_batch_capacity={} local_batch_capacity_bytes={} recovery_ms={:.3} size_of_owner_command={}",
            stats.swaps,
            stats.last_swap_len,
            stats.max_swapped_capacity,
            pending.len,
            pending.capacity,
            pending.owner_command_bytes(),
            stats.last_swapped_capacity,
            stats
                .last_swapped_capacity
                .saturating_mul(std::mem::size_of::<OwnerCommand>()),
            recovery.as_secs_f64() * 1000.0,
            std::mem::size_of::<OwnerCommand>()
        );
        print_stage(
            "swapped_applied_batch",
            stats.last_swap_len,
            logical_bytes,
            &format!(
                "local_batch_capacity={} local_batch_capacity_times_size_of_owner_command={}",
                stats.last_swapped_capacity,
                stats
                    .last_swapped_capacity
                    .saturating_mul(std::mem::size_of::<OwnerCommand>())
            ),
        );

        host.commands.control().release_after_apply();
        assert_idle_snapshot(&host);
        let keep = host.commands.clone();
        drop(host);
        tokio::time::timeout(Duration::from_secs(10), keep.exited().cancelled())
            .await
            .expect("the Owner exits after its handles are gone");
        assert_eq!(keep.pending_buffer_stats().capacity, 0);
    }

    #[test]
    #[ignore = "diagnostic report: run with --ignored --nocapture --test-threads=1"]
    fn owner_command_backlog_report() {
        for count in [10_000_usize, 100_000] {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a current-thread runtime for the backlog diagnostic");
            runtime.block_on(owner_command_backlog_case(count));
        }
    }

    async fn owner_buffer_accounting_case() {
        const BACKLOG: usize = 100_000;
        const SMALL_ROUNDS: usize = 10;
        const SMALL_BATCH: usize = 8;
        let host = AgentHost::start_current("owner-buffer-accounting".into(), None).unwrap();
        let control = host.commands.control();
        control.park_before_take();
        control.park_after_swap();
        control.park_after_apply(BACKLOG);

        // Stage 1: commands constructed but not yet sent.
        let mut unsent = Vec::with_capacity(BACKLOG);
        let mut logical_bytes = 0_usize;
        for index in 0..BACKLOG {
            let (command, receipt) = diagnostic_command(index);
            logical_bytes += diagnostic_command_body_bytes(&command);
            unsent.push((command, receipt));
        }
        print_stage(
            "unsent",
            unsent.len(),
            logical_bytes,
            &format!(
                "fixture_vec_capacity={} note_commands_are_boxed_and_receivers_are_held_by_the_fixture",
                unsent.capacity()
            ),
        );

        // Stage 2: the parked Owner leaves every command in the shared pending Vec.
        let mut receipts = Vec::with_capacity(BACKLOG);
        for (command, receipt) in unsent.drain(..) {
            host.commands
                .send(command)
                .expect("the backlog queue stays open while the Owner is parked");
            receipts.push(receipt);
        }
        let pending = host.commands.pending_buffer_stats();
        assert_eq!(pending.len, BACKLOG);
        assert_eq!(host.commands.pending_len(), BACKLOG);
        let pending_peak_capacity = pending.capacity;
        print_stage(
            "shared_pending",
            pending.len,
            logical_bytes,
            &format!(
                "capacity={} capacity_times_size_of_owner_command={} size_of_owner_command={}",
                pending.capacity,
                pending.owner_command_bytes(),
                std::mem::size_of::<OwnerCommand>()
            ),
        );
        print_stage(
            "pending_receipts",
            receipts.len(),
            0,
            "the test fixture holds every unsettled oneshot receiver",
        );
        print_snapshot_stage_rows(&host, "from_thread_snapshot_while_owner_parked");

        // Stage 3: release the pre-swap gate; the Owner swaps everything and parks before apply.
        let release_at = Instant::now();
        control.release_before_take();
        tokio::time::timeout(Duration::from_secs(30), control.wait_after_swap_parked())
            .await
            .expect("the Owner parks right after swapping the whole backlog");
        let swapped = control.loop_stats();
        assert_eq!(swapped.swaps, 1);
        assert_eq!(swapped.last_swap_len, BACKLOG);
        assert_eq!(swapped.max_swap_len, BACKLOG);
        assert_eq!(host.commands.pending_len(), 0);
        let pending_after_swap = host.commands.pending_buffer_stats();
        print_stage(
            "swapped_unprocessed_batch",
            swapped.last_swap_len,
            logical_bytes,
            &format!(
                "local_batch_capacity={} local_batch_capacity_times_size_of_owner_command={} shared_pending_capacity_after_swap={} shared_pending_capacity_bytes_after_swap={} release_to_swap_ms={:.3}",
                swapped.last_swapped_capacity,
                swapped
                    .last_swapped_capacity
                    .saturating_mul(std::mem::size_of::<OwnerCommand>()),
                pending_after_swap.capacity,
                pending_after_swap.owner_command_bytes(),
                release_at.elapsed().as_secs_f64() * 1000.0
            ),
        );

        // Stage 4: apply the backlog and verify every receipt exactly once.
        control.release_after_swap();
        let last = receipts.pop().expect("the backlog has a last receipt");
        let answer = tokio::time::timeout(Duration::from_secs(120), last)
            .await
            .expect("the Owner drains the backlog within the test timeout");
        match answer {
            Ok(Ok(())) => {}
            other => panic!("the last backlog command must be applied exactly once: {other:?}"),
        }
        let recovery = release_at.elapsed();
        tokio::time::timeout(Duration::from_secs(30), control.wait_after_apply_parked())
            .await
            .expect("the Owner parks after applying the whole backlog");
        let drained = control.loop_stats();
        assert_eq!(drained.applied, BACKLOG);
        for (index, receipt) in receipts.iter_mut().enumerate() {
            match receipt.try_recv() {
                Ok(Ok(())) => {}
                other => panic!("backlog command {index} must be answered exactly once: {other:?}"),
            }
        }
        control.release_after_apply();
        tokio::time::timeout(Duration::from_secs(10), async {
            while control.loop_stats().retained_batch_capacity < BACKLOG {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the local batch records its retained capacity after the backlog round");
        let after_backlog = control.loop_stats();
        assert_eq!(after_backlog.swaps, 1, "the backlog took exactly one swap");
        assert_eq!(host.commands.pending_len(), 0);
        print_stage(
            "drained",
            0,
            0,
            &format!(
                "max_local_batch_capacity={} retained_local_batch_capacity={} retained_local_batch_capacity_bytes={} shared_pending_capacity_after_drain={} shared_pending_capacity_bytes_after_drain={} recovery_ms={:.3}",
                after_backlog.max_swapped_capacity,
                after_backlog.retained_batch_capacity,
                after_backlog
                    .retained_batch_capacity
                    .saturating_mul(std::mem::size_of::<OwnerCommand>()),
                host.commands.pending_buffer_stats().capacity,
                host.commands.pending_buffer_stats().owner_command_bytes(),
                recovery.as_secs_f64() * 1000.0
            ),
        );
        print_stage(
            "pending_receipts",
            0,
            0,
            "every backlog receipt settled exactly once",
        );

        // Stage 5: ten alternating small rounds on the real Owner; round 0 carries the marked
        // user command and records the real Owner apply/reconcile/advance phase timestamps.
        let mut small_rounds = Vec::with_capacity(SMALL_ROUNDS);
        for round in 0..SMALL_ROUNDS {
            if round == 0 {
                control.install_marker_prefix("marker-");
                control.enable_phase_probe();
            }
            control.park_after_swap();
            let mut round_receipts = Vec::with_capacity(SMALL_BATCH);
            let mut marker = None;
            for offset in 0..SMALL_BATCH {
                if round == 0 && offset == 0 {
                    let (reply, receipt) = oneshot::channel();
                    let command: OwnerCommand =
                        UserCommand::BindWakeKey("marker-0".into(), reply).into();
                    let tq = Instant::now();
                    host.commands
                        .send(command)
                        .expect("the marked command is queued while the Owner is idle");
                    let ts = Instant::now();
                    marker = Some((receipt, tq, ts));
                    continue;
                }
                let index = round * SMALL_BATCH + offset;
                let (command, receipt) = diagnostic_command(index);
                host.commands
                    .send(command)
                    .expect("the small round commands are queued synchronously");
                round_receipts.push(receipt);
            }
            tokio::time::timeout(Duration::from_secs(10), control.wait_after_swap_parked())
                .await
                .expect("the Owner swaps the small batch and parks before apply");
            let swapped = control.loop_stats();
            let shared = host.commands.pending_buffer_stats();
            assert_eq!(shared.len, 0, "the swap leaves the shared buffer empty");
            assert_eq!(swapped.last_swap_len, SMALL_BATCH);
            small_rounds.push((swapped.last_swapped_capacity, shared.capacity));
            println!(
                "report=owner_buffer_round round={round} swapped_len={} local_batch_capacity={} local_batch_capacity_bytes={} shared_pending_capacity={} shared_pending_capacity_bytes={}",
                swapped.last_swap_len,
                swapped.last_swapped_capacity,
                swapped
                    .last_swapped_capacity
                    .saturating_mul(std::mem::size_of::<OwnerCommand>()),
                shared.capacity,
                shared.owner_command_bytes()
            );
            control.release_after_swap();
            if let Some((receipt, tq, ts)) = marker {
                let answer = tokio::time::timeout(Duration::from_secs(10), receipt)
                    .await
                    .expect("the marked command is answered within the test timeout");
                let t1 = Instant::now();
                match answer {
                    Ok(Ok(())) => {}
                    other => panic!("the marked command must be answered once: {other:?}"),
                }
                let ta = control
                    .marked_apply_at()
                    .expect("the real Owner records when the marked command reached apply");
                println!(
                    "report=owner_phase_marker source=real_owner tq_to_ts_us={:.3} tq_to_ta_us={:.3} ts_before_ta={} ta_to_t1_us={:.3} tq_to_t1_us={:.3}",
                    ts.saturating_duration_since(tq).as_secs_f64() * 1_000_000.0,
                    ta.saturating_duration_since(tq).as_secs_f64() * 1_000_000.0,
                    ts < ta,
                    t1.saturating_duration_since(ta).as_secs_f64() * 1_000_000.0,
                    t1.saturating_duration_since(tq).as_secs_f64() * 1_000_000.0
                );
            }
            for receipt in round_receipts {
                let answer = tokio::time::timeout(Duration::from_secs(10), receipt)
                    .await
                    .expect("a small round command is answered within the test timeout");
                match answer {
                    Ok(Ok(())) => {}
                    other => panic!("a small round command must be answered once: {other:?}"),
                }
            }
            if round == 0 {
                control.disable_phase_probe();
                let phases = control.phase_stats();
                println!(
                    "report=owner_phase_probe source=real_owner_loop swap_count={} swap_total_us={:.3} swap_max_us={:.3} apply_count={} apply_total_us={:.3} apply_max_us={:.3} reconcile_count={} reconcile_total_us={:.3} reconcile_max_us={:.3} advance_count={} advance_total_us={:.3} advance_max_us={:.3}",
                    phases.swap.count,
                    phases.swap.total.as_secs_f64() * 1_000_000.0,
                    phases.swap.max.as_secs_f64() * 1_000_000.0,
                    phases.apply.count,
                    phases.apply.total.as_secs_f64() * 1_000_000.0,
                    phases.apply.max.as_secs_f64() * 1_000_000.0,
                    phases.reconcile.count,
                    phases.reconcile.total.as_secs_f64() * 1_000_000.0,
                    phases.reconcile.max.as_secs_f64() * 1_000_000.0,
                    phases.advance.count,
                    phases.advance.total.as_secs_f64() * 1_000_000.0,
                    phases.advance.max.as_secs_f64() * 1_000_000.0
                );
            }
        }
        assert_eq!(small_rounds.len(), SMALL_ROUNDS);
        let peak_local = small_rounds
            .iter()
            .map(|(local, _)| *local)
            .max()
            .unwrap_or(0);
        let peak_shared = small_rounds
            .iter()
            .map(|(_, shared)| *shared)
            .max()
            .unwrap_or(0);
        let final_local = small_rounds.last().map(|(local, _)| *local).unwrap_or(0);
        let final_shared = small_rounds.last().map(|(_, shared)| *shared).unwrap_or(0);
        assert_eq!(host.commands.pending_len(), 0, "every small round drained");
        // Let the Owner finish the last round and record its retained capacity, so the values
        // below are the settled result of the ten rounds.
        let expected_retained = small_rounds.last().map(|(local, _)| *local).unwrap_or(0);
        tokio::time::timeout(Duration::from_secs(10), async {
            while control.loop_stats().retained_batch_capacity != expected_retained {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the Owner finishes the last small round and records its retained capacity");
        print_stage(
            "buffer_summary",
            SMALL_ROUNDS,
            logical_bytes,
            &format!(
                "backlog_commands={BACKLOG} peak_shared_pending_len={} peak_shared_pending_capacity={} peak_local_batch_capacity={} final_shared_pending_capacity={} final_local_batch_capacity={} size_of_owner_command={}",
                BACKLOG,
                pending_peak_capacity,
                peak_local.max(peak_shared),
                final_shared,
                final_local,
                std::mem::size_of::<OwnerCommand>()
            ),
        );
        print_stage(
            "pending_receipts",
            0,
            0,
            "every small round receipt and the marked command settled exactly once",
        );
        assert_idle_snapshot(&host);
        print_snapshot_stage_rows(&host, "from_thread_snapshot_after_small_rounds");

        // Stage 6: keep a strong sender and end the Owner; the shared capacity and the local
        // batch must be released even though the strong sender stays alive.
        let keep = host.commands.clone();
        let before_close = host.commands.pending_buffer_stats();
        let before_close_stats = control.loop_stats();
        drop(host);
        tokio::time::timeout(Duration::from_secs(10), keep.exited().cancelled())
            .await
            .expect("the Owner exits after its handles are gone");
        let closed_pending = keep.pending_buffer_stats();
        let closed_stats = keep.control().loop_stats();
        assert_eq!(closed_pending.len, 0);
        assert_eq!(
            closed_pending.capacity, 0,
            "the retained shared pending buffer must be released on close even with a live sender"
        );
        assert!(
            closed_stats.batch_drops >= 1,
            "the owner-local batch must be dropped with its task"
        );
        assert_eq!(
            closed_stats.retained_batch_capacity, before_close_stats.retained_batch_capacity,
            "the retained local batch capacity was recorded before the task dropped"
        );
        print_stage(
            "shared_pending_after_close",
            closed_pending.len,
            0,
            &format!(
                "capacity_before_close={} retained_capacity_before_close_bytes={} capacity_after_close={} capacity_bytes_after_close={}",
                before_close.capacity,
                before_close.owner_command_bytes(),
                closed_pending.capacity,
                closed_pending.owner_command_bytes()
            ),
        );
        print_stage(
            "local_batch_after_close",
            closed_stats.batch_drops,
            0,
            &format!(
                "local_batch_drops={} retained_local_batch_capacity_before_drop={} note_drop_probe_runs_when_the_owner_future_drops_its_batch",
                closed_stats.batch_drops, before_close_stats.retained_batch_capacity
            ),
        );
        print_stage(
            "pending_receipts_after_close",
            0,
            0,
            "all receipts were consumed and no command remained in either buffer",
        );
        print_stage(
            "running_tasks_after_close",
            0,
            0,
            "this fixture starts no model, tool or background task",
        );
    }

    #[test]
    #[ignore = "diagnostic report: run with --ignored --nocapture --test-threads=1"]
    fn owner_buffer_accounting_report() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a current-thread runtime for the buffer accounting diagnostic");
        runtime.block_on(owner_buffer_accounting_case());
    }
}

#[cfg(test)]
mod snapshot_report_tests {
    use super::*;
    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    const SNAPSHOT_WARMUP: usize = 10;
    const SNAPSHOT_REPEATS: usize = 100;
    const SNAPSHOT_WORKERS: usize = 2;
    /// Diagnostic rounds run with the production depth probe switched on.
    const SNAPSHOT_DIAGNOSTIC_ROUNDS: usize = 5;
    const SNAPSHOT_PREFILL_TOTALS: [usize; 5] = [0, 1, 50, 1000, 10_000];
    const SNAPSHOT_BARRIER_PAIRS: [(usize, usize); 4] = [(1, 1), (1, 50), (50, 1), (50, 50)];
    const SNAPSHOT_SUSTAINED_PRODUCERS: usize = 2;
    const SNAPSHOT_SUSTAINED_TOTAL: usize = 4_000;
    /// The marked command whose enqueue-to-receipt time the sustained group reports.
    const SNAPSHOT_MARKED_SEQUENCE: usize = SNAPSHOT_SUSTAINED_TOTAL / 2;

    type SnapshotReceipt = oneshot::Receiver<Result<(), ThreadError>>;

    /// One lightweight business command: both inner protocols, one `()` answer each.
    fn snapshot_command(sequence: usize, force_user: bool) -> (OwnerCommand, SnapshotReceipt) {
        let (reply, receipt) = oneshot::channel();
        let command: OwnerCommand = if sequence.is_multiple_of(2) && !force_user {
            LoopEvent::ResumeStorage {
                generation: sequence as u64,
                reply,
            }
            .into()
        } else {
            UserCommand::BindWakeKey(format!("s-{sequence}"), reply).into()
        };
        (command, receipt)
    }

    /// Stands in for the synchronous `Owner::apply_command`: it answers the command it was handed
    /// and reports the sequence that command carries.
    fn snapshot_apply(command: OwnerCommand) -> u64 {
        match command {
            OwnerCommand::User(command) => match *command {
                UserCommand::BindWakeKey(key, reply) => {
                    let _ = reply.send(Ok(()));
                    key.strip_prefix("s-")
                        .and_then(|value| value.parse::<u64>().ok())
                        .expect("a snapshot key carries its own sequence")
                }
                other => panic!("unexpected user command: {other:?}"),
            },
            OwnerCommand::Runtime(event) => match *event {
                LoopEvent::ResumeStorage { generation, reply } => {
                    let _ = reply.send(Ok(()));
                    generation
                }
                other => panic!("unexpected runtime event: {other:?}"),
            },
        }
    }

    fn settle_snapshot_receipts(receipts: &mut [SnapshotReceipt]) {
        for receipt in receipts.iter_mut() {
            // `try_recv` instead of polling: every poll of a `oneshot` spends the task's coop
            // budget, so a long report round would read unsent answers as still pending.
            match receipt.try_recv() {
                Ok(Ok(())) => {}
                other => panic!("every command must be answered exactly once: {other:?}"),
            }
        }
    }

    /// Reads the sequence a snapshot command carries without consuming it, so the marked
    /// command's apply start is observable.
    fn snapshot_id(command: &OwnerCommand) -> u64 {
        match command {
            OwnerCommand::User(command) => match &**command {
                UserCommand::BindWakeKey(key, _) => key
                    .strip_prefix("s-")
                    .and_then(|value| value.parse::<u64>().ok())
                    .expect("a snapshot key carries its own sequence"),
                other => panic!("unexpected user command: {other:?}"),
            },
            OwnerCommand::Runtime(event) => match &**event {
                LoopEvent::ResumeStorage { generation, .. } => *generation,
                other => panic!("unexpected runtime event: {other:?}"),
            },
        }
    }

    struct SnapshotState {
        seen: Vec<bool>,
        processed: usize,
        rounds: usize,
        marked: Option<u64>,
        apply_at: Option<Instant>,
        replied_at: Option<Instant>,
        last_round_start: Option<Instant>,
        max_advance_interval: Duration,
        max_batch_depth: usize,
    }

    impl SnapshotState {
        fn new(total: usize, marked: Option<u64>) -> Self {
            Self {
                seen: vec![false; total],
                processed: 0,
                rounds: 0,
                marked,
                apply_at: None,
                replied_at: None,
                last_round_start: None,
                max_advance_interval: Duration::ZERO,
                max_batch_depth: 0,
            }
        }

        fn record(&mut self, id: u64) {
            let index = usize::try_from(id).expect("a snapshot id fits a usize");
            assert!(index < self.seen.len(), "command {id} was never queued");
            assert!(!self.seen[index], "command {id} was processed twice");
            self.seen[index] = true;
            self.processed += 1;
            if self.marked == Some(id) {
                // The simulated apply sent the reply before returning; this is the reply instant.
                self.replied_at = Some(Instant::now());
            }
        }
    }

    /// One Owner round: swap the whole shared buffer, apply every command of the batch through the
    /// production batch guard and hand the buffer back for the next round.
    fn owner_round(
        inbox: &mut command_queue::CommandInbox,
        batch: &mut Vec<OwnerCommand>,
        state: &mut SnapshotState,
    ) -> (Duration, usize) {
        let started = Instant::now();
        if let Some(previous) = state.last_round_start {
            state.max_advance_interval = state
                .max_advance_interval
                .max(started.saturating_duration_since(previous));
        }
        state.last_round_start = Some(started);
        inbox.take_all(batch);
        let taken = batch.len();
        state.max_batch_depth = state.max_batch_depth.max(taken);
        {
            let mut guard = command_queue::CommandBatchGuard::new(batch);
            while let Some(command) = guard.take_next() {
                let id = snapshot_id(&command);
                if state.marked == Some(id) {
                    state.apply_at = Some(Instant::now());
                }
                let applied = snapshot_apply(command);
                assert_eq!(applied, id, "the snapshot command carries its own id");
                state.record(applied);
            }
        }
        state.rounds += 1;
        (started.elapsed(), taken)
    }

    struct PrefillOutcome {
        batch: Duration,
        taken: usize,
        rounds: usize,
        capacity: usize,
        shared_pending_capacity: usize,
        shared_pending_bytes: usize,
        retained_batch_bytes: usize,
    }

    /// Queues the whole backlog while the Owner is not running, then times one Owner round from
    /// entering `take_all` until every command of the batch is processed.
    fn prefill_round(total: usize) -> PrefillOutcome {
        let (sender, mut inbox) = command_queue::new();
        let mut receipts = Vec::with_capacity(total);
        for sequence in 0..total {
            let (command, receipt) = snapshot_command(sequence, false);
            sender.send(command).expect("the report queue stays open");
            receipts.push(receipt);
        }
        assert_eq!(
            inbox.pending_len(),
            total,
            "a prefilled backlog is still unprocessed work"
        );
        let pending_stats = sender.pending_buffer_stats();
        assert_eq!(pending_stats.len, total);

        let mut state = SnapshotState::new(total, None);
        let mut batch: Vec<OwnerCommand> = Vec::new();
        let (duration, taken) = owner_round(&mut inbox, &mut batch, &mut state);
        assert_eq!(taken, total, "the first batch must cover the whole backlog");
        assert_eq!(
            state.processed, total,
            "every prefilled command is processed"
        );
        assert_eq!(
            state.rounds, 1,
            "the original prefix drains in one Owner round"
        );
        assert_eq!(
            inbox.pending_len(),
            0,
            "the first batch leaves nothing behind"
        );
        assert!(
            state.seen.iter().all(|seen| *seen),
            "no command may be lost"
        );
        settle_snapshot_receipts(&mut receipts);
        PrefillOutcome {
            batch: duration,
            taken,
            rounds: state.rounds,
            capacity: batch.capacity(),
            shared_pending_capacity: pending_stats.capacity,
            shared_pending_bytes: pending_stats.owner_command_bytes(),
            retained_batch_bytes: batch
                .capacity()
                .saturating_mul(std::mem::size_of::<OwnerCommand>()),
        }
    }

    struct BarrierOutcome {
        first_batch: Duration,
        b_in_first_batch: usize,
        second_batch: Duration,
        rounds: usize,
    }

    /// Group A is queued before the swap; an explicit barrier releases group B only after the
    /// consumer swapped, so the first batch may only hold group A.
    fn barrier_round(a: usize, b: usize) -> BarrierOutcome {
        let (sender, mut inbox) = command_queue::new();
        let mut receipts = Vec::with_capacity(a + b);
        for sequence in 0..a {
            let (command, receipt) = snapshot_command(sequence, false);
            sender.send(command).expect("the report queue stays open");
            receipts.push(receipt);
        }

        let (release, release_receipt) = std::sync::mpsc::channel::<()>();
        let (appended, appended_receipt) = std::sync::mpsc::channel::<Vec<SnapshotReceipt>>();
        let producer = {
            let sender = sender.clone();
            std::thread::spawn(move || {
                release_receipt
                    .recv()
                    .expect("the barrier releases group B");
                let mut group_b = Vec::with_capacity(b);
                for offset in 0..b {
                    let (command, receipt) = snapshot_command(a + offset, false);
                    sender.send(command).expect("the report queue stays open");
                    group_b.push(receipt);
                }
                appended
                    .send(group_b)
                    .expect("the barrier reports the append");
            })
        };

        let mut state = SnapshotState::new(a + b, None);
        let mut batch: Vec<OwnerCommand> = Vec::new();
        let started = Instant::now();
        inbox.take_all(&mut batch);
        let swapped = batch.len();
        release
            .send(())
            .expect("the barrier is released after the swap");
        let group_b = appended_receipt
            .recv()
            .expect("group B is queued after the swap");
        receipts.extend(group_b);

        let mut b_in_first_batch = 0_usize;
        {
            let mut guard = command_queue::CommandBatchGuard::new(&mut batch);
            while let Some(command) = guard.take_next() {
                let id = snapshot_apply(command);
                if usize::try_from(id).expect("a snapshot id fits a usize") >= a {
                    b_in_first_batch += 1;
                }
                state.record(id);
            }
        }
        state.rounds += 1;
        let first_batch = started.elapsed();

        assert_eq!(swapped, a, "the swapped batch holds group A only");
        assert_eq!(
            b_in_first_batch, 0,
            "group B must not join the batch that was already swapped"
        );
        assert_eq!(
            state.processed, a,
            "only group A is applied in the first round"
        );

        // Only an advance may take group B.
        let (second_batch, second_taken) = owner_round(&mut inbox, &mut batch, &mut state);
        assert_eq!(second_taken, b, "the advance takes group B");
        assert_eq!(
            state.processed,
            a + b,
            "both groups are processed exactly once"
        );
        assert_eq!(
            state.rounds, 2,
            "the original prefix needs two Owner rounds"
        );
        assert_eq!(inbox.pending_len(), 0, "the advance leaves nothing behind");
        assert!(
            state.seen.iter().all(|seen| *seen),
            "no command may be lost"
        );
        producer.join().expect("the barrier producer never panics");
        settle_snapshot_receipts(&mut receipts);
        BarrierOutcome {
            first_batch,
            b_in_first_batch,
            second_batch,
            rounds: state.rounds,
        }
    }

    struct SnapshotMarked {
        send: Duration,
        enqueue_to_apply: Duration,
        apply_to_reply: Duration,
        tq_to_reply: Duration,
        ts_before_ta: bool,
    }

    struct SustainedOutcome {
        batch_hist: command_queue::LatencyHistogram,
        interval_hist: command_queue::LatencyHistogram,
        marked: Option<SnapshotMarked>,
        sent: usize,
        processed: usize,
        drained: bool,
        rounds: usize,
        wall: Duration,
        peak_depth: Option<usize>,
        peak_capacity: usize,
        max_batch_depth: usize,
        max_advance_interval: Duration,
    }

    /// Independent producers keep topping the queue up while the Owner drains it on the real
    /// clock. One marked user command carries a receipt, so its enqueue-to-answer time shows how
    /// long a command waits behind the backlog.
    async fn sustained_round(diagnostic: bool) -> SustainedOutcome {
        let (sender, mut inbox) = command_queue::new();
        let mark_stamp = Arc::new(Mutex::new(None::<(Instant, Instant)>));
        let ready = Arc::new(std::sync::Barrier::new(SNAPSHOT_SUSTAINED_PRODUCERS + 1));
        let start_barrier = Arc::new(std::sync::Barrier::new(SNAPSHOT_SUSTAINED_PRODUCERS + 1));
        let handles = (0..SNAPSHOT_SUSTAINED_PRODUCERS)
            .map(|producer| {
                let sender = sender.clone();
                let mark_stamp = Arc::clone(&mark_stamp);
                let ready = Arc::clone(&ready);
                let start_barrier = Arc::clone(&start_barrier);
                std::thread::spawn(move || {
                    ready.wait();
                    start_barrier.wait();
                    let mut receipts = Vec::new();
                    let mut sequence = producer;
                    while sequence < SNAPSHOT_SUSTAINED_TOTAL {
                        let marked = sequence == SNAPSHOT_MARKED_SEQUENCE;
                        let (command, receipt) = snapshot_command(sequence, marked);
                        if marked {
                            let tq = Instant::now();
                            sender.send(command).expect("the report queue stays open");
                            let ts = Instant::now();
                            *mark_stamp
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Some((tq, ts));
                        } else {
                            sender.send(command).expect("the report queue stays open");
                        }
                        receipts.push(receipt);
                        sequence += SNAPSHOT_SUSTAINED_PRODUCERS;
                    }
                    receipts
                })
            })
            .collect::<Vec<_>>();
        // Thread startup stays outside T0: producers park on `ready` first, then one barrier
        // releases them together.
        ready.wait();
        let started = Instant::now();
        start_barrier.wait();

        let mut state = SnapshotState::new(
            SNAPSHOT_SUSTAINED_TOTAL,
            Some(SNAPSHOT_MARKED_SEQUENCE as u64),
        );
        let mut batch: Vec<OwnerCommand> = Vec::new();
        let mut batch_hist = command_queue::LatencyHistogram::default();
        let mut interval_hist = command_queue::LatencyHistogram::default();
        let mut peak_depth = 0_usize;
        let mut peak_capacity = 0_usize;
        let mut last_advance: Option<Instant> = None;
        while state.processed < SNAPSHOT_SUSTAINED_TOTAL {
            inbox.wait_ready().await;
            let now = Instant::now();
            if let Some(previous) = last_advance {
                interval_hist.record(now.saturating_duration_since(previous));
            }
            last_advance = Some(now);
            if diagnostic {
                // The production depth probe is trace-gated; only a diagnostic round pays for it.
                peak_depth = peak_depth.max(inbox.pending_len());
            }
            let (duration, taken) = owner_round(&mut inbox, &mut batch, &mut state);
            assert!(
                taken > 0,
                "a waiting round always takes at least one command"
            );
            batch_hist.record(duration);
            peak_capacity = peak_capacity.max(batch.capacity());
        }
        let wall = started.elapsed();

        let mut sent = 0_usize;
        let mut receipts = Vec::with_capacity(SNAPSHOT_SUSTAINED_TOTAL);
        for handle in handles {
            let mut producer_receipts = handle.join().expect("a producer never panics");
            sent += producer_receipts.len();
            receipts.append(&mut producer_receipts);
        }
        assert_eq!(
            sent, SNAPSHOT_SUSTAINED_TOTAL,
            "every producer sent its share"
        );
        assert_eq!(
            state.processed, SNAPSHOT_SUSTAINED_TOTAL,
            "every sent command was processed"
        );
        let drained = inbox.pending_len() == 0;
        assert!(drained, "the sustained round must drain the queue");
        assert!(
            state.seen.iter().all(|seen| *seen),
            "no command may be lost"
        );
        settle_snapshot_receipts(&mut receipts);

        let stamp = mark_stamp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let marked = match (stamp, state.apply_at, state.replied_at) {
            (Some((tq, ts)), Some(ta), Some(t1)) => Some(SnapshotMarked {
                send: ts.saturating_duration_since(tq),
                enqueue_to_apply: ta.saturating_duration_since(tq),
                apply_to_reply: t1.saturating_duration_since(ta),
                tq_to_reply: t1.saturating_duration_since(tq),
                ts_before_ta: ts < ta,
            }),
            _ => None,
        };
        SustainedOutcome {
            batch_hist,
            interval_hist,
            marked,
            sent,
            processed: state.processed,
            drained,
            rounds: state.rounds,
            wall,
            peak_depth: diagnostic.then_some(peak_depth),
            peak_capacity,
            max_batch_depth: state.max_batch_depth,
            max_advance_interval: state.max_advance_interval,
        }
    }

    /// Nearest-rank percentiles of one bounded per-round sample set, in microseconds.
    fn snapshot_summarize(samples: &mut [Duration]) -> (usize, f64, f64, f64, f64) {
        if samples.is_empty() {
            return (0, f64::NAN, f64::NAN, f64::NAN, f64::NAN);
        }
        samples.sort_unstable();
        let last = samples.len() - 1;
        let pick = |percent: f64| {
            let rank = (last as f64 * percent).round() as usize;
            samples[rank.min(last)].as_secs_f64() * 1_000_000.0
        };
        (
            samples.len(),
            pick(0.50),
            pick(0.95),
            pick(0.99),
            samples[last].as_secs_f64() * 1_000_000.0,
        )
    }

    fn print_snapshot_row(group: &str, metric: &str, samples: &mut [Duration], extra: &str) {
        let (count, p50, p95, p99, max) = snapshot_summarize(samples);
        println!(
            "group={group} metric={metric} count={count} p50_us={p50:.3} p95_us={p95:.3} p99_us={p99:.3} max_us={max:.3}{extra}"
        );
    }

    fn print_snapshot_hist_row(
        group: &str,
        metric: &str,
        hist: &command_queue::LatencyHistogram,
        extra: &str,
    ) {
        match hist.summary() {
            Some(summary) => println!(
                "group={group} metric={metric} count={} p50_us={:.3} p95_us={:.3} p99_us={:.3} max_us={:.3} mean_us={:.3}{extra}",
                summary.count,
                summary.p50_ns as f64 / 1000.0,
                summary.p95_ns as f64 / 1000.0,
                summary.p99_ns as f64 / 1000.0,
                summary.max_ns as f64 / 1000.0,
                summary.mean_ns as f64 / 1000.0,
            ),
            None => println!(
                "group={group} metric={metric} count=0 p50_us=N/A p95_us=N/A p99_us=N/A max_us=N/A mean_us=N/A{extra}"
            ),
        }
    }

    async fn owner_snapshot_report_async() {
        println!(
            "report=owner_snapshot warmup={SNAPSHOT_WARMUP} repeats={SNAPSHOT_REPEATS} workers={SNAPSHOT_WORKERS} prefill_totals={SNAPSHOT_PREFILL_TOTALS:?} barrier_pairs={SNAPSHOT_BARRIER_PAIRS:?} sustained_producers={SNAPSHOT_SUSTAINED_PRODUCERS} sustained_total={SNAPSHOT_SUSTAINED_TOTAL} marked_sequence={SNAPSHOT_MARKED_SEQUENCE} trace=off_in_timing_rounds depth_probe=diagnostic_rounds_only"
        );

        // 1. Static backlog: how much of it one Owner round covers, and what that round costs.
        for total in SNAPSHOT_PREFILL_TOTALS {
            let mut samples = Vec::with_capacity(SNAPSHOT_REPEATS);
            let mut last = None;
            for round in 0..(SNAPSHOT_WARMUP + SNAPSHOT_REPEATS) {
                let outcome = prefill_round(total);
                if round < SNAPSHOT_WARMUP {
                    continue;
                }
                samples.push(outcome.batch);
                last = Some(outcome);
            }
            let outcome = last.expect("the formal rounds ran");
            let ratio = if total == 0 {
                "N/A".to_owned()
            } else {
                format!("{:.3}", outcome.taken as f64 / total as f64)
            };
            let throughput = if outcome.batch.is_zero() {
                f64::NAN
            } else {
                total as f64 / outcome.batch.as_secs_f64()
            };
            print_snapshot_row(
                &format!("prefill total={total}"),
                "batch",
                &mut samples,
                &format!(
                    " first_batch_ratio={ratio} taken={} owner_rounds={} swapped_batch_capacity={} swapped_batch_capacity_bytes={} shared_pending_capacity={} shared_pending_capacity_bytes={} cmds_per_s={throughput:.0}",
                    outcome.taken,
                    outcome.rounds,
                    outcome.capacity,
                    outcome.retained_batch_bytes,
                    outcome.shared_pending_capacity,
                    outcome.shared_pending_bytes
                ),
            );
        }

        // 2. Explicit barrier: group B only exists after the swap, so it belongs to the advance.
        for (a, b) in SNAPSHOT_BARRIER_PAIRS {
            let mut first = Vec::with_capacity(SNAPSHOT_REPEATS);
            let mut second = Vec::with_capacity(SNAPSHOT_REPEATS);
            let mut last = None;
            for round in 0..(SNAPSHOT_WARMUP + SNAPSHOT_REPEATS) {
                let outcome = barrier_round(a, b);
                if round < SNAPSHOT_WARMUP {
                    continue;
                }
                first.push(outcome.first_batch);
                second.push(outcome.second_batch);
                last = Some(outcome);
            }
            let outcome = last.expect("the formal rounds ran");
            print_snapshot_row(
                &format!("barrier a={a} b={b}"),
                "first_batch",
                &mut first,
                &format!(
                    " b_in_first_batch={} owner_rounds={}",
                    outcome.b_in_first_batch, outcome.rounds
                ),
            );
            print_snapshot_row(
                &format!("barrier a={a} b={b}"),
                "second_batch",
                &mut second,
                "",
            );
        }

        // 3. Sustained load: independent producers top the queue up while the Owner drains it.
        let mut batch_hist = command_queue::LatencyHistogram::default();
        let mut interval_hist = command_queue::LatencyHistogram::default();
        let mut marker_send = command_queue::LatencyHistogram::default();
        let mut marker_enqueue = command_queue::LatencyHistogram::default();
        let mut marker_apply = command_queue::LatencyHistogram::default();
        let mut marker_tq_reply = command_queue::LatencyHistogram::default();
        let mut marker_samples = 0_usize;
        let mut marker_ts_before_ta = 0_usize;
        let mut wall = Duration::ZERO;
        let mut commands = 0_usize;
        let mut rounds = 0_usize;
        let mut sent = 0_usize;
        let mut processed = 0_usize;
        let mut drained = true;
        let mut peak_capacity = 0_usize;
        let mut max_batch_depth = 0_usize;
        let mut max_advance_interval = Duration::ZERO;
        for round in 0..(SNAPSHOT_WARMUP + SNAPSHOT_REPEATS) {
            let outcome = sustained_round(false).await;
            if round < SNAPSHOT_WARMUP {
                continue;
            }
            batch_hist.merge(&outcome.batch_hist);
            interval_hist.merge(&outcome.interval_hist);
            if let Some(marked) = outcome.marked {
                marker_send.record(marked.send);
                marker_enqueue.record(marked.enqueue_to_apply);
                marker_apply.record(marked.apply_to_reply);
                marker_tq_reply.record(marked.tq_to_reply);
                marker_samples += 1;
                if marked.ts_before_ta {
                    marker_ts_before_ta += 1;
                }
            }
            wall += outcome.wall;
            commands += outcome.processed;
            rounds += outcome.rounds;
            sent += outcome.sent;
            processed += outcome.processed;
            drained = drained && outcome.drained;
            peak_capacity = peak_capacity.max(outcome.peak_capacity);
            max_batch_depth = max_batch_depth.max(outcome.max_batch_depth);
            max_advance_interval = max_advance_interval.max(outcome.max_advance_interval);
        }
        let throughput = if wall.is_zero() {
            f64::NAN
        } else {
            commands as f64 / wall.as_secs_f64()
        };
        print_snapshot_hist_row(
            "sustained",
            "batch_duration",
            &batch_hist,
            &format!(" cmds_per_s={throughput:.0}"),
        );
        print_snapshot_hist_row(
            "sustained",
            "advance_interval",
            &interval_hist,
            &format!(
                " max_advance_interval_us={:.3}",
                max_advance_interval.as_secs_f64() * 1_000_000.0
            ),
        );
        print_snapshot_hist_row(
            "sustained",
            "marked_send_ts_minus_tq",
            &marker_send,
            " marked=user_command_with_receipt",
        );
        print_snapshot_hist_row(
            "sustained",
            "marked_enqueue_to_apply_ta_minus_tq",
            &marker_enqueue,
            "",
        );
        print_snapshot_hist_row(
            "sustained",
            "marked_apply_to_reply_t1_minus_ta",
            &marker_apply,
            "",
        );
        print_snapshot_hist_row(
            "sustained",
            "marked_tq_to_reply",
            &marker_tq_reply,
            &format!(
                " marked_samples={marker_samples} ts_before_ta_count={marker_ts_before_ta} note=Ta_can_precede_Ts"
            ),
        );
        println!(
            "group=sustained metric=accounting runs={SNAPSHOT_REPEATS} sent={sent} processed={processed} drained={drained} owner_rounds_per_run={:.2} peak_swapped_batch_capacity={peak_capacity} max_batch_depth={max_batch_depth} max_advance_interval_us={:.3} shared_buffer_capacity=N/A reason=private_to_command_queue",
            rounds as f64 / SNAPSHOT_REPEATS as f64,
            max_advance_interval.as_secs_f64() * 1_000_000.0
        );

        // 4. Diagnostic rounds: the trace-gated depth probe is switched on.
        for round in 0..SNAPSHOT_DIAGNOSTIC_ROUNDS {
            let outcome = sustained_round(true).await;
            println!(
                "group=sustained_diagnostic round={round} metric=depth peak_pending_depth={} peak_swapped_batch_capacity={} max_batch_depth={} max_advance_interval_us={:.3} owner_rounds={} sent={} processed={} drained={}",
                outcome.peak_depth.unwrap_or(0),
                outcome.peak_capacity,
                outcome.max_batch_depth,
                outcome.max_advance_interval.as_secs_f64() * 1_000_000.0,
                outcome.rounds,
                outcome.sent,
                outcome.processed,
                outcome.drained
            );
        }
    }

    #[test]
    #[ignore = "performance report: run with --ignored --nocapture --test-threads=1"]
    fn owner_snapshot_report() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(SNAPSHOT_WORKERS)
            .enable_all()
            .build()
            .expect("a multi-thread runtime for the snapshot report");
        runtime.block_on(owner_snapshot_report_async());
    }
}
