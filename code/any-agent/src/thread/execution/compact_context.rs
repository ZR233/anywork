//! Explicit compaction shares target resolution with model steps, but never samples.
use super::*;

pub(super) enum Compaction {
    Start,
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
                self.resolve_target(ContextTarget::Compact(input), false);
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
