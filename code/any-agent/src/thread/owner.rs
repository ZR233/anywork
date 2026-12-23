//! Private serial execution and atomic publication.
use super::*;
use crate::thread::events::CoreLiveEvent;

mod commands;
mod events;
mod publication;

#[cfg(test)]
mod close_tests;
#[cfg(test)]
mod command_loop_tests;
#[cfg(test)]
mod snapshot_report_tests;

impl Owner {
    pub(super) async fn run(
        mut self,
        commands: command_queue::CommandInbox,
        handles_gone: CancellationToken,
    ) {
        let mut io = self.open_owner_io(commands, handles_gone);
        loop {
            self.settle_ready_primary();
            self.accept_command_batch(&mut io).await;
            self.reconcile_ready_events(&mut io);
            self.maybe_preempt_sampling();
            match self.advance_execution(&io) {
                AdvanceOutcome::Continue => continue,
                AdvanceOutcome::Yield => tokio::task::yield_now().await,
                AdvanceOutcome::Wait => self.wait_for_event(&mut io).await,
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
            #[cfg(test)]
            _batch_probe: commands.batch_probe(),
            commands,
            batch: Vec::new(),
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

    fn advance_execution(&mut self, io: &OwnerIo) -> AdvanceOutcome {
        #[cfg(test)]
        let advance_started = io.commands.phase_start(command_queue::OwnerPhase::Advance);
        let outcome = self.schedule_work(io);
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

    fn schedule_work(&mut self, io: &OwnerIo) -> AdvanceOutcome {
        if self.active.is_some() {
            return match self.advance_agent_loop() {
                super::execution::RunAdvance::Continue => AdvanceOutcome::Continue,
                super::execution::RunAdvance::Yield => AdvanceOutcome::Yield,
                super::execution::RunAdvance::Wait => AdvanceOutcome::Wait,
            };
        }
        if self.primary.is_some() {
            return AdvanceOutcome::Wait;
        }
        match self.advance_idle() {
            Ok(true) if self.active.is_some() => AdvanceOutcome::Continue,
            Ok(true) => AdvanceOutcome::Yield,
            Ok(false) if self.can_exit(io) => AdvanceOutcome::OwnerClosed,
            Ok(false) => AdvanceOutcome::Wait,
            Err(error) => {
                self.fail_owner_work(error);
                AdvanceOutcome::Continue
            }
        }
    }

    fn advance_idle(&mut self) -> Result<bool, ThreadError> {
        let stop_settled = self.continuation_ready();
        self.settle_drain_waiters();
        if self.lifecycle.is_closing() {
            return self.advance_close();
        }

        self.install_ready_bundle();
        if self.driver_mode.is_external() || !stop_settled {
            return Ok(false);
        }
        self.start_immediate_work()
    }

    fn can_exit(&self, io: &OwnerIo) -> bool {
        use super::execution::LifecycleControl;
        if self.primary.is_some() {
            return false;
        }
        match &self.lifecycle {
            LifecycleControl::Open => !io.handles_alive,
            LifecycleControl::Closing(machine) => !io.handles_alive && machine.paused_on_error,
            LifecycleControl::Closed => !io.handles_alive || self.final_current.borrow().is_some(),
        }
    }
}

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

struct OwnerIo {
    // Keep both queue allocations across rounds, including idle rounds.
    batch: Vec<OwnerCommand>,
    #[cfg(test)]
    _batch_probe: command_queue::BatchDropProbe,
    commands: command_queue::CommandInbox,
    handles_gone: CancellationToken,
    wake_sleep: std::pin::Pin<Box<tokio::time::Sleep>>,
    wake_sleep_deadline: Option<tokio::time::Instant>,
    signal_updates: Option<watch::Receiver<history_sink::StorageSignal>>,
    wake_updates: watch::Receiver<u64>,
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
    pub(super) pending_events: std::cell::RefCell<crate::thread::events::PendingEvents>,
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
        self.publish_run_activity();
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
            self.publish_run_activity();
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
            self.publish_run_activity();
        }
    }

    fn publish_run_activity(&mut self) {
        self.pending_events
            .get_mut()
            .live
            .push(CoreLiveEvent::RunActivity {
                execution: self.state.execution.clone(),
            });
        self.publish_snapshot();
    }

    pub(super) fn note_execution_waiting(&mut self) {
        if self.state.model_execution.take().is_some() {
            self.publish_snapshot();
        }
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
                    .push(CoreLiveEvent::ExecutionEnded {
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
}
