//! The owner makes execution decisions. Each primary future returns the suspended work
//! with its I/O result so the owner can resume the run.
use super::model_step::{ReducedModel, StepSeed, StepWork, with_model_repair};
use super::*;
use crate::tool::WakePolicy;
use futures::future::BoxFuture;
use std::future::Future;

mod agent_loop;
mod build_context;
mod call_llm;
mod compact_context;
mod control;
mod decide_next_step;
mod execute_tools;
mod finish_turn;
mod handle_response;
mod shutdown;

use agent_loop::RunPhase;
pub(super) use build_context::StepCandidate;
use build_context::{ContextBuild, ContextTarget, TargetPreparation};
use call_llm::LlmCall;
use compact_context::Compaction;
use execute_tools::{DispatchSummary, ToolBatch};
use shutdown::reply_close_waiters;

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
    RequestTarget(TargetPreparation, Result<String, ThreadError>),
    Preparation {
        target: ContextTarget,
        step: Box<StepWork>,
        done: context_preparation::PreparationCompletion,
    },
    PreparedModel {
        candidate: Box<StepCandidate>,
        model: DynModelSession,
        step: StepWork,
        result: Result<crate::model::PreparedModelCall, ModelError>,
    },
    Model {
        model: DynModelSession,
        facts: Box<AttemptFacts>,
        step: StepWork,
        exit: crate::model::ModelCallExit,
    },
    InlineTool(ToolBatch, super::tool_execution::ToolExecutionCompletion),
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
    pub(super) fn is_turn(&self) -> bool {
        matches!(self, Self::Turn(_) | Self::Current(_) | Self::Driver)
    }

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

pub(super) struct InlineOutcome {
    pub(super) wake: WakePolicy,
    pub(super) end_turn: bool,
}

pub(super) enum RunAdvance {
    Continue,
    Yield,
    Wait,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SamplingSteer {
    Disabled,
    Armed,
    Requested(tokio::time::Instant),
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
    pub(super) recovering_request: bool,
    pub(super) request_selector: Option<extensions::ExtensionInputs>,
    pub(super) review_report_committed: bool,
    review_report_reminded: bool,
    pub(super) operation_id: Option<String>,
    pub(super) start_stops: u64,
    pub(super) restored: bool,
    pub(super) recovery_context: Vec<ContextRecord>,
    // A primary future owns the suspended step until its completion restores the next phase.
    phase: Option<RunPhase>,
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
    OutputRetry(cold::OutputRetryCompletion),
}

impl Owner {
    pub(super) fn is_native_auto_turn(&self) -> bool {
        !self.driver_mode.is_external()
            && self.active.as_ref().is_some_and(|run| run.reply.is_turn())
    }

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

    pub(super) fn stop_target_turn(&self) -> Option<String> {
        self.state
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
            })
    }

    pub(super) fn apply_execution_stop(&mut self, scope: StopScope) -> Result<bool, ThreadError> {
        match scope {
            StopScope::Turn => {
                self.pause_execution();
                let target_turn = self.stop_target_turn();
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
        if self.turn_admission_held() && reply.is_turn() {
            return Err((ThreadError::TurnAdmissionHeld, reply));
        }
        if input.turn_id.is_empty()
            || input.attempt_prefix.is_empty()
            || (reply.is_turn() && self.state.turns.iter().any(|t| t.turn_id == input.turn_id))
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
        let phase = if matches!(reply, RunReply::Compact(_)) {
            RunPhase::CompactContext(Compaction::Start)
        } else {
            RunPhase::BeginTurn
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
            recovery_context: self.continuation_context().into_iter().collect(),
            next_attempt: Some(first.attempt_id),
            recovery_used: false,
            recovering_request: false,
            request_selector: None,
            review_report_committed: false,
            review_report_reminded: false,
            phase: Some(phase),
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
}
