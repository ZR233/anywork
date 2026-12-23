//! An accepted tool batch does not imply another model call. Only deliverable
//! work, a wake request, or an explicit continuation can drive the next step.
use super::*;

enum NextStep {
    Continue,
    Wait,
    Finish(TurnOutcome),
}

impl Owner {
    /// Text responses and completed batches meet at the same step boundary.
    pub(super) fn complete_step(
        &mut self,
        output: Box<ModelStepOutput>,
        dispatch: DispatchSummary,
    ) {
        match self.step_boundary_completion(&output) {
            Ok(Some(outcome)) => {
                let completion = self.turn_completion(*output, outcome);
                self.begin_run_settlement(Ok(completion));
            }
            Ok(None) => self.set_phase(RunPhase::DecideNextStep { output, dispatch }),
            Err(error) => self.begin_run_settlement(Err(error)),
        }
    }

    pub(super) fn decide_next_step(
        &mut self,
        output: Box<ModelStepOutput>,
        dispatch: DispatchSummary,
    ) -> Result<RunAdvance, ThreadError> {
        loop {
            self.install_ready_bundle();
            if let Err(error) = self.check_turn_terminal() {
                self.ephemeral_wake_timer = None;
                return Err(error);
            }
            let run = self.active.as_ref().unwrap();
            let limit = run.input.max_model_steps.reached(run.steps);
            match self.next_step(&dispatch, limit) {
                NextStep::Continue => {
                    self.ephemeral_wake_timer = None;
                    self.start_next_step(StepSeed::next());
                }
                NextStep::Wait => {
                    self.wait_for_step_event(output, dispatch);
                    return Ok(RunAdvance::Wait);
                }
                NextStep::Finish(outcome) => {
                    if !self.try_finish_turn(limit)? {
                        // The required review reminder just added work to this turn.
                        continue;
                    }
                    let completion = self.turn_completion(*output, outcome);
                    self.begin_run_settlement(Ok(completion));
                }
            }
            return Ok(RunAdvance::Continue);
        }
    }

    fn next_step(&mut self, dispatch: &DispatchSummary, limit: bool) -> NextStep {
        use input::ImmediateInput;

        // An admission hold routes new work to a later turn. A pending model
        // installation only delays its delivery within this turn.
        let held = self.turn_admission_held();
        let input = if held {
            ImmediateInput::None
        } else {
            self.pending_immediate_input()
        };
        let background = !held && self.has_background_wake();
        let interaction = self.has_pending_interaction();
        let pending = input != ImmediateInput::None || background;
        let finish = if limit && pending {
            // Keep undelivered work for explicit continuation under a new budget.
            NextStep::Finish(TurnOutcome::StepLimit)
        } else {
            NextStep::Finish(TurnOutcome::Completed)
        };

        if dispatch.end_turn
            && !dispatch.immediate_wake
            && !interaction
            && (limit || input == ImmediateInput::None)
        {
            return finish;
        }
        if !limit
            && self.model_boundary_open(interaction)
            && !held
            && (dispatch.immediate_wake || input == ImmediateInput::Ready || background)
        {
            return NextStep::Continue;
        }
        // A running call can acquire a wake lease after it starts.
        if dispatch.immediate_wake || interaction || self.has_in_flight_turn_work() {
            return NextStep::Wait;
        }
        if !limit
            && (pending || self.ephemeral_wake_timer.is_some() || self.wake_registry.has_active())
        {
            return NextStep::Wait;
        }
        finish
    }

    pub(super) fn start_next_step(&mut self, seed: StepSeed) {
        self.set_phase(RunPhase::BuildContext(ContextBuild::Start {
            seed,
            starting_next_step: true,
        }));
    }

    fn wait_for_step_event(&mut self, output: Box<ModelStepOutput>, dispatch: DispatchSummary) {
        self.note_execution_waiting();
        self.set_phase(RunPhase::DecideNextStep { output, dispatch });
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
}
