//! Tool timeline facts keep delivered text and producer-owned machine metadata separate.
use super::{ProjectionError, content::text_content};
use crate::{ExecutionItem, ExecutionShape};
use crate::{
    FailedThreadTool, SucceededThreadTool, ThreadToolInvocation, ThreadToolItem, ThreadToolOutput,
    ThreadToolState,
};
use any_agent::context::ResourceReference;
use any_agent::thread::{
    ThreadSnapshot, ToolDelivery, ToolOutcome, permissions::PermissionState, task::TaskStatus,
};

pub(in crate::studio) fn project_tool_call(
    snapshot: &ThreadSnapshot,
    call: &any_agent::model::ModelToolCall,
    stamp: crate::ItemStamp<'_>,
    previous_execution: Option<&crate::ToolExecutionMetadata>,
) -> Result<Vec<ExecutionItem>, ProjectionError> {
    let id = call.call_id.as_str();
    let invocation = ThreadToolInvocation::new(
        id.into(),
        call.tool_id.clone(),
        call.arguments.content().into(),
    )
    .with_provider_identity(Some(id.into()), None)
    .with_presentation_contract(
        call.presentation_contract
            .as_ref()
            .map(|contract| contract.as_str().to_owned()),
    );
    project_invocation(snapshot, invocation, stamp, previous_execution)
}

pub(super) fn project_saved_tool_call(
    thread_id: &str,
    snapshot: &ThreadSnapshot,
    saved: &ExecutionItem,
    revision: u64,
    updated_at: i64,
) -> Result<Vec<ExecutionItem>, ProjectionError> {
    let ExecutionShape::Tool(tool) = saved.state() else {
        return Err(ProjectionError::DuplicateCall(saved.id.clone()));
    };
    let invocation = tool.invocation().clone();
    let id = invocation.tool_call_id();
    if saved.id != super::order::tool_id(id) || saved.thread_id != thread_id {
        return Err(ProjectionError::DuplicateCall(id.into()));
    }
    project_invocation(
        snapshot,
        invocation,
        crate::ItemStamp {
            thread_id: std::borrow::Cow::Borrowed(thread_id),
            turn_id: std::borrow::Cow::Borrowed(saved.turn_id.as_str()),
            ordinal: saved.ordinal,
            created_at: saved.created_at,
            revision,
            updated_at,
        },
        tool.execution(),
    )
}

/// Supplements one already-projected terminal tool result with durable resource references.
///
/// A reliable-output repair lands *after* its result was committed, so the delivery that carried the
/// original projection has already left resident state and cannot describe the terminal result from
/// the current snapshot. The canonical terminal item is therefore the authority for everything but
/// the repaired references: this keeps its invocation, result text, attachments, exit code, order and
/// identity, and only appends the references the retried archive stored. The result is never
/// re-executed, never re-delivered and never moved; an already-projected reference is not duplicated.
///
/// # Errors
/// Rejects an identity that is not a committed terminal tool result, so a supplement can never turn
/// a running or unrelated item into a repaired one.
pub(in crate::studio) fn project_repaired_tool_call(
    thread_id: &str,
    saved: &ExecutionItem,
    references: &[ResourceReference],
    updated_at: i64,
) -> Result<Vec<ExecutionItem>, ProjectionError> {
    let ExecutionShape::Tool(tool) = saved.state() else {
        return Err(ProjectionError::DuplicateCall(saved.id.clone()));
    };
    if saved.thread_id != thread_id {
        return Err(ProjectionError::DuplicateCall(saved.id.clone()));
    }
    let state = match tool.state() {
        ThreadToolState::Succeeded(succeeded) => {
            ThreadToolState::Succeeded(SucceededThreadTool::new(
                succeeded.completed_at(),
                supplement_output(succeeded.output(), references)?,
            ))
        }
        ThreadToolState::Failed(failed) => {
            let Some(output) = failed.output() else {
                return Err(ProjectionError::DuplicateCall(saved.id.clone()));
            };
            ThreadToolState::Failed(FailedThreadTool::new(
                failed.failed_at(),
                failed.failure().clone(),
                Some(supplement_output(output, references)?),
            ))
        }
        ThreadToolState::Cancelled(cancelled) => {
            let Some(output) = cancelled.output() else {
                return Err(ProjectionError::DuplicateCall(saved.id.clone()));
            };
            ThreadToolState::Cancelled(crate::CancelledThreadTool::new(
                cancelled.cancelled_at(),
                cancelled.reason().into(),
                Some(supplement_output(output, references)?),
            ))
        }
        ThreadToolState::Interrupted(interrupted) => {
            let Some(output) = interrupted.output() else {
                return Err(ProjectionError::DuplicateCall(saved.id.clone()));
            };
            ThreadToolState::Interrupted(crate::InterruptedThreadTool::new(
                interrupted.interrupted_at(),
                interrupted.reason().into(),
                Some(supplement_output(output, references)?),
            ))
        }
        _ => return Err(ProjectionError::DuplicateCall(saved.id.clone())),
    };
    Ok(vec![ExecutionItem::new(
        saved.id.clone(),
        crate::ItemStamp {
            thread_id: std::borrow::Cow::Owned(saved.thread_id.clone()),
            turn_id: std::borrow::Cow::Owned(saved.turn_id.clone()),
            ordinal: saved.ordinal,
            revision: saved.revision,
            created_at: saved.created_at,
            updated_at,
        },
        ExecutionShape::Tool(
            ThreadToolItem::new(tool.invocation().clone(), state)
                .with_user_input(tool.user_input().cloned())
                .with_wait(tool.wait().cloned())
                .with_execution(tool.execution().cloned()),
        ),
    )])
}

