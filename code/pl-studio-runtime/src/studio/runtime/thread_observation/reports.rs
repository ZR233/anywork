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
    Ok(any_agent::thread::inbox::ThreadMessage {
        kind: any_agent::context::AgentMessageKind::Report,
        id: crate::studio::agent_close::terminal_report_id(&thread.id, sequence),
        source_id: format!("studio.child:{}", thread.id),
        payload: OpaquePayload::new("pl.studio.turn-report", 3, content.clone())?,
        context: vec![ContextContent::Text {
            text: content.into(),
        }],
    })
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
        message = format!(
            "本轮已停止，未提交最终总结。实际状态：{:?}。\n\n本轮已有可见输出：\n{}",
            turn_summary.state,
            result.commentary()
        );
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
}
