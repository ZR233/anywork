//! Frozen tool execution, control validation and atomic result commit.
use super::tool_admission::ToolStartError;
use super::*;
use crate::tool::{
    ToolOutput,
    opaque::{BindingExecution, ExecutionMode, ProcessBootstrap, ToolError},
};
use pl_agent_tool::{ToolData, ToolResult};

#[derive(Clone)]
pub(super) struct ToolExecutionCompletion {
    pub(super) call: PendingCall,
    pub(super) output: Result<crate::tool::ToolOutput, Arc<crate::tool::opaque::ToolError>>,
    pub(super) cancellation: CancellationToken,
}

pub(super) type ToolExecutionFuture = futures::future::BoxFuture<'static, ToolExecutionCompletion>;

/// Pure materialization shared by ordinary commit and current capture of a retained completion.
pub(super) fn observed_completion(
    completion: &ToolExecutionCompletion,
) -> (crate::tool::ToolOutput, ToolOutcome) {
    match &completion.output {
        Ok(output) => {
            let outcome = match completion.call.executor.validate_control(output) {
                Ok(()) => ToolOutcome::Succeeded,
                Err(error) => ToolOutcome::Failed(Arc::new(error)),
            };
            (output.clone(), outcome)
        }
        Err(error) => {
            let output = error.observed_output().cloned().unwrap_or_else(|| {
                crate::tool::ToolOutput::new(ToolResult::new(
                    ToolData::Absent,
                    vec![ContextContent::Text {
                        text: Arc::from(error.to_string()),
                    }],
                ))
            });
            (output, ToolOutcome::Failed(error.clone()))
        }
    }
}

pub(super) fn model_delivery_context(
    output: &crate::tool::ToolOutput,
    outcome: &ToolOutcome,
) -> Vec<ContextContent> {
    if matches!(outcome, ToolOutcome::Cancelled | ToolOutcome::TimedOut) {
        let mut content = output.content().to_vec();
        content.push(ContextContent::Text {
            text: Arc::from(if matches!(outcome, ToolOutcome::TimedOut) {
                "Task deadline elapsed."
            } else {
                "Task was cancelled."
            }),
        });
        return content;
    }
    let mut content = output.content().to_vec();
    if let ToolOutcome::Failed(error) = outcome {
        let diagnostic = error.diagnostic();
        let rendered = diagnostic.to_string();
        let mut already_explained = false;
        for item in &content {
            let ContextContent::Text { text } = item else {
                continue;
            };
            if text.as_ref() == rendered {
                return content;
            }
            // A tool may include the complete message and recovery advice in a
            // richer report. Keep the framework's code, even for untrusted output.
            if let Some(advice) = &diagnostic.suggestion
                && text.contains(&diagnostic.message)
                && text.contains(advice)
            {
                already_explained = true;
            }
        }
        let detail = if already_explained {
            format!("[{}]", diagnostic.code)
        } else {
            rendered
        };
        content.push(ContextContent::Text {
            text: Arc::from(format!("Framework recorded tool failure: {detail}")),
        });
    }
    content
}

/// Reliable output reservation identity of one tool call.
///
/// It is exactly the caller key the tool's task is stored under, so the mailbox progress handler
/// finds the call's quota from the caller identity it already has instead of parsing it back out.
pub(super) fn tool_output_operation(call_id: &str) -> String {
    format!("task:{call_id}")
}