/// Appends the repaired durable references to one projected tool output, never duplicating one.
fn supplement_output(
    output: &ThreadToolOutput,
    references: &[ResourceReference],
) -> Result<ThreadToolOutput, ProjectionError> {
    let mut artifacts = output.output_artifacts().to_vec();
    for reference in references {
        let artifact = serde_json::to_value(reference)?;
        if !artifacts.contains(&artifact) {
            artifacts.push(artifact);
        }
    }
    Ok(ThreadToolOutput::new(
        output.result().to_owned(),
        output.attachments().to_vec(),
        artifacts,
        output.exit_code(),
    )
    .with_forwarded_call_ids(output.forwarded_call_ids().to_vec())
    .with_display_head(output.display_head().cloned()))
}

fn project_invocation(
    snapshot: &ThreadSnapshot,
    mut invocation: ThreadToolInvocation,
    stamp: crate::ItemStamp<'_>,
    previous_execution: Option<&crate::ToolExecutionMetadata>,
) -> Result<Vec<ExecutionItem>, ProjectionError> {
    let thread_id = stamp.thread_id.as_ref();
    let turn_id = stamp.turn_id.as_ref();
    let ordinal = stamp.ordinal;
    let created_at = stamp.created_at;
    let revision = stamp.revision;
    let updated_at = stamp.updated_at;
    let mut items = Vec::new();
    let id = invocation.tool_call_id().to_owned();
    let task = snapshot
        .tasks
        .values()
        .chain(snapshot.terminal_tasks.iter())
        .find(|task| task.call_id == id);
    let delivery = snapshot
        .deliveries
        .iter()
        .find(|delivery| delivery.call_id == id);
    let progress = task.and_then(|task| snapshot.tool_progress.get(&task.id));
    let execution = progress
        .and_then(|progress| progress.execution())
        .or(previous_execution)
        .cloned()
        .or_else(|| {
            let details = delivery?.output.details()?;
            crate::timeline::decode_execution(details.get("execution")?)
        });
    let state = if let Some(delivery) = delivery {
        if delivery.tool_id != invocation.name() {
            return Err(ProjectionError::DuplicateCall(id));
        }
        terminal(delivery, updated_at)?
    } else if let Some(task) = task {
        match task.status {
            TaskStatus::Interrupted => {
                ThreadToolState::Interrupted(crate::InterruptedThreadTool::new(
                    updated_at,
                    "Tool execution was interrupted; no side effect was replayed.".into(),
                    None,
                ))
            }
            TaskStatus::Cancelled => ThreadToolState::Cancelled(crate::CancelledThreadTool::new(
                updated_at,
                "Tool execution was cancelled; observed facts remain in the journal.".into(),
                None,
            )),
            TaskStatus::Succeeded => {
                // Answer consumption retires the delivery while the terminal Task can remain.
                // Its paired result already belongs to this same Current context.
                let output = completed_interaction_output(snapshot, &id, invocation.name())
                    .ok_or_else(|| ProjectionError::MissingToolResult(id.clone()))?;
                ThreadToolState::Succeeded(crate::SucceededThreadTool::new(updated_at, output))
            }
            TaskStatus::Failed | TaskStatus::TimedOut => {
                return Err(ProjectionError::MissingToolResult(id));
            }
            TaskStatus::Queued => ThreadToolState::Queued(crate::QueuedThreadTool),
            TaskStatus::Running | TaskStatus::Cancelling => {
                let progress = progress
                    // The canonical item carries the completed preview as text; the live window shares its
                    // block and is materialized only here, at the projection boundary that has to encode it.
                    .map_or_else(String::new, |progress| progress.content().text());
                if task.cancel_requested || task.status == TaskStatus::Cancelling {
                    ThreadToolState::Cancelling(crate::CancellingThreadTool::new(progress))
                } else if snapshot.permissions.values().any(|permission| {
                    permission.call_id == id && permission.state == PermissionState::Pending
                }) {
                    ThreadToolState::AwaitingApproval(crate::AwaitingApprovalThreadTool)
                } else {
                    ThreadToolState::Running(crate::RunningThreadTool::new(progress))
                }
            }
        }
    } else if let Some(output) = completed_interaction_output(snapshot, &id, invocation.name()) {
        ThreadToolState::Succeeded(crate::SucceededThreadTool::new(updated_at, output))
    } else {
        ThreadToolState::Queued(crate::QueuedThreadTool)
    };
    if let Some(delivery) = delivery
        && delivery.tool_id == "skill_view"
        && matches!(delivery.outcome, ToolOutcome::Succeeded)
        && let Ok(Some(mut activation)) = pl_tool::skill::saved_skill_activation(
            delivery.output.data(),
            turn_id.into(),
            crate::SkillActivationCause::Tool {
                tool_call_id: id.clone(),
            },
        )
    {
        activation.activated_at = updated_at;
        items.push(ExecutionItem::new(
            super::order::skill_id(&id),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Owned(thread_id.into()),
                turn_id: std::borrow::Cow::Owned(turn_id.into()),
                ordinal: revision,
                revision,
                created_at: updated_at,
                updated_at,
            },
            ExecutionShape::Skill(crate::ThreadSkillItem::new(activation)),
        ));
    }
    if let Some(task) = task {
        invocation = invocation.with_task_id(task.id.clone());
    }
    items.push(ExecutionItem::new(
        super::order::tool_id(&id),
        crate::ItemStamp {
            thread_id: std::borrow::Cow::Owned(thread_id.into()),
            turn_id: std::borrow::Cow::Owned(turn_id.into()),
            ordinal,
            revision,
            created_at,
            updated_at,
        },
        ExecutionShape::Tool(ThreadToolItem::new(invocation, state).with_execution(execution)),
    ));
    Ok(items)
}

