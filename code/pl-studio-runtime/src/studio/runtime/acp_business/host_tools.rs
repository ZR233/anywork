//! A bounded view of the original Host writer. Never consumes a Program cursor,
//! starts a task, or turns a peer notification into a trusted execution.
use any_agent::thread::{
    ThreadSnapshot,
    task::{TaskRecord, TaskStatus},
};
use pl_studio_mcp::{HostCallOutcome, HostCallState, HostContent, HostError, HostResult};
use pl_studio_protocol::{
    AcpHostToolCall, HistoryDemand, HistoryEventKind, HistoryEventRecord, HistoryEventsQuery,
};
use pl_studio_session::timeline::{WorkGroupMember, decode_work_group_member};
use pl_studio_storage::{
    history::{HistoryStore, public_event},
    resource_store::FileResourceStore,
    thread_writer::{ToolEventObserver, tool_task},
};
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::watch;

const WINDOW: usize = 256;

#[derive(Clone)]
pub(in crate::studio::runtime) struct HostTools(watch::Sender<HostWindow>);

#[derive(Default)]
pub(super) struct HostWindow {
    revision: u64,
    rows: VecDeque<(u64, AcpHostToolCall)>,
}

impl Default for HostTools {
    fn default() -> Self {
        Self(watch::channel(HostWindow::default()).0)
    }
}

impl HostTools {
    pub(super) fn subscribe(&self) -> watch::Receiver<HostWindow> {
        let mut receiver = self.0.subscribe();
        receiver.mark_changed();
        receiver
    }

    pub(in crate::studio::runtime) async fn attach(
        &self,
        history: &HistoryStore,
        resources: &FileResourceStore,
    ) -> ToolEventObserver {
        if history.durable_head() != 0 {
            let reader = history.reader();
            // Use the same bounded window and committed public envelopes as the
            // live writer. A cold task is never an active task of the new epoch.
            match reader
                .events_window(
                    HistoryEventsQuery::AllEvents,
                    None,
                    None,
                    false,
                    HistoryDemand {
                        max_rows: 512,
                        max_bytes: 1024 * 1024,
                    },
                )
                .await
            {
                Ok((_, events, _)) => {
                    let mut restored = Vec::new();
                    for event in events
                        .into_iter()
                        .filter(|event| event.kind == HistoryEventKind::ToolCompleted)
                        .take(WINDOW)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                    {
                        let Some(call_id) = event.call_id.as_deref() else {
                            continue;
                        };
                        match tool_task::read_by_call(&reader, resources, call_id).await {
                            Ok(Some(saved)) if saved.task.external_epoch.is_some() => {
                                if let Some(call) = projected(event, &saved.task, true) {
                                    restored.push((
                                        saved.task.external_epoch,
                                        saved.task.started_sequence,
                                        call,
                                    ));
                                }
                            }
                            Ok(_) => {}
                            Err(error) => {
                                tracing::warn!(%error, "cannot verify ACP Host task receipt")
                            }
                        }
                    }
                    // Order calls within an incarnation by their real start, not
                    // the order in which concurrent operations finished.
                    for epoch in restored.chunk_by_mut(|a, b| a.0 == b.0) {
                        epoch.sort_by_key(|row| row.1);
                    }
                    for (_, _, call) in restored {
                        self.publish(call);
                    }
                }
                Err(error) => tracing::warn!(%error, "cannot read ACP Host history window"),
            }
            reader.close().await;
        }
        let tools = self.clone();
        Arc::new(move |event, seq, task| {
            let Some(task) = task.filter(|task| task.external_epoch.is_some()) else {
                return;
            };
            if !matches!(
                event.kind,
                HistoryEventKind::ToolCalled
                    | HistoryEventKind::ToolBackgrounded
                    | HistoryEventKind::ToolCompleted
                    | HistoryEventKind::ToolWaitingApproval
                    | HistoryEventKind::ToolCancelRequested
            ) {
                return;
            }
            let mut record = event.to_record();
            record.seq = seq;
            match public_event(record) {
                Ok(record) => {
                    if let Some(call) = projected(record, task, false) {
                        tools.publish(call);
                    }
                }
                Err(error) => tracing::warn!(%error, "cannot project ACP Host event"),
            }
        })
    }

