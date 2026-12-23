//! Cancel and drain only work belonging to this turn. Publish the final state
//! before answering the caller and releasing the execution's cancellation guard.
use super::*;

impl Owner {
    pub(super) fn begin_run_settlement(&mut self, result: Result<TurnCompletion, ThreadError>) {
        if result.is_err() && self.needs_turn_drain(&result) {
            let turn_id = self.active.as_ref().unwrap().input.turn_id.clone();
            if let Err(error) = self.cancel_turn_tasks(&turn_id) {
                self.fail_owner_work(error);
            }
        }
        self.set_phase(RunPhase::FinishTurn(result));
    }

    pub(super) fn finish_turn(
        &mut self,
        result: Result<TurnCompletion, ThreadError>,
    ) -> RunAdvance {
        if self.needs_turn_drain(&result) && self.has_running_turn_calls() {
            self.set_phase(RunPhase::FinishTurn(result));
            return RunAdvance::Wait;
        }
        let mut run = self.active.take().expect("run owned until settlement");
        let result = run.fault.take().map_or(result, Err);
        self.finish_run(run, result);
        RunAdvance::Yield
    }

    fn needs_turn_drain(&self, result: &Result<TurnCompletion, ThreadError>) -> bool {
        self.active
            .as_ref()
            .is_some_and(|run| run.turn_cancel.is_cancelled())
            || matches!(result, Err(ThreadError::Cancelled))
    }

    pub(in crate::thread) fn has_running_turn_calls(&self) -> bool {
        // Passive suspension is judged from outside an owned run (close, recovery and settlement
        // paths all ask the same question), so an absent run means no Turn call can still be
        // running rather than an invariant violation.
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        let turn_id = &active.input.turn_id;
        self.state.tasks.values().any(|task| {
            !task.status.is_terminal()
                && &task.turn_id == turn_id
                && self.executions.token(&task.id).is_some()
        }) || self.state.live_calls.iter().any(|(call_id, origin)| {
            origin == turn_id
                && self
                    .executions
                    .token(&super::tool_execution::tool_output_operation(call_id))
                    .is_some()
        })
    }

    fn finish_run(&mut self, run: ActiveRun, result: Result<TurnCompletion, ThreadError>) {
        let turn_id = &run.input.turn_id;
        let was_stopping = self.stopping_turn.as_ref() == Some(turn_id);
        let (result, scoped_installation_failure) =
            self.settle_run_work(&run, result, was_stopping);
        self.record_turn_end(&run, &result);
        self.record_continuation_outcome(&run, &result);

        let waits_for_cleanup = was_stopping && self.stop_cleanup_pending(turn_id);
        let result = self.publish_turn_end(turn_id, waits_for_cleanup, result);
        self.reply_to_run(
            run.reply,
            result,
            scoped_installation_failure,
            was_stopping,
            run.start_stops,
        );
        if was_stopping && !waits_for_cleanup {
            self.stopping_turn = None;
            self.publish_snapshot();
        }
    }

    fn settle_run_work(
        &mut self,
        run: &ActiveRun,
        result: Result<TurnCompletion, ThreadError>,
        was_stopping: bool,
    ) -> (Result<TurnCompletion, ThreadError>, bool) {
        self.ephemeral_wake_timer = None;
        let turn_id = &run.input.turn_id;
        if self.state.model_execution.is_some()
            && let Some(attempt_id) = self
                .current_call
                .as_ref()
                .map(|call| call.source_attempt_id.clone())
        {
            self.finish_step(&attempt_id);
        }
        if run.restored && result.is_err() {
            self.current_saved_lifecycle = Some(ThreadLifecycle::Open);
            let scoped_cancellation = matches!(result, Err(ThreadError::Cancelled))
                && was_stopping
                && run.start_stops == self.interrupt.stops();
            if !scoped_cancellation {
                self.pause_execution();
            }
        }
        let installation_failure = match &result {
            Err(ThreadError::RuntimeInstallation(cause)) => Some(cause.clone()),
            _ => None,
        };
        let result = if result.is_err() {
            match self.cancel_pending_calls(Some(turn_id)) {
                Ok(()) => result,
                Err(error) => Err(error),
            }
        } else {
            result
        };
        let failed = self.settle_input_installation(run, installation_failure);
        (result, failed)
    }

