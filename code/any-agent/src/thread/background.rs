//! Background ownership and immutable result delivery through the Thread inbox.
use super::*;

pub(super) struct ProgramClock {
    pub(super) registered: tokio::time::Instant,
    pub(super) timeout: Option<tokio::time::Instant>,
    pub(super) next_tick: Option<tokio::time::Instant>,
    pub(super) wake: crate::control::ProgramWake,
    pub(super) timed_out: bool,
    pub(super) tick_pending: bool,
    pub(super) paused_at: Option<tokio::time::Instant>,
}

impl ProgramClock {
    pub(super) fn tool_finished(&mut self) {
        if let crate::control::ProgramWake::Idle(delay)
        | crate::control::ProgramWake::DefaultIdle(delay) = self.wake
        {
            // A paused clock advances again only when the interaction resumes.
            let now = self.paused_at.unwrap_or_else(tokio::time::Instant::now);
            self.next_tick = now.checked_add(delay);
            self.tick_pending = false;
        }
    }

    pub(super) fn resume(&mut self, now: tokio::time::Instant) {
        if let Some(paused_at) = self.paused_at.take() {
            let paused_for = now.duration_since(paused_at);
            self.timeout = self.timeout.and_then(|time| time.checked_add(paused_for));
            self.next_tick = self.next_tick.and_then(|time| time.checked_add(paused_for));
        }
    }
}

impl Owner {
    pub(super) fn acknowledge_task(
        &mut self,
        call_id: &str,
    ) -> Result<task::TaskRecord, ThreadError> {
        let mut task = self
            .state
            .tasks
            .get(&format!("task:{call_id}"))
            .cloned()
            .ok_or(ThreadError::InvalidIdentity)?;
        if task.acknowledgement.is_some() || task.status != task::TaskStatus::Running {
            return Err(ThreadError::InvalidIdentity);
        }
        let revision = self
            .state
            .context
            .revision
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        let id = unique_id("task-receipt", &self.state.context.records)?;
        let receipt = task::TaskReceipt::from(&task);
        let receipt = serde_json::to_string(&receipt).map_err(|_| ThreadError::InvalidOutput)?;
        let content = vec![ContextContent::Text {
            text: Arc::from(receipt),
        }];
        let mut context = self.state.context.clone();
        current::pair_known_call_result(
            &mut context,
            ContextRecord {
                id: id.clone(),
                turn_id: Some(task.turn_id.clone()),
                source: ContextSource::ToolResult {
                    call_id: task.call_id.clone(),
                    tool_id: task.tool_id.clone(),
                },
                content,
                tool_data: Default::default(),
                tool_calls: Vec::new(),
            },
        )
        .map_err(|error| ThreadError::CurrentResume(Arc::new(error)))?;
        context.pending_calls()?;
        task.revision = task
            .revision
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        task.acknowledgement = Some(task::TaskAcknowledgement {
            record_id: id,
            context_revision: revision,
        });
        self.state.context = context;
        task::record_change(&mut self.state, task.clone());
        Ok(task)
    }

    pub(super) fn finish_background(
        &mut self,
        completion: super::tool_execution::ToolExecutionCompletion,
    ) {
        let completion = match self.park_nested_interaction(completion) {
            Some(completion) => completion,
            None => return,
        };
        self.finish_tool_result(completion);
    }

    pub(super) fn finish_tool_result(
        &mut self,
        completion: super::tool_execution::ToolExecutionCompletion,
    ) {
        let id = completion.call.call.call_id.clone();
        let result = self.commit_tool_execution(completion);
        if let Some(reply) = self
            .nested_replies
            .remove(&super::tool_execution::tool_output_operation(&id))
        {
            let _ = reply.send(result);
            return;
        }
        if let Err(error) = result {
            tracing::error!(thread = self.id, %error, "background result commit failed");
        }
    }
}

pub(super) fn append_result_message(
    state: &mut ThreadSnapshot,
    task: &task::TaskRecord,
    context: Vec<ContextContent>,
) -> Result<String, ThreadError> {
    // Terminal event identity is stable across receipt settlement and cold recovery.
    let id = format!("task-result:{}", task.id);
    let message = inbox::ThreadMessage {
        kind: crate::context::AgentMessageKind::Report,
        id: id.clone(),
        source_id: task.id.clone(),
        payload: result_message_reference(&task.call_id)?,
        context,
    };
    let seq = inbox::admit_message(state, message)?;
    state.wake_messages_through = state.wake_messages_through.max(seq);
    Ok(id)
}