    pub(super) fn progress(&self, snapshot: &ThreadSnapshot) {
        let mut active = snapshot
            .tasks
            .values()
            .filter(|task| task.external_epoch.is_some() && !task.status.is_terminal())
            .collect::<Vec<_>>();
        active.sort_by_key(|task| task.started_sequence);
        for task in active {
            let progress = snapshot.tool_progress.get(&task.id);
            self.0.send_if_modified(|window| {
                let Some((revision, row)) = window
                    .rows
                    .iter_mut()
                    .find(|(_, row)| row.task_id.as_ref() == Some(&task.id))
                else {
                    // The writer can still be publishing the first resource
                    // grant. Never delay the first visible operation on it.
                    return window.insert(active_call(task, progress));
                };
                let Some(progress) = progress else {
                    return false;
                };
                let WorkGroupMember::ToolCall {
                    status,
                    execution,
                    result_preview,
                    ..
                } = &mut row.member
                else {
                    return false;
                };
                if terminal(status) {
                    return false;
                }
                let next = Some(progress.content().text());
                let target = progress.execution().cloned().map(Box::new);
                if *result_preview == next && (target.is_none() || *execution == target) {
                    return false;
                }
                *result_preview = next;
                if target.is_some() {
                    *execution = target;
                }
                window.revision += 1;
                *revision = window.revision;
                true
            });
        }
    }

    pub(in crate::studio::runtime) fn direct(
        &self,
        call_id: &str,
        tool: &str,
        input: &str,
    ) -> DirectCall {
        let name = tool.strip_prefix("anywork_").unwrap_or(tool);
        let control = matches!(name, "api" | "task" | "wait");
        // Interaction decisions and continuation credentials are not timeline
        // data. Do not copy their request, answer or requestState here.
        let arguments = control.then(|| bounded(input));
        let call = DirectCall {
            tools: self.clone(),
            id: call_id.to_owned(),
            name: name.to_owned(),
            arguments,
            finished: false,
        };
        if name != "run_code" {
            call.update("running", None);
        }
        call
    }

    fn publish(&self, call: AcpHostToolCall) {
        self.0.send_if_modified(|window| window.insert(call));
    }
}

fn active_call(
    task: &TaskRecord,
    progress: Option<&any_agent::model::ToolProgress>,
) -> AcpHostToolCall {
    let invocation = task.invocation.as_ref();
    let status = match task.status {
        TaskStatus::Queued => "queued",
        TaskStatus::Cancelling => "cancelling",
        _ => "running",
    };
    AcpHostToolCall {
        member: WorkGroupMember::ToolCall {
            id: format!("call:{}", task.call_id),
            seq: 0,
            call_id: task.call_id.clone(),
            turn_id: Some(task.turn_id.clone()),
            tool_name: task.tool_id.clone(),
            presentation_contract: invocation
                .and_then(|call| call.presentation_contract.as_ref())
                .map(|contract| contract.as_str().to_owned()),
            execution: progress
                .and_then(|progress| progress.execution())
                .cloned()
                .map(Box::new),
            status: status.to_owned(),
            summary: task.tool_id.clone(),
            // Other tools may have private invocation data. Wait for their
            // public event, including the real resource grants.
            arguments: invocation
                .filter(|_| task.tool_id == "run_code")
                .map(|call| call.arguments.content())
                .filter(|source| source.len() <= 32 * 1024)
                .map(str::to_owned),
            result_preview: progress.map(|value| value.content().text()),
            payload_json: "{}".into(),
            wait_json: None,
            started_at_ms: task
                .started_at_ms
                .and_then(|value| i64::try_from(value).ok()),
            finished_at_ms: None,
        },
        task_id: Some(task.id.clone()),
        parent_call_id: task.parent_call_id.clone(),
        display_id: None,
        historical: false,
    }
}

