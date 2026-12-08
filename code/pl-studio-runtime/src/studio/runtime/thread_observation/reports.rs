//! Immutable terminal reports contain submitted conclusions, never later delivery outcomes.
use std::borrow::Cow;

use crate::Thread;
use crate::studio::thread_projection::TurnResult;
use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::{ThreadSnapshot, TurnRecord, TurnState},
};
use anyhow::Result;
use pl_tool::finish_turn::ReviewDisposition;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TurnReport<'a> {
    child_id: &'a str,
    commit_sequence: u64,
    turn: Cow<'a, TurnRecord>,
    turn_id: &'a str,
    input_id: Option<&'a str>,
    message: String,
    messages: Vec<MessageIdentity<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_tool: Option<crate::ThreadToolItem>,
    running_tasks: Vec<&'a str>,
    pending_interactions: Vec<&'a str>,
    permissions: Vec<&'a any_agent::thread::permissions::PermissionRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<ReviewReport<'a>>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ReviewReport<'a> {
    target: Option<&'a crate::AgentReviewTargetSnapshot>,
    /// Conclusion submitted for this frozen baseline, not approval of a later checkout.
    disposition: ReviewDisposition,
    summary: String,
    reviewed_version: Option<&'a str>,
    reason: Option<ReviewConclusionReason>,
    full_report: FullReportLocation<'a>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum ReviewConclusionReason {
    MissingConclusion,
    AbnormalTerminal,
    UnsettledWork,
    InvalidFrozenBinding,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FullReportLocation<'a> {
    agent_id: &'a str,
    turn_id: &'a str,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct MessageIdentity<'a> {
    id: &'a str,
    source_id: &'a str,
    sequence: u64,
    consumed: bool,
}

/// Frozen by the terminal projection before handing the effect to its one history writer.
/// No current target lookup, filesystem probe, forwarding or future idle assertion belongs here.
pub(super) fn terminal_message(
    thread: &Thread,
    snapshot: &ThreadSnapshot,
    turn: &TurnRecord,
    sequence: u64,
    result: &TurnResult,
) -> Result<any_agent::thread::inbox::ThreadMessage> {
    let mut report = report(thread, turn, snapshot, result)?;
    report.commit_sequence = sequence;
    let assignment = crate::studio::workspace_receipt::from_snapshot(snapshot)?;
    let profile = crate::studio::model_route::saved_profile(snapshot)?.map(|(profile, _)| profile);
    let is_review = assignment
        .as_ref()
        .is_some_and(|assignment| assignment.mode == crate::AgentWorkspaceMode::Review)
        || profile
            .as_ref()
            .is_some_and(|profile| profile.workspace_mode == crate::AgentWorkspaceMode::Review);
    if is_review {
        let typed = result
            .finish
            .as_ref()
            .and_then(|finish| finish.review.as_ref());
        let valid_binding = assignment.as_ref().is_some_and(|assignment| {
            assignment.mode == crate::AgentWorkspaceMode::Review
                && assignment
                    .review_target
                    .as_ref()
                    .is_some_and(|target| target.baseline.is_some() && target.agent_id != thread.id)
        }) && profile
            .as_ref()
            .is_some_and(|profile| profile.workspace_mode == crate::AgentWorkspaceMode::Review);
        let unsettled = !report.running_tasks.is_empty()
            || !report.pending_interactions.is_empty()
            || snapshot
                .permissions
                .values()
                .any(|item| item.state == any_agent::thread::permissions::PermissionState::Pending)
            || snapshot.continuation.is_some();
        let reason = if !valid_binding {
            Some(ReviewConclusionReason::InvalidFrozenBinding)
        } else if !matches!(
            turn.state,
            any_agent::thread::TurnState::Finished(any_agent::thread::TurnOutcome::Completed)
        ) {
            Some(ReviewConclusionReason::AbnormalTerminal)
        } else if unsettled {
            Some(ReviewConclusionReason::UnsettledWork)
        } else if typed.is_none() {
            Some(ReviewConclusionReason::MissingConclusion)
        } else {
            None
        };
        let disposition = if reason.is_none() {
            typed
                .expect("a valid submitted conclusion exists")
                .disposition
        } else {
            ReviewDisposition::Inconclusive
        };
        let summary = typed.map_or_else(
            || "未提交有效结构化审查结论".to_owned(),
            |review| review.summary.clone(),
        );
        report.message = summary.clone();
        report.last_tool = None;
        report.review = Some(ReviewReport {
            target: assignment
                .as_ref()
                .and_then(|assignment| assignment.review_target.as_ref()),
            disposition,
            summary,
            reviewed_version: typed.map(|review| review.reviewed_version.as_str()),
            reason,
            full_report: FullReportLocation {
                agent_id: &thread.id,
                turn_id: &turn.turn_id,
            },
        });
        return encode_message(thread, sequence, &report);
    }
    encode_message(thread, sequence, &report)
}

