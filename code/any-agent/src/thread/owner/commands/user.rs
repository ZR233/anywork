//! Host commands are admitted after any already-completed primary operation.
use super::*;
use crate::thread::execution::{LifecycleControl, RunReply};

impl Owner {
    pub(super) fn handle_user_command(&mut self, command: UserCommand) {
        if let Err(error) = command.check_admission(self) {
            command.reject_with(error);
            return;
        }
        match command {
            UserCommand::SubmitExternal(call, cursor, observer, reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(self.admit_external(call, cursor, observer));
                }
            }
            UserCommand::DiscoverExternal(input, reply) => {
                let _ = reply.send(self.discover_external(input));
            }
            UserCommand::InspectObservation(request, query, cancellation, reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(self.inspect_observation(&request, query, &cancellation));
                }
            }
            UserCommand::PublishExternalReport(message, settlements, actionable, reply) => {
                let _ = reply.send(self.publish_external_report(message, settlements, actionable));
            }
            UserCommand::BindWakeKey(key, reply) => {
                let _ = reply.send(self.bind_wake_key(&key));
            }
            UserCommand::ReleaseWakeKey(key, reply) => {
                let _ = reply.send(self.release_wake_key(&key));
            }
            UserCommand::SettleWakeKey(key, status, reference, reply) => {
                let _ = reply.send(self.settle_wake_key(&key, status, reference));
            }
            UserCommand::ExternalEventOriginal(sequence, reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(self.external_event_original(sequence));
                }
            }
            UserCommand::StopExternalScope(scope, reply) => {
                let _ = reply.send(self.stop_external_scope(scope));
            }
            UserCommand::ExternalTaskReader(key, reply) => {
                let _ = reply.send(self.external_task_reader(key.as_deref()));
            }
            UserCommand::CurrentResume {
                epoch,
                expected_stop_generation,
                input,
                reply,
            } => self.resume_current(epoch, expected_stop_generation, input, reply),
            UserCommand::ResolveInteraction(resolution, reply) => {
                let _ = reply.send(self.resolve_interaction(resolution));
            }
            UserCommand::CancelInteraction(cancellation, reply) => {
                let _ = reply.send(self.cancel_interaction(cancellation));
            }
            UserCommand::ResolvePermission(resolution, reply) => {
                let _ = reply.send(self.resolve_execution_permission(resolution));
            }
            UserCommand::ContinueMessage(message, options, receipt, reply) => {
                let _ = reply.send(self.continue_message(message, options, receipt.as_deref()));
            }
            UserCommand::Resume(request, options, saved_epoch, reply) => {
                let _ = reply.send(self.resume(request, options, saved_epoch));
            }
            UserCommand::InterruptTurn { expected, reply } => {
                let _ = reply.send(self.interrupt_turn(expected));
            }
            UserCommand::InterruptExecution { expected, reply } => {
                let _ = reply.send(self.interrupt_execution(&expected));
            }
            UserCommand::CancelExecution { expected, reply } => {
                let _ = reply.send(self.cancel_execution(&expected));
            }
            UserCommand::CancelRunningTurn { expected, reply } => {
                let running = self
                    .state
                    .turns
                    .iter()
                    .any(|turn| turn.state == TurnState::Running && turn.turn_id == expected);
                let result = if running {
                    self.cancel_active_turn(&expected)
                } else {
                    Ok(false)
                };
                let _ = reply.send(result);
            }
            UserCommand::HoldTurnAdmission(reply) => {
                let _ = reply.send(self.hold_turn_admission());
            }
            UserCommand::SubmitInput(input, drive, mutations, reply) => {
                let _ = reply.send(self.admit_input(input, drive, mutations));
            }
            UserCommand::DiscardInput(id, reply) => {
                let _ = reply.send(self.discard_input(&id));
            }
            UserCommand::DrivePending(options, reply) => {
                let _ = reply.send(self.drive_pending(options));
            }
            UserCommand::PauseExecution(reply) => {
                self.pause_execution();
                let _ = reply.send(());
            }
            UserCommand::DrainExecution(reply) => {
                self.request_drain_execution(reply);
            }
            UserCommand::CancelTask(id, reply) => {
                let _ = reply.send(self.cancel_task(&id));
            }
            UserCommand::Flush(reply) => self.start_flush(reply),
            UserCommand::BeginIdleClose {
                admitted,
                completion,
            } => {
                let idle = self.can_close_idle();
                if idle {
                    self.begin_closing(ClosePurpose::Preserve, Some(completion));
                }
                let _ = admitted.send(idle);
            }
            UserCommand::Turn(input, reply) => {
                if let Err((error, reply)) = self.start_run(input, RunReply::Turn(reply), None) {
                    reply.reject(error);
                }
            }
            UserCommand::Close(purpose, reply) => {
                self.begin_closing(purpose, Some(reply));
            }
        }
    }

    fn resume_current(
        &mut self,
        epoch: current::RuntimeEpoch,
        expected_stop_generation: u64,
        input: TurnInput,
        reply: oneshot::Sender<Result<TurnCompletion, current::CurrentError>>,
    ) {
        match self.prepare_current_resume(epoch, expected_stop_generation, input) {
            Ok((input, admission)) => match self.start_run_with_execution(
                input,
                RunReply::Current(reply),
                None,
                None,
                Some(admission),
            ) {
                Err((error, reply)) => reply.reject(error),
                Ok(()) => self.active.as_mut().unwrap().restored = true,
            },
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    fn interrupt_turn(&mut self, expected: Option<String>) -> Result<bool, ThreadError> {
        if let Some(expected) = expected {
            let Some(running) = self.stop_target_turn() else {
                return Ok(false);
            };
            if expected != running {
                return Err(ThreadError::InvalidIdentity);
            }
        }
        self.apply_execution_stop(execution::StopScope::Turn)
    }

    fn can_close_idle(&self) -> bool {
        matches!(self.lifecycle, LifecycleControl::Open)
            && self.active.is_none()
            && !self
                .state
                .turns
                .iter()
                .any(|turn| turn.state == TurnState::Running)
            && !self
                .state
                .inputs
                .iter()
                .any(|record| record.state == input::InputState::Pending)
            && !self
                .state
                .tasks
                .values()
                .any(|task| !task.status.is_terminal())
            && !self.has_pending_interaction()
            && !self.has_pending_permission()
            && !self
                .state
                .inbox
                .iter()
                .any(|record| record.sequence > self.state.consumed_messages)
            && self.pending.is_empty()
            && self.pending_effects.is_empty()
            && self.output_obligations.is_empty()
            && self.pending_output_repairs.is_empty()
            && self.operation_budgets.is_empty()
            && !self.state.persistence.resume_required
            && self.cold_error.is_none()
            && self.cold.as_ref().is_none_or(|link| {
                let signal = link.current_signal();
                signal.idle_reclaimable
                    && signal.durable_sequence >= self.state.commit_sequence
                    && signal.fault.is_none()
            })
    }
}

impl UserCommand {
    fn check_admission(&self, owner: &Owner) -> Result<(), ThreadError> {
        if owner.driver_mode.is_external()
            && matches!(
                self,
                UserCommand::CurrentResume { .. }
                    | UserCommand::Turn(_, _)
                    | UserCommand::Resume(_, _, _, _)
                    | UserCommand::ContinueMessage(_, _, _, _)
                    | UserCommand::SubmitInput(_, _, _, _)
                    | UserCommand::DrivePending(_, _)
            )
        {
            return Err(ThreadError::InvalidDriver);
        }
        if owner.interrupt.is_closing()
            && matches!(
                self,
                UserCommand::CurrentResume { .. }
                    | UserCommand::Turn(_, _)
                    | UserCommand::ResolveInteraction(_, _)
                    | UserCommand::CancelInteraction(_, _)
            )
        {
            return Err(ThreadError::Closed);
        }
        Ok(())
    }
}