fn projected(
    record: HistoryEventRecord,
    task: &TaskRecord,
    historical: bool,
) -> Option<AcpHostToolCall> {
    let mut member = decode_work_group_member(&record)?;
    let WorkGroupMember::ToolCall {
        call_id,
        tool_name,
        arguments,
        status,
        started_at_ms,
        finished_at_ms,
        ..
    } = &mut member
    else {
        return None;
    };
    if *call_id != task.call_id || *tool_name != task.tool_id {
        return None;
    }
    if let Some(start) = task.started_at_ms.and_then(|v| i64::try_from(v).ok()) {
        *started_at_ms = Some(start);
    }
    if record.kind == HistoryEventKind::ToolCompleted {
        *finished_at_ms = task
            .finished_at_ms
            .and_then(|v| i64::try_from(v).ok())
            .or(*finished_at_ms);
    }
    // Preserve exact short source for receipt matching. Larger sources are
    // resource-backed and cannot prove equality from a preview.
    if tool_name == "run_code"
        && let Some(invocation) = &task.invocation
    {
        let source = invocation.arguments.content();
        *arguments = (source.len() <= 32 * 1024).then(|| source.to_owned());
    }
    let display_id = (tool_name == pl_tool::file_display::TOOL_SHOW_FILES
        && status == "succeeded"
        && task.status == TaskStatus::Succeeded)
        .then(|| crate::studio::runtime::file_display::program_display_id(call_id));
    Some(AcpHostToolCall {
        member,
        task_id: Some(task.id.clone()),
        parent_call_id: task.parent_call_id.clone(),
        display_id,
        historical,
    })
}

impl HostWindow {
    pub(super) fn calls(&self, revision: &mut u64) -> Vec<AcpHostToolCall> {
        let calls = self
            .rows
            .iter()
            .filter(|(changed, _)| *changed > *revision)
            .map(|(_, call)| call.clone())
            .collect();
        *revision = self.revision;
        calls
    }

    fn insert(&mut self, mut call: AcpHostToolCall) -> bool {
        let Some((id, status)) = identity(&call) else {
            return false;
        };
        if let Some((revision, previous)) =
            self.rows.iter_mut().find(|(_, row)| row.member.id() == id)
        {
            let Some((_, old)) = identity(previous) else {
                return false;
            };
            if previous == &call
                || terminal(old) && old != status
                || previous.member.seq() > call.member.seq()
            {
                return false;
            }
            if !terminal(status)
                && let WorkGroupMember::ToolCall {
                    execution: old_execution,
                    result_preview: old_preview,
                    ..
                } = &previous.member
                && let WorkGroupMember::ToolCall {
                    execution,
                    result_preview,
                    ..
                } = &mut call.member
            {
                if execution.is_none() {
                    execution.clone_from(old_execution);
                }
                if result_preview.is_none() {
                    result_preview.clone_from(old_preview);
                }
            }
            self.revision += 1;
            *revision = self.revision;
            *previous = call;
        } else {
            self.revision += 1;
            self.rows.push_back((self.revision, call));
            if self.rows.len() > WINDOW {
                self.rows.pop_front();
            }
        }
        true
    }
}

fn identity(call: &AcpHostToolCall) -> Option<(&str, &str)> {
    match &call.member {
        WorkGroupMember::ToolCall { id, status, .. } => Some((id, status)),
        _ => None,
    }
}

fn terminal(status: &str) -> bool {
    matches!(
        status,
        "succeeded" | "failed" | "denied" | "cancelled" | "interrupted"
    )
}

/// A direct MCP control is not a Core task. Use the actual invocation ID
/// and only its observed lifecycle; dropping observation proves no outcome.
pub(in crate::studio::runtime) struct DirectCall {
    tools: HostTools,
    id: String,
    name: String,
    arguments: Option<String>,
    finished: bool,
}