fn completed_interaction_output(
    snapshot: &ThreadSnapshot,
    call_id: &str,
    tool_id: &str,
) -> Option<ThreadToolOutput> {
    // Core admits a tool-produced interaction with its successful result. Consuming its answer
    // prunes the interaction but retains Core's terminal context alongside the paired result.
    let interaction_id = any_agent::tool::opaque::tool_interaction_id(call_id);
    let admitted = snapshot.interactions.contains_key(&interaction_id)
        || snapshot.context.records.iter().any(|record| {
            matches!(&record.source, any_agent::context::ContextSource::Runtime { source_id }
                if source_id.strip_prefix("interaction:") == Some(interaction_id.as_str()))
        });
    if !admitted {
        return None;
    }
    let result = snapshot.context.records.iter().find(|record| {
        matches!(&record.source, any_agent::context::ContextSource::ToolResult {
            call_id: known_call, tool_id: known_tool,
        } if known_call == call_id && known_tool == tool_id)
    })?;
    Some(ThreadToolOutput::new(
        text_content(&result.content),
        Vec::new(),
        Vec::new(),
        None,
    ))
}

pub(super) fn delivery_context(delivery: &ToolDelivery) -> &[any_agent::context::ContextContent] {
    match delivery.target {
        any_agent::thread::ToolDeliveryTarget::Nested { .. } => delivery.output.content(),
        _ => &delivery.delivered_context,
    }
}