#[derive(Debug, thiserror::Error)]
#[error("tool capacity unavailable; no execution was started")]
pub(super) struct ToolCapacityUnavailable(#[source] pub(super) cold::ColdStoreError);

pub(crate) fn control_error(error: &ToolError, not_started: bool) -> ToolOutput {
    ToolOutput::json(serde_json::json!({
        "error": error.diagnostic(),
        "notStarted": not_started,
    }))
}

impl Owner {
    pub(super) fn begin_tool_execution(
        &mut self,
        id: String,
        cancellation: CancellationToken,
    ) -> Result<ToolExecutionFuture, ToolStartError> {
        if cancellation.is_cancelled() || self.interrupt.execution_is_sealed() {
            return Err(ThreadError::Cancelled.into());
        }
        let call = self.pending.get(&id).ok_or(ThreadError::MissingCall)?;
        if !call.executor.remains_authorized(&self.tools) {
            return Err(ThreadError::ToolPermissionRevoked.into());
        }
        let admission = match call.executor.execution() {
            BindingExecution::Inline => task::TaskAdmission::default(),
            BindingExecution::Program(validate) => {
                let timing = crate::error_record::catch_sync_boundary("Program validation", || {
                    validate(&call.call.arguments)
                })
                .map_err(|error| ThreadError::Tool(Arc::new(ToolError::new(error))))?
                .map_err(|error| ThreadError::InvalidToolArguments(Arc::new(error)))?;
                task::TaskAdmission {
                    kind: task::TaskKind::Program,
                    wake: timing.wake,
                    timeout: timing.timeout,
                    ..Default::default()
                }
            }
            BindingExecution::Awaited | BindingExecution::Process(_) => {
                return Err(ThreadError::InvalidExecutionMode.into());
            }
        };
        self.reserve_tool_output(&id)?;
        self.start_admitted_tool(id, cancellation, admission, None)
            .map_err(Into::into)
    }

    pub(super) fn start_admitted_tool(
        &mut self,
        id: String,
        cancellation: CancellationToken,
        admission: task::TaskAdmission,
        bootstrap: Option<ProcessBootstrap>,
    ) -> Result<ToolExecutionFuture, ThreadError> {
        if cancellation.is_cancelled() || self.interrupt.execution_is_sealed() {
            self.release_tool_admission(&id);
            return Err(ThreadError::Cancelled);
        }
        let call = self.pending.remove(&id).ok_or(ThreadError::MissingCall)?;
        if !call.executor.remains_authorized(&self.tools) {
            self.release_tool_admission(&id);
            self.pending.insert(id, call);
            return Err(ThreadError::ToolPermissionRevoked);
        }
        let inline = call.executor.execution_mode() == ExecutionMode::Inline;
        let registered = tokio::time::Instant::now();
        let deadline = |duration: Option<std::time::Duration>| {
            duration
                .map(|duration| {
                    (!duration.is_zero())
                        .then(|| registered.checked_add(duration))
                        .flatten()
                        .ok_or(ThreadError::InvalidWaitTimeout)
                })
                .transpose()
        };
        let (timeout, next_tick) = match deadline(admission.timeout)
            .and_then(|timeout| deadline(admission.wake.first()).map(|tick| (timeout, tick)))
        {
            Ok(deadlines) => deadlines,
            Err(error) => {
                self.release_tool_admission(&id);
                self.pending.insert(id, call);
                return Err(error);
            }
        };
        // The Process's own start effect is the fence. It is the next Owner publication,
        // with no intervening commit between constructing this work and start_task.
        let history_fence = if bootstrap.is_some() {
            let Some(fence) = self.state.commit_sequence.checked_add(1) else {
                self.release_tool_admission(&id);
                self.pending.insert(id, call);
                return Err(ThreadError::RevisionExhausted);
            };
            fence
        } else {
            self.state.commit_sequence
        };
        let admission_cancellation = cancellation.clone();
        let cancellation = if inline || admission.kind == task::TaskKind::Tool {
            cancellation.child_token()
        } else {
            self.interrupt.background_token()
        };
        let tasks = TaskAccess::new(self, &id, &call.executor, cancellation.clone())
            .with_nested_plan(call.nested_plan.clone());
        if let Some(plan) = &call.nested_plan {
            self.nested_plans.insert(
                format!("task:{id}"),
                super::owner::NestedScope {
                    plan: plan.clone(),
                    authority: call.executor.authority(),
                    context: call.context.clone(),
                    model_projection: call.model_projection.clone(),
                    invocations: tasks.nested_invocations.clone(),
                },
            );
        }
        let cold = self.cold.clone();
        let cold_error = self.cold_error.clone();
        let context = crate::tool::opaque::CallContext {
            grant: Default::default(),
            context: call.context.clone(),
            history_fence,
            model_projection: call.model_projection.clone(),
            tasks: Some(tasks),
            thread_id: self.id.clone(),
            turn_id: call.turn_id.clone(),
            call_id: id.clone(),
            cancellation: cancellation.clone(),
            extensions: Arc::new(self.state.extensions.clone()),
            extension_sequence: self.state.extension_sequence,
            catalog: Arc::from([]),
        };
        let identity = crate::tool::task::ExecutionIdentity::new(
            call.call.call_id.clone(),
            call.call.tool_id.clone(),
        );
        let failed_call = call.clone();
        let failed_cancellation = cancellation.clone();
        let token = cancellation.clone();
        let work = async move {
            let output = call
                .executor
                .execute(
                    call.call.arguments.clone(),
                    context,
                    cold,
                    cold_error,
                    call.discovery_plan.clone(),
                    bootstrap,
                )
                .await
                .map_err(Arc::new);
            ToolExecutionCompletion {
                call,
                output,
                cancellation,
            }
        };
        let operation = tool_output_operation(&id);
        let (execution, work) = match self.executions.prepare(identity, token, work) {
            Ok(work) => work,
            Err(_) => {
                self.nested_plans.remove(&operation);
                self.release_tool_admission(&id);
                self.pending.insert(id, failed_call);
                return Err(ThreadError::Closed);
            }
        };
        if !inline {
            let prior = self.state.clone();
            let ordinal = self.current_task_start_ordinal;
            // This is the final synchronous check before the task is published. Requests
            // racing publication after this check act on the independent task.
            let result =
                if admission_cancellation.is_cancelled() || self.interrupt.execution_is_sealed() {
                    Err(ThreadError::Cancelled)
                } else if !failed_call.executor.remains_authorized(&self.tools) {
                    Err(ThreadError::ToolPermissionRevoked)
                } else {
                    self.start_task(&failed_call, &admission)
                };
            if let Err(error) = result {
                self.state = prior;
                self.current_task_start_ordinal = ordinal;
                self.pending_output_claim = None;
                self.release_tool_execution(&id, &operation);
                self.release_tool_admission(&id);
                self.pending.insert(id, failed_call);
                return Err(error);
            }
        }
        if admission.kind == task::TaskKind::Program {
            self.program_clocks.insert(
                operation.clone(),
                super::background::ProgramClock {
                    registered,
                    timeout,
                    next_tick,
                    wake: admission.wake,
                    timed_out: false,
                    tick_pending: false,
                    paused_at: None,
                },
            );
        }
        self.executing_authorities
            .insert(operation, failed_call.executor.authority());
        tokio::spawn(work);
        Ok(Box::pin(async move {
            match execution.wait().await {
                Ok(completion) => (*completion).clone(),
                Err(error) => ToolExecutionCompletion {
                    call: failed_call,
                    output: Err(Arc::new(crate::tool::opaque::ToolError::new(error))),
                    cancellation: failed_cancellation,
                },
            }
        }))
    }

    pub(super) fn commit_inline_receipt(
        &mut self,
        completion: ToolExecutionCompletion,
    ) -> Result<super::execution::InlineOutcome, ThreadError> {
        let wake = completion
            .output
            .as_ref()
            .ok()
            .map_or(crate::tool::WakePolicy::Wake, ToolOutput::wake_policy);
        let end_turn = completion
            .output
            .as_ref()
            .is_ok_and(|output| output.control() == crate::tool::ToolControl::EndTurn);
        let wake_timer = completion
            .output
            .as_ref()
            .ok()
            .and_then(ToolOutput::wake_timer)
            .cloned();
        let completion = self.commit_tool_execution(completion)?;
        if matches!(completion.outcome(), ToolOutcome::Succeeded) {
            if let Some(timer) = wake_timer {
                let delay_ms = u64::try_from(timer.delay.as_millis()).unwrap_or(u64::MAX);
                self.ephemeral_wake_timer = Some(super::wake::WakeTimer {
                    deadline: tokio::time::Instant::now() + timer.delay,
                    delay_ms,
                    reason: timer.reason,
                });
                // An explicit timer is now armed, so the delivery frontier moves.
                self.bump_delivery();
            }
            Ok(super::execution::InlineOutcome { wake, end_turn })
        } else {
            Ok(super::execution::InlineOutcome {
                wake: crate::tool::WakePolicy::Wake,
                end_turn: false,
            })
        }
    }

    pub(super) fn commit_tool_execution(
        &mut self,
        mut completion: ToolExecutionCompletion,
    ) -> Result<ToolCompletion, ThreadError> {
        // A retained completion is retried as the fact first observed here. Later stop/close
        // requests must not turn an already completed successful result into a cancelled one.
        let cancellation = CancellationToken::new();
        if completion.cancellation.is_cancelled() {
            cancellation.cancel();
        }
        completion.cancellation = cancellation;
        let id = completion.call.call.call_id.clone();
        let review_binding = completion.call.executor.clone();
        let turn_id = completion.call.turn_id.clone();
        let operation = tool_output_operation(&id);
        let committed = self.stage_tool_execution(completion)?;
        self.pending_output_claim = Some(operation.clone());
        // Known context, effects and usage are accepted once. History owns its pending export;
        // publication failure can never restore pre-completion business state or rerun the tool.
        let published = self.publish();
        let kind = self.state.tasks.get(&operation).map(|task| task.kind);
        self.release_tool_execution(&id, &operation);
        if matches!(kind, Some(task::TaskKind::Program)) {
            self.program_clocks.remove(&operation);
        }
        if published.is_ok() {
            self.settle_operation_output(&operation);
            self.release_retired_task_metadata();
        } else {
            self.publish_snapshot();
        }
        published?;
        if matches!(committed.outcome(), ToolOutcome::Succeeded)
            && review_binding.remains_authorized(&self.tools)
            && let Some(run) = self
                .active
                .as_mut()
                .filter(|run| run.input.turn_id == turn_id)
            && committed
                .output()
                .is_some_and(|output| review_binding.accepts_review_report(output))
        {
            run.review_report_committed = true;
        }
        Ok(committed)
    }

    pub(super) fn release_tool_execution(&mut self, call_id: &str, operation: &str) {
        self.permission_leases
            .remove(&format!("permission:{call_id}"));
        self.executions.forget(operation);
        self.executing_authorities.remove(operation);
        self.nested_plans.remove(operation);
    }

    pub(super) fn reject_control_call(
        &mut self,
        call: &crate::model::ModelToolCall,
        turn_id: &str,
        error: ToolError,
        receipt_operation: &str,
    ) -> Result<(), ThreadError> {
        let mut output = control_error(&error, true);
        if error.source.is::<ToolCapacityUnavailable>() {
            output = ToolOutput::json(serde_json::json!({
                "error": { "code": "capacity_unavailable", "message": error.to_string() }, "notStarted": true,
            }));
        }
        let content = output.content().to_vec();
        let id = &call.call_id;
        let record = ContextRecord {
            id: format!("not-started:{}:{id}", self.state.context.revision),
            turn_id: Some(turn_id.to_owned()),
            source: ContextSource::ToolResult {
                call_id: id.clone(),
                tool_id: call.tool_id.clone(),
            },
            content: content.clone(),
            tool_data: output.result().tool_data().clone(),
            tool_calls: Vec::new(),
        };
        current::pair_known_call_result(&mut self.state.context, record)
            .map_err(|error| ThreadError::CurrentResume(Arc::new(error)))?;
        self.pending.remove(id);
        let mut deliveries = self.state.deliveries.to_vec();
        deliveries.push(ToolDelivery {
            target: ToolDeliveryTarget::CallResult,
            call_id: id.clone(),
            tool_id: call.tool_id.clone(),
            output,
            delivered_context: content,
            outcome: ToolOutcome::Failed(Arc::new(error)),
            cancellation_cause: None,
        });
        self.state.deliveries = deliveries.into();
        self.claim_output(receipt_operation.to_owned());
        self.publish()
    }

    pub(super) fn release_retired_task_metadata(&mut self) {
        if self.cold.is_some() && !self.pending_effects.is_empty() {
            return;
        }
        let retired: Vec<_> = self
            .task_metadata
            .keys()
            .filter(|id| {
                self.executions.token(&format!("task:{id}")).is_none()
                    && !self
                        .state
                        .tasks
                        .get(&format!("task:{id}"))
                        .is_some_and(|task| !task.status.is_terminal())
            })
            .cloned()
            .collect();
        for id in retired {
            if let Some(metadata) = self.task_metadata.remove(&id) {
                metadata.release();
            }
        }
    }

    pub(super) fn retry_history_admission(&mut self) -> Result<(), ThreadError> {
        self.publish()?;
        self.admit_cold();
        self.release_retired_task_metadata();
        self.cold_error
            .as_ref()
            .map_or(Ok(()), |error| Err(ThreadError::Storage(error.clone())))
    }

    /// Accepts one increment of a running tool call's live output under its reliable output quota.
    ///
    /// The increment is charged against the call's reservation *before* it becomes resident: an
    /// increment the quota cannot hold is refused, the call is cancelled with the bytes it already
    /// accepted, and the earlier output is kept instead of being replaced by a larger one. The typed
    /// fault is latched right here, before the call can finish, so a Thread that truncated a tool
    /// never quietly starts more work while the tool is still wrapping up.
    ///
    /// The producer sends only what changed, so this path never re-reads or re-copies the accumulated
    /// output: the owner appends one shared chunk, or takes the producer's bounded window as a whole
    /// replacement, and publishes the newer snapshot by cloning `Arc`s.
    ///
    /// Two distinct ceilings can refuse an increment, and both cancel the call with the bytes already
    /// accepted and latch a typed pressure fault, but they bound different things:
    ///
    /// - The [`crate::model::MAX_TOOL_PROGRESS_BYTES`] live-window ceiling and the
    ///   [`crate::model::MAX_TOOL_PROGRESS_PARTS`] identity ceiling bound the *observed* window this
    ///   session holds. A producer that would exceed them is not rolling its window over as the port
    ///   requires, so it is cancelled rather than allowed to keep producing output the owner would
    ///   silently drop. This never charges or releases the durable reservation.
    /// - The call's reliable output reservation (`OutputBudget`) bounds the bytes the durable queue
    ///   may retain. Its accounting is owned by the writer, not by this path.
    pub(super) fn report_tool_progress(
        &mut self,
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        update: crate::model::ToolProgressUpdate,
    ) -> Result<(), ThreadError> {
        self.ensure_tool_observer(&caller, &executor)?;
        let accepted = match self.state.tool_progress.get(&caller) {
            Some(current) => current.bytes_after(&update),
            None => crate::model::ToolProgress::default().bytes_after(&update),
        };
        let parts = match self.state.tool_progress.get(&caller) {
            Some(current) => current.parts_after(&update),
            None => 1,
        };
        if accepted > crate::model::MAX_TOOL_PROGRESS_BYTES
            || parts > crate::model::MAX_TOOL_PROGRESS_PARTS
        {
            // The live-output window this session can observe is exhausted: the producer is emitting
            // more than the owner can hold. This is a core semantic ceiling on the *observed* window,
            // distinct from the reliable output budget (a reservation this path never charges or
            // releases, and whose canonical/archive accounting belongs to the writer). A tool that
            // keeps producing output the owner can no longer accept must not be quietly ignored, so
            // cancel the call with the bytes already accepted — they stay resident — and latch the
            // same typed output-pressure fault the reliable-budget refusal uses, so the Thread fails
            // closed and pauses further admission instead of letting a runaway producer run on.
            if let Some(token) = self.executions.token(&caller) {
                token.cancel();
            }
            let limit = if accepted > crate::model::MAX_TOOL_PROGRESS_BYTES {
                crate::model::MAX_TOOL_PROGRESS_BYTES
            } else {
                crate::model::MAX_TOOL_PROGRESS_PARTS as u64
            };
            let resident = self
                .state
                .tool_progress
                .get(&caller)
                .map_or(0, crate::model::ToolProgress::bytes);
            self.latch_output_budget_fault(&caller, resident, limit);
            return Err(ThreadError::InvalidOutput);
        }
        let refused = match self.operation_budgets.get(&caller) {
            Some(budget) => budget.charge(accepted).is_err(),
            // No reservation to charge: this backend has no reliable budget, and the preview is
            // still bounded by the producer's own process-side output cap.
            None => false,
        };
        if refused {
            // Cancel the operation with the bytes it already accepted; the earlier preview stays.
            if let Some(token) = self.executions.token(&caller) {
                token.cancel();
            }
            // Publish the typed fault the moment the preview is refused. A tool that keeps wrapping
            // up after this must not hold the fault — and the admission block that goes with it —
            // invisible until it happens to commit; the owner is the single publisher, so this rides
            // the same latch the release path uses and repeating it there is a no-op.
            let refusal = self
                .operation_budgets
                .get(&caller)
                .and_then(|budget| budget.refusal());
            if let Some((accepted, limit)) = refusal {
                self.latch_output_budget_fault(&caller, accepted, limit);
            }
            return Err(ThreadError::InvalidOutput);
        }
        let next = match self.state.tool_progress.get(&caller) {
            Some(current) => current.applied(&update),
            None => crate::model::ToolProgress::default().applied(&update),
        };
        self.publish_tool_progress(caller, next);
        Ok(())
    }

    pub(super) fn report_tool_execution_metadata(
        &mut self,
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        execution: crate::model::ToolExecutionMetadata,
    ) -> Result<(), ThreadError> {
        self.ensure_tool_observer(&caller, &executor)?;
        if execution.domain.trim().is_empty() {
            return Err(ThreadError::InvalidToolExecutionMetadata);
        }
        if self
            .state
            .tasks
            .get(&caller)
            .and_then(|task| task.process_domain.as_deref())
            .is_some_and(|domain| domain != execution.domain)
        {
            return Err(ThreadError::ProcessDomainMismatch);
        }
        let current = self.state.tool_progress.get(&caller);
        if let Some(previous) = current.and_then(|progress| progress.execution()) {
            return if previous == &execution {
                Ok(())
            } else {
                Err(ThreadError::InvalidToolExecutionMetadata)
            };
        }
        let next = match current {
            Some(current) => current.with_execution(execution),
            None => crate::model::ToolProgress::default().with_execution(execution),
        };
        self.publish_tool_progress(caller, next);
        // Execution identity is durable even though display text is volatile.
        self.mark_current_dirty();
        Ok(())
    }

    fn publish_tool_progress(&mut self, caller: String, next: crate::model::ToolProgress) {
        if let Some(task) = self.state.tasks.get(&caller) {
            self.event_bus.emit(events::CoreEvent::Live(
                events::CoreLiveEvent::ToolProgress {
                    task_id: task.id.clone(),
                    call_id: task.call_id.clone(),
                    tool_id: task.tool_id.clone(),
                    progress: next.clone(),
                },
            ));
        }
        self.state.tool_progress.insert(caller, next);
        self.publish_observation();
    }

    /// Latches a producer's typed reliable-output failure the moment the tool reports it.
    ///
    /// A capture write or archive that could not be stored is a fact about accepted output, not about
    /// the call's final result: reporting it through the running call's own reliable channel latches
    /// the fault — and blocks other model/tool admission — before the call returns, instead of waiting
    /// for `execute` to unwind. The obligation the fault carries is kept under this generation, so the
    /// pause stays until that same obligation is retried and its bytes really stored. The latch is
    /// idempotent, so a producer that reports the same fault again (or the return path that sees it a
    /// second time) is a no-op.
    pub(super) fn report_tool_output_storage_fault(
        &mut self,
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        fault: Arc<cold::OutputStorageFault>,
    ) -> Result<(), ThreadError> {
        self.ensure_tool_observer(&caller, &executor)?;
        self.latch_storage_fault(fault.kind, fault.source.clone(), fault.obligation.clone());
        Ok(())
    }

    fn ensure_tool_observer(
        &self,
        caller: &str,
        executor: &crate::tool::opaque::ExecutionAuthority,
    ) -> Result<(), ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        if !self
            .state
            .tasks
            .get(caller)
            .is_some_and(|task| !task.status.is_terminal())
        {
            return Err(ThreadError::TaskAccessExpired);
        }
        if !executor.remains_authorized(&self.tools) {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        Ok(())
    }

    fn stage_tool_execution(
        &mut self,
        completion: ToolExecutionCompletion,
    ) -> Result<ToolCompletion, ThreadError> {
        let (mut output, mut outcome) = observed_completion(&completion);
        let mut terminal_cause = None;
        if let ToolOutcome::Failed(error) = &outcome {
            let terminal = match error.source.downcast_ref::<ThreadError>() {
                Some(ThreadError::TaskTimedOut) => Some(ToolOutcome::TimedOut),
                Some(ThreadError::TaskInterrupted) => Some(ToolOutcome::Interrupted),
                Some(ThreadError::Cancelled) => Some(ToolOutcome::Cancelled),
                _ => None,
            };
            if let Some(terminal) = terminal {
                terminal_cause = Some(error.clone());
                outcome = terminal;
            }
        }
        let ToolExecutionCompletion {
            call,
            cancellation,
            output: execution_result,
        } = completion;
        let has_author_output = match execution_result {
            Ok(_) => true,
            Err(error) => error.observed_output().is_some(),
        };
        let id = call.call.call_id.clone();
        // A producer that could not store the output it was streaming reports its own typed storage
        // failure through the tool boundary. Latch the exact category it named before the failure is
        // delivered, so the Thread pauses further admission instead of continuing as if the capture
        // had succeeded; the accepted output still rides along with the failed result.
        let authorized = call.executor.remains_authorized(&self.tools);
        if authorized
            && let ToolOutcome::Failed(error) = &outcome
            && let Some(fault) = error
                .source
                .downcast_ref::<crate::thread::cold::OutputStorageFault>()
        {
            self.latch_storage_fault(fault.kind, fault.source.clone(), fault.obligation.clone());
        }
        let recorded_external_effect = output.take_committed_external_effect();
        let committed_success = recorded_external_effect
            && (matches!(outcome, ToolOutcome::Succeeded)
                || matches!(call.executor.execution(), BindingExecution::Process(_)));
        let timed_out = self
            .program_clocks
            .get(&tool_output_operation(&id))
            .is_some_and(|clock| clock.timed_out);
        let cancellation_cause = if cancellation.is_cancelled()
            && !committed_success
            && !matches!(outcome, ToolOutcome::TimedOut | ToolOutcome::Interrupted)
        {
            match std::mem::replace(
                &mut outcome,
                if timed_out {
                    ToolOutcome::TimedOut
                } else {
                    ToolOutcome::Cancelled
                },
            ) {
                ToolOutcome::Failed(error) => Some(error),
                _ => terminal_cause,
            }
        } else {
            terminal_cause
        };
        let controls = output.control() != crate::tool::ToolControl::Continue
            || output.has_wake_timer()
            || !output.extension_mutations().is_empty()
            || !output.revealed_tools().is_empty();
        if matches!(outcome, ToolOutcome::Succeeded) && controls && !authorized {
            outcome = ToolOutcome::Failed(Arc::new(crate::tool::opaque::ToolError::new(
                ThreadError::ToolPermissionRevoked,
            )));
        }

        let interaction_id = crate::tool::opaque::tool_interaction_id(&id);
        if matches!(outcome, ToolOutcome::Succeeded)
            && output.interaction().is_some()
            && self.state.interactions.contains_key(&interaction_id)
        {
            outcome = ToolOutcome::Failed(Arc::new(crate::tool::opaque::ToolError::new(
                ThreadError::InvalidIdentity,
            )));
        }
        if matches!(outcome, ToolOutcome::Succeeded) {
            let mut candidate = self.state.clone();
            let admitted = (|| {
                super::extensions::stage_extensions(
                    &mut candidate,
                    output.extension_mutations().to_vec(),
                )?;
                if let Some(payload) = output.interaction() {
                    let now = crate::time::unix_seconds();
                    let record = interactions::InteractionRecord {
                        created_at: now,
                        updated_at: now,
                        continuation_id: None,
                        request: interactions::InteractionRequest {
                            id: interaction_id.clone(),
                            turn_id: call.turn_id.clone(),
                            payload: payload.clone(),
                        },
                        revision: 1,
                        state: interactions::InteractionState::Pending,
                        extension_mutations: Vec::new(),
                    };
                    candidate
                        .interactions
                        .insert(interaction_id, record.clone());
                    let mut changes = candidate.interaction_changes.to_vec();
                    changes.push(record);
                    candidate.interaction_changes = changes.into();
                }
                candidate.interaction_collection_revision_for(
                    &self.published,
                    &candidate.interactions,
                    &candidate.permissions,
                )?;
                Ok::<_, ThreadError>(())
            })();
            match admitted.and_then(|()| {
                if output.interaction().is_some() {
                    self.interaction_generation = self
                        .interaction_generation
                        .checked_add(1)
                        .ok_or(ThreadError::RevisionExhausted)?;
                }
                Ok(())
            }) {
                Ok(()) => self.state = candidate,
                Err(error) => {
                    outcome =
                        ToolOutcome::Failed(Arc::new(crate::tool::opaque::ToolError::new(error)))
                }
            }
        }
        if call.executor.execution_mode() == ExecutionMode::Spawned
            && !matches!(outcome, ToolOutcome::Succeeded)
            && let Some(mut summary) = self.nested_failure_summary(&id)
        {
            if !output.content().is_empty() {
                summary.push_str("\n\n");
            }
            output = output.with_prepended_content(ContextContent::Text {
                text: summary.into(),
            });
        }
        let inline = call.executor.execution_mode() == ExecutionMode::Inline;
        let delivered_context = if inline {
            if let ToolOutcome::Failed(error) = &outcome {
                output = control_error(
                    error,
                    error.kind() == crate::tool::opaque::ToolFailureKind::Invocation,
                );
            }
            output.content().to_vec()
        } else {
            model_delivery_context(&output, &outcome)
        };
        let task = self.state.tasks.get(&tool_output_operation(&id)).cloned();
        let process_context = if task
            .as_ref()
            .is_some_and(|task| task.kind == task::TaskKind::Process)
        {
            Some(delivered_context.clone())
        } else {
            None
        };
        let (target, delivered_context) = if let Some(parent_call_id) = call.parent_call_id {
            (ToolDeliveryTarget::Nested { parent_call_id }, Vec::new())
        } else if let Some(task) =
            task.filter(|task| task.acknowledgement.is_some() || self.driver_mode.is_external())
        {
            let context = super::background::result_context(
                &task,
                task::TaskStatus::from_outcome(&outcome),
                delivered_context,
            );
            // Keep the durable wake watermark intact for recovery. Never suppress an
            // earlier deliverable event, even when the follow-up beats its receipt.
            let defer = task.kind == task::TaskKind::Program
                && matches!(outcome, ToolOutcome::Succeeded)
                && !inbox::has_pending_wake(&self.state);
            let message_id =
                super::background::append_result_message(&mut self.state, &task, context.clone())?;
            if defer
                && let Some(ticket) = output.receipt_wake()
                && let Some(run) = self.active.as_mut()
            {
                run.deferred_receipt = Some((self.state.wake_messages_through, ticket.clone()));
            }
            (ToolDeliveryTarget::Inbox { message_id }, context)
        } else {
            let record_id = super::background::unique_id(
                &format!("tool-result:{id}"),
                &self.state.context.records,
            )?;
            current::pair_known_call_result(
                &mut self.state.context,
                ContextRecord {
                    id: record_id,
                    turn_id: Some(call.turn_id),
                    source: ContextSource::ToolResult {
                        call_id: id.clone(),
                        tool_id: call.call.tool_id.clone(),
                    },
                    content: delivered_context.clone(),
                    tool_data: output.result().tool_data().clone(),
                    tool_calls: Vec::new(),
                },
            )
            .map_err(|error| ThreadError::CurrentResume(Arc::new(error)))?;
            (ToolDeliveryTarget::CallResult, delivered_context)
        };
        let delivery = ToolDelivery {
            target,
            call_id: id.clone(),
            tool_id: call.call.tool_id,
            // Keep scheduling state out of delivery history, including the live copy.
            output: output.clone().with_receipt_wake(None),
            delivered_context,
            outcome: outcome.clone(),
            cancellation_cause,
        };
        let cancellation_cause = delivery.cancellation_cause.clone();
        let mut deliveries = self.state.deliveries.to_vec();
        deliveries.push(delivery);
        self.state.deliveries = deliveries.into();
        if !inline {
            self.finish_task(&id, &outcome)?;
        }
        self.settle_execution_permission(&id)?;
        if let Some(content) = process_context {
            let task = self
                .state
                .tasks
                .get(&tool_output_operation(&id))
                .ok_or(ThreadError::InvalidIdentity)?
                .clone();
            let context = super::background::result_context(&task, task.status, content);
            self.retain_process_notice(task, context);
        }
        if !inline {
            self.stage_process_notices()?;
        }
        Ok(ToolCompletion {
            outcome,
            output: has_author_output.then_some(output),
            cancellation_cause,
        })
    }

    fn nested_failure_summary(&self, call_id: &str) -> Option<String> {
        let operation = tool_output_operation(call_id);
        let invocations = self
            .nested_plans
            .get(&operation)?
            .invocations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if invocations.is_empty() {
            return None;
        }

        let completed = self
            .completed_tasks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut retained_window = None;
        let mut resolved = Vec::new();
        let mut unresolved_ids = Vec::new();
        for child_call_id in &invocations {
            let id = tool_output_operation(child_call_id);
            let current = self.state.tasks.get(&id).map(|task| {
                let delivery = self
                    .state
                    .deliveries
                    .iter()
                    .find(|delivery| delivery.call_id == task.call_id)
                    .cloned();
                NestedSummaryEntry::from_task(task, delivery)
            });
            let from_completed = || {
                completed
                    .get(&id)
                    .map(|fact| NestedSummaryEntry::from_task(&fact.task, fact.delivery))
            };
            let fact = current.or_else(from_completed).or_else(|| {
                let retained = retained_window.get_or_insert_with(|| self.effect_window.retained());
                retained.iter().rev().find_map(|effect| {
                    let task = effect
                        .tasks
                        .iter()
                        .find(|task| task.status.is_terminal() && task.id == id)?;
                    let delivery = effect
                        .deliveries
                        .iter()
                        .find(|delivery| delivery.call_id == task.call_id)
                        .cloned();
                    Some(NestedSummaryEntry::from_task(task, delivery))
                })
            });
            if let Some(fact) = fact {
                resolved.push(fact);
            } else {
                unresolved_ids.push(id);
            }
        }
        drop(completed);
        let external = self.driver_mode.is_external() || operation.starts_with("task:external:");
        let raw_args = program_uses_raw_args(
            self.state
                .tasks
                .get(&operation)
                .and_then(|task| task.invocation.as_ref()),
        );
        format_nested_failure_summary(
            &resolved,
            &unresolved_ids,
            NestedSummaryOptions {
                external,
                raw_args,
                cold_recovery: false,
            },
        )
    }
}

pub(super) const MAX_NESTED_FAILURE_SUMMARY_CHILDREN: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct NestedSummaryOptions {
    pub external: bool,
    pub raw_args: bool,
    pub cold_recovery: bool,
}

pub(super) fn program_uses_raw_args(invocation: Option<&crate::model::ModelToolCall>) -> bool {
    let Some(call) = invocation else {
        return false;
    };
    let owned_input;
    let source = if call.arguments.format() == "text/plain" {
        call.arguments.content()
    } else if call.arguments.format() == "application/json" {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(call.arguments.content()) else {
            return false;
        };
        let Some(input) = value.get("input").and_then(serde_json::Value::as_str) else {
            return false;
        };
        owned_input = input.to_owned();
        owned_input.as_str()
    } else {
        return false;
    };
    for line in source.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some(rest) = line.strip_prefix("--!") else {
            break;
        };
        let trimmed = rest.trim();
        if let Some((key, value)) = trimmed.split_once('=')
            && key.trim() == "args"
            && value.trim() == "raw"
        {
            return true;
        }
    }
    false
}

