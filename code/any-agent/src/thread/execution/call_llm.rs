//! Prepare and admit the exact candidate that will be sampled. Preparation may
//! yield to new input; admission commits the inputs before polling the stream.
use super::*;

pub(super) enum LlmCall {
    BuildRequest {
        candidate: Box<StepCandidate>,
        step: Box<StepWork>,
    },
    Admit {
        candidate: Box<StepCandidate>,
        request: Box<PreparedRequest>,
    },
}

enum CandidateAdmission {
    Ready,
    WaitForStorage,
    Rebuild,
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
        }
    }

    fn prepare_llm_request(
        &mut self,
        mut candidate: Box<StepCandidate>,
        step: Box<StepWork>,
    ) -> Result<RunAdvance, ThreadError> {
        self.check_turn_terminal()?;
        match self.candidate_admission(&mut candidate, &step) {
            CandidateAdmission::Rebuild => return Ok(self.rebuild_context(candidate)),
            CandidateAdmission::WaitForStorage => {
                self.set_phase(RunPhase::CallLlm(LlmCall::BuildRequest { candidate, step }));
                return Ok(RunAdvance::Wait);
            }
            CandidateAdmission::Ready => {}
        }
        self.enter_running_execution(&candidate.input.turn_id);
        let repair = step.recovery_error.clone();
        self.build_model_request(candidate, *step)
            .map_err(|error| with_model_repair(repair, error))?;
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

        // Preparation yielded to the owner. Any stale or blocked prepared request
        // must be discarded, including the provider resources it now owns.
        if !matches!(
            self.candidate_admission(&mut candidate, &step),
            CandidateAdmission::Ready
        ) {
            return Ok(self.rebuild_context(candidate));
        }
        let steer = self.sampling_steer_for(&candidate);
        let repair = step.recovery_error.clone();
        match self.admit_prepared_model(step, prepared) {
            Ok(()) => {
                self.model_members
                    .as_mut()
                    .expect("admitted model call")
                    .steer = steer;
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

    fn candidate_admission(
        &mut self,
        state: &mut StepCandidate,
        step: &StepWork,
    ) -> CandidateAdmission {
        if !self.candidate_gate_open(step.interaction_generation) {
            return CandidateAdmission::Rebuild;
        }
        if !self.storage_admission_ready() {
            return CandidateAdmission::WaitForStorage;
        }
        if !self.is_native_auto_turn()
            || state.inputs_refreshed
            || !state.is_ordinary_request()
            || !self.has_new_deliverable_input(&step.inputs)
        {
            return CandidateAdmission::Ready;
        }
        state.inputs_refreshed = true;
        tracing::debug!(
            turn_id = %state.input.turn_id,
            attempt_id = %state.input.attempt_id,
            result = "candidate_discarded",
            turn_elapsed_ms = self.active.as_ref().unwrap().started.elapsed().as_millis() as u64,
            "step_inputs_refreshed"
        );
        CandidateAdmission::Rebuild
    }

    fn sampling_steer_for(&self, state: &StepCandidate) -> SamplingSteer {
        let run = self.active.as_ref().unwrap();
        if self.is_native_auto_turn()
            && state.is_ordinary_request()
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
}

impl StepCandidate {
    fn is_ordinary_request(&self) -> bool {
        self.seed.retry_of.is_none() && self.seed.recovery_error.is_none() && !self.compacted
    }
}
