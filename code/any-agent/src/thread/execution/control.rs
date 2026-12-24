//! Reconcile a frozen command batch with the running request. Stop and close
//! already own their cancellation tokens; neither can become a follow-up.
//! Never await cancellation here: the producer may still need an owner reply.
use super::*;

impl Owner {
    pub(in crate::thread) fn reconcile_control(&mut self) {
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
        let (Some(run), Some(call)) = (&self.active, &self.model_members) else {
            return false;
        };
        if call.steer != SamplingSteer::Armed
            || run.fault.is_some()
            || run.is_turn_cancelled(self.interrupt.is_closing())
            || self.state.lifecycle != ThreadLifecycle::Open
            || self.lifecycle.is_closing()
            || self.stopping_turn.is_some()
            || self.has_pending_interaction()
            || self.has_pending_model_switch()
            || !self.has_fresh_steer()
        {
            return false;
        }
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
                .is_some_and(|(attempt_id, _)| attempt_id == &call.attempt_id)
    }

    fn request_sampling_cancel(&mut self) {
        let run = self.active.as_ref().unwrap();
        let call = self.model_members.as_mut().unwrap();
        call.steer = SamplingSteer::Requested(tokio::time::Instant::now());
        tracing::debug!(
            turn_id = %call.turn_id,
            attempt_id = %call.attempt_id,
            result = "sampling_cancelled",
            turn_elapsed_ms = run.started.elapsed().as_millis() as u64,
            "steer_requested"
        );
        call.sampling_cancel.cancel();
        self.enter_model_execution(ModelExecutionPhase::Steering);
    }
}
