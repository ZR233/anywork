//! Owner-confirmed holds on the admission of new execution and queued work.
use super::execution::{RunPhase, RunReply};
use super::*;

/// An opaque receipt for the latest execution hold of one live Thread owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionHold(uuid::Uuid);

/// Live observation of a hold. A quiescent execution can accept a held runtime bundle even
/// while inputs remain queued. Tool retirement can still be pending in `tool_cleanup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionHoldState {
    Draining,
    Quiescent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldRun {
    ReturnToQueue,
    RestartStep,
}

impl Owner {
    pub(super) fn hold_execution(&mut self) -> Result<ExecutionHold, ThreadError> {
        if self.interrupt.is_closing() || self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        let hold = ExecutionHold(uuid::Uuid::new_v4());
        let previous = self.execution_hold.replace(hold);
        self.reject_pending_bundle(if previous.is_some() {
            ThreadError::StaleExecutionHold
        } else {
            ThreadError::ExecutionHeld
        });
        if !self.current_model_running
            && let Some(run) = self.active.as_mut()
        {
            // An automatically selected queue item still belongs to the queue until its first
            // model admission. Do not dispatch an empty Turn in its place.
            if matches!(run.reply, RunReply::Driver)
                && run.steps == 0
                && run.operation_id.is_none()
                && !run.restored
                && matches!(
                    run.phase,
                    RunPhase::Starting
                        | RunPhase::NextStep { .. }
                        | RunPhase::Preparing
                        | RunPhase::RequestReady(_)
                )
            {
                run.hold_action = Some(HeldRun::ReturnToQueue);
                run.turn_cancel.cancel();
            } else if run.froze_queued_work
                && matches!(run.phase, RunPhase::Preparing | RunPhase::RequestReady(_))
            {
                run.hold_action = Some(HeldRun::RestartStep);
                run.step_preempt.cancel();
            }
        }
        self.publish_snapshot();
        Ok(hold)
    }

    pub(super) fn release_execution_hold(
        &mut self,
        hold: ExecutionHold,
    ) -> Result<(), ThreadError> {
        self.check_execution_hold(Some(hold))?;
        if self.interrupt.is_closing() || self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        self.execution_hold = None;
        self.reject_pending_bundle(ThreadError::StaleExecutionHold);
        self.publish_snapshot();
        Ok(())
    }

    pub(super) fn wake_execution_held(
        &mut self,
        hold: ExecutionHold,
        options: input::InputDriverOptions,
    ) -> Result<(), ThreadError> {
        self.check_execution_hold(Some(hold))?;
        if self.interrupt.is_closing() || self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        self.driver.wake_restored(options);
        self.publish_snapshot();
        Ok(())
    }

    pub(super) fn check_execution_hold(
        &self,
        hold: Option<ExecutionHold>,
    ) -> Result<(), ThreadError> {
        if self.execution_hold == hold {
            return Ok(());
        }
        Err(if hold.is_some() {
            ThreadError::StaleExecutionHold
        } else {
            ThreadError::ExecutionHeld
        })
    }
}