/// Child facts of one terminal Native Turn that decide which wake leases it settles.
///
/// Two canonical facts name the messages this Turn owned, and neither is a guess:
///
/// * the Turn's own context records carry `inbox:{sequence}` for every message it delivered, so
///   that watermark is exactly what the model saw;
/// * a Turn started for woken messages composes its identity as `message:{wake_messages_through}`,
///   the highest inbox sequence it was started for. A Turn that failed or was cancelled before
///   delivering anything therefore still names the delivery it owes, with no ordering assumption.
pub(super) fn native_terminal_settlement(
    snapshot: &ThreadSnapshot,
    turn: &TurnRecord,
) -> crate::studio::session_runtime::wake_leases::NativeTerminalSettlement {
    let delivered = snapshot
        .context
        .records
        .iter()
        .filter(|record| record.turn_id.as_deref() == Some(turn.turn_id.as_str()))
        .filter(|record| {
            matches!(
                record.source,
                any_agent::context::ContextSource::AgentMessage { .. }
            )
        })
        .filter_map(|record| record.id.strip_prefix("inbox:"))
        .filter_map(|sequence| sequence.parse::<u64>().ok())
        .max();
    crate::studio::session_runtime::wake_leases::NativeTerminalSettlement::new(
        delivered
            .max(trigger_message_sequence(turn))
            .unwrap_or(0)
            .max(snapshot.consumed_messages),
    )
}

/// Highest child inbox sequence the Turn was started for, read from its own stable identity.
///
/// `any-agent` names a Turn `<source>:<uuid>`, where a message-woken Turn uses
/// `message:{wake_messages_through}` and an admitted-input Turn uses `input:{input_id}`. Only the
/// former identifies an inbox delivery, so an input Turn settles no delivery it never owned.
fn trigger_message_sequence(turn: &TurnRecord) -> Option<u64> {
    turn.turn_id
        .rsplit_once(':')?
        .0
        .strip_prefix("message:")?
        .parse()
        .ok()
}

fn encode_message(
    thread: &Thread,
    sequence: u64,
    report: &TurnReport<'_>,
) -> Result<any_agent::thread::inbox::ThreadMessage> {
    let content = serde_json::to_string(report)?;
    let context_text = format_report_context(report);
    Ok(any_agent::thread::inbox::ThreadMessage {
        kind: any_agent::context::AgentMessageKind::Report,
        id: crate::studio::agent_close::terminal_report_id(&thread.id, sequence),
        source_id: format!("studio.child:{}", thread.id),
        payload: OpaquePayload::new("pl.studio.turn-report", 3, content)?,
        context: vec![ContextContent::Text {
            text: context_text.into(),
        }],
    })
}

fn sanitize_header_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_turn_status(state: &TurnState) -> String {
    use any_agent::thread::TurnOutcome;
    match state {
        TurnState::Running => "running".to_owned(),
        TurnState::Finished(TurnOutcome::Completed) => "completed".to_owned(),
        TurnState::Finished(TurnOutcome::WaitingInteraction) => "waitingInteraction".to_owned(),
        TurnState::Finished(TurnOutcome::StepLimit) => "stepLimit".to_owned(),
        TurnState::Cancelled => "cancelled".to_owned(),
        TurnState::Interrupted => "interrupted".to_owned(),
        TurnState::Failed { description, .. } => {
            let clean = sanitize_header_value(description);
            if clean.is_empty() {
                "failed".to_owned()
            } else {
                format!("failed({clean})")
            }
        }
    }
}