/// The durable ToolDelivery owns the complete author result for this call.
pub(super) fn result_message_reference(call_id: &str) -> Result<OpaquePayload, ThreadError> {
    OpaquePayload::new("pl.core.tool-result-reference", 1, call_id)
        .map_err(|_| ThreadError::InvalidIdentity)
}

pub(super) fn result_context(
    task: &task::TaskRecord,
    status: task::TaskStatus,
    mut content: Vec<ContextContent>,
) -> Vec<ContextContent> {
    let completed = serde_json::json!({
        "event": "task_completed", "id": task.id, "kind": task.kind,
        "status": status,
    });
    content.insert(
        0,
        ContextContent::Text {
            text: completed.to_string().into(),
        },
    );
    content
}

pub(crate) fn output_preview(content: &[ContextContent]) -> String {
    let mut preview = String::new();
    for item in content {
        if let ContextContent::Text { text } = item {
            preview.push_str(utf8_prefix(text, 4096 - preview.len()));
        }
    }
    preview
}

pub(super) fn utf8_prefix(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Owner {
    pub(super) fn queue_review_report_reminder(
        &mut self,
        turn_id: &str,
    ) -> Result<(), ThreadError> {
        let value = serde_json::json!({
            "event": "review_report_required", "code": "required_report_missing",
            "message": "Submit a structured review through tools.submit_report, including the reviewed version.",
        }).to_string();
        let message = inbox::ThreadMessage {
            id: format!("review-report-required:{turn_id}"),
            source_id: "submit_report".to_owned(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::new("pl.core.review-report-required", 1, value.as_str())
                .map_err(|_| ThreadError::InvalidOutput)?,
            context: vec![ContextContent::Text { text: value.into() }],
        };
        self.state.wake_messages_through = inbox::admit_message(&mut self.state, message)?;
        self.bump_delivery();
        self.publish()
    }

    pub(super) fn next_wake_deadline(&self) -> Option<tokio::time::Instant> {
        self.program_clocks
            .values()
            .filter(|clock| clock.paused_at.is_none())
            .flat_map(|clock| [clock.timeout, clock.next_tick])
            .flatten()
            .chain(
                self.ephemeral_wake_timer
                    .as_ref()
                    .map(|timer| timer.deadline),
            )
            .min()
    }

    pub(super) fn poll_wake_timers(&mut self) -> Result<(), ThreadError> {
        let now = tokio::time::Instant::now();
        let Some(timer) = self
            .ephemeral_wake_timer
            .as_ref()
            .filter(|timer| timer.deadline <= now)
            .cloned()
        else {
            return Ok(());
        };
        self.ephemeral_wake_timer = None;
        let seq = inbox::next_sequence(&self.state)?;
        let mut body = serde_json::json!({
            "event": "timer_fired",
            "delayMs": timer.delay_ms,
        });
        if let Some(reason) = timer.reason {
            body["reason"] = serde_json::json!(reason);
        }
        let body = body.to_string();
        let message = inbox::ThreadMessage {
            id: format!("wake-timer:{seq}"),
            source_id: "wait".to_owned(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::new("pl.core.wake-timer", 1, body.as_str())
                .map_err(|_| ThreadError::InvalidOutput)?,
            context: vec![ContextContent::Text { text: body.into() }],
        };
        inbox::admit_message(&mut self.state, message)?;
        self.state.wake_messages_through = self.state.wake_messages_through.max(seq);
        self.publish()?;
        self.publish_snapshot();
        // An explicit timer fired, so the delivery frontier moves.
        self.bump_delivery();
        Ok(())
    }

    pub(super) fn poll_program_clocks(&mut self) -> Result<(), ThreadError> {
        let now = tokio::time::Instant::now();
        let mut requests = Vec::new();
        for (id, clock) in &mut self.program_clocks {
            if clock.paused_at.is_some() {
                continue;
            }
            if clock.timeout.is_some_and(|timeout| timeout <= now) {
                clock.timeout = None;
                clock.next_tick = None;
                clock.tick_pending = false;
                requests.push(id.clone());
                continue;
            }
            if let Some(next) = clock.next_tick
                && next <= now
            {
                if matches!(clock.wake, crate::control::ProgramWake::DefaultIdle(_))
                    && self.process_delivery.defer_idle(&self.state, id)
                {
                    clock.next_tick = None;
                    continue;
                }
                clock.tick_pending = true;
                let Some(interval) = clock.wake.interval() else {
                    clock.next_tick = None;
                    continue;
                };
                let remainder = now.duration_since(next).as_nanos() % interval.as_nanos();
                let remaining = interval.as_nanos() - remainder;
                let seconds = (remaining / 1_000_000_000) as u64;
                let nanos = (remaining % 1_000_000_000) as u32;
                clock.next_tick = now.checked_add(std::time::Duration::new(seconds, nanos));
            }
        }
        for id in requests {
            if self.cancel_task(&id)? == task::TaskCancellationReceipt::Requested
                && let Some(clock) = self.program_clocks.get_mut(&id)
            {
                clock.timed_out = true;
            }
        }
        Ok(())
    }

    /// Publishes the original tick facts before either driver selects an Inbox prefix.
    pub(super) fn prepare_inbox_delivery(&mut self) -> Result<(), ThreadError> {
        let sequence = self.state.inbox_sequence;
        self.materialize_program_ticks()?;
        if self.state.inbox_sequence != sequence {
            self.publish_snapshot();
        }
        Ok(())
    }

    fn materialize_program_ticks(&mut self) -> Result<(), ThreadError> {
        let now = tokio::time::Instant::now();
        let mut staged = self.state.clone();
        let queued_ticks = self
            .state
            .inbox
            .iter()
            .filter(|record| {
                record.sequence > self.state.consumed_messages && record.is_program_tick()
            })
            .map(|record| record.message.source_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let mut consumed = Vec::new();
        for (id, clock) in &self.program_clocks {
            if !clock.tick_pending {
                continue;
            }
            if queued_ticks.contains(id.as_str()) {
                consumed.push(id.clone());
                continue;
            }
            let Some(program) = self
                .state
                .tasks
                .get(id)
                .filter(|task| !task.status.is_terminal())
            else {
                continue;
            };
            let mut active_tools = self
                .state
                .tasks
                .values()
                .filter(|task| {
                    !task.status.is_terminal() && task.origin_program_id.as_ref() == Some(id)
                })
                .take(20)
                .map(|task| {
                    let mut entry = serde_json::json!({"name": task.tool_id, "id": task.id});
                    if task.kind == task::TaskKind::Process {
                        entry["pid"] = serde_json::json!(task.id);
                        if self.process_delivery.is_waiting(id, &task.id) {
                            entry["alreadyWaiting"] = true.into();
                        }
                    }
                    entry
                })
                .collect::<Vec<_>>();
            let elapsed =
                u64::try_from(now.duration_since(clock.registered).as_millis()).unwrap_or(u64::MAX);
            let progress = self.state.tool_progress.get(id);
            let mut output = progress.map_or_else(String::new, preview_progress);
            let max_text_bytes = 4096;
            let event = |output: &str, active_tools: &[serde_json::Value]| {
                serde_json::json!({
                    "event": "task_tick", "id": id, "status": program.status, "elapsedMs": elapsed,
                    "output": output, "activeTools": active_tools,
                    "reason": match clock.wake {
                        crate::control::ProgramWake::Idle(_) | crate::control::ProgramWake::DefaultIdle(_) => "idle",
                        crate::control::ProgramWake::Periodic(_) => "periodic",
                        crate::control::ProgramWake::Disabled => unreachable!("disabled clock cannot tick"),
                    },
                })
            };
            // Keep the serialized event within its budget, including JSON escaping.
            let mut payload = event(&output, &active_tools).to_string();
            while payload.len() > max_text_bytes && !output.is_empty() {
                output.truncate(
                    utf8_prefix(
                        &output,
                        output.len().saturating_sub(payload.len() - max_text_bytes),
                    )
                    .len(),
                );
                payload = event(&output, &active_tools).to_string();
            }
            while payload.len() > max_text_bytes && active_tools.pop().is_some() {
                payload = event(&output, &active_tools).to_string();
            }
            if payload.len() > max_text_bytes {
                consumed.push(id.clone());
                continue;
            }
            let seq = inbox::next_sequence(&staged)?;
            let message = inbox::ThreadMessage {
                id: format!("task-tick:{seq}"),
                source_id: id.clone(),
                kind: crate::context::AgentMessageKind::Report,
                payload: OpaquePayload::new(inbox::PROGRAM_TICK_FORMAT, 1, payload.as_str())
                    .map_err(|_| ThreadError::InvalidOutput)?,
                context: vec![ContextContent::Text {
                    text: payload.into(),
                }],
            };
            inbox::admit_message(&mut staged, message)?;
            staged.wake_messages_through = seq;
            consumed.push(id.clone());
        }
        if !consumed.is_empty() {
            self.state = staged;
            self.publish()?;
            // A reliable Inbox fact is published, so the delivery frontier moves.
            self.bump_delivery();
            for id in consumed {
                if let Some(clock) = self.program_clocks.get_mut(&id) {
                    clock.tick_pending = false;
                }
            }
        }
        Ok(())
    }

    pub(super) fn ready_for_step(&self) -> bool {
        self.has_pending_immediate_inputs(false)
            || (inbox::has_pending_wake(&self.state)
                && !self
                    .active
                    .as_ref()
                    .and_then(|run| run.deferred_receipt.as_ref())
                    .is_some_and(|(seq, ticket)| {
                        *seq == self.state.wake_messages_through
                            && ticket.active_in(&self.wake_registry)
                    }))
            || self.program_clocks.values().any(|clock| clock.tick_pending)
    }

    pub(super) fn has_pending_deliverable_work(&self) -> bool {
        // An admission hold routes queued deliveries to the next Turn and lets an otherwise
        // complete old Turn drain. Other gates delay delivery within the current Turn.
        !self.turn_admission_held()
            && (self.ready_for_step() || self.has_pending_immediate_inputs(true))
    }

    /// Turn work this Owner has accepted but not yet settled.
    ///
    /// A running `Program` or `Tool` execution, and a live Turn call without a settled boundary,
    /// can still acquire a wake lease, deliver a message or start a model step, so the Turn has to
    /// wait for them. A `TaskKind::Process` is deliberately excluded: a detached background Process
    /// outlives the Turn that started it by design (`LifetimeOwner::Thread`), and its own
    /// completion wakes a later Turn, so it must never hold this one open.
    pub(super) fn has_in_flight_turn_work(&self) -> bool {
        if self
            .state
            .tasks
            .values()
            .any(|task| !task.status.is_terminal() && task.kind != task::TaskKind::Process)
        {
            return true;
        }
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        let turn_id = &active.input.turn_id;
        self.state.live_calls.iter().any(|(call_id, origin)| {
            origin == turn_id
                && self
                    .executions
                    .token(&super::tool_execution::tool_output_operation(call_id))
                    .is_some()
                && !self
                    .state
                    .tasks
                    .values()
                    .any(|task| &task.call_id == call_id && task.kind == task::TaskKind::Process)
        })
    }

    pub(super) fn has_active_wake_sources(&self) -> bool {
        self.has_in_flight_turn_work()
            || self.ephemeral_wake_timer.is_some()
            || self.wake_registry.has_active()
    }
}

pub(super) fn preview_progress(progress: &crate::model::ToolProgress) -> String {
    let mut parts = progress.parts().iter().rev();
    parts
        .find(|part| !part.is_empty())
        .map_or_else(String::new, |part| {
            let text = part.text();
            let mut start = text.len().saturating_sub(4096);
            while !text.is_char_boundary(start) {
                start += 1;
            }
            text[start..].to_owned()
        })
}

pub(super) fn unique_id(
    prefix: &str,
    existing: &crate::context::ContextRecords,
) -> Result<String, ThreadError> {
    (0..=existing.len())
        .map(|index| format!("{prefix}:{index}"))
        .find(|candidate| !existing.contains_id(candidate.as_str()))
        .ok_or(ThreadError::InvalidIdentity)
}
