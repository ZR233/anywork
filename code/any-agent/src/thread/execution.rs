//! Execution decisions belong to the owner; futures own only the concrete I/O they perform.
use super::model_step::{StepSeed, StepWork};
use super::owner::OwnerIo;
use super::tool_admission::{AdmissionWatch, ToolStartError, reserve_exact};
use super::*;
use crate::tool::WakePolicy;
use futures::future::BoxFuture;
use std::future::Future;

pub(super) struct PrimaryWork {
    pub(super) future: BoxFuture<'static, PrimaryCompletion>,
    pub(super) model_available: bool,
}
impl PrimaryWork {
    pub(super) fn new(
        model_available: bool,
        future: impl Future<Output = PrimaryCompletion> + Send + 'static,
    ) -> Self {
        Self {
            future: Box::pin(future),
            model_available,
        }
    }
}

pub(super) enum PrimaryCompletion {
    Preparation(context_preparation::PreparationCompletion),
    PreparedModel {
        model: DynModelSession,
        step: StepWork,
        result: Result<crate::model::PreparedModelCall, ModelError>,
    },
    Model {
        model: DynModelSession,
        step: StepWork,
        exit: crate::model::ModelCallExit,
    },
    DispatchSaved(Result<(), ThreadError>),
    InlineTool(super::tool_execution::ToolExecutionCompletion),
    ExecutionsJoined(
        crate::tool::task::ExecutionTasks<super::tool_execution::ToolExecutionCompletion>,
    ),
    OwnedResourcesReleased,
    ClosedModel {
        model: DynModelSession,
        result: Result<(), ModelError>,
    },
    ClosedTools {
        tools: crate::tool::opaque::ToolManager,
        result: Result<(), crate::tool::opaque::ToolError>,
    },
}

pub(super) enum RunReply {
    Driver,
    Turn(oneshot::Sender<Result<TurnCompletion, ThreadError>>),
    Step(oneshot::Sender<Result<ModelStepOutput, ThreadError>>),
    Current(oneshot::Sender<Result<TurnCompletion, current::CurrentError>>),
    Compact(oneshot::Sender<Result<ContextSnapshot, ThreadError>>),
}

