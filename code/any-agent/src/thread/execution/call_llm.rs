//! Prepare and admit the exact candidate that will be sampled. Preparation may
//! yield to new input; admission commits the inputs before polling the stream.
use super::*;

pub(super) enum LlmCall {
    BuildRequest {
        candidate: Box<StepCandidate>,
        step: Box<StepWork>,
    },
    Preparing(Box<StepCandidate>),
    Admit {
        candidate: Box<StepCandidate>,
        request: Box<PreparedRequest>,
    },
    Streaming {
        steer: SamplingSteer,
    },
}

pub(super) struct PreparedRequest {
    step: StepWork,
    result: Result<crate::model::PreparedModelCall, ModelError>,
}

impl Owner {
    pub(super) fn call_llm(&mut self, call: LlmCall) -> Result<RunAdvance, ThreadError> {
        match call {
            LlmCall::BuildRequest { candidate, step } => self.prepare_llm_request(candidate, step),
            LlmCall::Admit { candidate, request } => self.start_sampling(candidate, *request),
            waiting @ (LlmCall::Preparing(_) | LlmCall::Streaming { .. }) => {
                self.set_phase(RunPhase::CallLlm(waiting));
                Ok(RunAdvance::Wait)
            }
        }
    }

    fn prepare_llm_request(
        &mut self,
        mut candidate: Box<StepCandidate>,
        step: Box<StepWork>,
    ) -> Result<RunAdvance, ThreadError> {
        self.check_turn_terminal()?;
        if !self.candidate_gate_open(step.interaction_generation) {
            return Ok(self.rebuild_context(candidate));
        }
        if !self.storage_admission_ready() {
            self.set_phase(RunPhase::CallLlm(LlmCall::BuildRequest { candidate, step }));
            return Ok(RunAdvance::Wait);
        }
        if self.refresh_candidate_inputs(&mut candidate, &step) {
            return Ok(self.rebuild_context(candidate));
        }
        self.register_model_output(&candidate.input.attempt_id);
        self.enter_running_execution(&candidate.input.turn_id);
        let repair = step.recovery_error.clone();
        self.build_model_request(*step)
            .map_err(|error| with_model_repair(repair, error))?;
        self.set_phase(RunPhase::CallLlm(LlmCall::Preparing(candidate)));
        Ok(RunAdvance::Wait)
    }

    pub(super) fn complete_llm_preparation(
        &mut self,
        candidate: Box<StepCandidate>,
        model: DynModelSession,
        step: StepWork,
        result: Result<crate::model::PreparedModelCall, ModelError>,
    ) {
        self.model = Some(model);
        self.set_phase(RunPhase::CallLlm(LlmCall::Admit {
            candidate,
            request: Box::new(PreparedRequest { step, result }),
        }));
    }

    fn start_sampling(
        &mut self,
        mut candidate: Box<StepCandidate>,
        request: PreparedRequest,
    ) -> Result<RunAdvance, ThreadError> {
        self.check_turn_terminal()?;
        let PreparedRequest { step, result } = request;
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(error)
                if error.kind == crate::model::ModelFailureKind::ContextLimit
                    && !self.active.as_ref().unwrap().recovery_used =>
            {
                let run = self.active.as_mut().unwrap();
                run.recovery_used = true;
                run.recovering_request = true;
                candidate.seed.recovery_error = Some(Arc::new(error));
                candidate.forced = true;
                return Ok(self.rebuild_context(candidate));
            }
            Err(error) => return Err(step.repair_failure(ThreadError::Model(Arc::new(error)))),
        };

