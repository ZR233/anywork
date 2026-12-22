//! Frozen model operations and the single synchronous result reducer.
use super::execution::{PrimaryCompletion, PrimaryWork, RunReply, SamplingSteer};
use super::*;

pub(super) struct StepSeed {
    pub(super) content: Vec<ContextContent>,
    pub(super) retry_of: Option<String>,
    pub(super) recovery_error: Option<Arc<ModelError>>,
    pub(super) protect_from_steer: bool,
}

impl StepSeed {
    pub(super) fn initial(content: Vec<ContextContent>, retry_of: Option<String>) -> Self {
        Self {
            content,
            retry_of,
            recovery_error: None,
            protect_from_steer: false,
        }
    }

    pub(super) fn next() -> Self {
        Self::initial(Vec::new(), None)
    }
}

pub(super) struct StepInputs {
    pub(super) records: Vec<ContextRecord>,
    pub(super) input_ids: Vec<String>,
    pub(super) inbox_through: u64,
}

pub(super) enum ReducedModel {
    Output(Box<ModelStepOutput>),
    Steered,
}

pub(super) struct StepWork {
    pub(super) input: StepInput,
    pub(super) plan: crate::tool::opaque::ToolPlan,
    pub(super) retry_of: Option<String>,
    pub(super) inputs: StepInputs,
    pub(super) context: ContextSnapshot,
    pub(super) base_context_revision: u64,
    pub(super) tool_projection: Option<OpaquePayload>,
    pub(super) interaction_generation: u64,
    pub(super) admitted_attempt: Option<RequestAttempt>,
    pub(super) recovery_error: Option<Arc<ModelError>>,
    pub(super) compaction_applied: bool,
}

impl StepWork {
    pub(super) fn repair_failure(&self, repair: ThreadError) -> ThreadError {
        with_model_repair(self.recovery_error.clone(), repair)
    }
}

pub(super) fn with_model_repair(
    primary: Option<Arc<ModelError>>,
    repair: ThreadError,
) -> ThreadError {
    match primary {
        Some(primary) if !matches!(repair, ThreadError::Cancelled) => ThreadError::ModelRepair {
            primary,
            repair: Arc::new(repair),
        },
        _ => repair,
    }
}

impl Owner {
    fn output_violation(
        &self,
        attempt_id: &str,
        revision: u64,
        output: &ModelStepOutput,
    ) -> Option<ModelOutputViolation> {
        if output.attempt_id != attempt_id {
            return Some(ModelOutputViolation::AttemptIdentity {
                expected: attempt_id.into(),
                actual: output.attempt_id.clone(),
            });
        }
        if output.base_context_revision != revision {
            return Some(ModelOutputViolation::ContextRevision {
                expected: revision,
                actual: output.base_context_revision,
            });
        }
        let mut ids = std::collections::BTreeSet::new();
        for call in &output.tool_calls {
            if call.call_id.is_empty() {
                return Some(ModelOutputViolation::EmptyCallIdentity);
            }
            // Call identity is global to the Thread: a call already admitted by the current context,
            // or by the independent live ledger of the current Turn must never be re-declared. The
            // ledger outlives any compaction of the attempts that declared those calls, so a long
            // Turn keeps its duplicate-call protection after its finished attempts leave the
            // resident set.
            if !ids.insert(&call.call_id)
                || self.state.live_calls.contains_key(&call.call_id)
                || self.state.context.records.call(&call.call_id).is_some()
            {
                return Some(ModelOutputViolation::DuplicateCallIdentity {
                    call_id: call.call_id.clone(),
                });
            }
        }
        None
    }

    pub(super) fn validate_step_identity(&self, input: &StepInput) -> Result<(), ThreadError> {
        if self.current_saved_lifecycle.is_some() {
            return Err(ThreadError::CurrentPaused);
        }
        if input.turn_id.is_empty()
            || input.attempt_id.is_empty()
            || self.state.attempt_ids.contains_key(&input.attempt_id)
            || self
                .state
                .context
                .records
                .contains_id(&format!("{}:input", input.attempt_id))
            || self
                .state
                .context
                .records
                .contains_id(&format!("{}:output", input.attempt_id))
            || self
                .state
                .attempts
                .iter()
                .any(|attempt| attempt.attempt_id == input.attempt_id)
        {
            return Err(ThreadError::InvalidIdentity);
        }
        Ok(())
    }