impl RunReply {
    pub(super) fn reject(self, error: ThreadError) {
        match self {
            Self::Driver => (),
            Self::Turn(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Step(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Current(reply) => {
                let _ = reply.send(Err(current::CurrentError::Owner(Arc::new(error))));
            }
            Self::Compact(reply) => {
                let _ = reply.send(Err(error));
            }
        }
    }
}

#[derive(Default)]
struct DispatchSummary {
    immediate_wake: bool,
    end_turn: bool,
}

pub(super) struct InlineOutcome {
    pub(super) wake: WakePolicy,
    pub(super) end_turn: bool,
}

enum JoinResult {
    Continue,
    Finished,
}

pub(super) struct ActiveRun {
    pub(super) input: TurnInput,
    pub(super) primary_input_id: Option<String>,
    pub(super) turn_cancel: CancellationToken,
    pub(super) waiting_for_runtime: Option<u64>,
    pub(super) current_step_inputs: Vec<String>,
    pub(super) deferred_receipt: Option<(u64, WakeTicket)>,
    pub(super) reply: RunReply,
    pub(super) fault: Option<ThreadError>,
    sdk_retry_of: Option<String>,
    pub(super) started: tokio::time::Instant,
    pub(super) steps: u32,
    pub(super) attempt_seq: u32,
    pub(super) next_attempt: Option<String>,
    pub(super) recovery_used: bool,
    pub(super) review_report_committed: bool,
    review_report_reminded: bool,
    pub(super) operation_id: Option<String>,
    pub(super) start_stops: u64,
    pub(super) restored: bool,
    pub(super) recovery_context: Option<ContextRecord>,
    // Own the cancellation installation until all primary work really returns.
    pub(super) _cancellation: cancellation::ActiveExecution,
}

impl ActiveRun {
    pub(super) fn is_turn_cancelled(&self, closing: bool) -> bool {
        closing || self.turn_cancel.is_cancelled()
    }
}

pub(super) enum LifecycleControl {
    Open,
    Closing(CloseMachine),
    Closed,
}

impl LifecycleControl {
    pub(super) fn is_closing(&self) -> bool {
        matches!(self, Self::Closing(_))
    }

    pub(super) fn is_closed(&self) -> bool {
        matches!(self, Self::Closed)
    }
}

pub(super) struct CloseMachine {
    pub(super) purpose: owner::ClosePurpose,
    pub(super) waiters: Vec<oneshot::Sender<Result<(), ThreadError>>>,
    pub(super) stage: CloseStage,
    pub(super) paused_on_error: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CloseStage {
    DrainExecution,
    JoinTasks,
    CloseModel,
    CloseTools,
    Flush,
    Finish,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum StopScope {
    Turn,
    Shutdown { deleting: bool },
}

fn clone_close_error(error: &ThreadError) -> ThreadError {
    match error {
        ThreadError::CurrentPaused => ThreadError::CurrentPaused,
        ThreadError::CurrentResume(inner) => ThreadError::CurrentResume(inner.clone()),
        ThreadError::InputRequiresIdle => ThreadError::InputRequiresIdle,
        ThreadError::TurnAdmissionHeld => ThreadError::TurnAdmissionHeld,
        ThreadError::InputInUse => ThreadError::InputInUse,
        ThreadError::InvalidControlInput => ThreadError::InvalidControlInput,
        ThreadError::StaleContinuation => ThreadError::StaleContinuation,
        ThreadError::InputConsumed => ThreadError::InputConsumed,
        ThreadError::ModelUnavailable => ThreadError::ModelUnavailable,
        ThreadError::MissingNativeControls => ThreadError::MissingNativeControls,
        ThreadError::RequiredReviewReportMissing => ThreadError::RequiredReviewReportMissing,
        ThreadError::ToolPermissionRevoked => ThreadError::ToolPermissionRevoked,
        ThreadError::TaskAccessDenied => ThreadError::TaskAccessDenied,
        ThreadError::TaskAccessExpired => ThreadError::TaskAccessExpired,
        ThreadError::TaskSelfWait => ThreadError::TaskSelfWait,
        ThreadError::InvalidWaitTimeout => ThreadError::InvalidWaitTimeout,
        ThreadError::InvalidExecutionMode => ThreadError::InvalidExecutionMode,
        ThreadError::InvalidToolArguments(error) => {
            ThreadError::InvalidToolArguments(error.clone())
        }
        ThreadError::ProcessAdmission(error) => ThreadError::ProcessAdmission(error.clone()),
        ThreadError::ProcessDomainMismatch => ThreadError::ProcessDomainMismatch,
        ThreadError::TaskNotAvailable => ThreadError::TaskNotAvailable,
        ThreadError::TaskTimedOut => ThreadError::TaskTimedOut,
        ThreadError::TaskInterrupted => ThreadError::TaskInterrupted,
        ThreadError::Closed => ThreadError::Closed,
        ThreadError::Cancelled => ThreadError::Cancelled,
        ThreadError::InvalidIdentity => ThreadError::InvalidIdentity,
        ThreadError::ExtensionConflict {
            id,
            expected,
            actual,
        } => ThreadError::ExtensionConflict {
            id: id.clone(),
            expected: *expected,
            actual: *actual,
        },
        ThreadError::StaleRuntimeBundle => ThreadError::StaleRuntimeBundle,
        ThreadError::RuntimeInstallation(inner) => ThreadError::RuntimeInstallation(inner.clone()),
        ThreadError::InvalidOutput => ThreadError::InvalidOutput,
        ThreadError::InvalidToolExecutionMetadata => ThreadError::InvalidToolExecutionMetadata,
        ThreadError::TaskNotFound { task_id } => ThreadError::TaskNotFound {
            task_id: task_id.clone(),
        },
        ThreadError::RevisionExhausted => ThreadError::RevisionExhausted,
        ThreadError::ContextConflict { expected, actual } => ThreadError::ContextConflict {
            expected: *expected,
            actual: *actual,
        },
        ThreadError::InvalidContext => ThreadError::InvalidContext,
        ThreadError::Storage(inner) => ThreadError::Storage(inner.clone()),
        ThreadError::StoragePressure => ThreadError::StoragePressure,
        ThreadError::StaleStorageRecovery {
            requested,
            recorded,
        } => ThreadError::StaleStorageRecovery {
            requested: *requested,
            recorded: *recorded,
        },
        ThreadError::StorageRecoveryPending { durable, required } => {
            ThreadError::StorageRecoveryPending {
                durable: *durable,
                required: *required,
            }
        }
        ThreadError::StorageRecoveryUnverified { generation } => {
            ThreadError::StorageRecoveryUnverified {
                generation: *generation,
            }
        }
        ThreadError::UnknownCapacity => ThreadError::UnknownCapacity,
        ThreadError::ContextCapacity { estimate, limit } => ThreadError::ContextCapacity {
            estimate: *estimate,
            limit: *limit,
        },
        ThreadError::MissingCall => ThreadError::MissingCall,
        ThreadError::PendingTools => ThreadError::PendingTools,
        ThreadError::PendingInteraction => ThreadError::PendingInteraction,
        ThreadError::Tool(inner) => ThreadError::Tool(inner.clone()),
        ThreadError::Model(inner) => ThreadError::Model(inner.clone()),
        ThreadError::ModelRepair { primary, repair } => ThreadError::ModelRepair {
            primary: primary.clone(),
            repair: repair.clone(),
        },
        other => ThreadError::Storage(Arc::new(cold::ColdStoreError {
            source: Box::new(std::io::Error::other(other.to_string())),
        })),
    }
}

fn reply_close_waiters(
    mut waiters: Vec<oneshot::Sender<Result<(), ThreadError>>>,
    result: Result<(), ThreadError>,
) {
    match result {
        Ok(()) => {
            for reply in waiters {
                let _ = reply.send(Ok(()));
            }
        }
        Err(error) => {
            let Some(last) = waiters.pop() else {
                tracing::error!(%error, "abandoned owner shutdown failed");
                return;
            };
            for reply in waiters {
                let _ = reply.send(Err(clone_close_error(&error)));
            }
            let _ = last.send(Err(error));
        }
    }
}

pub(super) enum MaintenanceCompletion {
    RuntimeModelOpened {
        generation: u64,
        result: Result<DynModelSession, ThreadError>,
    },
    RetiredRuntimeModel {
        model: DynModelSession,
        result: Result<(), ModelError>,
    },
    RetireAuxiliaryModel(String),
    ProcessFrameReady {
        save: current::ProcessObservationSave,
        guard: tokio::sync::OwnedRwLockReadGuard<bool>,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    },
    ProcessObservationCallback {
        save: current::ProcessObservationSave,
        result: Result<(), Arc<cold::ColdStoreError>>,
    },
    OutputRetry(cold::OutputRetryCompletion),
}

impl Owner {
    pub(super) fn finish_maintenance(&mut self, completion: MaintenanceCompletion) {
        match completion {
            MaintenanceCompletion::RuntimeModelOpened { generation, result } => {
                self.finish_runtime_model_open(generation, result);
            }
            MaintenanceCompletion::RetiredRuntimeModel { model, result } => {
                self.finish_retired_runtime_model(model, result);
            }
            MaintenanceCompletion::OutputRetry(completion) => self.finish_output_retry(completion),
            MaintenanceCompletion::RetireAuxiliaryModel(attempt) => {
                self.auxiliary_model_calls.remove(&attempt);
            }
            MaintenanceCompletion::ProcessFrameReady { save, guard, reply } => {
                self.seal_process_observation(&save, Some(guard), reply);
            }
            MaintenanceCompletion::ProcessObservationCallback { save, result } => {
                self.finish_process_observation_callback(&save, result);
            }
        }
    }

    pub(super) fn start_flush(&mut self, reply: oneshot::Sender<Result<(), ThreadError>>) {
        let result = self.check_flush_health().and_then(|health| match health {
            cold::FlushHealth::Ready => Ok(()),
            cold::FlushHealth::DeletionSealed => Err(ThreadError::Closed),
        });
        self.publish_snapshot();
        let _ = reply.send(result);
    }

    pub(super) fn fail_owner_work(&mut self, error: ThreadError) {
        if let Some(run) = self.active.as_mut() {
            run.fault.get_or_insert(error);
            run.turn_cancel.cancel();
        } else if let LifecycleControl::Closing(machine) = &mut self.lifecycle {
            machine.paused_on_error = true;
            let waiters = std::mem::take(&mut machine.waiters);
            self.publish_snapshot();
            reply_close_waiters(waiters, Err(error));
        } else {
            self.driver.fail(Arc::new(error));
            self.pause_execution();
        }
    }

    pub(super) fn apply_execution_stop(&mut self, scope: StopScope) -> Result<bool, ThreadError> {
        match scope {
            StopScope::Turn => {
                self.pause_execution();
                let target_turn = self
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
                if let Some(turn_id) = &target_turn {
                    self.stopping_turn = Some(turn_id.clone());
                    self.cancel_turn_tasks(turn_id)?;
                }
                self.note_execution_phase(ExecutionPhase::Stopping);
                let interrupted = self.interrupt.interrupt();
                self.publish_snapshot();
                Ok(interrupted)
            }
            StopScope::Shutdown { deleting } => {
                self.revoke_stopped_followup(ContinuationNotExecuted::Closed)?;
                if deleting {
                    self.interrupt.begin_delete();
                } else {
                    self.interrupt.begin_close();
                }
                self.cancel_auxiliary_model_calls();
                self.reject_pending_bundle(ThreadError::Closed);
                self.retry_retired_runtime_models();
                if !deleting {
                    self.form_host_shutdown();
                }
                self.executions.stop_admission();
                for id in self.executions.keys() {
                    let _ = self.cancel_task(&id);
                }
                self.note_execution_phase(ExecutionPhase::Stopping);
                Ok(true)
            }
        }
    }

    pub(super) fn request_drain_execution(
        &mut self,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    ) {
        if self.lifecycle.is_closed() {
            let _ = reply.send(Err(ThreadError::Closed));
            return;
        }
        let _ = self.apply_execution_stop(StopScope::Turn);
        if self.active.is_none() && self.state.execution.is_none() {
            let _ = reply.send(Ok(()));
        } else {
            self.drain_waiters.push(reply);
        }
    }

    pub(super) fn cancel_execution(&mut self, expected: &str) -> Result<bool, ThreadError> {
        let execution = self
            .state
            .execution
            .as_ref()
            .filter(|execution| execution.id == expected)
            .ok_or(ThreadError::InvalidIdentity)?;
        let Some(run) = self.active.as_ref() else {
            return Ok(false);
        };
        if execution.phase == ExecutionPhase::Stopping || run.turn_cancel.is_cancelled() {
            return Ok(false);
        }
        let turn_id = run.input.turn_id.clone();
        self.note_execution_phase(ExecutionPhase::Stopping);
        self.cancel_active_turn(&turn_id)
    }

    pub(super) fn cancel_active_turn(&mut self, turn_id: &str) -> Result<bool, ThreadError> {
        let Some(run) = self
            .active
            .as_ref()
            .filter(|run| run.input.turn_id == turn_id)
        else {
            return Ok(false);
        };
        self.stopping_turn = Some(turn_id.to_owned());
        run.turn_cancel.cancel();
        let result = self.cancel_turn_tasks(turn_id);
        self.publish_snapshot();
        result.map(|()| true)
    }

    pub(super) fn settle_drain_waiters(&mut self) {
        if self.active.is_some() || self.state.execution.is_some() {
            return;
        }
        for reply in std::mem::take(&mut self.drain_waiters) {
            let _ = reply.send(Ok(()));
        }
    }

    pub(super) fn schedule_step(
        &mut self,
        input: StepInput,
        retry_of: Option<String>,
        reply: RunReply,
    ) {
        if let Err(error) = self.validate_step_identity(&input) {
            reply.reject(error);
            return;
        }
        let turn = TurnInput {
            turn_id: input.turn_id.clone(),
            attempt_prefix: input.attempt_id.clone(),
            content: Vec::new(),
            max_model_steps: ModelStepLimit::Limited(std::num::NonZeroU32::new(1).unwrap()),
            cancellation: input.cancellation.clone(),
        };
        if let Err((error, reply)) = self.start_run(turn, reply, None) {
            reply.reject(error);
            return;
        }
        let run = self.active.as_mut().unwrap();
        run.next_attempt = Some(input.attempt_id);
        run.input.content = input.content;
        run.sdk_retry_of = retry_of;
    }

    pub(super) fn schedule_retry(
        &mut self,
        source: String,
        attempt: String,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<ModelStepOutput, ThreadError>>,
    ) {
        let valid = self
            .state
            .attempts
            .last()
            .filter(|a| a.attempt_id == source);
        let Some(previous) = valid else {
            let _ = reply.send(Err(ThreadError::InvalidIdentity));
            return;
        };
        if !matches!(
            previous.status,
            AttemptStatus::Failed | AttemptStatus::Cancelled
        ) || previous.input_revision != self.state.context.revision
        {
            let _ = reply.send(Err(ThreadError::InvalidContext));
            return;
        }
        if !self
            .retry_plan
            .as_ref()
            .is_some_and(|(id, plan)| id == &source && plan.retry_compatible(&self.tools.freeze()))
        {
            let _ = reply.send(Err(ThreadError::InvalidContext));
            return;
        }
        self.schedule_step(
            StepInput {
                turn_id: previous.turn_id.clone(),
                attempt_id: attempt,
                content: Vec::new(),
                cancellation,
            },
            Some(source),
            RunReply::Step(reply),
        );
    }

    pub(super) fn schedule_compaction(
        &mut self,
        revision: u64,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<ContextSnapshot, ThreadError>>,
    ) {
        let validation = self.ensure_idle().and_then(|()| {
            if revision == self.state.context.revision {
                Ok(())
            } else {
                Err(ThreadError::ContextConflict {
                    expected: revision,
                    actual: self.state.context.revision,
                })
            }
        });
        if let Err(error) = validation {
            let _ = reply.send(Err(error));
            return;
        }
        let turn_id = format!("compaction:{}", uuid::Uuid::new_v4());
        let input = TurnInput {
            turn_id: turn_id.clone(),
            attempt_prefix: turn_id,
            content: Vec::new(),
            max_model_steps: ModelStepLimit::Unlimited,
            cancellation,
        };
        if let Err((error, reply)) = self.start_run(input, RunReply::Compact(reply), None) {
            reply.reject(error);
        }
    }

    async fn dispatch_tools(
        &mut self,
        io: &mut OwnerIo,
        output: &ModelStepOutput,
    ) -> Result<DispatchSummary, ThreadError> {
        if output.tool_calls.is_empty() {
            return Ok(DispatchSummary::default());
        }

        // The assistant record already names every call in order. A single receipt
        // covers the whole batch, including inline calls. Keep servicing the owner
        // while the writer is busy, including process receipt acknowledgements.
        if let Some(port) = &self.execution_persistence {
            let save = port.before_dispatch(*self.current_dirty.borrow());
            let cancel = self
                .active
                .as_ref()
                .expect("dispatch owns a run")
                .turn_cancel
                .clone();
            self.primary = Some(PrimaryWork::new(false, async move {
                PrimaryCompletion::DispatchSaved(tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(ThreadError::Cancelled),
                    result = save => result.map_err(ThreadError::Storage),
                })
            }));
            let PrimaryCompletion::DispatchSaved(result) = self.wait_primary(io).await else {
                unreachable!("dispatch owns the checkpoint wait")
            };
            result?;
        }

        let operation = format!("batch-receipts:{}", output.attempt_id);
        let bytes = output.tool_calls.iter().try_fold(0_u64, |total, call| {
            let bytes = 2_048 + (call.call_id.len() as u64) * 8 + (call.tool_id.len() as u64) * 4;
            total
                .checked_add(bytes)
                .ok_or(ThreadError::RevisionExhausted)
        })?;
        let mut capacity_wait: Option<AdmissionWatch> = None;
        self.pump_until(io, |owner, io| {
            if let Err(error) = owner.check_turn_terminal() {
                return Some(Err(error));
            }
            if capacity_wait.as_ref().is_some_and(AdmissionWatch::waiting)
                || !owner.storage_admission_ready()
            {
                return None;
            }
            let watch = AdmissionWatch::before_attempt(io);
            match reserve_exact(owner.cold.clone(), &owner.id, &operation, bytes) {
                Ok(reservation) => {
                    owner
                        .operation_budgets
                        .insert(operation.clone(), Arc::new(reservation));
                    owner.output_capacity_admitted();
                    Some(Ok(()))
                }
                Err(refusal) => {
                    capacity_wait = Some(watch.after_refusal(owner, refusal));
                    owner.pause_for_output_capacity();
                    None
                }
            }
        })
        .await?;

        let result = self
            .dispatch_calls(io, &output.tool_calls, &operation)
            .await;
        // On failure the Turn must pair outstanding calls before releasing the receipt quota.
        if result.is_ok() {
            self.settle_operation_output(&operation);
        }
        result
    }

    async fn dispatch_calls(
        &mut self,
        io: &mut OwnerIo,
        calls: &[crate::model::ModelToolCall],
        receipt_operation: &str,
    ) -> Result<DispatchSummary, ThreadError> {
        use crate::tool::opaque::ExecutionMode;

        let run = self.active.as_ref().expect("dispatch owns a run");
        let turn_id = run.input.turn_id.clone();
        let cancellation = run.turn_cancel.clone();
        let mut summary = DispatchSummary::default();
        for (index, call) in calls.iter().enumerate() {
            if index % 8 == 0 {
                tokio::task::yield_now().await;
            }
            self.pump_until(io, |owner, _| {
                if let Err(error) = owner.check_turn_terminal() {
                    return Some(Err(error));
                }
                owner.storage_admission_ready().then_some(Ok(()))
            })
            .await?;
            let mode = self
                .pending
                .get(&call.call_id)
                .map(|pending| pending.executor.execution_mode());
            let outcome = match self.start_dispatch_call(call, mode, &cancellation) {
                Ok(execution) if mode == Some(ExecutionMode::Inline) => {
                    self.primary = Some(PrimaryWork::new(false, async move {
                        PrimaryCompletion::InlineTool(execution.await)
                    }));
                    let PrimaryCompletion::InlineTool(completion) = self.wait_primary(io).await
                    else {
                        unreachable!("dispatch owns the inline call");
                    };
                    self.commit_inline_receipt(completion)?
                }
                Ok(execution) => {
                    // Program admission already paired the task receipt in start_task.
                    self.background.push(execution);
                    InlineOutcome {
                        wake: WakePolicy::Passive,
                        end_turn: false,
                    }
                }
                Err(error) => {
                    self.reject_control_call(call, &turn_id, error, receipt_operation)?;
                    InlineOutcome {
                        wake: WakePolicy::Wake,
                        end_turn: false,
                    }
                }
            };
            summary.immediate_wake |= outcome.wake == WakePolicy::Wake;
            summary.end_turn |= outcome.end_turn;
        }
        Ok(summary)
    }

    fn start_dispatch_call(
        &mut self,
        call: &crate::model::ModelToolCall,
        mode: Option<crate::tool::opaque::ExecutionMode>,
        cancellation: &CancellationToken,
    ) -> Result<super::tool_execution::ToolExecutionFuture, crate::tool::opaque::ToolError> {
        use crate::model::ModelToolCallRejection;
        use crate::tool::opaque::ToolError;
        match &call.rejection {
            Some(ModelToolCallRejection::UnknownTool { .. }) => {
                return Err(ToolError::new(ThreadError::ToolPermissionRevoked));
            }
            Some(rejection) => {
                return Err(ToolError::new(ThreadError::ModelOutput(
                    ModelOutputViolation::ToolCallRejected {
                        call_id: call.call_id.clone(),
                        rejection: rejection.clone(),
                    },
                )));
            }
            None if mode.is_none() => {
                return Err(ToolError::new(ThreadError::ToolPermissionRevoked));
            }
            None => (),
        }
        self.begin_tool_execution(call.call_id.clone(), cancellation.clone())
            .map_err(|error| match error {
                ToolStartError::Capacity(refusal) => ToolError::new(
                    super::tool_execution::ToolCapacityUnavailable(refusal.release()),
                ),
                ToolStartError::Execution(error) => ToolError::new(error),
            })
    }

    pub(super) fn begin_closing(
        &mut self,
        purpose: owner::ClosePurpose,
        reply: Option<oneshot::Sender<Result<(), ThreadError>>>,
    ) {
        // The owner is closing, so the delivery frontier moves and every waiting observer
        // learns that no further fact can arrive.
        self.bump_delivery();
        match &mut self.lifecycle {
            LifecycleControl::Closed => {
                if self.primary.is_none()
                    && self.active.is_none()
                    && self.final_current.borrow().is_some()
                {
                    if let Some(reply) = reply {
                        let _ = reply.send(Ok(()));
                    }
                    return;
                }
            }
            LifecycleControl::Closing(machine) => {
                if purpose == owner::ClosePurpose::Delete
                    && machine.purpose != owner::ClosePurpose::Delete
                {
                    machine.purpose = owner::ClosePurpose::Delete;
                    self.interrupt.begin_delete();
                }
                let retrying = machine.paused_on_error;
                machine.paused_on_error = false;
                if let Some(reply) = reply {
                    machine.waiters.push(reply);
                }
                if retrying {
                    self.retry_retired_runtime_models();
                }
                return;
            }
            LifecycleControl::Open => {}
        }
        self.state.lifecycle = ThreadLifecycle::Closing;
        self.lifecycle = LifecycleControl::Closing(CloseMachine {
            purpose,
            waiters: reply.into_iter().collect(),
            stage: CloseStage::DrainExecution,
            paused_on_error: false,
        });
        let deleting = purpose == owner::ClosePurpose::Delete || self.interrupt.is_deleting();
        let _ = self.apply_execution_stop(StopScope::Shutdown { deleting });
        // A queued writer request cannot block final handoff. A sealed write still owns its
        // verdict, and the writer must finish it before it requests the Owner's final Current.
        self.abandon_unsealed_process_observations();
        if deleting {
            self.publish_snapshot();
        } else if let Err(error) = self.publish() {
            self.fail_owner_work(error);
        }
    }

    fn advance_close_stage(&mut self, expected: CloseStage, next: CloseStage) {
        if let LifecycleControl::Closing(machine) = &mut self.lifecycle
            && machine.stage == expected
        {
            machine.stage = next;
        }
    }

    pub(super) fn advance_close(&mut self) -> Result<bool, ThreadError> {
        let LifecycleControl::Closing(machine) = &self.lifecycle else {
            return Ok(false);
        };
        if machine.paused_on_error {
            return Ok(false);
        }
        let stage = machine.stage;
        let deleting =
            machine.purpose == owner::ClosePurpose::Delete || self.interrupt.is_deleting();
        match stage {
            CloseStage::DrainExecution => {
                if self.active.is_some() || self.state.execution.is_some() {
                    return Ok(false);
                }
                self.settle_drain_waiters();
                self.advance_close_stage(CloseStage::DrainExecution, CloseStage::JoinTasks);
                return Ok(true);
            }
            CloseStage::JoinTasks => {
                if !self.background.is_empty() {
                    return Ok(false);
                }
                if !deleting {
                    self.cancel_pending_calls(None)?;
                }
                self.pending.clear();
                self.retry_plan = None;
                let executions = std::mem::take(&mut self.executions);
                let interrupt = self.interrupt.clone();
                self.primary = Some(PrimaryWork::new(false, async move {
                    tokio::join!(executions.join(), interrupt.join_owned_resources());
                    PrimaryCompletion::ExecutionsJoined(executions)
                }));
            }
            CloseStage::CloseModel => {
                if self.runtime_model_jobs != 0 {
                    return Ok(false);
                }
                if let Some((_, error)) = self.retired_runtime_models.first() {
                    return Err(ThreadError::Model(error.clone()));
                }
                if let Some(mut model) = self.model.take() {
                    self.primary = Some(PrimaryWork::new(false, async move {
                        let result = model.close().await;
                        PrimaryCompletion::ClosedModel { model, result }
                    }));
                } else {
                    self.advance_close_stage(CloseStage::CloseModel, CloseStage::CloseTools);
                    return Ok(true);
                }
            }
            CloseStage::CloseTools => {
                let mut tools = std::mem::take(&mut self.tools);
                self.primary = Some(PrimaryWork::new(false, async move {
                    let result = tools.close().await;
                    PrimaryCompletion::ClosedTools { tools, result }
                }));
            }
            CloseStage::Flush => {
                if !deleting && !self.auxiliary_model_calls.is_empty() {
                    return Ok(false);
                }
                self.resources = None;
                if deleting {
                    // All original producers have returned and resource cleanup has completed.
                    for (_, metadata) in std::mem::take(&mut self.task_metadata) {
                        metadata.release();
                    }
                    for (_, budget) in std::mem::take(&mut self.operation_budgets) {
                        budget.release();
                    }
                    self.publish_snapshot();
                    self.advance_close_stage(CloseStage::Flush, CloseStage::Finish);
                } else {
                    if self.published.lifecycle != ThreadLifecycle::Closed {
                        self.state.lifecycle = ThreadLifecycle::Closed;
                        let publication = self.publish();
                        self.state.lifecycle = ThreadLifecycle::Closing;
                        self.publish_snapshot();
                        publication?;
                    } else {
                        self.publish()?;
                    }
                    match self.check_flush_health() {
                        // The earlier Preserve sample is obsolete. Keep the same
                        // close waiters and enter the Delete arm of this Flush stage.
                        Ok(cold::FlushHealth::DeletionSealed) => return Ok(true),
                        Ok(cold::FlushHealth::Ready) => {
                            self.advance_close_stage(CloseStage::Flush, CloseStage::Finish);
                        }
                        Err(ThreadError::Storage(error))
                            if error.source.is::<cold::StorageAdmissionBackpressure>() =>
                        {
                            return Ok(false);
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
            CloseStage::Finish => {
                if !self.maintenance.is_empty() {
                    return Ok(false);
                }
                if deleting && self.interrupt.has_owned_resources() {
                    let interrupt = self.interrupt.clone();
                    self.primary = Some(PrimaryWork::new(false, async move {
                        interrupt.release_owned_resources().await;
                        PrimaryCompletion::OwnedResourcesReleased
                    }));
                    return Ok(false);
                }
                self.state.lifecycle = ThreadLifecycle::Closed;
                let waiters = match std::mem::replace(&mut self.lifecycle, LifecycleControl::Closed)
                {
                    LifecycleControl::Closing(machine) => machine.waiters,
                    LifecycleControl::Closed | LifecycleControl::Open => Vec::new(),
                };
                self.publish_snapshot();
                self.handoff_final_current();
                self.settle_drain_waiters();
                reply_close_waiters(waiters, Ok(()));
                return Ok(false);
            }
        }
        Ok(self.primary.is_none())
    }

    pub(super) fn start_run(
        &mut self,
        input: TurnInput,
        reply: RunReply,
        primary_input_id: Option<String>,
    ) -> Result<(), (ThreadError, RunReply)> {
        self.start_run_with_execution(input, reply, primary_input_id, None, None)
    }

    pub(super) fn start_run_with_execution(
        &mut self,
        mut input: TurnInput,
        reply: RunReply,
        primary_input_id: Option<String>,
        reserved_execution_id: Option<String>,
        admission: Option<super::cancellation::ActiveExecution>,
    ) -> Result<(), (ThreadError, RunReply)> {
        if self.active.is_some() || self.primary.is_some() {
            return Err((ThreadError::InputRequiresIdle, reply));
        }
        if self.current_saved_lifecycle.is_some() {
            return Err((ThreadError::CurrentPaused, reply));
        }
        if self.state.lifecycle != ThreadLifecycle::Open
            || (admission.is_none() && self.interrupt.is_closing())
        {
            return Err((ThreadError::Closed, reply));
        }
        if self.turn_admission_held() && !matches!(reply, RunReply::Step(_) | RunReply::Compact(_))
        {
            return Err((ThreadError::TurnAdmissionHeld, reply));
        }
        if input.turn_id.is_empty()
            || input.attempt_prefix.is_empty()
            || (!matches!(reply, RunReply::Step(_) | RunReply::Compact(_))
                && self.state.turns.iter().any(|t| t.turn_id == input.turn_id))
        {
            return Err((ThreadError::InvalidIdentity, reply));
        }
        let cancellation = match admission {
            Some(admitted) => admitted,
            None => match self.interrupt.activate(&input.cancellation) {
                Ok(cancellation) => cancellation,
                Err(error) => return Err((error, reply)),
            },
        };
        let turn_cancel = cancellation.token.clone();
        input.cancellation = turn_cancel.clone();
        if let Err(error) = self.begin_execution(reserved_execution_id) {
            return Err((error, reply));
        }
        let first = StepInput {
            turn_id: input.turn_id.clone(),
            attempt_id: self.turn_attempt_identity(&input.attempt_prefix, 0),
            content: input.content.clone(),
            cancellation: turn_cancel.clone(),
        };
        self.begin_current_step(&first, &self.tools.freeze());
        let waiting_for_runtime = if matches!(reply, RunReply::Driver) {
            self.pending_input_model_generation()
        } else {
            None
        };
        self.active = Some(ActiveRun {
            input,
            primary_input_id,
            turn_cancel,
            waiting_for_runtime,
            current_step_inputs: Vec::new(),
            deferred_receipt: None,
            reply,
            fault: None,
            sdk_retry_of: None,
            started: tokio::time::Instant::now(),
            steps: 0,
            attempt_seq: 1,
            operation_id: None,
            start_stops: self.interrupt.stops(),
            restored: false,
            recovery_context: self.continuation_context(),
            next_attempt: Some(first.attempt_id),
            recovery_used: false,
            review_report_committed: false,
            review_report_reminded: false,
            _cancellation: cancellation,
        });
        Ok(())
    }

    pub(super) fn observe_turn_stop(&mut self) -> Result<(), ThreadError> {
        let Some(run) = self.active.as_ref() else {
            return Ok(());
        };
        if !self.interrupt.is_closing()
            && self.interrupt.stops() != run.start_stops
            && self.stopping_turn.as_deref() != Some(&run.input.turn_id)
        {
            let turn_id = run.input.turn_id.clone();
            self.stopping_turn = Some(turn_id.clone());
            self.pause_execution();
            self.cancel_turn_tasks(&turn_id)?;
        }
        Ok(())
    }

    pub(super) fn check_turn_terminal(&mut self) -> Result<(), ThreadError> {
        let run = self.active.as_mut().expect("active execution");
        if let Some(error) = run.fault.take() {
            return Err(error);
        }
        if run.is_turn_cancelled(self.interrupt.is_closing()) {
            return Err(ThreadError::Cancelled);
        }
        Ok(())
    }

    pub(super) async fn execute_run(&mut self, io: &mut OwnerIo) {
        let result = if matches!(self.active.as_ref().unwrap().reply, RunReply::Compact(_)) {
            match self.run_compact(io).await {
                Ok(()) => {
                    let run = self.active.take().unwrap();
                    self.finish_current_work_if_idle();
                    self.finish_execution(&run.input.turn_id);
                    if let RunReply::Compact(reply) = run.reply {
                        let _ = reply.send(Ok(self.state.context.clone()));
                    }
                    return;
                }
                Err(error) => Err(error),
            }
        } else {
            self.run_turn(io).await
        };
        if self
            .active
            .as_ref()
            .is_some_and(|run| run.turn_cancel.is_cancelled())
            || matches!(result, Err(ThreadError::Cancelled))
        {
            // Independent tasks from older Turns have their own lifetimes.
            if result.is_err() {
                let turn_id = self.active.as_ref().unwrap().input.turn_id.clone();
                if let Err(error) = self.cancel_turn_tasks(&turn_id) {
                    self.fail_owner_work(error);
                }
            }
            self.pump_until(io, |owner, _| {
                (!owner.has_running_turn_calls()).then_some(())
            })
            .await;
        }
        let mut run = self.active.take().expect("run owned until settlement");
        let result = run.fault.take().map_or(result, Err);
        if let Err(error) = self.finish_run(run, result) {
            self.fail_owner_work(error);
        }
    }

    pub(super) fn has_running_turn_calls(&self) -> bool {
        // Passive suspension is judged from outside an owned run (close, recovery and settlement
        // paths all ask the same question), so an absent run means no Turn call can still be
        // running rather than an invariant violation.
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        let turn_id = &active.input.turn_id;
        self.state.tasks.values().any(|task| {
            !task.status.is_terminal()
                && &task.turn_id == turn_id
                && self.executions.token(&task.id).is_some()
        }) || self.state.live_calls.iter().any(|(call_id, origin)| {
            origin == turn_id
                && self
                    .executions
                    .token(&super::tool_execution::tool_output_operation(call_id))
                    .is_some()
        })
    }

    async fn run_turn(&mut self, io: &mut OwnerIo) -> Result<TurnCompletion, ThreadError> {
        self.begin_turn(io).await?;
        let run = self.active.as_mut().unwrap();
        let mut next = StepSeed::initial(
            std::mem::take(&mut run.input.content),
            run.sdk_retry_of.take(),
        );

        let mut starting_next_step = false;
        loop {
            let output = self.model_step(io, &mut next, starting_next_step).await?;
            let dispatch = self.dispatch_tools(io, &output).await?;
            if let Some(outcome) = self.step_boundary_completion(&output)? {
                return Ok(self.turn_completion(output, outcome));
            }
            match self.join_next(io, dispatch).await? {
                JoinResult::Continue => {
                    next = StepSeed::next();
                    starting_next_step = true;
                }
                JoinResult::Finished => {
                    return Ok(self.turn_completion(output, TurnOutcome::Completed));
                }
            }
        }
    }

    async fn begin_turn(&mut self, io: &mut OwnerIo) -> Result<(), ThreadError> {
        self.pump_until(io, |owner, _| {
            let pending = owner.pending_input_model_generation();
            let run = owner.active.as_mut().unwrap();
            if matches!(run.reply, RunReply::Driver) && run.waiting_for_runtime.is_none() {
                run.waiting_for_runtime = pending;
            }
            owner.install_ready_bundle();
            if let Err(error) = owner.check_turn_terminal() {
                return Some(Err(error));
            }
            owner
                .active
                .as_ref()
                .unwrap()
                .waiting_for_runtime
                .is_none()
                .then_some(Ok(()))
        })
        .await?;
        let run = self.active.as_ref().unwrap();
        if !matches!(run.reply, RunReply::Step(_) | RunReply::Compact(_)) {
            let mut turns = self.state.turns.to_vec();
            turns.push(TurnRecord {
                turn_id: run.input.turn_id.clone(),
                input_id: run.primary_input_id.clone(),
                state: TurnState::Running,
                model_steps: 0,
                elapsed_ms: None,
            });
            self.state.turns = turns.into();
        }
        let turn_id = run.input.turn_id.clone();
        self.enter_running_execution(&turn_id);
        self.publish()
    }

    fn step_boundary_completion(
        &mut self,
        output: &ModelStepOutput,
    ) -> Result<Option<TurnOutcome>, ThreadError> {
        self.check_turn_terminal()?;
        let run = self.active.as_ref().unwrap();
        if matches!(run.reply, RunReply::Step(_)) {
            return Ok(Some(TurnOutcome::Completed));
        }
        Ok(
            (!output.tool_calls.is_empty() && run.input.max_model_steps.reached(run.steps))
                .then_some(TurnOutcome::StepLimit),
        )
    }

    fn turn_completion(
        &self,
        last_output: ModelStepOutput,
        outcome: TurnOutcome,
    ) -> TurnCompletion {
        TurnCompletion {
            model_steps: self.active.as_ref().unwrap().steps,
            outcome,
            last_output,
        }
    }

    fn try_finish_turn(&mut self, limit: bool) -> Result<bool, ThreadError> {
        self.ephemeral_wake_timer = None;
        let run = self.active.as_mut().unwrap();
        if !self.tools.requires_review_report() || run.review_report_committed {
            return Ok(true);
        }
        if limit || run.review_report_reminded {
            return Err(ThreadError::RequiredReviewReportMissing);
        }
        run.review_report_reminded = true;
        let turn_id = run.input.turn_id.clone();
        self.queue_review_report_reminder(&turn_id)?;
        Ok(false)
    }

    async fn join_next(
        &mut self,
        io: &mut OwnerIo,
        dispatch: DispatchSummary,
    ) -> Result<JoinResult, ThreadError> {
        self.pump_until(io, |owner, _| {
            loop {
                owner.install_ready_bundle();
                if let Err(error) = owner.check_turn_terminal() {
                    owner.ephemeral_wake_timer = None;
                    return Some(Err(error));
                }
                let run = owner.active.as_ref().unwrap();
                let limit = run.input.max_model_steps.reached(run.steps);
                if dispatch.end_turn && !dispatch.immediate_wake && !owner.has_pending_interaction()
                {
                    match owner.try_finish_turn(limit) {
                        Ok(true) => return Some(Ok(JoinResult::Finished)),
                        Ok(false) => continue,
                        Err(error) => return Some(Err(error)),
                    }
                }
                if !limit
                    && owner.model_boundary_open()
                    && !owner.turn_admission_held()
                    && (dispatch.immediate_wake || owner.ready_for_step())
                {
                    owner.ephemeral_wake_timer = None;
                    return Some(Ok(JoinResult::Continue));
                }
                // Dispatched Turn work must reach its own boundary before the Turn can be closed:
                // a call that has not acquired its wake lease yet, or an execution that has not
                // registered one, would otherwise be stranded by a Turn that finished first.
                let can_finish = !dispatch.immediate_wake
                    && !owner.has_pending_interaction()
                    && !owner.has_in_flight_turn_work()
                    && (limit
                        || (!owner.has_active_wake_sources()
                            && !owner.has_pending_deliverable_work()));
                if can_finish {
                    match owner.try_finish_turn(limit) {
                        Ok(true) => return Some(Ok(JoinResult::Finished)),
                        Ok(false) => continue,
                        Err(error) => return Some(Err(error)),
                    }
                }
                if owner.state.model_execution.is_some() {
                    owner.state.model_execution = None;
                    owner.publish_snapshot();
                }
                owner.note_execution_waiting();
                return None;
            }
        })
        .await
    }

    pub(super) fn finish_close_work(
        &mut self,
        completion: PrimaryCompletion,
    ) -> Result<(), ThreadError> {
        match completion {
            PrimaryCompletion::ExecutionsJoined(executions) => {
                self.executions = executions;
                self.advance_close_stage(CloseStage::JoinTasks, CloseStage::CloseModel);
            }
            PrimaryCompletion::OwnedResourcesReleased => {}
            PrimaryCompletion::ClosedModel { model, result } => {
                if let Err(error) = result {
                    self.model = Some(model);
                    return Err(ThreadError::Model(Arc::new(error)));
                }
                self.advance_close_stage(CloseStage::CloseModel, CloseStage::CloseTools);
            }
            PrimaryCompletion::ClosedTools { tools, result } => {
                self.tools = tools;
                result.map_err(|error| ThreadError::Tool(Arc::new(error)))?;
                self.advance_close_stage(CloseStage::CloseTools, CloseStage::Flush);
            }
            _ => unreachable!("close owns the primary operation"),
        }
        Ok(())
    }

    fn finish_run(
        &mut self,
        run: ActiveRun,
        result: Result<TurnCompletion, ThreadError>,
    ) -> Result<(), ThreadError> {
        self.ephemeral_wake_timer = None;
        let turn_id = &run.input.turn_id;
        let was_stopping = self.stopping_turn.as_ref() == Some(turn_id);
        if let Some(attempt_id) = self
            .current_call
            .as_ref()
            .map(|call| call.source_attempt_id.clone())
        {
            self.finish_step(&attempt_id);
        }
        if run.restored && result.is_err() {
            self.current_saved_lifecycle = Some(ThreadLifecycle::Open);
            let scoped_cancellation = matches!(result, Err(ThreadError::Cancelled))
                && was_stopping
                && run.start_stops == self.interrupt.stops();
            if !scoped_cancellation {
                self.pause_execution();
            }
        }
        let installation_failure = match &result {
            Err(ThreadError::RuntimeInstallation(cause)) => Some(cause.clone()),
            _ => None,
        };
        let result = if result.is_err() {
            match self.cancel_pending_calls(Some(turn_id)) {
                Ok(()) => result,
                Err(error) => Err(error),
            }
        } else {
            result
        };
        let scoped_installation_failure = if let Some(cause) = installation_failure
            && let Some(id) = &run.primary_input_id
            && self
                .state
                .inputs
                .iter()
                .any(|input| input.input.id == *id && input.state == input::InputState::Pending)
        {
            Arc::make_mut(&mut self.state.input_installations)
                .insert(id.clone(), input::InputInstallation::Failed(cause));
            true
        } else {
            if let Some(id) = &run.primary_input_id
                && let Some(input::InputInstallation::Waiting { generation }) =
                    self.state.input_installations.get(id)
                && self.pending_input_model_generation() != Some(*generation)
            {
                Arc::make_mut(&mut self.state.input_installations).remove(id);
            }
            false
        };
        if !matches!(run.reply, RunReply::Step(_) | RunReply::Compact(_)) {
            let state = match &result {
                Ok(completion) => TurnState::Finished(completion.outcome),
                Err(ThreadError::Cancelled) if self.stopping_turn.as_ref() == Some(turn_id) => {
                    TurnState::Interrupted
                }
                Err(ThreadError::Cancelled) => TurnState::Cancelled,
                Err(error) => super::turn::failed_turn(error),
            };
            let terminal = TurnRecord {
                turn_id: turn_id.clone(),
                input_id: run.primary_input_id.clone(),
                state,
                model_steps: run.steps,
                elapsed_ms: Some(
                    run.started
                        .elapsed()
                        .as_millis()
                        .try_into()
                        .unwrap_or(u64::MAX),
                ),
            };
            let mut turns = self.state.turns.to_vec();
            if let Some(turn) = turns.iter_mut().find(|turn| &turn.turn_id == turn_id) {
                *turn = terminal;
            } else {
                turns.push(terminal);
            }
            self.state.turns = turns.into();
        }
        if let Some(reason) = self.turn_continuation_reason(turn_id, &result) {
            self.form_continuation(reason, Some(turn_id.clone()), &format!("turn:{turn_id}"));
        }
        if let Some(id) = &run.operation_id
            && let Some(operation) = self
                .state
                .continuation_operations
                .iter_mut()
                .find(|op| &op.request.operation_id == id)
            && operation.disposition == ContinuationDisposition::Scheduled
        {
            operation.disposition =
                ContinuationDisposition::NotExecuted(if self.interrupt.is_closing() {
                    ContinuationNotExecuted::Closed
                } else if matches!(result, Err(ThreadError::Cancelled)) {
                    ContinuationNotExecuted::Stopped
                } else {
                    ContinuationNotExecuted::PreparationFailed
                });
        }
        let receipts: Vec<_> = self
            .operation_budgets
            .keys()
            .filter(|operation| operation.starts_with("batch-receipts:"))
            .cloned()
            .collect();
        for operation in receipts {
            self.settle_operation_output(&operation);
        }
        self.clear_output_capacity_pause();
        let waits_for_cleanup = was_stopping && self.stop_cleanup_pending(turn_id);
        let cleared_execution = if waits_for_cleanup {
            None
        } else {
            self.finish_execution_with_emit(turn_id, false)
        };
        self.finish_current_work_if_idle();
        let result = match self.publish() {
            Ok(()) => result,
            Err(error) => {
                self.publish_snapshot();
                Err(error)
            }
        };
        if let Some(execution_id) = cleared_execution {
            self.event_bus.emit(events::CoreEvent::Live(
                events::CoreLiveEvent::ExecutionEnded { execution_id },
            ));
            self.publish_snapshot();
        }
        match run.reply {
            RunReply::Driver => match result {
                Ok(TurnCompletion {
                    outcome: TurnOutcome::Completed,
                    ..
                }) => (),
                Err(ThreadError::RuntimeInstallation(_)) if scoped_installation_failure => (),
                Err(ThreadError::Cancelled)
                    if was_stopping && run.start_stops == self.interrupt.stops() => {}
                Err(ThreadError::Cancelled) | Ok(_) => self.pause_execution(),
                Err(error) => {
                    self.driver.fail(Arc::new(error));
                    self.pause_execution();
                }
            },
            RunReply::Turn(reply) => {
                let _ = reply.send(result);
            }
            RunReply::Step(reply) => {
                let _ = reply.send(result.map(|r| r.last_output));
            }
            RunReply::Current(reply) => {
                let _ = reply.send(result.map_err(|e| current::CurrentError::Owner(Arc::new(e))));
            }
            RunReply::Compact(reply) => {
                let _ = reply.send(result.map(|_| self.state.context.clone()));
            }
        }
        if was_stopping && !waits_for_cleanup {
            self.stopping_turn = None;
            self.publish_snapshot();
        }
        Ok(())
    }
}
