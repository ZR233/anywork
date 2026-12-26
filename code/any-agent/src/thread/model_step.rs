//! Frozen model operations and the single synchronous result reducer.
use super::execution::{PrimaryCompletion, PrimaryWork, SamplingSteer};
use super::*;

pub(super) struct StepSeed {
    pub(super) content: Vec<ContextContent>,
    pub(super) retry_of: Option<String>,
    pub(super) recovery_error: Option<Arc<ModelError>>,
}

impl StepSeed {
    pub(super) fn initial(content: Vec<ContextContent>, retry_of: Option<String>) -> Self {
        Self {
            content,
            retry_of,
            recovery_error: None,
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
    base_context_revision: u64,
    preview: Option<ContextSnapshot>,
    pub(super) interaction_generation: u64,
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

    pub(super) fn model_boundary_open(&mut self, interaction: bool) -> bool {
        self.storage_admission_ready() && !interaction && self.model_gate_open()
    }

    fn model_gate_open(&self) -> bool {
        !self.has_pending_permission()
            && (self.recovering_request() || !self.has_pending_model_switch())
    }

    pub(super) fn recovering_request(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|run| run.recovering_request)
    }

    pub(super) fn candidate_gate_open(&self, interaction_generation: u64) -> bool {
        self.interaction_generation == interaction_generation
            && !self.has_pending_interaction()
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
        if self.model_boundary_open(self.has_pending_interaction())
            && !(starting_next_step && self.turn_admission_held())
        {
            return Ok(true);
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

    pub(super) fn begin_step_context_preparation(
        &mut self,
        step: &mut StepWork,
        forced: bool,
    ) -> Result<Option<context_preparation::PreparationWork>, ThreadError> {
        self.enter_model_execution(ModelExecutionPhase::PreparingContext);
        let work = self.start_context_preparation(
            &step.input,
            &mut step.plan,
            &step.inputs.records,
            &step.inputs.input_ids,
            forced,
            step.compaction_applied && !forced,
            if forced {
                step.retry_of.as_deref()
            } else {
                None
            },
        )?;
        if forced && work.is_none() {
            return Err(ThreadError::InvalidContext);
        }
        Ok(work)
    }

    pub(super) fn settle_step_context_preparation(
        &mut self,
        step: &mut StepWork,
        completion: context_preparation::PreparationCompletion,
        forced: bool,
    ) -> Result<bool, ThreadError> {
        let has_candidate = completion.has_compaction_candidate();
        step.preview = Some(completion.preview().clone());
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
            preview: None,
            interaction_generation: self.interaction_generation,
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
        let include_messages = retry_of.is_none() || correcting;
        let (messages, consumed_messages) = if include_messages {
            self.message_context(&input.turn_id)
        } else {
            (Vec::new(), self.state.consumed_messages)
        };
        let collect_pending =
            include_messages && self.active.as_ref().is_some_and(|run| run.reply.is_turn());
        let (pending_records, pending_input_ids) = if collect_pending {
            self.pending_immediate_context(&input.turn_id)
        } else {
            (Vec::new(), Vec::new())
        };
        let mut frozen_input = messages;
        if collect_pending && let Some(run) = &self.active {
            frozen_input.extend(
                run.recovery_context
                    .iter()
                    .filter(|record| !self.state.context.records.contains_id(&record.id))
                    .cloned(),
            );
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

    pub(super) fn build_model_request(
        &mut self,
        candidate: Box<execution::StepCandidate>,
        mut step: StepWork,
    ) -> Result<(), ThreadError> {
        let StepWork {
            ref input,
            ref plan,
            ref inputs,
            ..
        } = step;
        self.enter_model_execution(ModelExecutionPhase::BuildingRequest);
        // The preview belongs to this frozen batch only. A replacement may reuse a revision.
        let live = &self.state.context;
        let context = match step.preview.take() {
            Some(preview)
                if step.context.revision == live.revision
                    && step.context.records.ptr_eq(&live.records) =>
            {
                preview
            }
            _ => self.freeze_request_context(&inputs.records)?,
        };
        let output_budget = self.register_model_output(&input.attempt_id);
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
        let members = members.with_output(output_budget);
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
        self.primary = Some(PrimaryWork::new(available, async move {
            let result = model.prepare(request).await;
            PrimaryCompletion::PreparedModel {
                candidate,
                model,
                step,
                result,
            }
        }));
        Ok(())
    }

    pub(super) fn admit_prepared_model(
        &mut self,
        step: StepWork,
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
        let facts = Box::new(AttemptFacts {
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
            tool_projection,
            tools,
            outcome: AttemptOutcome::Running,
            input_estimate,
        });
        let mut attempts = self.state.attempts.to_vec();
        attempts.push(RequestAttempt {
            turn_id: input.turn_id.clone(),
            attempt_id: input.attempt_id.clone(),
            retry_of: step.retry_of.clone(),
            input_revision,
            status: AttemptStatus::Running,
            usage: None,
            facts: Some((*facts).clone()),
        });
        // Consumption can retire the task/permission that still owns an undelivered result.
        // Keep the entire synchronous admission atomic, including the owner fields outside state:
        // no snapshot may expose it until publish has reserved both resource cuts.
        let previous = self.state.clone();
        let previous_current = self.current_call.clone();
        let previous_retry_plan = self.retry_plan.clone();
        let admission = (|| {
            let writes = if let Some(hook) = &self.context_preparation {
                let mut selected: Vec<_> = self
                    .state
                    .inputs
                    .iter()
                    .filter(|record| inputs.input_ids.contains(&record.input.id))
                    .collect();
                selected.sort_unstable_by_key(|record| record.ordinal);
                hook.consumed_input_extensions(&input.turn_id, &selected, &self.state.extensions)?
            } else {
                Vec::new()
            };
            self.commit_step_inputs(inputs, &input.turn_id, &input.attempt_id)?;
            if !writes.is_empty() {
                extensions::stage_extensions(&mut self.state, writes)?;
            }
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
        if let Some(run) = self.active.as_mut() {
            run.recovery_context
                .retain(|note| !self.state.context.records.contains_id(&note.id));
        }
        let model = self.model.take().ok_or(ThreadError::ModelUnavailable)?;
        let available = model.is_available();
        self.primary = Some(PrimaryWork::new(available, async move {
            let exit = prepared.execute_with_current().await;
            PrimaryCompletion::Model {
                model,
                step,
                facts,
                exit,
            }
        }));
        Ok(())
    }

    /// Settle synchronously before the next command can observe the attempt.
    pub(super) fn reduce_model_result(
        &mut self,
        step: &StepWork,
        facts: AttemptFacts,
        exit: crate::model::ModelCallExit,
    ) -> Result<ReducedModel, ThreadError> {
        let input = &step.input;
        let Some(output_revision) = step.context.revision.checked_add(1) else {
            self.finish_model_observation(&input.attempt_id);
            return Err(ThreadError::RevisionExhausted);
        };
        self.current_model_running = false;
        self.model_draft = None;
        self.current_snapshot_missing = exit.current.is_none();
        if let Some(stream) = exit.current
            && let Some(call) = &mut self.current_call
        {
            call.phase = current::SavedModelPhase::Streaming { stream };
        }

        let failure = self.finish_model_members(&input.attempt_id);
        let steer = self
            .model_members
            .as_ref()
            .expect("running model call")
            .steer;
        let (outcome, result) = self.classify_response(step, exit.result, failure);
        if let AttemptOutcome::Committed(output) = &outcome {
            self.commit_model_output(step, &facts, output, output_revision);
        } else if matches!(&result, Ok(ReducedModel::Steered))
            || (matches!(&result, Err(ThreadError::Cancelled))
                && self.stopping_turn.as_deref() == Some(&input.turn_id)
                && self.is_user_stop_settling())
        {
            self.current_call = None;
            self.retain_interrupted_reply(input, output_revision);
        }
        self.record_attempt_outcome(input, facts, outcome);
        self.publish_model_result(&input.attempt_id)?;
        if let SamplingSteer::Requested(started) = steer {
            let category = match &result {
                Ok(ReducedModel::Steered) => "steered",
                Ok(ReducedModel::Output(_)) => "completed",
                Err(ThreadError::Cancelled) => "cancelled",
                Err(ThreadError::ModelOutput(_)) => "rejected",
                Err(_) => "failed",
            };
            tracing::debug!(
                turn_id = %input.turn_id,
                attempt_id = %input.attempt_id,
                result = category,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "steer_settled"
            );
        }
        result
    }

    fn classify_response(
        &mut self,
        step: &StepWork,
        result: Result<ModelStepOutput, ModelError>,
        failure: Option<model_members::MemberFailure>,
    ) -> (AttemptOutcome, Result<ReducedModel, ThreadError>) {
        let input = &step.input;
        let call = self.model_members.as_ref().expect("running model call");
        let cancelled = input.cancellation.is_cancelled()
            || (call.cancellation.is_cancelled() && failure.is_none());
        let steered = matches!(call.steer, SamplingSteer::Requested(_))
            && failure.is_none()
            && self.state.lifecycle == ThreadLifecycle::Open
            && !self.lifecycle.is_closing()
            && self.stopping_turn.is_none()
            && self.active.as_ref().is_some_and(|run| {
                run.fault.is_none() && !run.is_turn_cancelled(self.interrupt.is_closing())
            })
            && call.sampling_cancel.is_cancelled()
            && result
                .as_ref()
                .is_err_and(|error| error.kind == crate::model::ModelFailureKind::Cancelled);

        // A refused member overrides producer success. Preserve provider errors and usage.
        let result = match (result, failure) {
            (Err(error), Some(failure)) if !cancelled => Err(failure.annotate(error)),
            (Ok(output), Some(failure)) => Err(failure.rejected(output.usage)),
            (result, _) => result,
        }
        .map_err(Arc::new);
        if cancelled {
            if self.stopping_turn.as_deref() == Some(&input.turn_id)
                && let Err(error) = &result
                && error.kind != crate::model::ModelFailureKind::Cancelled
            {
                self.driver
                    .fail(Arc::new(ThreadError::Model(error.clone())));
                self.pause_execution();
            }
            return (
                AttemptOutcome::Cancelled { result },
                Err(ThreadError::Cancelled),
            );
        }
        if steered {
            return (
                AttemptOutcome::Cancelled { result },
                Ok(ReducedModel::Steered),
            );
        }
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                return (
                    AttemptOutcome::Failed(error.clone()),
                    Err(ThreadError::Model(error)),
                );
            }
        };
        if let Some(reason) =
            self.output_violation(&input.attempt_id, step.context.revision, &output)
        {
            return (
                AttemptOutcome::Rejected {
                    output,
                    reason: reason.clone(),
                },
                Err(reason.into()),
            );
        }
        (
            AttemptOutcome::Committed(output.clone()),
            Ok(ReducedModel::Output(Box::new(output))),
        )
    }

    /// Keep the public prefix in the assistant role. Never replay the cancelled
    /// request's private state, reasoning, or speculative tool arguments.
    fn retain_interrupted_reply(&mut self, input: &StepInput, revision: u64) {
        use crate::model::{
            AggregateChannel, ModelTextChannel, ObservedItemKind, ObservedPartIdentity,
            ObservedPartKind,
        };
        let Some((_, receiver)) = self
            .model_progress
            .as_ref()
            .filter(|(attempt, _)| attempt == &input.attempt_id)
        else {
            return;
        };
        let progress = receiver.borrow().clone();
        let mut text = String::new();
        for part in progress.parts() {
            let public = match part.identity() {
                ObservedPartIdentity::Aggregate { channel } => *channel == AggregateChannel::Text,
                ObservedPartIdentity::Provider(item) => {
                    item.part == ObservedPartKind::OutputText
                        && matches!(
                            item.item_kind,
                            ObservedItemKind::Text(
                                ModelTextChannel::Commentary | ModelTextChannel::Final
                            )
                        )
                }
            };
            if public && !part.is_empty() {
                if text.is_empty() {
                    text.push_str("[未完成回复]");
                }
                text.push('\n');
                text.push_str(&part.text());
            }
        }
        if text.is_empty() {
            return;
        }
        self.state.context.records.push(ContextRecord {
            id: format!("{}:output", input.attempt_id),
            turn_id: Some(input.turn_id.clone()),
            source: ContextSource::Assistant,
            content: vec![ContextContent::Text { text: text.into() }],
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        });
        self.state.context.revision = revision;
    }

    fn commit_model_output(
        &mut self,
        step: &StepWork,
        facts: &AttemptFacts,
        output: &ModelStepOutput,
        revision: u64,
    ) {
        let input = &step.input;
        for call in &output.tool_calls {
            if call.rejection.is_none() {
                // Unregistered tools still own a call ID and receive a rejection at dispatch.
                let _ = self.stage_top_level_call(
                    &step.plan,
                    call.clone(),
                    input.turn_id.clone(),
                    step.context.clone(),
                    facts.tool_projection.clone(),
                );
            }
            self.state
                .live_calls
                .insert(call.call_id.clone(), input.turn_id.clone());
        }
        self.state.context.records.push(ContextRecord {
            tool_data: Default::default(),
            tool_calls: output.tool_calls.clone(),
            id: format!("{}:output", input.attempt_id),
            turn_id: Some(input.turn_id.clone()),
            source: ContextSource::Assistant,
            content: output.content.clone(),
        });
        self.state.context.revision = revision;
        self.state.private_context = output.private_context.clone();
        if let Some(call) = &mut self.current_call {
            call.phase = current::SavedModelPhase::Applied;
        }
    }

    fn record_attempt_outcome(
        &mut self,
        input: &StepInput,
        mut facts: AttemptFacts,
        outcome: AttemptOutcome,
    ) {
        // Only this owner admits attempts. Publication strips their facts but retains
        // the running attempt at the tail until this terminal handoff.
        let attempt = Arc::make_mut(&mut self.state.attempts)
            .last_mut()
            .expect("running attempt");
        debug_assert_eq!(attempt.attempt_id, input.attempt_id);
        debug_assert_eq!(attempt.status, AttemptStatus::Running);
        attempt.status = AttemptStatus::from_outcome(&outcome);
        attempt.usage = attempt_outcome_usage(&outcome).cloned();
        facts.outcome = outcome;
        attempt.facts = Some(facts);
    }

    fn publish_model_result(&mut self, attempt_id: &str) -> Result<(), ThreadError> {
        // Retained members still own their output reservation through publication.
        self.pending_output_claim = (!self
            .model_members
            .as_ref()
            .is_some_and(model_members::MemberCall::retains_members))
        .then(|| attempt_id.to_owned());
        self.finish_model_observation(attempt_id);
        self.publish()
    }

    fn finish_model_observation(&mut self, attempt_id: &str) {
        self.current_snapshot_missing = false;
        self.finish_model_progress();
        self.observation.clear_foreground(attempt_id);
    }

    /// A discarded candidate has no response to publish.
    pub(super) fn finish_step(&mut self, attempt_id: &str) {
        self.finish_model_observation(attempt_id);
        self.release_step(attempt_id);
    }

    pub(super) fn release_step(&mut self, attempt_id: &str) {
        if let Some(run) = self.active.as_mut() {
            run.current_step_inputs.clear();
        }
        self.finish_operation_output(attempt_id);
        self.model_members = None;
        self.state.model_execution = None;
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