impl DirectCall {
    pub(in crate::studio::runtime) fn finish(
        mut self,
        outcome: &Result<HostCallOutcome, HostError>,
    ) {
        self.finished = true;
        let (status, result) = match outcome {
            Ok(HostCallOutcome::Direct(result)) => (
                if result.is_error {
                    "failed"
                } else {
                    "succeeded"
                },
                Some(result),
            ),
            Ok(HostCallOutcome::Accepted(call)) => match &call.state {
                HostCallState::Pending | HostCallState::AwaitingInteraction(_) => ("pending", None),
                HostCallState::Complete(result) => ("succeeded", Some(result)),
                HostCallState::Failed(_) | HostCallState::ExecutionFailed { .. } => {
                    ("failed", None)
                }
                HostCallState::Cancelled { .. } => ("cancelled", None),
            },
            Err(_) => ("unknown", None),
        };
        // Core already publishes all admitted Programs, including failures.
        if self.name == "run_code" && status != "failed" {
            return;
        }
        self.update(status, result);
    }

    fn update(&self, status: &str, result: Option<&HostResult>) {
        let result_preview = result
            .filter(|_| self.arguments.is_some() || self.name == "run_code")
            .and_then(|result| {
                result
                    .result
                    .content()
                    .iter()
                    .find_map(|part| match part {
                        HostContent::Text(text) => Some(bounded(text)),
                        _ => None,
                    })
                    .or_else(|| result.result.data().map(|data| bounded(&data.to_string())))
            });
        self.tools.publish(AcpHostToolCall {
            member: WorkGroupMember::ToolCall {
                id: format!("call:{}", self.id),
                seq: 0,
                call_id: self.id.clone(),
                turn_id: None,
                tool_name: self.name.clone(),
                presentation_contract: Some(format!("studio.host.{}", self.name)),
                execution: None,
                status: status.to_owned(),
                summary: self.name.clone(),
                arguments: self.arguments.clone(),
                result_preview,
                payload_json: "{}".into(),
                wait_json: None,
                started_at_ms: None,
                finished_at_ms: None,
            },
            task_id: None,
            parent_call_id: None,
            display_id: None,
            historical: false,
        });
    }
}

impl Drop for DirectCall {
    fn drop(&mut self) {
        if !self.finished && self.name != "run_code" {
            self.update("unknown", None);
        }
    }
}

fn bounded(text: &str) -> String {
    if text.len() <= 32 * 1024 {
        return text.into();
    }
    format!("{}…", &text[..text.floor_char_boundary(32 * 1024)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_keep_invocation_identity_and_terminal_outcome() {
        for tool in ["api", "task", "wait"] {
            let tools = HostTools::default();
            let updates = tools.subscribe();
            let mut revision = 0;
            let direct = tools.direct("actual-call", &format!("anywork_{tool}"), "{}");
            let start = updates.borrow().calls(&mut revision);
            assert_eq!(start.len(), 1);
            assert_eq!(identity(&start[0]), Some(("call:actual-call", "running")));
            direct.finish(&Ok(HostCallOutcome::Direct(HostResult::json(
                serde_json::json!({"error": "unavailable"}),
                true,
            ))));
            let end = updates.borrow().calls(&mut revision);
            assert_eq!(end.len(), 1);
            assert_eq!(identity(&end[0]), Some(("call:actual-call", "failed")));
            assert!(matches!(&end[0].member, WorkGroupMember::ToolCall {
                tool_name, result_preview: Some(output), ..
            } if tool_name == tool && output.contains("unavailable")));
            tools.publish(start[0].clone());
            tools.publish(end[0].clone());
            assert!(updates.borrow().calls(&mut revision).is_empty());
        }
    }

    #[test]
    fn interactions_do_not_copy_arguments_or_answers_into_the_observation() {
        let tools = HostTools::default();
        let direct = tools.direct("call", "anywork_request_user_input", "secret");
        direct.finish(&Ok(HostCallOutcome::Direct(HostResult::json(
            serde_json::json!("answer"),
            false,
        ))));
        let mut revision = 0;
        let rows = tools.subscribe().borrow().calls(&mut revision);
        assert_eq!(rows.len(), 1);
        assert!(matches!(
            &rows[0].member,
            WorkGroupMember::ToolCall {
                arguments: None,
                result_preview: None,
                ..
            }
        ));
    }
}