fn disposition_label(disposition: ReviewDisposition) -> &'static str {
    match disposition {
        ReviewDisposition::Approved => "approved",
        ReviewDisposition::NeedsChanges => "needsChanges",
        ReviewDisposition::Inconclusive => "inconclusive",
    }
}

fn review_reason_label(reason: &ReviewConclusionReason) -> &'static str {
    match reason {
        ReviewConclusionReason::MissingConclusion => "missingConclusion",
        ReviewConclusionReason::AbnormalTerminal => "abnormalTerminal",
        ReviewConclusionReason::UnsettledWork => "unsettledWork",
        ReviewConclusionReason::InvalidFrozenBinding => "invalidFrozenBinding",
    }
}

fn permission_state_label(state: any_agent::thread::permissions::PermissionState) -> &'static str {
    use any_agent::thread::permissions::PermissionState;
    match state {
        PermissionState::Pending => "pending",
        PermissionState::Allowed => "allowed",
        PermissionState::Denied => "denied",
        PermissionState::Cancelled => "cancelled",
    }
}

fn tool_state_label(state: &crate::ThreadToolState) -> &'static str {
    use crate::ThreadToolState;
    match state {
        ThreadToolState::Queued(_) => "queued",
        ThreadToolState::Cancelling(_) => "cancelling",
        ThreadToolState::Interrupted(_) => "interrupted",
        ThreadToolState::Started(_) => "started",
        ThreadToolState::Streaming(_) => "streaming",
        ThreadToolState::AwaitingApproval(_) => "awaitingApproval",
        ThreadToolState::Approved(_) => "approved",
        ThreadToolState::Running(_) => "running",
        ThreadToolState::Succeeded(_) => "succeeded",
        ThreadToolState::Failed(_) => "failed",
        ThreadToolState::Denied(_) => "denied",
        ThreadToolState::Cancelled(_) => "cancelled",
    }
}

fn append_alert_lines(lines: &mut Vec<String>, report: &TurnReport<'_>) {
    if !report.messages.is_empty() {
        let formatted: Vec<String> = report
            .messages
            .iter()
            .map(|message| {
                if message.consumed {
                    message.id.to_owned()
                } else {
                    format!("{}(unconsumed)", message.id)
                }
            })
            .collect();
        lines.push(format!("messages={}", formatted.join(",")));
    }
    if !report.running_tasks.is_empty() {
        lines.push(format!("runningTasks={}", report.running_tasks.join(",")));
    }
    if !report.pending_interactions.is_empty() {
        lines.push(format!(
            "pendingInteractions={}",
            report.pending_interactions.join(",")
        ));
    }
    if !report.permissions.is_empty() {
        let items: Vec<String> = report
            .permissions
            .iter()
            .map(|item| format!("{}({})", item.tool_id, permission_state_label(item.state)))
            .collect();
        lines.push(format!("permissions={}", items.join(",")));
    }
    if let Some(last_tool) = &report.last_tool {
        lines.push(format!(
            "lastTool={}({})",
            last_tool.invocation().name(),
            tool_state_label(last_tool.state())
        ));
    }
}

