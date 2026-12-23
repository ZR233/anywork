//! Collect a candidate input and prepare its context. Only CallLlm can commit it.
use super::*;

pub(super) enum ContextBuild {
    Start {
        seed: StepSeed,
        starting_next_step: bool,
    },
    WaitForBoundary(Box<StepCandidate>),
    ResolveTarget(Box<StepCandidate>, RequestTargetState),
    Freeze(Box<StepCandidate>),
    Preparing {
        candidate: Box<StepCandidate>,
        step: Box<StepWork>,
    },
    Prepared {
        candidate: Box<StepCandidate>,
        step: Box<StepWork>,
        result: Result<bool, ThreadError>,
    },
}

/// Retries can revisit context building without resetting the per-step refresh limits.
pub(super) struct StepCandidate {
    pub(super) input: StepInput,
    pub(super) seed: StepSeed,
    pub(super) forced: bool,
    pub(super) compacted: bool,
    pub(super) refreshed: bool,
    pub(super) inputs_refreshed: bool,
}

impl Owner {
    pub(super) fn build_context(&mut self, state: ContextBuild) -> Result<RunAdvance, ThreadError> {
        use ContextBuild::*;
        match state {
            Start {
                seed,
                starting_next_step,
            } => self.start_model_step(seed, starting_next_step),
            WaitForBoundary(candidate) => {
                if !self.try_model_boundary(false)? {
                    self.set_phase(RunPhase::BuildContext(WaitForBoundary(candidate)));
                    return Ok(RunAdvance::Wait);
                }
                self.set_phase(RunPhase::BuildContext(ResolveTarget(
                    candidate,
                    RequestTargetState::start(),
                )));
                Ok(RunAdvance::Continue)
            }
            ResolveTarget(candidate, target) => {
                let (target, advance) = self.advance_request_target(target)?;
                self.set_phase(RunPhase::BuildContext(match target {
                    Some(next) => ResolveTarget(candidate, next),
                    None => Freeze(candidate),
                }));
                Ok(advance)
            }
            Freeze(candidate) => self.prepare_step_context(candidate),
            waiting @ Preparing { .. } => {
                self.set_phase(RunPhase::BuildContext(waiting));
                Ok(RunAdvance::Wait)
            }
            Prepared {
                candidate,
                step,
                result,
            } => self.accept_prepared_context(candidate, step, result),
        }
    }

    fn start_model_step(
        &mut self,
        mut seed: StepSeed,
        starting_next_step: bool,
    ) -> Result<RunAdvance, ThreadError> {
        self.active.as_mut().unwrap().recovering_request = seed.recovery_error.is_some();
        if !self.try_model_boundary(starting_next_step)? {
            self.set_phase(RunPhase::BuildContext(ContextBuild::Start {
                seed,
                starting_next_step,
            }));
            return Ok(RunAdvance::Wait);
        }
        let input = self.allocate_step(std::mem::take(&mut seed.content))?;
        let candidate = StepCandidate {
            input,
            forced: seed.recovery_error.is_some(),
            seed,
            compacted: false,
            refreshed: false,
            inputs_refreshed: false,
        };
        self.set_phase(RunPhase::BuildContext(ContextBuild::WaitForBoundary(
            Box::new(candidate),
        )));
        Ok(RunAdvance::Continue)
    }

    fn prepare_step_context(
        &mut self,
        candidate: Box<StepCandidate>,
    ) -> Result<RunAdvance, ThreadError> {
        use ContextBuild::*;
        if candidate.seed.retry_of.is_none() {
            self.prepare_inbox_delivery()?;
        }
        self.apply_pending_runtime_facts()
            .map_err(|error| with_model_repair(candidate.seed.recovery_error.clone(), error))?;
        let mut step = self
            .freeze_step(
                &candidate.input,
                self.tools.freeze(),
                candidate.seed.retry_of.clone(),
            )
            .map_err(|error| with_model_repair(candidate.seed.recovery_error.clone(), error))?;
        step.recovery_error = candidate.seed.recovery_error.clone();
        step.compaction_applied = candidate.compacted;
        let result = self
            .begin_step_context_preparation(&mut step, candidate.forced)
            .transpose();
        let step = Box::new(step);
        if let Some(result) = result {
            self.set_phase(RunPhase::BuildContext(Prepared {
                candidate,
                step,
                result,
            }));
            Ok(RunAdvance::Continue)
        } else {
            self.set_phase(RunPhase::BuildContext(Preparing { candidate, step }));
            Ok(RunAdvance::Wait)
        }
    }