pub(super) struct NestedSummaryEntry {
    pub id: String,
    pub tool_id: String,
    pub kind: Option<task::TaskKind>,
    pub status: task::TaskStatus,
    pub delivery: Option<ToolDelivery>,
    pub inferred_interrupted: bool,
}

impl NestedSummaryEntry {
    pub(super) fn from_task(task: &task::TaskRecord, delivery: Option<ToolDelivery>) -> Self {
        Self {
            id: task.id.clone(),
            tool_id: task.tool_id.clone(),
            kind: Some(task.kind),
            status: task.status,
            delivery,
            inferred_interrupted: false,
        }
    }

    pub(super) fn from_nested_delivery(delivery: &ToolDelivery) -> Self {
        Self {
            id: format!("task:{}", delivery.call_id),
            tool_id: delivery.tool_id.clone(),
            kind: None,
            status: task::TaskStatus::from_outcome(&delivery.outcome),
            delivery: Some(delivery.clone()),
            inferred_interrupted: false,
        }
    }
}

pub(super) fn format_nested_failure_summary(
    resolved: &[NestedSummaryEntry],
    unresolved_ids: &[String],
    options: NestedSummaryOptions,
) -> Option<String> {
    const MAX_CHILDREN: usize = MAX_NESTED_FAILURE_SUMMARY_CHILDREN;
    const MAX_PREVIEW_BYTES: usize = 48;

    if resolved.is_empty() && unresolved_ids.is_empty() {
        return None;
    }

    let resolved_start = resolved.len().saturating_sub(MAX_CHILDREN);
    let shown_resolved = &resolved[resolved_start..];
    let remaining_slots = MAX_CHILDREN.saturating_sub(shown_resolved.len());
    let unresolved_start = unresolved_ids.len().saturating_sub(remaining_slots);
    let shown_unresolved = &unresolved_ids[unresolved_start..];

    let mut text = String::from(if options.cold_recovery {
        "WARNING: This Program was interrupted during recovery after admitting child operations. \
        Saved local state may lag behind committed history; verify child status before replaying.\
        \nAdmitted child operations:"
    } else {
        "WARNING: This Program ended unsuccessfully after admitting child operations. \
        Some may already have completed; do not blindly replay them before checking their status.\
        \nAdmitted child operations:"
    });
    for entry in shown_resolved {
        let status = if entry.inferred_interrupted {
            "unconfirmed_interrupted".to_owned()
        } else {
            serde_json::to_value(entry.status)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| format!("{:?}", entry.status))
        };
        let tool_id = super::background::utf8_prefix(&entry.tool_id, 64);
        let kind = match entry.kind {
            Some(kind) => serde_json::to_value(kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| format!("{kind:?}")),
            None => "unknown".to_owned(),
        };
        let mut line = format!(
            "\n- id={} tool_id={} kind={} status={}",
            entry.id, tool_id, kind, status
        );
        if !options.raw_args
            && let Some(delivery) = &entry.delivery
        {
            match &delivery.outcome {
                ToolOutcome::Failed(error) => {
                    let error = error.to_string();
                    let preview = super::background::utf8_prefix(&error, MAX_PREVIEW_BYTES);
                    line.push_str(" error=");
                    line.push_str(&preview.replace(['\n', '\r'], " "));
                }
                _ => {
                    if let Some(preview) = delivery.output.content().iter().find_map(|part| {
                        if let ContextContent::Text { text } = part {
                            Some(text.as_ref())
                        } else {
                            None
                        }
                    }) {
                        let preview = super::background::utf8_prefix(preview, MAX_PREVIEW_BYTES);
                        line.push_str(" preview=");
                        line.push_str(&preview.replace(['\n', '\r'], " "));
                    }
                }
            }
        }
        text.push_str(&line);
    }
    for id in shown_unresolved {
        text.push_str(&format!(
            "\n- id={id} (hot metadata evicted; query durable receipt with op=\"get\"/\"read\")"
        ));
    }
    let omitted_resolved = resolved.len() - shown_resolved.len();
    let omitted_unresolved = unresolved_ids.len() - shown_unresolved.len();
    match (omitted_resolved, omitted_unresolved) {
        (0, 0) => {}
        (more, 0) => {
            text.push_str(&format!("\n... and {more} more child operations omitted"));
        }
        (0, aged) => {
            text.push_str(&format!(
                "\n... and {aged} earlier child operations aged out of hot memory"
            ));
        }
        (more, aged) => {
            let total = more + aged;
            text.push_str(&format!(
                "\n... and {total} earlier child operations omitted ({aged} aged out of hot memory)"
            ));
        }
    }
    let tool = if options.external {
        "anywork_task"
    } else {
        "task"
    };
    if options.cold_recovery {
        text.push_str(&format!(
            "\nVerify authoritative status and read originals with {tool}({{op=\"get\", id=\"task:nested:...\"}}) / \
            {tool}({{op=\"read\", id=\"task:nested:...\"}}) when history is attached; without a history store, \
            already-completed child originals may be unavailable and committed history may hold a newer terminal state."
        ));
    } else {
        text.push_str(&format!(
            "\nQuery a full receipt with {tool}({{op=\"get\", id=\"task:nested:...\"}}) and read its result with \
            {tool}({{op=\"read\", id=\"task:nested:...\"}}). For managed processes, proc.ps/proc.read may also help."
        ));
    }
    Some(text)
}