/// Renders the compact plain-text/Markdown representation fed into the parent model context.
/// The machine-readable v3 JSON stays solely in `ThreadMessage.payload`.
fn format_report_context(report: &TurnReport<'_>) -> String {
    use std::fmt::Write as _;
    let mut header_lines = Vec::new();
    let input_suffix = report
        .input_id
        .map(|id| format!(" inputId={id}"))
        .unwrap_or_default();

    if let Some(review) = &report.review {
        let mut header = format!(
            "[review_report] childId={} turnId={}{}",
            report.child_id, report.turn_id, input_suffix
        );
        if let Some(target) = review.target {
            let _ = write!(header, " target={}", target.agent_id);
        }
        let _ = write!(
            header,
            " disposition={}",
            disposition_label(review.disposition)
        );
        if let Some(reason) = &review.reason {
            let _ = write!(header, " reason={}", review_reason_label(reason));
        }
        header_lines.push(header);
        if let Some(version) = review.reviewed_version {
            header_lines.push(format!(
                "reviewedVersion={}",
                sanitize_header_value(version)
            ));
        }
        append_alert_lines(&mut header_lines, report);
        format!(
            "{}\n\n{}\n(full report: read_agent_session target={} turnId={})",
            header_lines.join("\n"),
            review.summary,
            review.full_report.agent_id,
            review.full_report.turn_id
        )
    } else {
        let header = format!(
            "[child_report] childId={} turnId={}{} status={}",
            report.child_id,
            report.turn_id,
            input_suffix,
            format_turn_status(&report.turn.state),
        );
        header_lines.push(header);
        append_alert_lines(&mut header_lines, report);
        format!("{}\n\n{}", header_lines.join("\n"), report.message)
    }
}

fn report<'a>(
    thread: &'a Thread,
    turn: &'a TurnRecord,
    snapshot: &'a ThreadSnapshot,
    result: &'a TurnResult,
) -> Result<TurnReport<'a>> {
    let turn_summary = summarize_turn(turn);
    let mut message = result.final_text().unwrap_or_default();
    let last_tool = if message.is_empty() {
        result.last_tool().cloned()
    } else {
        None
    };
    if message.is_empty() {
        let status = format_turn_status(&turn_summary.state);
        let commentary = result.commentary();
        if commentary.trim().is_empty() {
            message = format!("本轮已停止，未提交最终总结。实际状态：{status}。");
        } else {
            message = format!(
                "本轮已停止，未提交最终总结。实际状态：{status}。\n\n本轮已有可见输出：\n{commentary}"
            );
        }
    }
    let message_item_ids = result
        .identities()
        .collect::<std::collections::BTreeSet<_>>();
    let through = snapshot
        .wake_messages_through
        .max(snapshot.consumed_messages);
    let messages = snapshot
        .inbox
        .iter()
        .filter(|record| {
            let item_id = crate::studio::thread_projection::order::message_id(&record.message.id);
            record.sequence <= through && message_item_ids.contains(item_id.as_str())
        })
        .map(|record| MessageIdentity {
            id: &record.message.id,
            source_id: &record.message.source_id,
            sequence: record.sequence,
            consumed: record.sequence <= snapshot.consumed_messages,
        })
        .collect();
    Ok(TurnReport {
        child_id: &thread.id,
        commit_sequence: snapshot.commit_sequence,
        turn: turn_summary,
        turn_id: &turn.turn_id,
        input_id: turn.input_id.as_deref(),
        message,
        messages,
        last_tool,
        running_tasks: snapshot
            .tasks
            .values()
            .filter(|task| task.status == any_agent::thread::task::TaskStatus::Running)
            .map(|task| task.id.as_str())
            .collect(),
        pending_interactions: snapshot
            .interactions
            .values()
            .filter(|item| item.state == any_agent::thread::interactions::InteractionState::Pending)
            .map(|item| item.request.id.as_str())
            .collect(),
        permissions: snapshot
            .permissions
            .values()
            .filter(|item| {
                item.turn_id == turn.turn_id
                    || item.state == any_agent::thread::permissions::PermissionState::Pending
            })
            .collect(),
        review: None,
    })
}