    pub(super) fn complete_context_build(
        &mut self,
        state: ContextBuild,
        done: context_preparation::PreparationCompletion,
    ) {
        let ContextBuild::Preparing {
            candidate,
            mut step,
        } = state
        else {
            unreachable!("step owns context preparation");
        };
        let result = self.settle_step_context_preparation(&mut step, done, candidate.forced);
        self.set_phase(RunPhase::BuildContext(ContextBuild::Prepared {
            candidate,
            step,
            result,
        }));
    }

    fn accept_prepared_context(
        &mut self,
        mut candidate: Box<StepCandidate>,
        step: Box<StepWork>,
        result: Result<bool, ThreadError>,
    ) -> Result<RunAdvance, ThreadError> {
        self.check_turn_terminal()?;
        match result {
            Ok(applied) => {
                candidate.compacted |= applied;
                let rebuild = candidate.forced && candidate.seed.retry_of.take().is_some();
                candidate.forced = false;
                if !rebuild {
                    self.set_phase(RunPhase::CallLlm(LlmCall::BuildRequest { candidate, step }));
                    return Ok(RunAdvance::Continue);
                }
            }
            Err(ThreadError::PendingInteraction) => {}
            Err(ThreadError::ContextConflict { .. } | ThreadError::ExtensionConflict { .. })
                if !candidate.refreshed && !step.compaction_applied =>
            {
                candidate.refreshed = true
            }
            Err(error) => return Err(step.repair_failure(error)),
        }
        Ok(self.rebuild_context(candidate))
    }

    /// Discard an uncommitted attempt. Keep its identity and refresh limits.
    pub(super) fn rebuild_context(&mut self, candidate: Box<StepCandidate>) -> RunAdvance {
        self.finish_step(&candidate.input.attempt_id);
        self.set_phase(RunPhase::BuildContext(ContextBuild::WaitForBoundary(
            candidate,
        )));
        RunAdvance::Continue
    }
}

// Both a normal model step and explicit compaction resolve the request target first.
pub(super) enum RequestTargetState {
    Start {
        retried_stale: bool,
    },
    Awaiting {
        inputs: extensions::ExtensionInputs,
        revision: u64,
        retried_stale: bool,
    },
    WaitBoundary {
        inputs: extensions::ExtensionInputs,
        revision: u64,
        retried_stale: bool,
        result: Result<String, ThreadError>,
        receipt: Option<runtime_bundle::RuntimeBundleReceipt>,
    },
}

impl RequestTargetState {
    pub(super) fn start() -> Self {
        Self::Start {
            retried_stale: false,
        }
    }
}

impl Owner {
    pub(super) fn advance_request_target(
        &mut self,
        state: RequestTargetState,
    ) -> Result<(Option<RequestTargetState>, RunAdvance), ThreadError> {
        use RequestTargetState::*;
        let next = match state {
            Start { retried_stale } => {
                self.begin_request_target_preparation()
                    .map(|(inputs, revision)| Awaiting {
                        inputs,
                        revision,
                        retried_stale,
                    })
            }
            waiting @ Awaiting { .. } => Some(waiting),
            waiting @ WaitBoundary { .. } if !self.try_model_boundary(false)? => Some(waiting),
            WaitBoundary {
                inputs,
                revision,
                retried_stale,
                result,
                receipt,
            } => self
                .settle_request_target_preparation(
                    inputs,
                    revision,
                    retried_stale,
                    result,
                    receipt,
                )?
                .map(|retried_stale| Start { retried_stale }),
        };
        let advance = match next {
            None | Some(Start { .. }) => RunAdvance::Continue,
            Some(_) => RunAdvance::Wait,
        };
        Ok((next, advance))
    }

    pub(super) fn resolved_target(
        &self,
        state: RequestTargetState,
        result: Result<String, ThreadError>,
    ) -> RequestTargetState {
        let RequestTargetState::Awaiting {
            inputs,
            revision,
            retried_stale,
        } = state
        else {
            unreachable!("request target owns the preparation");
        };
        let receipt = result
            .as_ref()
            .ok()
            .and_then(|identity| self.pending_model_receipt(identity));
        RequestTargetState::WaitBoundary {
            inputs,
            revision,
            retried_stale,
            result,
            receipt,
        }
    }

    pub(super) fn resolve_context_target(
        &mut self,
        state: ContextBuild,
        result: Result<String, ThreadError>,
    ) {
        let ContextBuild::ResolveTarget(candidate, target) = state else {
            unreachable!("expected a model step target");
        };
        let target = self.resolved_target(target, result);
        self.set_phase(RunPhase::BuildContext(ContextBuild::ResolveTarget(
            candidate, target,
        )));
    }
}