fn terminal(delivery: &ToolDelivery, at: i64) -> Result<ThreadToolState, ProjectionError> {
    let mut resources = Vec::new();
    for content in delivery_context(delivery) {
        match content {
            any_agent::context::ContextContent::Text { .. } => {}
            any_agent::context::ContextContent::Resource { reference } => {
                resources.push(serde_json::to_value(reference)?)
            }
            any_agent::context::ContextContent::Media { .. }
            | any_agent::context::ContextContent::Opaque { .. } => {
                resources.push(serde_json::to_value(content)?);
            }
        }
    }
    if let Some(receipt) =
        pl_tool::file_display::saved_file_display_receipt(delivery.output.details())
            .map_err(ProjectionError::ToolMedia)?
    {
        // Product metadata stays separate from the model's frozen content.
        resources.push(serde_json::json!({"fileDisplay": receipt}));
    }
    for reference in pl_tool::exec::saved_command_resources(delivery.output.details())
        .map_err(ProjectionError::ToolMedia)?
    {
        let artifact = serde_json::to_value(reference)?;
        if !resources.contains(&artifact) {
            resources.push(artifact);
        }
    }
    if let Some(data) = delivery.output.data() {
        // Product consumers read the author's value independently of the frozen
        // model presentation, including explicit null and business failures.
        resources.push(serde_json::json!({"toolData": data}));
    }
    let output = ThreadToolOutput::new(
        text_content(delivery_context(delivery)),
        super::delivery_attachments(delivery)?,
        resources,
        command_exit_code(delivery),
    )
    .with_display_head(
        delivery
            .output
            .details()
            .and_then(|details| details.get("displayHead"))
            .cloned(),
    );
    Ok(match &delivery.outcome {
        ToolOutcome::Succeeded => {
            let output = output.with_forwarded_call_ids(pl_tool::lua::saved_forwarded_call_ids(
                delivery.output.details(),
            ));
            ThreadToolState::Succeeded(crate::SucceededThreadTool::new(at, output))
        }
        ToolOutcome::Failed(error) => ThreadToolState::Failed(crate::FailedThreadTool::new(
            at,
            crate::ThreadToolFailure::new(
                crate::ThreadToolFailureKind::Execution,
                error.to_string(),
            ),
            Some(output),
        )),
        ToolOutcome::TimedOut => ThreadToolState::Failed(crate::FailedThreadTool::new(
            at,
            crate::ThreadToolFailure::new(
                crate::ThreadToolFailureKind::TimedOut,
                "Execution deadline elapsed; observed facts remain in the journal.".into(),
            ),
            Some(output),
        )),
        ToolOutcome::Cancelled => ThreadToolState::Cancelled(crate::CancelledThreadTool::new(
            at,
            "Tool execution was cancelled; observed facts remain in the journal.".into(),
            Some(output),
        )),
        ToolOutcome::Interrupted => {
            ThreadToolState::Interrupted(crate::InterruptedThreadTool::new(
                at,
                "Tool execution was interrupted; no side effect was replayed.".into(),
                Some(output),
            ))
        }
    })
}

// The author supplies process details; the core outcome remains authoritative.
fn command_exit_code(delivery: &ToolDelivery) -> Option<i32> {
    pl_tool::exec::saved_command_exit_code(delivery.output.details())
}

#[cfg(test)]
mod interaction_current_tests {
    use super::*;
    use any_agent::context::{ContextContent, ContextRecord, ContextSource, OpaquePayload};
    use anyhow::{Context, Result};