fn summarize_turn(turn: &TurnRecord) -> Cow<'_, TurnRecord> {
    let TurnState::Failed {
        model_failure: Some(failure),
        description,
    } = &turn.state
    else {
        return Cow::Borrowed(turn);
    };
    if failure.details.is_none() {
        return Cow::Borrowed(turn);
    }
    // The durable child history owns the provider payload. The parent report
    // carries the failure classification without duplicating that payload in
    // both its JSON facts and context text.
    Cow::Owned(TurnRecord {
        elapsed_ms: turn.elapsed_ms,
        input_id: turn.input_id.clone(),
        turn_id: turn.turn_id.clone(),
        state: TurnState::Failed {
            description: description.clone(),
            model_failure: Some(Box::new(any_agent::model::ModelFailureFacts {
                kind: failure.kind,
                details: None,
                usage: failure.usage.clone(),
                repair: failure.repair.clone(),
            })),
        },
        model_steps: turn.model_steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(turn_id: &str, input_id: Option<&str>) -> TurnRecord {
        TurnRecord {
            elapsed_ms: Some(1),
            input_id: input_id.map(str::to_owned),
            turn_id: turn_id.into(),
            state: TurnState::Failed {
                description: "controlled failure".into(),
                model_failure: None,
            },
            model_steps: 0,
        }
    }

    #[test]
    fn only_a_message_woken_turn_owns_an_inbox_trigger_watermark() {
        assert_eq!(
            trigger_message_sequence(&turn(
                "message:12:6d1c6a3e-1d3f-4c31-9f0e-2d0f0f0f0f0f",
                None
            )),
            Some(12)
        );
        assert_eq!(
            trigger_message_sequence(&turn(
                "input:input-7:9a35a4c8-6dd0-4a44-8a1b-6f2a0a0a0a0a",
                Some("input-7")
            )),
            None,
            "an admitted-input Turn owns no inbox delivery"
        );
        assert_eq!(
            trigger_message_sequence(&turn("turn", None)),
            None,
            "a host-named Turn makes no delivery claim"
        );
        assert_eq!(
            trigger_message_sequence(&turn("message:not-a-sequence:6d1c6a3e", None)),
            None
        );
    }
    use any_agent::model::{ModelFailureFacts, ModelFailureKind};

    #[test]
    fn parent_turn_summary_omits_large_provider_payload_with_failure_identity_intact() -> Result<()>
    {
        let turn = TurnRecord {
            elapsed_ms: Some(100),
            input_id: None,
            turn_id: "child-turn".into(),
            state: TurnState::Failed {
                description: "Provider could not run the model".into(),
                model_failure: Some(Box::new(ModelFailureFacts {
                    kind: ModelFailureKind::Unavailable,
                    details: Some(Box::new(OpaquePayload::new(
                        "provider.failure",
                        1,
                        "x".repeat(70_000),
                    )?)),
                    usage: Default::default(),
                    repair: None,
                })),
            },
            model_steps: 1,
        };
        let summary = serde_json::to_value(summarize_turn(&turn))?;
        assert_eq!(summary["turnId"], "child-turn");
        assert_eq!(summary["state"]["kind"], "failed");
        assert_eq!(
            summary["state"]["value"]["description"],
            "Provider could not run the model"
        );
        assert_eq!(
            summary["state"]["value"]["modelFailure"]["kind"],
            "unavailable"
        );
        assert!(summary["state"]["value"]["modelFailure"]["details"].is_null());
        assert!(serde_json::to_vec(&turn)?.len() > 64 * 1024);
        assert!(serde_json::to_vec(&summary)?.len() < 1024);
        Ok(())
    }

    #[test]
    fn ordinary_report_context_is_plain_text_with_raw_markdown_and_keeps_v3_payload() -> Result<()>
    {
        let mut thread = Thread::placeholder("child-1");
        thread.id = "child-1".into();
        let turn = TurnRecord {
            turn_id: "turn-42".into(),
            input_id: None,
            state: TurnState::Finished(any_agent::thread::TurnOutcome::Completed),
            model_steps: 2,
            elapsed_ms: Some(1200),
        };
        let snapshot = ThreadSnapshot::default();
        let markdown =
            "# 分析结果\n\n- 关键文件：`src/lib.rs`\n- 结论：**完成**\n\n```rust\nfn ok() {}\n```";
        let mut result = TurnResult::default();
        result.observe(&crate::ExecutionItem::new(
            "item-1".into(),
            crate::ItemStamp {
                thread_id: "child-1".into(),
                turn_id: "turn-42".into(),
                ordinal: 1,
                revision: 1,
                created_at: 10,
                updated_at: 10,
            },
            crate::ExecutionShape::Text(crate::ThreadTextItem::new(
                crate::ThreadTextChannel::Final,
                markdown.into(),
                Vec::new(),
                crate::ThreadContentLifecycle::completed(1),
            )),
        ));

        let msg = terminal_message(&thread, &snapshot, &turn, 9, &result)?;
        assert_eq!(msg.payload.format(), "pl.studio.turn-report");
        assert_eq!(msg.payload.version(), 3);
        let payload_json: serde_json::Value = serde_json::from_str(msg.payload.content())?;
        assert_eq!(payload_json["childId"], "child-1");
        assert_eq!(payload_json["commitSequence"], 9);
        assert_eq!(payload_json["message"], markdown);

        let ContextContent::Text { text } = &msg.context[0] else {
            panic!("expected text context");
        };
        assert_eq!(
            text.as_ref(),
            format!("[child_report] childId=child-1 turnId=turn-42 status=completed\n\n{markdown}")
        );
        assert!(!text.starts_with('{'));
        assert!(!text.contains("runningTasks"));
        Ok(())
    }

    #[test]
    fn abnormal_report_omits_debug_turn_and_surfaces_nonempty_alerts() -> Result<()> {
        let thread = Thread::placeholder("child-a1");
        let turn = TurnRecord {
            turn_id: "turn-fail".into(),
            input_id: Some("inp-3".into()),
            state: TurnState::Failed {
                description: "upstream\ntimeout".into(),
                model_failure: None,
            },
            model_steps: 1,
            elapsed_ms: Some(500),
        };
        let mut snapshot = ThreadSnapshot::default();
        snapshot.tasks.insert(
            "task:call-7".into(),
            any_agent::thread::task::TaskRecord {
                id: "task:call-7".into(),
                kind: Default::default(),
                lifetime_owner: Default::default(),
                origin_program_id: None,
                process_domain: None,
                wake_interval: None,
                started_at_ms: None,
                finished_at_ms: None,
                parent_call_id: None,
                invocation: None,
                call_id: "call-7".into(),
                tool_id: "exec_command".into(),
                turn_id: "turn-fail".into(),
                revision: 1,
                status: any_agent::thread::task::TaskStatus::Running,
                cancel_requested: false,
                acknowledgement: None,
                external_epoch: None,
                started_sequence: None,
            },
        );
        snapshot.permissions.insert(
            "perm-1".into(),
            any_agent::thread::permissions::PermissionRecord {
                created_at: 1,
                updated_at: 1,
                response: None,
                id: "perm-1".into(),
                task_id: "task:call-7".into(),
                call_id: "call-7".into(),
                turn_id: "turn-fail".into(),
                tool_id: "exec_command".into(),
                revision: 1,
                payload: OpaquePayload::text("{}"),
                state: any_agent::thread::permissions::PermissionState::Denied,
            },
        );
        let mut result = TurnResult::default();
        result.observe(&crate::ExecutionItem::new(
            "c1".into(),
            crate::ItemStamp {
                thread_id: "child-a1".into(),
                turn_id: "turn-fail".into(),
                ordinal: 0,
                revision: 1,
                created_at: 5,
                updated_at: 5,
            },
            crate::ExecutionShape::Text(crate::ThreadTextItem::new(
                crate::ThreadTextChannel::Commentary,
                "准备运行命令".into(),
                Vec::new(),
                crate::ThreadContentLifecycle::completed(1),
            )),
        ));
        result.observe(&crate::ExecutionItem::new(
            "tool:call-7".into(),
            crate::ItemStamp {
                thread_id: "child-a1".into(),
                turn_id: "turn-fail".into(),
                ordinal: 1,
                revision: 1,
                created_at: 6,
                updated_at: 6,
            },
            crate::ExecutionShape::Tool(crate::ThreadToolItem::new(
                crate::ThreadToolInvocation::new(
                    "call-7".into(),
                    "exec_command".into(),
                    "{}".into(),
                ),
                crate::ThreadToolState::Failed(crate::FailedThreadTool::new(
                    6,
                    crate::ThreadToolFailure::new(
                        crate::ThreadToolFailureKind::Execution,
                        "denied".into(),
                    ),
                    None,
                )),
            )),
        ));
        let msg = terminal_message(&thread, &snapshot, &turn, 3, &result)?;
        let ContextContent::Text { text } = &msg.context[0] else {
            panic!("expected text context");
        };
        assert!(
            !text.contains("TurnRecord"),
            "must not leak Rust Debug format: {text}"
        );
        assert!(text.contains(
            "[child_report] childId=child-a1 turnId=turn-fail inputId=inp-3 status=failed(upstream timeout)"
        ));
        assert!(text.contains("runningTasks=task:call-7"));
        assert!(text.contains("permissions=exec_command(denied)"));
        assert!(text.contains("lastTool=exec_command(failed)"));
        assert!(text.contains("准备运行命令"));
        Ok(())
    }

    #[test]
    fn review_report_context_keeps_compact_summary_without_leaking_full_findings() -> Result<()> {
        let thread = Thread::placeholder("rev-1");
        let turn = TurnRecord {
            turn_id: "turn-9".into(),
            input_id: None,
            state: TurnState::Finished(any_agent::thread::TurnOutcome::Completed),
            model_steps: 2,
            elapsed_ms: None,
        };
        let mut snapshot = ThreadSnapshot::default();
        let assignment = crate::AgentWorkspaceAssignmentSnapshot {
            mode: crate::AgentWorkspaceMode::Review,
            project_root: "/tmp/ws".into(),
            root: "/tmp/ws".into(),
            writable_paths: None,
            worktree: None,
            review_target: Some(crate::AgentReviewTargetSnapshot {
                agent_id: "exec-1".into(),
                baseline: Some(crate::AgentReviewBaseline {
                    turn_id: "t-1".into(),
                    input_id: None,
                    terminal_sequence: 1,
                    commit_sequence: 1,
                    input_ordinal: 1,
                    message_sequence: 0,
                    consumed_messages: 0,
                    wake_messages_through: 0,
                    execution_sequence: 1,
                    continuation_id: None,
                }),
                feedback: None,
            }),
        };
        snapshot.extensions.insert(
            crate::studio::workspace_receipt::EXTENSION.into(),
            any_agent::thread::extensions::ExtensionRecord {
                revision: 1,
                payload: crate::studio::workspace_receipt::to_payload(&assignment)?,
            },
        );
        let profile = crate::AgentProfileSnapshot {
            profile_id: "reviewer".into(),
            display_name: "Reviewer".into(),
            description: "review".into(),
            when_to_use: "review".into(),
            system_instructions: String::new(),
            account_id: "acct-1".into(),
            model_id: "model-1".into(),
            effort: None,
            source: "builtin".into(),
            revision: "1".into(),
            content_hash: "d".into(),
            system: true,
            enabled: true,
            workspace_mode: crate::AgentWorkspaceMode::Review,
        };
        snapshot.extensions.insert(
            crate::studio::model_route::AGENT_PROFILE_EXTENSION.into(),
            any_agent::thread::extensions::ExtensionRecord {
                revision: 1,
                payload: crate::studio::model_route::encode_profile(&profile)?,
            },
        );
        let mut result = TurnResult::default();
        result.finish = Some(pl_tool::finish_turn::SavedFinishTurn {
            message: "SECRET_FULL_FINDINGS_SHOULD_NOT_BE_IN_PARENT_CONTEXT".into(),
            review: Some(pl_tool::finish_turn::ReviewResult {
                disposition: ReviewDisposition::NeedsChanges,
                summary: "发现 2 处边界问题".into(),
                reviewed_version: "abc1234".into(),
            }),
            feedback_message: None,
        });
        let msg = terminal_message(&thread, &snapshot, &turn, 5, &result)?;
        let ContextContent::Text { text } = &msg.context[0] else {
            panic!("expected text context");
        };
        assert!(!text.contains("SECRET_FULL_FINDINGS_SHOULD_NOT_BE_IN_PARENT_CONTEXT"));
        assert!(text.contains(
            "[review_report] childId=rev-1 turnId=turn-9 target=exec-1 disposition=needsChanges"
        ));
        assert!(text.contains("reviewedVersion=abc1234"));
        assert!(text.contains("发现 2 处边界问题"));
        assert!(text.contains("(full report: read_agent_session target=rev-1 turnId=turn-9)"));
        Ok(())
    }
}
