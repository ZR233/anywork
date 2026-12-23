//! Collect a candidate input and prepare its context. Only CallLlm can commit it.
use super::*;

pub(super) enum ContextBuild {
    Start {
        seed: StepSeed,
        starting_next_step: bool,
    },
    WaitForBoundary(Box<StepCandidate>),
    ResolveTarget {
        target: ContextTarget,
        retried_stale: bool,
    },
    TargetReady {
        preparation: TargetPreparation,
        result: Result<String, ThreadError>,
        receipt: Option<runtime_bundle::RuntimeBundleReceipt>,
    },
    Freeze(ContextTarget),
    Prepared {
        candidate: Box<StepCandidate>,
        step: Box<StepWork>,
        result: Result<bool, ThreadError>,
    },
}

pub(in crate::thread) struct TargetPreparation {
    target: ContextTarget,
    inputs: extensions::ExtensionInputs,
    revision: u64,
    retried_stale: bool,
}

/// Both operations prepare the same context. Only a model step proceeds to sampling.
pub(in crate::thread) enum ContextTarget {
    Model(Box<StepCandidate>),
    Compact(StepInput),
}

impl ContextTarget {
    pub(super) fn forced(&self) -> bool {
        match self {
            Self::Model(candidate) => candidate.forced,
            Self::Compact(_) => true,
        }
    }
}

/// Retries can revisit context building without resetting the per-step refresh limits.
pub(in crate::thread) struct StepCandidate {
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
                self.resolve_target(ContextTarget::Model(candidate), false);
                Ok(RunAdvance::Continue)
            }
            ResolveTarget {
                target,
                retried_stale,
            } => Ok(self.prepare_request_target(target, retried_stale)),
            ready @ TargetReady { .. } if !self.try_model_boundary(false)? => {
                self.set_phase(RunPhase::BuildContext(ready));
                Ok(RunAdvance::Wait)
            }
            TargetReady {
                preparation,
                result,
                receipt,
            } => self.accept_target(preparation, result, receipt),
            Freeze(target) => self.prepare_step_context(target),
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

    pub(super) fn resolve_target(&mut self, target: ContextTarget, retried_stale: bool) {
        self.set_phase(RunPhase::BuildContext(ContextBuild::ResolveTarget {
            target,
            retried_stale,
        }));
    }

    fn prepare_request_target(&mut self, target: ContextTarget, retried_stale: bool) -> RunAdvance {
        let Some(policy) = self
            .request_preparation
            .as_ref()
            .filter(|_| !self.recovering_request())
        else {
            self.set_phase(RunPhase::BuildContext(ContextBuild::Freeze(target)));
            return RunAdvance::Continue;
        };
        let preparation = TargetPreparation {
            target,
            inputs: extensions::ExtensionInputs::capture(
                &self.state.extensions,
                &[&policy.selector],
            ),
            revision: self.state.runtime_bundle.revision,
            retried_stale,
        };
        let prepare = (policy.prepare)();
        let available = self
            .model
            .as_ref()
            .is_some_and(DynModelSession::is_available);
        self.primary = Some(PrimaryWork::new(available, async move {
            PrimaryCompletion::RequestTarget(preparation, prepare.await)
        }));
        RunAdvance::Wait
    }

    pub(super) fn target_prepared(
        &mut self,
        preparation: TargetPreparation,
        result: Result<String, ThreadError>,
    ) {
        // Capture this installation's receipt before queued commands can change the target.
        let receipt = result
            .as_ref()
            .ok()
            .and_then(|id| self.pending_model_receipt(id));
        self.set_phase(RunPhase::BuildContext(ContextBuild::TargetReady {
            preparation,
            result,
            receipt,
        }));
    }

    fn accept_target(
        &mut self,
        preparation: TargetPreparation,
        result: Result<String, ThreadError>,
        receipt: Option<runtime_bundle::RuntimeBundleReceipt>,
    ) -> Result<RunAdvance, ThreadError> {
        let TargetPreparation {
            target,
            inputs,
            revision,
            retried_stale,
        } = preparation;
        if inputs.validate(&self.state.extensions).is_err() {
            self.resolve_target(target, false);
            return Ok(RunAdvance::Continue);
        }
        if let Some(error) = receipt.and_then(|receipt| receipt.installation_error())
            && !matches!(*error, ThreadError::StaleRuntimeBundle)
        {
            return Err(ThreadError::RuntimeInstallation(error));
        }
        match result {
            Ok(id) if self.state.runtime_bundle.model_identity.as_deref() == Some(&id) => {
                self.active.as_mut().unwrap().request_selector = Some(inputs);
                self.set_phase(RunPhase::BuildContext(ContextBuild::Freeze(target)));
            }
            Ok(_) | Err(ThreadError::StaleRuntimeBundle) => {
                // Retry once per unchanged installation to avoid spinning on a stale route.
                let unchanged = revision == self.state.runtime_bundle.revision;
                if retried_stale && unchanged {
                    return Err(ThreadError::StaleRuntimeBundle);
                }
                self.resolve_target(target, unchanged);
            }
            Err(error) => return Err(error),
        }
        Ok(RunAdvance::Continue)
    }

    fn prepare_step_context(&mut self, target: ContextTarget) -> Result<RunAdvance, ThreadError> {
        let (input, retry_of, recovery, compacted) = match &target {
            ContextTarget::Model(candidate) => (
                &candidate.input,
                candidate.seed.retry_of.clone(),
                candidate.seed.recovery_error.clone(),
                candidate.compacted,
            ),
            ContextTarget::Compact(input) => (input, None, None, false),
        };
        self.apply_pending_runtime_facts()
            .map_err(|error| with_model_repair(recovery.clone(), error))?;
        let mut step = self
            .freeze_step(input, self.tools.freeze(), retry_of)
            .map_err(|error| with_model_repair(recovery.clone(), error))?;
        step.recovery_error = recovery;
        step.compaction_applied = compacted;
        let work = self.begin_step_context_preparation(&mut step, target.forced());
        let step = Box::new(step);
        match work {
            Ok(Some(work)) => {
                self.primary = Some(PrimaryWork::new(false, async move {
                    PrimaryCompletion::Preparation {
                        target,
                        step,
                        done: work.await,
                    }
                }));
                Ok(RunAdvance::Wait)
            }
            immediate => {
                self.context_prepared(target, step, immediate.map(|_| false));
                Ok(RunAdvance::Continue)
            }
        }
    }

    pub(super) fn context_prepared(
        &mut self,
        target: ContextTarget,
        step: Box<StepWork>,
        result: Result<bool, ThreadError>,
    ) {
        match target {
            ContextTarget::Model(candidate) => {
                self.set_phase(RunPhase::BuildContext(ContextBuild::Prepared {
                    candidate,
                    step,
                    result,
                }))
            }
            ContextTarget::Compact(input) => {
                self.finish_step(&input.attempt_id);
                self.set_phase(RunPhase::CompactContext(Compaction::Prepared(
                    input, result,
                )));
            }
        }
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