        // Preparation yields to the owner. Check the original interaction generation
        // again before committing the request, even when no new input was delivered.
        if !self.candidate_gate_open(step.interaction_generation)
            || !self.storage_admission_ready()
            || self.refresh_candidate_inputs(&mut candidate, &step)
        {
            return Ok(self.rebuild_context(candidate));
        }
        let steer = self.sampling_steer_for(&candidate);
        let repair = step.recovery_error.clone();
        match self.admit_prepared_model(step, prepared) {
            Ok(()) => {
                self.set_phase(RunPhase::CallLlm(LlmCall::Streaming { steer }));
                // Revisit inputs already accepted during preparation before sleeping.
                Ok(RunAdvance::Continue)
            }
            Err(ThreadError::ContextConflict { .. }) if !candidate.refreshed => {
                candidate.refreshed = true;
                Ok(self.rebuild_context(candidate))
            }
            Err(error) => Err(with_model_repair(repair, error)),
        }
    }

    fn refresh_candidate_inputs(&self, state: &mut StepCandidate, step: &StepWork) -> bool {
        if !self.is_native_auto_turn()
            || !state.accepts_new_input()
            || step.compaction_applied
            || step.recovery_error.is_some()
            || !self.has_new_deliverable_input(&step.inputs)
        {
            return false;
        }
        state.inputs_refreshed = true;
        tracing::debug!(
            turn_id = %state.input.turn_id,
            attempt_id = %state.input.attempt_id,
            result = "candidate_discarded",
            turn_elapsed_ms = self.active.as_ref().unwrap().started.elapsed().as_millis() as u64,
            "step_inputs_refreshed"
        );
        true
    }

    fn sampling_steer_for(&self, state: &StepCandidate) -> SamplingSteer {
        let run = self.active.as_ref().unwrap();
        if self.is_native_auto_turn()
            && state.accepts_new_input()
            && run
                .steps
                .checked_add(1)
                .is_some_and(|steps| !run.input.max_model_steps.reached(steps))
        {
            SamplingSteer::Armed
        } else {
            SamplingSteer::Disabled
        }
    }

    /// Content observed by this Owner is irreversible for steering, even if a later watch
    /// generation no longer retains it. A watch is a snapshot, not an event queue.
    pub(in crate::thread) fn observe_sampling_content(&mut self) {
        let Some(ActiveRun {
            phase: RunPhase::CallLlm(LlmCall::Streaming { steer }),
            ..
        }) = self.active.as_mut()
        else {
            return;
        };
        if *steer != SamplingSteer::Armed {
            return;
        }
        let Some(call) = self.model_members.as_ref() else {
            return;
        };
        let observed = call.retains_content_members()
            || self
                .model_progress
                .as_ref()
                .is_some_and(|(attempt_id, rx)| {
                    attempt_id == &call.attempt_id && !rx.borrow().parts().is_empty()
                });
        if observed {
            *steer = SamplingSteer::Disabled;
        }
    }

    pub(in crate::thread) fn maybe_preempt_sampling(&mut self) {
        self.observe_sampling_content();
        if !self.can_preempt_sampling() {
            return;
        }
        // Storage admission can synchronize a fault, so recheck the run after it.
        if !self.storage_admission_ready()
            || self.active.as_ref().is_none_or(|run| {
                run.fault.is_some() || run.is_turn_cancelled(self.interrupt.is_closing())
            })
        {
            return;
        }
        self.request_sampling_cancel();
    }

    fn can_preempt_sampling(&self) -> bool {
        let Some(run) = self.active.as_ref() else {
            return false;
        };
        if !matches!(
            run.phase,
            RunPhase::CallLlm(LlmCall::Streaming {
                steer: SamplingSteer::Armed
            })
        ) || !self.is_native_auto_turn()
            || run.fault.is_some()
            || run.is_turn_cancelled(self.interrupt.is_closing())
            || self.state.lifecycle != ThreadLifecycle::Open
            || self.lifecycle.is_closing()
            || self.stopping_turn.is_some()
            || self.has_pending_interaction()
            || self.has_pending_model_switch()
            || self.recovering_request()
            || self.turn_admission_held()
            || !self.has_fresh_steer()
        {
            return false;
        }
        let Some(call) = self.model_members.as_ref() else {
            return false;
        };
        call.turn_id == run.input.turn_id
            && !call.has_error()
            && !call.cancellation.is_cancelled()
            && !call.sampling_cancel.is_cancelled()
            && self
                .operation_budgets
                .get(&call.attempt_id)
                .is_some_and(|budget| budget.local_failure().is_none())
            && self
                .model_progress
                .as_ref()
                .is_some_and(|(attempt_id, rx)| {
                    attempt_id == &call.attempt_id && rx.borrow().parts().is_empty()
                })
    }

    fn request_sampling_cancel(&mut self) {
        let run = self.active.as_mut().unwrap();
        let RunPhase::CallLlm(LlmCall::Streaming { steer }) = &mut run.phase else {
            return;
        };
        *steer = SamplingSteer::Requested;
        let call = self.model_members.as_mut().unwrap();
        call.steer_requested_at = Some(tokio::time::Instant::now());
        tracing::debug!(
            turn_id = %call.turn_id,
            attempt_id = %call.attempt_id,
            result = "sampling_cancelled",
            turn_elapsed_ms = run.started.elapsed().as_millis() as u64,
            "steer_requested"
        );
        call.sampling_cancel.cancel();
    }
}

impl StepCandidate {
    fn accepts_new_input(&self) -> bool {
        !self.inputs_refreshed
            && !self.seed.protect_from_steer
            && self.seed.retry_of.is_none()
            && self.seed.recovery_error.is_none()
            && !self.forced
            && !self.compacted
    }
}