#[cfg(test)]
mod nested_summary_tests {
    use super::*;

    fn resolved_entry(index: usize) -> NestedSummaryEntry {
        NestedSummaryEntry {
            id: format!("task:nested:r-{index}"),
            tool_id: "child_effect".to_owned(),
            kind: Some(task::TaskKind::Tool),
            status: task::TaskStatus::Succeeded,
            delivery: None,
            inferred_interrupted: false,
        }
    }

    #[test]
    fn format_nested_failure_summary_counts_mixed_and_pure_omissions_accurately() {
        let resolved: Vec<_> = (0..256).map(resolved_entry).collect();
        let unresolved: Vec<_> = (0..9).map(|i| format!("task:nested:u-{i}")).collect();
        let mixed = format_nested_failure_summary(
            &resolved,
            &unresolved,
            NestedSummaryOptions {
                external: false,
                raw_args: false,
                cold_recovery: false,
            },
        )
        .expect("mixed summary");
        assert!(
            mixed.contains("249 earlier child operations omitted (9 aged out of hot memory)"),
            "{mixed}"
        );

        let resolved_only = format_nested_failure_summary(
            &resolved[..20],
            &[],
            NestedSummaryOptions {
                external: false,
                raw_args: false,
                cold_recovery: false,
            },
        )
        .expect("resolved-only summary");
        assert!(
            resolved_only.contains("4 more child operations omitted"),
            "{resolved_only}"
        );

        let unresolved_only = format_nested_failure_summary(
            &[],
            &unresolved[..3],
            NestedSummaryOptions {
                external: false,
                raw_args: false,
                cold_recovery: false,
            },
        )
        .expect("unresolved-only summary");
        assert!(
            unresolved_only.contains("task:nested:u-0")
                && unresolved_only.contains("hot metadata evicted"),
            "{unresolved_only}"
        );

        let overflow_unresolved: Vec<_> = (0..20).map(|i| format!("task:nested:u-{i}")).collect();
        let aged_only = format_nested_failure_summary(
            &[],
            &overflow_unresolved,
            NestedSummaryOptions {
                external: false,
                raw_args: false,
                cold_recovery: false,
            },
        )
        .expect("aged-only summary");
        assert!(
            aged_only.contains("4 earlier child operations aged out of hot memory"),
            "{aged_only}"
        );
    }

    #[test]
    fn cold_recovery_distinguishes_inferred_interrupted_from_confirmed_terminal() {
        let mut inferred = resolved_entry(1);
        inferred.status = task::TaskStatus::Interrupted;
        inferred.inferred_interrupted = true;
        let confirmed = resolved_entry(2);
        let summary = format_nested_failure_summary(
            &[confirmed, inferred],
            &[],
            NestedSummaryOptions {
                external: false,
                raw_args: false,
                cold_recovery: true,
            },
        )
        .expect("cold summary");
        assert!(
            summary.contains("id=task:nested:r-2 tool_id=child_effect kind=tool status=succeeded"),
            "{summary}"
        );
        assert!(
            summary.contains(
                "id=task:nested:r-1 tool_id=child_effect kind=tool status=unconfirmed_interrupted"
            ),
            "{summary}"
        );
    }
}