    #[test]
    fn consumed_interaction_keeps_only_its_proven_completed_result() -> Result<()> {
        let call = any_agent::model::ModelToolCall {
            call_id: "call".into(),
            tool_id: "request_user_input".into(),
            arguments: OpaquePayload::new("application/json", 1, "{}")?,
            presentation_contract: None,
            rejection: None,
        };
        for (source, expected) in [
            ("interaction:tool-interaction:call", Some("accepted")),
            ("interaction:tool-interaction:other", None),
        ] {
            let mut snapshot = ThreadSnapshot::default();
            snapshot.context.records = [
                ContextRecord {
                    tool_data: Default::default(),
                    id: "call".into(),
                    turn_id: Some("turn".into()),
                    source: ContextSource::Assistant,
                    content: vec![],
                    tool_calls: vec![call.clone()],
                },
                ContextRecord {
                    tool_data: Default::default(),
                    id: "result".into(),
                    turn_id: Some("turn".into()),
                    source: ContextSource::ToolResult {
                        call_id: "call".into(),
                        tool_id: "request_user_input".into(),
                    },
                    content: vec![ContextContent::Text {
                        text: "accepted".into(),
                    }],
                    tool_calls: vec![],
                },
                ContextRecord {
                    tool_data: Default::default(),
                    id: "answer".into(),
                    turn_id: Some("turn".into()),
                    source: ContextSource::Runtime {
                        source_id: source.into(),
                    },
                    content: vec![],
                    tool_calls: vec![],
                },
            ]
            .into();
            let items = project_tool_call(
                &snapshot,
                &call,
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Borrowed("thread"),
                    turn_id: std::borrow::Cow::Borrowed("turn"),
                    ordinal: 1,
                    created_at: 1,
                    revision: 1,
                    updated_at: 1,
                },
                None,
            )?;
            let tool = items[0].tool().context("projected interaction tool")?;
            assert_eq!(
                tool.terminal_output().map(|output| output.result()),
                expected,
                "{source}"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tool_data_tests {
    use super::*;
    use any_agent::context::ContextContent;
    use any_agent::tool::ToolOutput;
    use pl_agent_tool::{ToolData, ToolResult};
    use serde_json::json;

    fn text(value: &str) -> ContextContent {
        ContextContent::Text { text: value.into() }
    }

    fn delivery(data: ToolData, content: Vec<ContextContent>) -> ToolDelivery {
        ToolDelivery {
            target: Default::default(),
            call_id: "call:query".into(),
            tool_id: "task".into(),
            output: ToolOutput::new(ToolResult::new(data, content.clone())),
            delivered_context: content,
            outcome: ToolOutcome::Succeeded,
            cancellation_cause: None,
        }
    }

    #[test]
    fn query_data_is_independent_of_model_presentation() {
        let data = json!({"task":{"id":"task:original","status":"succeeded"},
            "result":{"content":"original UTF-8 正文", "nextCursor":null}});
        for content in [
            vec![text("{\"display\":\"not the program result\"}")],
            vec![
                text("Task task:query finished."),
                text("background summary"),
            ],
        ] {
            let delivery = delivery(ToolData::Value(data.clone()), content.clone());
            let ThreadToolState::Succeeded(done) = terminal(&delivery, 42).unwrap() else {
                panic!("projection changed the execution outcome");
            };
            assert_eq!(done.output().result(), text_content(&content));
            assert_eq!(
                done.output().output_artifacts(),
                &[json!({"toolData": data})]
            );
            assert_eq!(delivery.delivered_context, content);
            assert_eq!(delivery.output.data(), Some(&data));
        }
    }

    #[test]
    fn only_confirmed_tool_targets_survive_the_history_projection() -> anyhow::Result<()> {
        use crate::history::{HistoryEvent, HistoryEventKind, HistoryTimelineRole};
        use crate::studio::runtime::chat_item::{atom, build_event_from_draft, completion_draft};
        use crate::timeline::{WorkGroupMember, fold_work_group_members};

        for domain in [Some("host"), Some("workspace"), None] {
            let mut result = delivery(
                ToolData::Value(json!({"execution":{"domain":"unrelated"}})),
                vec![text("done")],
            );
            result.tool_id = "exec".into();
            if let Some(domain) = domain {
                result.output = result.output.with_details(json!({"execution":{
                    "domain":domain, "cwd":"/resolved/sub"
                }}));
            }
            let invocation = ThreadToolInvocation::new(
                result.call_id.clone(),
                result.tool_id.clone(),
                r#"{"domain":"host","cwd":"sub","command":"pwd"}"#.into(),
            );
            let snapshot = ThreadSnapshot {
                deliveries: vec![result].into(),
                ..Default::default()
            };
            let items = project_invocation(
                &snapshot,
                invocation,
                crate::ItemStamp {
                    thread_id: "thread".into(),
                    turn_id: "turn".into(),
                    ordinal: 1,
                    revision: 1,
                    created_at: 1,
                    updated_at: 2,
                },
                None,
            )?;
            let item = &items[0];
            let draft = completion_draft(item, 1, "database", None)?;
            let mut event = HistoryEvent::new(
                "done",
                HistoryEventKind::ToolCompleted,
                HistoryTimelineRole::Work,
                2000,
            );
            build_event_from_draft(&mut event, &atom(item), &draft, "database", Vec::new())?;
            let members = fold_work_group_members(vec![event.to_record()]);
            let [WorkGroupMember::ToolCall { execution, .. }] = members.as_slice() else {
                panic!("expected one historical command");
            };
            assert_eq!(
                execution
                    .as_deref()
                    .map(|target| (target.domain.as_str(), target.resolved_cwd.as_deref())),
                domain.map(|domain| (domain, Some("/resolved/sub")))
            );
        }
        Ok(())
    }

    #[test]
    fn missing_program_value_is_not_inferred_from_json_looking_text() {
        let content = vec![text("{\"taskId\":\"pretend\"}")];
        let delivery = delivery(ToolData::Absent, content.clone());
        let ThreadToolState::Succeeded(done) = terminal(&delivery, 42).unwrap() else {
            panic!("projection changed the execution outcome");
        };
        assert!(done.output().output_artifacts().is_empty());
        assert_eq!(done.output().result(), text_content(&content));
    }

    #[test]
    fn forwarded_child_ids_follow_success_through_the_work_group_output_descriptor()
    -> anyhow::Result<()> {
        use crate::history::{HistoryEvent, HistoryEventKind, HistoryTimelineRole};
        use crate::studio::runtime::chat_item::{
            atom, build_event_from_draft, completion_draft, static_state,
        };
        use crate::timeline::{WorkGroupMember, fold_work_group_members};

        let ids = ["nested-call-a", "nested-call-b"];
        let proven = json!({"nestedCallIds": ids, "forwardsNestedResults": true});
        for (details, outcome, expected) in [
            (proven.clone(), ToolOutcome::Succeeded, Some(json!(ids))),
            (json!({"nestedCallIds": ids}), ToolOutcome::Succeeded, None),
            (proven, ToolOutcome::Cancelled, None),
        ] {
            let mut delivery = delivery(ToolData::Absent, vec![text("saved result")]);
            delivery.tool_id = "run_code".into();
            delivery.output = delivery.output.with_details(details);
            delivery.outcome = outcome;
            let state = terminal(&delivery, 2)?;
            let item = ExecutionItem::new(
                "parent-tool".into(),
                crate::ItemStamp {
                    thread_id: "thread".into(),
                    turn_id: "turn".into(),
                    ordinal: 1,
                    revision: 1,
                    created_at: 1,
                    updated_at: 2,
                },
                ExecutionShape::Tool(ThreadToolItem::new(
                    ThreadToolInvocation::new(
                        delivery.call_id.clone(),
                        delivery.tool_id,
                        "{}".into(),
                    ),
                    state,
                )),
            );
            let repaired = project_repaired_tool_call("thread", &item, &[], 3)?;
            for state in [
                item.state().clone(),
                static_state(item.state()),
                repaired[0].state().clone(),
            ] {
                let ExecutionShape::Tool(tool) = state else {
                    panic!("expected a projected tool call");
                };
                let output = serde_json::to_value(tool.terminal_output().unwrap())?;
                assert_eq!(output.get("forwardedCallIds"), expected.as_ref());
            }

            let draft = completion_draft(&item, 1, "database", None)?;
            let mut event = HistoryEvent::new(
                "finished-parent",
                HistoryEventKind::ToolCompleted,
                HistoryTimelineRole::Work,
                2000,
            );
            build_event_from_draft(&mut event, &atom(&item), &draft, "database", Vec::new())?;
            let members = fold_work_group_members(vec![event.to_record()]);
            let [WorkGroupMember::ToolCall { payload_json, .. }] = members.as_slice() else {
                panic!("expected a terminal work group tool member");
            };
            let payload: serde_json::Value = serde_json::from_str(payload_json)?;
            assert_eq!(
                payload.pointer("/data/state/output/forwardedCallIds"),
                expected.as_ref()
            );
        }
        Ok(())
    }

    #[test]
    fn stored_tool_output_before_forwarding_keeps_the_field_absent() -> anyhow::Result<()> {
        let persisted = json!({"result": "previously saved", "exitCode": 7});
        let output: ThreadToolOutput = serde_json::from_value(persisted.clone())?;
        assert!(output.forwarded_call_ids().is_empty());
        assert_eq!(serde_json::to_value(output)?, persisted);
        Ok(())
    }

    #[test]
    fn stopped_tool_output_survives_product_bodies_budget_and_repair() -> anyhow::Result<()> {
        let data = json!({"observed": "partial-value-".repeat(8192)});
        for outcome in [
            ToolOutcome::Cancelled,
            ToolOutcome::TimedOut,
            ToolOutcome::Interrupted,
        ] {
            let mut delivery = delivery(
                ToolData::Value(data.clone()),
                vec![text("observed before execution stopped")],
            );
            delivery.tool_id = "run_code".into();
            delivery.outcome = outcome;
            let state = terminal(&delivery, 42)?;
            match (&delivery.outcome, &state) {
                (ToolOutcome::Cancelled, ThreadToolState::Cancelled(_))
                | (ToolOutcome::Interrupted, ThreadToolState::Interrupted(_)) => {}
                (ToolOutcome::TimedOut, ThreadToolState::Failed(failed)) => {
                    assert_eq!(
                        failed.failure().kind(),
                        crate::ThreadToolFailureKind::TimedOut
                    );
                }
                _ => panic!("projection changed the execution outcome"),
            }
            let item = ExecutionItem::new(
                "stopped-tool".into(),
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Borrowed("thread"),
                    turn_id: std::borrow::Cow::Borrowed("turn"),
                    ordinal: 1,
                    revision: 1,
                    created_at: 1,
                    updated_at: 42,
                },
                ExecutionShape::Tool(ThreadToolItem::new(
                    ThreadToolInvocation::new(
                        "call".into(),
                        "run_code".into(),
                        r#"{"code":"return true"}"#.into(),
                    ),
                    state,
                )),
            );
            let output = item.tool().unwrap().terminal_output().unwrap();
            assert_eq!(output.result(), "observed before execution stopped");
            assert_eq!(output.output_artifacts(), &[json!({"toolData": data})]);
            assert!(
                super::super::live::memory_budget::item_body_bytes(&item)
                    >= data["observed"].as_str().unwrap().len() as u64
            );
            let draft =
                crate::studio::runtime::chat_item::completion_draft(&item, 1, "database", None)?
                    .to_legacy_draft("database")?;
            // The product descriptor retains the true state; large values only
            // live in the existing demand-read body, not the metadata or preview.
            assert!(draft.metadata.len() < 4096);
            assert!(draft.payload.len() < 4096);
            let content = draft
                .contents
                .iter()
                .find(|(key, _)| key.key == "tool.output-artifacts")
                .map(|(_, value)| value)
                .unwrap();
            let bytes = content
                .data
                .range(0, usize::try_from(content.descriptor.byte_length)?)?;
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(bytes.as_bytes())?,
                json!([{"toolData": data}]),
            );
            let repaired = project_repaired_tool_call("thread", &item, &[], 43)?;
            assert_eq!(repaired[0].state(), item.state());
        }
        Ok(())
    }

    #[test]
    fn tool_data_rust_fixture_survives_product_projection() {
        // Saved legacy exec_command/write_stdin history remains readable after
        // their executable registrations are retired. Dart shares this immutable
        // wire fixture; it is not a current Native tool catalog.
        let cases = [
            (
                "exec_nonzero",
                "exec_command",
                true,
                ToolData::Value(json!({"taskId":"task:command", "exitCode":7,
                    "stdout":"hello\n", "stderr":"failure\n"})),
                "[exit 7]\nhello\n[stderr]\nfailure\n",
            ),
            (
                "stdin_terminal",
                "write_stdin",
                false,
                ToolData::Value(json!({"taskId":"task:stdin", "targetTaskId":"task:command",
                    "status":"succeeded", "inputReceipt":{"acceptedBytes":0,
                        "outcome":"notSent", "detail":"Target is terminal."}})),
                "Target is terminal; no input was sent.",
            ),
            (
                "null",
                "ordinary_tool",
                false,
                ToolData::Value(json!(null)),
                " null presentation ",
            ),
            (
                "empty_array",
                "ordinary_tool",
                false,
                ToolData::Value(json!([])),
                "array presentation",
            ),
            (
                "empty_object",
                "ordinary_tool",
                false,
                ToolData::Value(json!({})),
                "object presentation",
            ),
            (
                "text",
                "ordinary_tool",
                false,
                ToolData::Value(json!("{\"only\":\"text\"}")),
                "text presentation",
            ),
            (
                "absent",
                "ordinary_tool",
                false,
                ToolData::Absent,
                "{\"pretend\":\"data\"}",
            ),
        ];
        let mut fixtures = Vec::new();
        for (name, tool_name, failed, data, presentation) in cases {
            let expected = data.clone();
            let mut delivery = delivery(data, vec![text(presentation)]);
            delivery.tool_id = tool_name.into();
            if failed {
                delivery.outcome = ToolOutcome::Failed(std::sync::Arc::new(
                    any_agent::tool::opaque::ToolError::operation(
                        std::io::Error::other("business operation failed"),
                        delivery.output.clone(),
                    ),
                ));
            }
            let state = terminal(&delivery, 42).unwrap();
            let output = match &state {
                ThreadToolState::Succeeded(done) if !failed => done.output(),
                ThreadToolState::Failed(done) if failed => done.output().unwrap(),
                _ => panic!("projection changed the execution outcome"),
            };
            assert_eq!(output.result(), presentation);
            let expected_artifacts = match expected {
                ToolData::Absent => Vec::new(),
                ToolData::Value(value) => vec![json!({"toolData": value})],
            };
            assert_eq!(output.output_artifacts(), expected_artifacts);
            fixtures.push(json!({
                "name":name, "toolName":tool_name,
                "outcome":if failed { "failed" } else { "succeeded" },
                "output":output,
            }));
        }
        let saved: Vec<serde_json::Value> = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../anywork/test/fixtures/tool_data_rust.json"
        )))
        .unwrap();
        assert_eq!(fixtures, saved);
    }
}

