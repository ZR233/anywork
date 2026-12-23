//! Finish the attempt synchronously, then choose the next business phase.
use super::*;

impl Owner {
    pub(super) fn handle_response(
        &mut self,
        model: DynModelSession,
        step: StepWork,
        facts: AttemptFacts,
        exit: crate::model::ModelCallExit,
    ) {
        self.model = Some(model);
        self.active.as_mut().unwrap().recovering_request = false;
        let result = self.reduce_model_result(&step, facts, exit);
        self.release_step(&step.input.attempt_id);
        if let Err(error) = self.count_completed_step() {
            self.begin_run_settlement(Err(error));
            return;
        }

        match result {
            Ok(ReducedModel::Steered) => {
                let mut seed = StepSeed::next();
                seed.protect_from_steer = true;
                self.start_next_step(seed);
            }
            Ok(ReducedModel::Output(output)) if output.tool_calls.is_empty() => {
                self.complete_step(output, DispatchSummary::default())
            }
            Ok(ReducedModel::Output(output)) => {
                self.set_phase(RunPhase::ExecuteTools(ToolBatch::new(output)))
            }
            Err(error) => self.handle_model_error(step, error),
        }
    }

    fn count_completed_step(&mut self) -> Result<(), ThreadError> {
        let run = self.active.as_mut().unwrap();
        run.steps = run
            .steps
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        self.check_turn_terminal()
    }

    fn handle_model_error(&mut self, step: StepWork, error: ThreadError) {
        let run = self.active.as_mut().unwrap();
        let can_retry = !run.input.max_model_steps.reached(run.steps);
        let seed = match error {
            ThreadError::ModelOutput(reason) if can_retry && reason.is_correctable() => {
                StepSeed::initial(
                    vec![ContextContent::Text {
                        text: Arc::from(reason.correction_feedback()),
                    }],
                    Some(step.input.attempt_id),
                )
            }
            ThreadError::Model(error)
                if can_retry
                    && !run.recovery_used
                    && error.kind == crate::model::ModelFailureKind::ContextLimit
                    && error.context_recovery.as_ref().is_some_and(|recovery| {
                        recovery.belongs_to(&self.id, &step.input.turn_id, &step.input.attempt_id)
                    }) =>
            {
                run.recovery_used = true;
                StepSeed {
                    content: Vec::new(),
                    retry_of: Some(step.input.attempt_id),
                    recovery_error: Some(error),
                    protect_from_steer: false,
                }
            }
            error => {
                let repair_pending = step
                    .recovery_error
                    .as_ref()
                    .and_then(|error| error.context_recovery.as_ref())
                    .is_some_and(|grant| !grant.is_consumed());
                let error = if repair_pending {
                    step.repair_failure(error)
                } else {
                    error
                };
                self.begin_run_settlement(Err(error));
                return;
            }
        };
        self.set_phase(RunPhase::BuildContext(ContextBuild::Start {
            seed,
            starting_next_step: false,
        }));
    }
}