    fn settle_input_installation(
        &mut self,
        run: &ActiveRun,
        installation_failure: Option<Arc<ThreadError>>,
    ) -> bool {
        if let Some(cause) = installation_failure
            && let Some(id) = &run.primary_input_id
            && self
                .state
                .inputs
                .iter()
                .any(|input| input.input.id == *id && input.state == input::InputState::Pending)
        {
            Arc::make_mut(&mut self.state.input_installations)
                .insert(id.clone(), input::InputInstallation::Failed(cause));
            true
        } else {
            if let Some(id) = &run.primary_input_id
                && let Some(input::InputInstallation::Waiting { generation }) =
                    self.state.input_installations.get(id)
                && self.pending_input_model_generation() != Some(*generation)
            {
                Arc::make_mut(&mut self.state.input_installations).remove(id);
            }
            false
        }
    }

    fn record_turn_end(&mut self, run: &ActiveRun, result: &Result<TurnCompletion, ThreadError>) {
        let turn_id = &run.input.turn_id;
        if run.reply.is_turn() {
            let state = match result {
                Ok(completion) => TurnState::Finished(completion.outcome),
                Err(ThreadError::Cancelled) if self.stopping_turn.as_ref() == Some(turn_id) => {
                    TurnState::Interrupted
                }
                Err(ThreadError::Cancelled) => TurnState::Cancelled,
                Err(error) => super::turn::failed_turn(error),
            };
            let terminal = TurnRecord {
                turn_id: turn_id.clone(),
                input_id: run.primary_input_id.clone(),
                state,
                model_steps: run.steps,
                elapsed_ms: Some(
                    run.started
                        .elapsed()
                        .as_millis()
                        .try_into()
                        .unwrap_or(u64::MAX),
                ),
            };
            let mut turns = self.state.turns.to_vec();
            if let Some(turn) = turns.iter_mut().find(|turn| &turn.turn_id == turn_id) {
                *turn = terminal;
            } else {
                turns.push(terminal);
            }
            self.state.turns = turns.into();
        }
    }

    fn record_continuation_outcome(
        &mut self,
        run: &ActiveRun,
        result: &Result<TurnCompletion, ThreadError>,
    ) {
        let turn_id = &run.input.turn_id;
        if let Some(reason) = self.turn_continuation_reason(turn_id, result) {
            self.form_continuation(reason, Some(turn_id.clone()), &format!("turn:{turn_id}"));
        }
        if let Some(id) = &run.operation_id
            && let Some(operation) = self
                .state
                .continuation_operations
                .iter_mut()
                .find(|op| &op.request.operation_id == id)
            && operation.disposition == ContinuationDisposition::Scheduled
        {
            operation.disposition =
                ContinuationDisposition::NotExecuted(if self.interrupt.is_closing() {
                    ContinuationNotExecuted::Closed
                } else if matches!(result, Err(ThreadError::Cancelled)) {
                    ContinuationNotExecuted::Stopped
                } else {
                    ContinuationNotExecuted::PreparationFailed
                });
        }
    }

    fn publish_turn_end(
        &mut self,
        turn_id: &str,
        waits_for_cleanup: bool,
        result: Result<TurnCompletion, ThreadError>,
    ) -> Result<TurnCompletion, ThreadError> {
        let cleared_execution = if waits_for_cleanup {
            None
        } else {
            self.finish_execution_with_emit(turn_id, false)
        };
        self.finish_current_work_if_idle();
        let result = match self.publish() {
            Ok(()) => result,
            Err(error) => {
                self.publish_snapshot();
                Err(error)
            }
        };
        if let Some(execution_id) = cleared_execution {
            self.pending_events
                .get_mut()
                .live
                .push(events::CoreLiveEvent::ExecutionEnded { execution_id });
            self.publish_snapshot();
        }
        result
    }

    fn reply_to_run(
        &mut self,
        reply: RunReply,
        result: Result<TurnCompletion, ThreadError>,
        scoped_installation_failure: bool,
        was_stopping: bool,
        start_stops: u64,
    ) {
        match reply {
            RunReply::Driver => match result {
                Ok(TurnCompletion {
                    outcome: TurnOutcome::Completed,
                    ..
                }) => (),
                Err(ThreadError::RuntimeInstallation(_)) if scoped_installation_failure => (),
                Err(ThreadError::Cancelled)
                    if was_stopping && start_stops == self.interrupt.stops() => {}
                Err(ThreadError::Cancelled) | Ok(_) => self.pause_execution(),
                Err(error) => {
                    self.driver.fail(Arc::new(error));
                    self.pause_execution();
                }
            },
            RunReply::Turn(reply) => {
                let _ = reply.send(result);
            }
            RunReply::Step(reply) => {
                let _ = reply.send(result.map(|r| r.last_output));
            }
            RunReply::Current(reply) => {
                let _ = reply.send(result.map_err(|e| current::CurrentError::Owner(Arc::new(e))));
            }
            RunReply::Compact(reply) => {
                let _ = reply.send(result.map(|_| self.state.context.clone()));
            }
        }
    }
}