#[cfg(test)]
mod file_display_wire_tests {
    use super::*;
    use crate::history::{
        HistoryEvent, HistoryEventKind, HistoryTimelineRole, decode_event_envelope,
    };
    use crate::studio::runtime::chat_item::{atom, build_event_from_draft, completion_draft};
    use any_agent::{context::ContextContent, tool::ToolOutput};
    use pl_agent_tool::{ToolData, ToolResult};
    use serde_json::json;

    #[test]
    fn file_display_delivers_small_receipts_with_the_timeline_row() -> anyhow::Result<()> {
        for (message, inline) in [
            ("unavailable".to_owned(), true),
            ("长".repeat(crate::history::INLINE_BODY_MAX_BYTES), false),
        ] {
            let detail = json!({
                "fileDisplay": {
                    "caption": "交付文件",
                    "files": [{"status": "failed", "filename": "notes.md", "message": message}]
                }
            });
            let delivery = ToolDelivery {
                target: Default::default(),
                call_id: "show-files-call".into(),
                tool_id: "show_files".into(),
                output: ToolOutput::new(
                    ToolResult::new(ToolData::Absent, Vec::new()).with_details(detail.clone()),
                ),
                delivered_context: Vec::new(),
                outcome: ToolOutcome::Succeeded,
                cancellation_cause: None,
            };
            let state = terminal(&delivery, 42)?;
            let item = ExecutionItem::new(
                "show-files-item".into(),
                crate::ItemStamp {
                    thread_id: "thread".into(),
                    turn_id: "turn".into(),
                    ordinal: 1,
                    revision: 1,
                    created_at: 1,
                    updated_at: 42,
                },
                ExecutionShape::Tool(ThreadToolItem::new(
                    ThreadToolInvocation::new(delivery.call_id, delivery.tool_id, "{}".into())
                        .with_presentation_contract(Some(
                            pl_tool::file_display::FILE_DISPLAY_PRESENTATION.into(),
                        )),
                    state,
                )),
            );
            let draft = completion_draft(&item, 1, "database", None)?;
            let mut event = HistoryEvent::new(
                "finished-file-display",
                HistoryEventKind::ToolCompleted,
                HistoryTimelineRole::Boundary,
                42000,
            );
            build_event_from_draft(&mut event, &atom(&item), &draft, "database", Vec::new())?;
            let envelope = decode_event_envelope(&event.to_record())?;
            let receipt = envelope
                .bodies
                .iter()
                .find(|body| body.key == "tool.output-artifacts")
                .expect("the file receipt belongs to the completed event");
            assert_eq!(receipt.reference.is_none(), inline);
            let text = if let Some(text) = receipt.inline_text.as_deref() {
                text
            } else {
                let body = event
                    .bodies
                    .iter()
                    .find(|body| body.body_key == "tool.output-artifacts")
                    .expect("the large receipt is stored as a body");
                std::str::from_utf8(&body.bytes)?
            };
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(text)?,
                json!([detail])
            );
        }
        Ok(())
    }

    #[test]
    fn file_display_rust_fixture_survives_product_projection() {
        // Shared with the Dart consumer; generated by FileDisplayReceipt's production Serialize.
        let artifacts: Vec<serde_json::Value> = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../anywork/test/fixtures/file_display_rust.json"
        )))
        .unwrap();
        assert_eq!(artifacts.len(), 1);
        let content = vec![ContextContent::Text {
            text: "original model presentation".into(),
        }];
        let delivery = ToolDelivery {
            target: Default::default(),
            call_id: "call:file-display-fixture".into(),
            tool_id: "show_files".into(),
            output: ToolOutput::new(
                ToolResult::new(ToolData::Absent, content.clone())
                    .with_details(artifacts[0].clone()),
            ),
            delivered_context: content,
            outcome: ToolOutcome::Succeeded,
            cancellation_cause: None,
        };
        let ThreadToolState::Succeeded(done) = terminal(&delivery, 42).unwrap() else {
            panic!("projection changed the execution outcome");
        };
        assert_eq!(done.output().output_artifacts(), artifacts);
        assert_eq!(done.output().result(), "original model presentation");
    }
}
