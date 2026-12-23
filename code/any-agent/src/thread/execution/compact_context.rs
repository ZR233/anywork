//! Explicit compaction shares target resolution with model steps, but never samples.
use super::*;

pub(super) enum Compaction {
    Start,
    ResolveTarget(StepInput, RequestTargetState),
    Freeze(StepInput),
    Preparing(StepInput, Box<StepWork>),
    Prepared(StepInput, Result<bool, ThreadError>),
    WaitForInteraction(StepInput),
}

impl Owner {
    pub(super) fn compact_context(&mut self, state: Compaction) -> Result<RunAdvance, ThreadError> {
        use Compaction::*;
        match state {
            Start | WaitForInteraction(_) => {
                if !self.try_model_boundary(false)? {
                    self.set_phase(RunPhase::CompactContext(state));
                    return Ok(RunAdvance::Wait);
                }
                let input = match state {
                    WaitForInteraction(input) => input,
                    _ => self.allocate_step(Vec::new())?,
                };
                self.set_phase(RunPhase::CompactContext(ResolveTarget(
                    input,
                    RequestTargetState::start(),
                )));
            }
            ResolveTarget(input, target) => {
                let (target, advance) = self.advance_request_target(target)?;
                self.set_phase(RunPhase::CompactContext(match target {
                    Some(next) => ResolveTarget(input, next),
                    None => Freeze(input),
                }));
                return Ok(advance);
            }
            Freeze(input) => return self.prepare_compaction(input),
            waiting @ Preparing(..) => {
                self.set_phase(RunPhase::CompactContext(waiting));
                return Ok(RunAdvance::Wait);
            }
            Prepared(input, result) => {
                self.check_turn_terminal()?;
                match result {
                    Ok(_) => return Ok(self.finish_compact_ok()),
                    Err(ThreadError::PendingInteraction) => {
                        self.set_phase(RunPhase::CompactContext(WaitForInteraction(input)))
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(RunAdvance::Continue)
    }

    pub(super) fn resolve_compaction_target(
        &mut self,
        state: Compaction,
        result: Result<String, ThreadError>,
    ) {
        let Compaction::ResolveTarget(input, target) = state else {
            unreachable!("expected a compaction target");
        };
        let target = self.resolved_target(target, result);
        self.set_phase(RunPhase::CompactContext(Compaction::ResolveTarget(
            input, target,
        )));
    }

    fn prepare_compaction(&mut self, input: StepInput) -> Result<RunAdvance, ThreadError> {
        self.apply_pending_runtime_facts()?;
        let mut step = self.freeze_step(&input, self.tools.freeze(), None)?;
        match self
            .begin_step_context_preparation(&mut step, true)
            .transpose()
        {
            None => {
                self.set_phase(RunPhase::CompactContext(Compaction::Preparing(
                    input,
                    Box::new(step),
                )));
                Ok(RunAdvance::Wait)
            }
            Some(result) => {
                self.finish_step(&input.attempt_id);
                self.set_phase(RunPhase::CompactContext(Compaction::Prepared(
                    input, result,
                )));
                Ok(RunAdvance::Continue)
            }
        }
    }

    pub(super) fn complete_compaction(
        &mut self,
        state: Compaction,
        done: context_preparation::PreparationCompletion,
    ) {
        let Compaction::Preparing(input, mut step) = state else {
            unreachable!("compaction owns context preparation");
        };
        let result = self.settle_step_context_preparation(&mut step, done, true);
        self.finish_step(&input.attempt_id);
        self.set_phase(RunPhase::CompactContext(Compaction::Prepared(
            input, result,
        )));
    }

    fn finish_compact_ok(&mut self) -> RunAdvance {
        let run = self.active.take().expect("compact run owned");
        self.finish_current_work_if_idle();
        self.finish_execution(&run.input.turn_id);
        if let RunReply::Compact(reply) = run.reply {
            let _ = reply.send(Ok(self.state.context.clone()));
        }
        RunAdvance::Yield
    }
}