    /// Publishes the explicit model execution phase at the exact boundary it describes.
    pub(super) fn enter_model_execution(&mut self, phase: ModelExecutionPhase) {
        if self.state.model_execution == Some(phase) {
            return;
        }
        self.state.model_execution = Some(phase);
        self.publish_snapshot();
    }

    pub(super) fn model_boundary_open(&mut self) -> bool {
        self.storage_admission_ready() && self.model_gate_open()
    }

    fn model_gate_open(&self) -> bool {
        !self.has_pending_interaction()
            && !self.has_pending_permission()
            && (self.recovering_request() || !self.has_pending_model_switch())
    }

    pub(super) fn recovering_request(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|run| run.recovering_request)
    }

    pub(super) fn candidate_gate_open(&self, interaction_generation: u64) -> bool {
        self.interaction_generation == interaction_generation
            && self.model_gate_open()
            && self.active.as_ref().is_none_or(|run| {
                run.recovering_request
                    || run
                        .request_selector
                        .as_ref()
                        .is_none_or(|inputs| inputs.validate(&self.state.extensions).is_ok())
            })
    }

    pub(super) fn try_model_boundary(
        &mut self,
        starting_next_step: bool,
    ) -> Result<bool, ThreadError> {
        if !self.recovering_request() {
            self.install_ready_bundle();
        }
        self.check_turn_terminal()?;
        if self.model_boundary_open() && !(starting_next_step && self.turn_admission_held()) {
            return Ok(true);
        }
        if self.state.model_execution.take().is_some() {
            self.publish_snapshot();
        }
        self.note_execution_waiting();
        Ok(false)
    }

    pub(super) fn allocate_step(
        &mut self,
        content: Vec<ContextContent>,
    ) -> Result<StepInput, ThreadError> {
        let run = self.active.as_mut().expect("model step owns a run");
        let attempt_id = if let Some(attempt) = run.next_attempt.take() {
            attempt
        } else {
            let seq = run.attempt_seq;
            run.attempt_seq = seq.checked_add(1).ok_or(ThreadError::RevisionExhausted)?;
            let prefix = run.input.attempt_prefix.clone();
            self.turn_attempt_identity(&prefix, seq)
        };
        let run = self.active.as_ref().unwrap();
        Ok(StepInput {
            turn_id: run.input.turn_id.clone(),
            cancellation: run.turn_cancel.clone(),
            attempt_id,
            content,
        })
    }

    pub(super) fn begin_request_target_preparation(
        &mut self,
    ) -> Option<(extensions::ExtensionInputs, u64)> {
        let policy = self.request_preparation.clone()?;
        if self.recovering_request() {
            return None;
        }
        let inputs =
            extensions::ExtensionInputs::capture(&self.state.extensions, &[&policy.selector]);
        let revision = self.state.runtime_bundle.revision;
        let prepare = (policy.prepare)();
        self.primary = Some(PrimaryWork::new(
            self.model
                .as_ref()
                .is_some_and(DynModelSession::is_available),
            async move { PrimaryCompletion::RequestTarget(prepare.await) },
        ));
        Some((inputs, revision))
    }

    pub(super) fn settle_request_target_preparation(
        &mut self,
        inputs: extensions::ExtensionInputs,
        revision: u64,
        retried_stale: bool,
        result: Result<String, ThreadError>,
        receipt: Option<runtime_bundle::RuntimeBundleReceipt>,
    ) -> Result<Option<bool>, ThreadError> {
        if inputs.validate(&self.state.extensions).is_err() {
            return Ok(Some(false));
        }
        if let Some(error) = receipt.and_then(|receipt| receipt.installation_error())
            && !matches!(*error, ThreadError::StaleRuntimeBundle)
        {
            return Err(ThreadError::RuntimeInstallation(error));
        }
        match result {
            Ok(target) if self.state.runtime_bundle.model_identity.as_deref() == Some(&target) => {
                self.active.as_mut().unwrap().request_selector = Some(inputs);
                Ok(None)
            }
            Ok(_) | Err(ThreadError::StaleRuntimeBundle) => {
                // Allow a resample after an external invalidation, but don't spin forever
                // when neither the selector nor the installed package makes progress.
                if retried_stale && revision == self.state.runtime_bundle.revision {
                    Err(ThreadError::StaleRuntimeBundle)
                } else {
                    Ok(Some(revision == self.state.runtime_bundle.revision))
                }
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn begin_step_context_preparation(
        &mut self,
        step: &mut StepWork,
        forced: bool,
    ) -> Result<Option<bool>, ThreadError> {
        self.enter_model_execution(ModelExecutionPhase::PreparingContext);
        let work = self.start_context_preparation(
            &step.input,
            &mut step.plan,
            &step.inputs.records,
            forced,
            step.compaction_applied && !forced,
            if forced {
                step.retry_of.as_deref()
            } else {
                None
            },
        )?;
        let Some(work) = work else {
            return if forced {
                Err(ThreadError::InvalidContext)
            } else {
                Ok(Some(false))
            };
        };
        self.primary = Some(PrimaryWork::new(false, async move {
            PrimaryCompletion::Preparation(work.await)
        }));
        Ok(None)
    }

    pub(super) fn settle_step_context_preparation(
        &mut self,
        step: &mut StepWork,
        completion: context_preparation::PreparationCompletion,
        forced: bool,
    ) -> Result<bool, ThreadError> {
        let has_candidate = completion.has_compaction_candidate();
        let result = self.finish_context_preparation(
            &step.input,
            &mut step.plan,
            completion,
            forced && step.recovery_error.is_some(),
        );
        // A compaction candidate carries actual inference/accounting and cannot be replayed.
        if has_candidate
            && matches!(
                result,
                Err(ThreadError::ContextConflict { .. } | ThreadError::ExtensionConflict { .. })
            )
        {
            step.compaction_applied = true;
        }
        let compacted = result?;
        if forced && !compacted {
            return Err(ThreadError::InvalidContext);
        }
        Ok(compacted)
    }

    pub(super) fn check_model_admission(&mut self) -> Result<(), ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        if self.interrupt.execution_is_sealed() {
            return Err(ThreadError::Cancelled);
        }
        if !self
            .model
            .as_ref()
            .is_some_and(DynModelSession::is_available)
        {
            return Err(ThreadError::ModelUnavailable);
        }
        if self.has_pending_interaction() {
            return Err(ThreadError::PendingInteraction);
        }
        if !self.pending.is_empty() {
            return Err(ThreadError::PendingTools);
        }
        Ok(())
    }

    pub(super) fn freeze_step(
        &mut self,
        input: &StepInput,
        plan: crate::tool::opaque::ToolPlan,
        retry_of: Option<String>,
    ) -> Result<StepWork, ThreadError> {
        self.validate_step_identity(input)?;
        self.check_model_admission()?;
        self.begin_current_step(input, &plan);
        let inputs = self.collect_step_inputs(input, retry_of.as_deref());
        if let Some(run) = self.active.as_mut() {
            run.current_step_inputs = inputs.input_ids.clone();
        }
        tracing::trace!(
            turn_id = %input.turn_id,
            attempt_id = %input.attempt_id,
            input_count = inputs.input_ids.len(),
            record_count = inputs.records.len(),
            inbox_through = inputs.inbox_through,
            "step_inputs_collected"
        );
        let step = StepWork {
            input: StepInput {
                turn_id: input.turn_id.clone(),
                attempt_id: input.attempt_id.clone(),
                content: input.content.clone(),
                cancellation: input.cancellation.clone(),
            },
            plan,
            retry_of,
            inputs,
            context: self.state.context.clone(),
            base_context_revision: self.state.context.revision,
            tool_projection: None,
            interaction_generation: self.interaction_generation,
            admitted_attempt: None,
            recovery_error: None,
            compaction_applied: false,
        };
        Ok(step)
    }

    pub(super) fn collect_step_inputs(
        &self,
        input: &StepInput,
        retry_of: Option<&str>,
    ) -> StepInputs {
        let correcting = retry_of.is_some_and(|source| {
            self.state.attempts.last().is_some_and(|previous| {
                previous.attempt_id == source
                    && matches!(
                        &previous.status,
                        AttemptStatus::Rejected { reason } if reason.is_correctable()
                    )
            })
        });
        // One immutable batch feeds the hook, prepare, hash and admission. A later refresh
        // discards the entire unexecuted candidate rather than editing this batch in place.
        let (messages, consumed_messages) = if retry_of.is_none() || correcting {
            self.message_context(&input.turn_id)
        } else {
            (Vec::new(), self.state.consumed_messages)
        };
        let collect_pending = (retry_of.is_none() || correcting)
            && !matches!(
                self.active.as_ref().map(|r| &r.reply),
                Some(RunReply::Step(_) | RunReply::Compact(_))
            );
        let (pending_records, pending_input_ids) = if collect_pending {
            self.pending_immediate_context(&input.turn_id)
        } else {
            (Vec::new(), Vec::new())
        };
        let mut frozen_input = messages;
        if collect_pending
            && let Some(record) = self
                .active
                .as_ref()
                .and_then(|run| run.recovery_context.as_ref())
            && !self
                .state
                .context
                .records
                .iter()
                .any(|previous| previous.id == record.id)
        {
            frozen_input.push(record.clone());
        }
        if !input.content.is_empty() {
            frozen_input.push(ContextRecord {
                tool_data: Default::default(),
                tool_calls: Vec::new(),
                id: format!("{}:input", input.attempt_id),
                turn_id: Some(input.turn_id.clone()),
                source: if correcting {
                    ContextSource::Runtime {
                        source_id: "model-output-correction".into(),
                    }
                } else {
                    ContextSource::User
                },
                content: input.content.clone(),
            });
        }
        frozen_input.extend(pending_records);

        StepInputs {
            records: frozen_input,
            input_ids: pending_input_ids,
            inbox_through: consumed_messages,
        }
    }

    pub(super) fn has_new_deliverable_input(&self, batch: &StepInputs) -> bool {
        if self.has_fresh_steer() {
            return true;
        }
        let through = self.state.wake_messages_through;
        !self.turn_admission_held()
            && self.has_eligible_inbox_wake()
            && through > batch.inbox_through
            && self
                .state
                .inbox
                .iter_after(batch.inbox_through)
                .any(|record| {
                    record.sequence <= through
                        && (record.is_task_completion()
                            || (record.sequence == through
                                && !record.is_program_tick()
                                && record.message.payload.format() != "pl.core.wake-timer"))
                })
    }

    pub(super) fn commit_step_inputs(
        &mut self,
        inputs: &StepInputs,
        turn_id: &str,
        attempt_id: &str,
    ) -> Result<(), ThreadError> {
        self.validate_pending_inputs(&inputs.input_ids)?;
        let ran_queued_work = inputs.inbox_through > self.state.consumed_messages
            || inputs.input_ids.iter().any(|id| {
                self.state
                    .inputs
                    .iter()
                    .any(|record| record.input.id == *id && record.input.purpose.is_message())
            });
        self.consume_pending_inputs(&inputs.input_ids, turn_id, attempt_id)?;
        // Commit only the frozen prefix, including ticks suppressed by a same-source terminal.
        inbox::consume_through(&mut self.state, inputs.inbox_through)?;
        if ran_queued_work {
            self.state.continuation = None;
        }
        Ok(())
    }

    pub(super) fn freeze_request_context(
        &mut self,
        input: &[ContextRecord],
    ) -> Result<ContextSnapshot, ThreadError> {
        let mut context = self.state.context.clone();
        if !input.is_empty() {
            context.revision = context
                .revision
                .checked_add(1)
                .ok_or(ThreadError::RevisionExhausted)?;
            context.records.extend(input.iter().cloned());
        }

        // Restores and replacements can reuse a revision. Validate the immutable allocation.
        if !self
            .validated_context
            .as_ref()
            .is_some_and(|validated| validated.ptr_eq(&context.records))
        {
            context.validate_complete()?;
            self.validated_context = Some(context.records.clone());
        }
        Ok(context)
    }

    pub(super) fn build_model_request(&mut self, mut step: StepWork) -> Result<(), ThreadError> {
        let StepWork {
            ref input,
            ref plan,
            ref inputs,
            ..
        } = step;
        self.enter_model_execution(ModelExecutionPhase::BuildingRequest);
        let context = self.freeze_request_context(&inputs.records)?;
        // The preparation and its stream share the reliable output reservation.
        let output_budget = self
            .operation_budgets
            .get(&input.attempt_id)
            .cloned()
            .ok_or(ThreadError::InvalidIdentity)?;
        let (stream, observations) = crate::model::ModelStreamSender::channel(
            &input.turn_id,
            &input.attempt_id,
            Arc::new(crate::model::ModelOutputPort::new(output_budget.clone())),
        );
        let context_size_tokens = match self.capacity {
            ContextCapacity::Unbounded => None,
            ContextCapacity::RequireExact { max_input_tokens }
            | ContextCapacity::AcceptApproximate { max_input_tokens }
            | ContextCapacity::AllowUnknown { max_input_tokens } => Some(max_input_tokens),
        };
        let stream = stream.with_telemetry(Arc::new(self.observation.bind_foreground(
            &input.turn_id,
            &input.attempt_id,
            context_size_tokens,
        )));
        self.model_progress = Some((input.attempt_id.clone(), observations));
        let (members, member_receiver) =
            crate::model::MemberAdmissionSender::channel(&input.turn_id, &input.attempt_id);
        let members = members.with_output(output_budget.clone());
        let member_registry = members.registry();
        let stream = stream.with_member_observer(
            members,
            step.recovery_error
                .as_ref()
                .and_then(|error| error.context_recovery.as_deref())
                .cloned(),
            Some(self.model_call_port(Some(input.turn_id.clone()), input.attempt_id.clone())),
        );
        let tools = plan.declarations();
        if tools.len() != 5 {
            return Err(ThreadError::MissingNativeControls);
        }
        let member_call =
            super::model_members::MemberCall::new(member_receiver, input, member_registry);
        let request = ModelRequest {
            tool_call_mode: plan.call_mode(),
            solo_tool_ids: plan.solo_tool_ids(),
            stream: Some(stream),
            cache_scope_id: self.cache_scope_id.clone(),
            thread_id: self.id.clone(),
            turn_id: input.turn_id.clone(),
            attempt_id: input.attempt_id.clone(),
            context: context.clone(),
            tools,
            committed_private_context: self.state.private_context.clone(),
            resources: self.resources.clone(),
            cancellation: member_call.sampling_cancel.clone(),
        };
        if let Some(call) = &mut self.current_call {
            call.tools = request.tools.clone();
            call.tool_call_mode = request.tool_call_mode;
            call.solo_tool_ids = request.solo_tool_ids.clone();
        }
        self.model_members = Some(member_call);
        step.base_context_revision = self.state.context.revision;
        step.context = context;
        let mut model = self.model.take().ok_or(ThreadError::ModelUnavailable)?;
        self.enter_model_execution(ModelExecutionPhase::PreparingRequest);
        let available = model.is_available();
        self.primary = Some(super::execution::PrimaryWork::new(available, async move {
            let result = model.prepare(request).await;
            super::execution::PrimaryCompletion::PreparedModel {
                model,
                step,
                result,
            }
        }));
        Ok(())
    }

    pub(super) fn admit_prepared_model(
        &mut self,
        mut step: StepWork,
        prepared: crate::model::PreparedModelCall,
    ) -> Result<(), ThreadError> {
        let StepWork {
            ref input,
            ref plan,
            ref inputs,
            ref context,
            ..
        } = step;
        let input_revision = context.revision;
        if input.cancellation.is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
        if self.state.context.revision != step.base_context_revision {
            return Err(ThreadError::ContextConflict {
                expected: step.base_context_revision,
                actual: self.state.context.revision,
            });
        }
        let tools = plan.declarations();
        let input_estimate = prepared.input_estimate();
        let request_metadata = prepared.request_metadata().cloned();
        let usage_binding = prepared.usage_binding().cloned();
        let tool_projection = prepared.tool_projection().cloned();
        if let Some(call) = &mut self.current_call {
            call.prepared_parameters = request_metadata.clone();
        }
        self.model_draft = prepared.draft().cloned();
        // Capacity and storage admission happen before dispatch; they are waits on the host, not on
        // the model implementation.
        self.enter_model_execution(ModelExecutionPhase::Admitting);
        self.capacity.admit(input_estimate)?;
        self.check_model_admission()?;
        let mut attempts = self.state.attempts.to_vec();
        attempts.push(RequestAttempt {
            turn_id: input.turn_id.clone(),
            attempt_id: input.attempt_id.clone(),
            retry_of: step.retry_of.clone(),
            input_revision,
            status: AttemptStatus::Running,
            usage: None,
            facts: Some(AttemptFacts {
                input_record_count: context.records.len(),
                input_hash: Some(
                    crate::model::model_input_hash(
                        &context.records,
                        &tools,
                        plan.call_mode(),
                        &plan.solo_tool_ids(),
                    )
                    .map_err(|_| ThreadError::InvalidContext)?,
                ),
                request_metadata,
                usage_binding,
                tool_projection: tool_projection.clone(),
                tools,
                outcome: AttemptOutcome::Running,
                input_estimate,
            }),
        });
        step.admitted_attempt = attempts.last().cloned();
        // Consumption can retire the task/permission that still owns an undelivered result.
        // Keep the entire synchronous admission atomic, including the owner fields outside state:
        // no snapshot may expose it until publish has reserved both resource cuts.
        let previous = self.state.clone();
        let previous_current = self.current_call.clone();
        let previous_retry_plan = self.retry_plan.clone();
        let admission = (|| {
            self.commit_step_inputs(inputs, &input.turn_id, &input.attempt_id)?;
            self.retry_plan = Some((input.attempt_id.clone(), plan.clone()));
            self.state.context = context.clone();
            // Direct input enters confirmed context and loses its temporary ownership in this
            // same synchronous transition. Streaming cannot be published before this point.
            if let Some(call) = &mut self.current_call {
                call.phase = current::SavedModelPhase::Preparing {
                    pending_step_input: None,
                };
            }
            self.current_model_running = true;
            self.mark_resume_effective();
            self.state.attempts = attempts.into();
            self.state
                .attempt_ids
                .insert(input.attempt_id.clone(), input.turn_id.clone());
            // The attempt is now running the prepared provider call; streaming output is observed
            // through the model progress sender.
            self.state.model_execution = Some(ModelExecutionPhase::Running);
            // Running is input metadata and uses ordinary history queue admission.
            self.publish()
        })();
        if let Err(error) = admission {
            self.state = previous;
            self.current_call = previous_current;
            self.retry_plan = previous_retry_plan;
            self.current_model_running = false;
            return Err(error);
        }
        drop((previous, previous_retry_plan));
        if let Some(run) = self.active.as_mut()
            && run.recovery_context.as_ref().is_some_and(|note| {
                step.inputs
                    .records
                    .iter()
                    .any(|record| record.id == note.id)
            })
        {
            run.recovery_context = None;
        }
        step.tool_projection = tool_projection;
        let model = self.model.take().ok_or(ThreadError::ModelUnavailable)?;
        let available = model.is_available();
        self.primary = Some(super::execution::PrimaryWork::new(available, async move {
            let exit = prepared.execute_with_current().await;
            super::execution::PrimaryCompletion::Model { model, step, exit }
        }));
        Ok(())
    }

    pub(super) fn reduce_model_result(
        &mut self,
        step: &StepWork,
        exit: crate::model::ModelCallExit,
        steer: SamplingSteer,
    ) -> Result<ReducedModel, ThreadError> {
        let input = &step.input;
        let plan = &step.plan;
        let input_revision = step.context.revision;
        let output_revision = input_revision
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        let tool_context = step.context.clone();
        let tool_projection = step.tool_projection.clone();
        self.current_model_running = false;
        self.model_draft = None;
        self.current_snapshot_missing = exit.current.is_none();
        if let Some(stream) = exit.current
            && let Some(call) = &mut self.current_call
        {
            call.phase = current::SavedModelPhase::Streaming { stream };
        }
        let mut attempts = self.state.attempts.to_vec();
        if let Some(admitted) = &step.admitted_attempt {
            if let Some(attempt) = attempts
                .iter_mut()
                .find(|a| a.attempt_id == admitted.attempt_id)
            {
                *attempt = admitted.clone();
            } else {
                attempts.push(admitted.clone());
            }
        }
        let member_error = self.finish_model_members(&input.attempt_id);
        let call_cancelled = self
            .model_members
            .as_ref()
            .is_some_and(|call| call.cancellation.is_cancelled());
        let cancelled =
            input.cancellation.is_cancelled() || (call_cancelled && member_error.is_none());
        let steered = steer == SamplingSteer::Requested
            && !cancelled
            && member_error.is_none()
            && self.state.lifecycle == ThreadLifecycle::Open
            && !self.lifecycle.is_closing()
            && self.stopping_turn.is_none()
            && self.active.as_ref().is_some_and(|run| {
                run.fault.is_none() && !run.is_turn_cancelled(self.interrupt.is_closing())
            })
            && self
                .model_members
                .as_ref()
                .is_some_and(|call| call.sampling_cancel.is_cancelled())
            && exit
                .result
                .as_ref()
                .is_err_and(|error| error.kind == crate::model::ModelFailureKind::Cancelled);
        let steer_elapsed = self
            .model_members
            .as_ref()
            .and_then(|call| call.steer_requested_at)
            .map(|started| started.elapsed());
        // A failed member cannot authorize body/tool submission, even if a producer ignores its
        // rejection and returns success. Preserve an existing provider error's receipt and usage.
        let result = match (exit.result, member_error) {
            (Err(error), Some(failure)) if !cancelled => Err(failure.annotate(error)),
            (Ok(output), Some(failure)) => Err(failure.rejected(output.usage)),
            (result, _) => result,
        }
        .map_err(Arc::new);
        if cancelled
            && self.stopping_turn.as_deref() == Some(&input.turn_id)
            && let Err(error) = &result
            && error.kind != crate::model::ModelFailureKind::Cancelled
        {
            self.driver
                .fail(Arc::new(ThreadError::Model(error.clone())));
            self.pause_execution();
        }
        let (outcome, result) = if cancelled {
            (
                AttemptOutcome::Cancelled { result },
                Err(ThreadError::Cancelled),
            )
        } else if steered {
            // Keep the original cancellation receipt and usage, but never submit its partial
            // body, tool arguments or private context as a successful answer.
            (
                AttemptOutcome::Cancelled { result },
                Ok(ReducedModel::Steered),
            )
        } else {
            let violation = result.as_ref().ok().and_then(|output| {
                self.output_violation(&input.attempt_id, input_revision, output)
            });
            match (result, violation) {
                (Err(error), _) => (
                    AttemptOutcome::Failed(error.clone()),
                    Err(ThreadError::Model(error)),
                ),
                (Ok(output), Some(reason)) => (
                    AttemptOutcome::Rejected {
                        output,
                        reason: reason.clone(),
                    },
                    Err(reason.into()),
                ),
                (Ok(output), None) => {
                    let admitted_call_ids = output
                        .tool_calls
                        .iter()
                        .map(|call| call.call_id.clone())
                        .collect::<Vec<_>>();
                    for call in &output.tool_calls {
                        if call.rejection.is_none() {
                            let _ = self.stage_top_level_call(
                                plan,
                                call.clone(),
                                input.turn_id.clone(),
                                tool_context.clone(),
                                tool_projection.clone(),
                            );
                        }
                    }
                    self.state.context.records.push(ContextRecord {
                        tool_data: Default::default(),
                        tool_calls: output.tool_calls.clone(),
                        id: format!("{}:output", input.attempt_id),
                        // 提交记录与 effect/子引用共享同一个稳定 turn id：这里克隆而不是移动，
                        // `input.turn_id` 之后仍要写入 live_calls。
                        turn_id: Some(input.turn_id.clone()),
                        source: ContextSource::Assistant,
                        content: output.content.clone(),
                    });
                    self.state.context.revision = output_revision;
                    self.state.private_context = output.private_context.clone();
                    // No await or observer cut separates the complete output, context, private
                    // context and usage terminal reducer below. The pending outcome is discarded.
                    if let Some(call) = &mut self.current_call {
                        call.phase = current::SavedModelPhase::Applied;
                    }
                    self.current_snapshot_missing = false;
                    for call_id in admitted_call_ids {
                        self.state
                            .live_calls
                            .entry(call_id)
                            .or_insert_with(|| input.turn_id.clone());
                    }
                    (
                        AttemptOutcome::Committed(output.clone()),
                        Ok(ReducedModel::Output(Box::new(output))),
                    )
                }
            }
        };
        let result_category = match &outcome {
            AttemptOutcome::Cancelled { .. } if steered => "steered",
            AttemptOutcome::Cancelled { .. } => "cancelled",
            AttemptOutcome::Committed(_) => "completed",
            AttemptOutcome::Rejected { .. } => "rejected",
            _ => "failed",
        };
        if let Some(attempt) = attempts.last_mut() {
            attempt.status = AttemptStatus::from_outcome(&outcome);
            attempt.usage = attempt_outcome_usage(&outcome).cloned();
            if let Some(facts) = &mut attempt.facts {
                facts.outcome = outcome;
            }
        }
        self.state.attempts = attempts.into();
        // The terminal receiver remains available only until its immutable History handoff has
        // captured the exact producer cut. Current snapshots already exclude non-running attempts.
        // Independently admitted members still have live call-local opaque allocations until the
        // terminal handoff below completes. Their resident reservation is not transferable funding
        // for this terminal effect: use ordinary reliable admission for that encoded copy instead.
        // Calls without retained members keep their original output transfer.
        self.pending_output_claim = if self
            .model_members
            .as_ref()
            .is_some_and(super::model_members::MemberCall::retains_members)
        {
            None
        } else {
            Some(input.attempt_id.clone())
        };
        self.current_snapshot_missing = false;
        if let Some((attempt_id, receiver)) = &self.model_progress {
            let progress = receiver.borrow().clone();
            self.progress_tracker
                .observe(attempt_id, &progress, &self.event_bus);
        }
        self.progress_tracker
            .finish_attempt(&input.attempt_id, &self.event_bus);
        self.model_progress = None;
        self.observation.clear_foreground(&input.attempt_id);
        let published = self.publish();
        published?;
        if steer == SamplingSteer::Requested {
            tracing::debug!(
                turn_id = %input.turn_id,
                attempt_id = %input.attempt_id,
                result = result_category,
                elapsed_ms = steer_elapsed.map_or(0, |elapsed| elapsed.as_millis() as u64),
                "steer_settled"
            );
        }
        // Keep bounded member validation through the final output checks and terminal handoff.
        // Closing ingress above is not permission to release its identity/metadata obligation early.
        self.model_members = None;
        result
    }

    pub(super) fn finish_step(&mut self, attempt_id: &str) {
        if let Some(run) = self.active.as_mut() {
            run.current_step_inputs.clear();
        }
        self.finish_operation_output(attempt_id);
        self.progress_tracker
            .finish_attempt(attempt_id, &self.event_bus);
        self.model_progress = None;
        self.observation.clear_foreground(attempt_id);
        self.model_members = None;
        self.state.model_execution = None;
        self.current_snapshot_missing = false;
        if !self.current_model_running {
            self.model_draft = None;
        }
        self.publish_snapshot();
    }
}

impl crate::model::ModelTelemetry for ApiTelemetrySink {
    fn publish(&self, transport_attempt: u32, elapsed_ms: u64, observation: ApiStatsObservation) {
        Self::publish(self, transport_attempt, elapsed_ms, observation);
    }
}
