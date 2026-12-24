//! Resume is a one-shot owner control, independent of user inputs and History durability.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeRequest {
    pub operation_id: String,
    pub expected_continuation_token: String,
    #[serde(default)]
    pub request_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "reason")]
pub enum ContinuationDisposition {
    Scheduled,
    Effective,
    NotExecuted(ContinuationNotExecuted),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContinuationNotExecuted {
    Stopped,
    PreparationFailed,
    RestoredPaused,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationOperation {
    pub request: ResumeRequest,
    pub acceptance_epoch: current::RuntimeEpoch,
    pub execution_id: String,
    pub turn_id: String,
    pub accepted_revision: u64,
    pub disposition: ContinuationDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinuationRead {
    Known(ContinuationOperation),
    NotAccepted,
}

/// Proof retained only by the freshly restored owner, never written to Current.
#[derive(Clone)]
pub(super) struct RestoredContinuation {
    pub saved_epoch: current::RuntimeEpoch,
    pub saved_token: String,
    pub live_token: String,
}

/// One explicitly accepted successor, while the prior execution still owns cleanup.
pub(super) enum StoppedFollowup {
    Message {
        input_id: String,
        options: input::InputDriverOptions,
    },
    Resume {
        operation_id: String,
        options: input::InputDriverOptions,
    },
}

impl Owner {
    pub(super) fn read_resume(
        &self,
        request: &ResumeRequest,
    ) -> Result<ContinuationRead, ThreadError> {
        if let Some(operation) = self
            .state
            .continuation_operations
            .iter()
            .find(|op| op.request.operation_id == request.operation_id)
        {
            if operation.request.expected_continuation_token != request.expected_continuation_token
                || request
                    .request_digest
                    .as_ref()
                    .is_some_and(|digest| operation.request.request_digest.as_ref() != Some(digest))
            {
                return Err(ThreadError::InvalidIdentity);
            }
            return Ok(ContinuationRead::Known(operation.clone()));
        }
        if self
            .state
            .continuation
            .as_ref()
            .is_some_and(|point| point.id == request.expected_continuation_token)
        {
            Ok(ContinuationRead::NotAccepted)
        } else {
            Err(ThreadError::StaleContinuation)
        }
    }

    pub(super) fn resume(
        &mut self,
        request: ResumeRequest,
        options: input::InputDriverOptions,
        saved_epoch: Option<current::RuntimeEpoch>,
    ) -> Result<ContinuationOperation, ThreadError> {
        if request.operation_id.is_empty() {
            return Err(ThreadError::InvalidIdentity);
        }
        let observed = match self.read_resume(&request) {
            Err(ThreadError::StaleContinuation)
                if self.current_saved_lifecycle.is_some()
                    && self.restored_continuation.as_ref().is_some_and(|restored| {
                        Some(restored.saved_epoch) == saved_epoch
                            && restored.saved_token == request.expected_continuation_token
                            && self
                                .state
                                .continuation
                                .as_ref()
                                .is_some_and(|point| point.id == restored.live_token)
                    }) =>
            {
                ContinuationRead::NotAccepted
            }
            observed => observed?,
        };
        match observed {
            ContinuationRead::Known(operation) => {
                if operation.request != request {
                    return Err(ThreadError::InvalidIdentity);
                }
                return Ok(operation);
            }
            ContinuationRead::NotAccepted => (),
        }
        self.validate_continuation_admission()?;
        if self.turn_admission_held() {
            return Err(ThreadError::TurnAdmissionHeld);
        }
        let follows_stop = self.is_user_stop_settling();
        if self.stopped_followup.is_some()
            || (!follows_stop
                && (self.active.is_some()
                    || self.primary.is_some()
                    || self.state.tasks.values().any(|task| {
                        !task.status.is_terminal()
                            && self
                                .executions
                                .token(&task.id)
                                .is_some_and(|token| token.is_cancelled())
                    })))
        {
            return Err(ThreadError::InputRequiresIdle);
        }
        let operation = ContinuationOperation {
            request,
            acceptance_epoch: self.runtime_epoch,
            execution_id: uuid::Uuid::new_v4().to_string(),
            turn_id: uuid::Uuid::new_v4().to_string(),
            accepted_revision: self
                .state
                .commit_sequence
                .checked_add(1)
                .ok_or(ThreadError::RevisionExhausted)?,
            disposition: ContinuationDisposition::Scheduled,
        };
        if follows_stop {
            self.stopped_followup = Some(StoppedFollowup::Resume {
                operation_id: operation.request.operation_id.clone(),
                options,
            });
        } else {
            self.start_resumed_run(&operation, options)?;
        }
        self.state
            .continuation_operations
            .push_back(operation.clone());
        while self.state.continuation_operations.len() > 64 {
            self.state.continuation_operations.pop_front();
        }
        self.publish()?;
        Ok(operation)
    }

    pub(super) fn start_resumed_run(
        &mut self,
        operation: &ContinuationOperation,
        options: input::InputDriverOptions,
    ) -> Result<(), ThreadError> {
        self.validate_continuation_admission()?;
        let turn_id = operation.turn_id.clone();
        let mut input = TurnInput {
            turn_id: turn_id.clone(),
            attempt_prefix: turn_id,
            content: Vec::new(),
            max_model_steps: options.max_model_steps,
            cancellation: CancellationToken::new(),
        };
        let restored = self.current_saved_lifecycle.is_some();
        let admission = if restored {
            let (restored_input, admission) = self
                .prepare_current_resume(self.runtime_epoch, self.interrupt.stops(), input)
                .map_err(|e| ThreadError::CurrentResume(Arc::new(e)))?;
            input = restored_input;
            Some(admission)
        } else {
            None
        };
        let primary_input_id = self.first_pending_input_id();
        self.start_run_with_execution(
            input,
            super::execution::RunReply::Driver,
            primary_input_id,
            Some(operation.execution_id.clone()),
            admission,
        )
        .map_err(|(error, _)| error)?;
        self.driver.enable(options);
        let run = self.active.as_mut().expect("resumed run");
        run.restored = restored;
        run.operation_id = Some(operation.request.operation_id.clone());
        // Only an explicit Continue carries this intent. A new message can also
        // start from the same recovery point, with its own instructions.
        run.recovery_context.push(ContextRecord {
            id: format!("resume:{}", operation.turn_id),
            turn_id: Some(operation.turn_id.clone()),
            source: ContextSource::Runtime {
                source_id: "execution-resume".into(),
            },
            content: vec![ContextContent::Text {
                text: "The user has chosen to continue. Please resume the previous task from where it left off.".into(),
            }],
            tool_data: Default::default(),
            tool_calls: Vec::new(),
        });
        self.state.continuation = None;
        Ok(())
    }

    pub(super) fn is_user_stop_settling(&self) -> bool {
        self.stopping_turn.is_some()
            && self
                .state
                .continuation
                .as_ref()
                .is_some_and(|point| point.reason == Some(ContinuationReason::UserStop))
    }

    pub(super) fn interrupt_execution(&mut self, expected: &str) -> Result<bool, ThreadError> {
        let execution = self
            .state
            .execution
            .as_ref()
            .filter(|execution| execution.id == expected)
            .ok_or(ThreadError::InvalidIdentity)?;
        if execution.phase == ExecutionPhase::Stopping && self.is_user_stop_settling() {
            let revoked = self.revoke_stopped_followup(ContinuationNotExecuted::Stopped)?;
            self.publish()?;
            return Ok(revoked);
        }

        let turn_id = execution
            .turn_id
            .clone()
            .or_else(|| self.active.as_ref().map(|run| run.input.turn_id.clone()));
        self.note_execution_phase(ExecutionPhase::Stopping);
        self.ephemeral_wake_timer = None;
        self.pause_execution();
        let source = turn_id
            .as_ref()
            .map_or_else(|| "execution".to_owned(), |id| format!("turn:{id}"));
        self.form_continuation(ContinuationReason::UserStop, turn_id.clone(), &source);
        let tasks = turn_id.as_ref().map_or(Ok(()), |turn_id| {
            self.stopping_turn = Some(turn_id.clone());
            self.cancel_turn_tasks(turn_id)
        });
        let cancelled = self.interrupt.interrupt();
        self.publish().and(tasks).map(|()| cancelled)
    }

    pub(super) fn settle_unstarted_resume(
        &mut self,
        operation_id: &str,
        reason: ContinuationNotExecuted,
    ) {
        if let Some(operation) = self
            .state
            .continuation_operations
            .iter_mut()
            .find(|op| op.request.operation_id == operation_id)
        {
            operation.disposition = ContinuationDisposition::NotExecuted(reason);
        }
    }

    pub(super) fn revoke_stopped_followup(
        &mut self,
        reason: ContinuationNotExecuted,
    ) -> Result<bool, ThreadError> {
        match self.stopped_followup.take() {
            None => return Ok(false),
            Some(StoppedFollowup::Message { input_id, .. }) => {
                // Closing invalidates RAM authorization but preserves already accepted input.
                if reason == ContinuationNotExecuted::Stopped
                    && self.state.inputs.iter().any(|input| {
                        input.input.id == input_id && input.state == input::InputState::Pending
                    })
                {
                    self.change_input(&input_id, input::InputState::Discarded, false)?;
                }
            }
            Some(StoppedFollowup::Resume { operation_id, .. }) => {
                self.settle_unstarted_resume(&operation_id, reason);
            }
        }
        Ok(true)
    }

    pub(super) fn mark_resume_effective(&mut self) {
        let Some(id) = self.active.as_ref().and_then(|r| r.operation_id.as_ref()) else {
            return;
        };
        if let Some(operation) = self
            .state
            .continuation_operations
            .iter_mut()
            .find(|op| &op.request.operation_id == id)
        {
            operation.disposition = ContinuationDisposition::Effective;
        }
    }

    pub(super) fn continue_message(
        &mut self,
        message: inbox::ThreadMessage,
        options: input::InputDriverOptions,
        receipt: Option<&str>,
    ) -> Result<u64, ThreadError> {
        if let Some(id) = receipt
            && let Some(saved) = inbox::message_receipt(&self.state, id, &message)?
        {
            return Ok(saved.sequence);
        }
        if let Some(sequence) = self.accepted_message_receipt(&message)? {
            return Ok(sequence);
        }
        self.validate_continuation_admission()?;
        let sequence =
            self.receive_message(message, inbox::MessageWake::Resume(options), receipt)?;
        self.driver.enable(options);
        self.publish_snapshot();
        Ok(sequence)
    }

    pub(super) fn cancel_turn_tasks(&mut self, turn_id: &str) -> Result<(), ThreadError> {
        let tasks: Vec<_> = self
            .state
            .tasks
            .values()
            .filter(|task| {
                !task.status.is_terminal()
                    && task.turn_id == turn_id
                    && self.executions.token(&task.id).is_some()
            })
            .map(|task| task.id.clone())
            .collect();
        for task in tasks {
            self.cancel_task(&task)?;
        }
        Ok(())
    }

    fn validate_continuation_admission(&mut self) -> Result<(), ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.execution_is_sealed() {
            return Err(ThreadError::Closed);
        }
        if self
            .state
            .interactions
            .values()
            .any(|record| record.state == interactions::InteractionState::Pending)
            || self
                .state
                .permissions
                .values()
                .any(|record| record.state == permissions::PermissionState::Pending)
        {
            return Err(ThreadError::PendingInteraction);
        }
        self.admit_cold();
        self.sync_storage_signal();
        if self.cold_error.is_some() || self.state.persistence.resume_required {
            return Err(self.storage_fault_error());
        }
        Ok(())
    }

    /// Describe the interrupted source, not a new user turn. Detailed, ordered tool results
    /// already live in the confirmed context; the note only adds the recovery decision.
    pub(super) fn continuation_context(&self) -> Option<ContextRecord> {
        let point = self.state.continuation.as_ref()?;
        let reason = match point.reason? {
            ContinuationReason::UserStop => "The user stopped the previous execution.",
            ContinuationReason::HostShutdown => {
                "The host stopped the previous execution during shutdown."
            }
            ContinuationReason::ProcessInterrupted => {
                "The previous process ended before execution settled."
            }
            ContinuationReason::StepLimit => "The previous execution reached its step limit.",
            ContinuationReason::ExecutionFailed => {
                "The previous execution failed before completing."
            }
        };
        let source = point.source_turn_id.as_deref().unwrap_or(&point.id);
        let unknown = self.state.context.records.iter().any(|record| {
            record.turn_id == point.source_turn_id && record.id.starts_with("current:unknown:")
        });
        let cancellation = self.state.tasks.values().any(|task| {
            point.source_turn_id.as_deref() == Some(task.turn_id.as_str())
                && matches!(
                    task.status,
                    task::TaskStatus::Cancelled | task::TaskStatus::Interrupted
                )
        });
        let mut text = reason.to_owned();
        if unknown {
            text.push_str(" Some tool outcomes are unknown; those operations were not replayed.");
        }
        if cancellation {
            text.push_str(" Cancellation does not undo effects already produced.");
        }
        if unknown || cancellation {
            text.push_str(" Before repeating unfinished operations, verify actual side effects.");
        }
        Some(ContextRecord {
            id: format!("continuation-context:{source}"),
            turn_id: None,
            source: ContextSource::RuntimeFact {
                source_id: "execution-continuation".into(),
            },
            content: vec![ContextContent::Text { text: text.into() }],
            tool_data: Default::default(),
            tool_calls: Vec::new(),
        })
    }

    pub(super) fn form_continuation(
        &mut self,
        reason: ContinuationReason,
        source_turn_id: Option<String>,
        source: &str,
    ) {
        if self
            .state
            .continuation
            .as_ref()
            .is_some_and(|p| p.same_fact(source_turn_id.as_deref(), Some(reason)))
        {
            return;
        }
        let mut point = ContinuationPoint::new(
            self.state.commit_sequence,
            source,
            source_turn_id,
            Some(reason),
        );
        point.id = uuid::Uuid::new_v4().to_string();
        self.state.continuation = Some(point);
    }

    pub(super) fn stop_cleanup_pending(&self, turn_id: &str) -> bool {
        self.state.tasks.values().any(|task| {
            !task.status.is_terminal()
                && self
                    .executions
                    .token(&task.id)
                    .is_some_and(|token| task.turn_id == turn_id || token.is_cancelled())
        })
    }

    /// Wait in the owner loop for explicit stop cleanup, servicing the owner throughout.
    pub(super) fn continuation_ready(&mut self) -> bool {
        let Some(turn_id) = self.stopping_turn.as_deref() else {
            return true;
        };
        if self
            .state
            .turns
            .iter()
            .any(|turn| turn.turn_id == turn_id && turn.state == TurnState::Running)
            || self.stop_cleanup_pending(turn_id)
        {
            return false;
        }
        let turn_id = self.stopping_turn.take().expect("checked stopping turn");
        self.finish_execution(&turn_id);
        self.publish_snapshot();
        true
    }

    pub(super) fn driveable(&self, record: &input::InputRecord) -> bool {
        record.state == input::InputState::Pending
            && record.input.purpose.is_message()
            && !matches!(
                self.state.input_installations.get(&record.input.id),
                Some(input::InputInstallation::Failed(_))
            )
    }
}
