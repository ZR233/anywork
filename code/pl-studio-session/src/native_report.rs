//! Native terminal report freezing and receipt decoding, shared by live delivery and replay.

use std::borrow::Cow;
use std::num::NonZeroU64;

use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::{
        ThreadSnapshot, TurnOutcome, TurnRecord, TurnState, current::RuntimeEpoch,
        inbox::ThreadMessage, task::TaskStatus,
    },
};
use anyhow::Result;
use pl_protocol::AgentReviewTargetSnapshot;
use pl_studio_protocol::{GenerationSequence, prelude::ThreadToolItem};
use pl_tool::finish_turn::{ReviewDisposition, SavedFinishTurn};

const FORMAT: &str = "pl.studio.turn-report";
const VERSION: u32 = 3;

/// Whether a terminal Turn represents a successful completion.
///
/// The Native collaboration contract treats every other terminal outcome as requiring immediate
/// parent attention; the exact provider error kind is intentionally irrelevant.
pub fn is_successful_terminal(state: &TurnState) -> bool {
    matches!(ReportOutcome::native(state), Ok(ReportOutcome::Completed))
}

/// Identity of the original terminal effect, never the later close/checkpoint watermark.
pub fn terminal_report_id(
    child_id: &str,
    epoch: RuntimeEpoch,
    terminal_sequence: NonZeroU64,
) -> String {
    let generation = epoch.to_string();
    let pair = GenerationSequence::new(&generation, terminal_sequence)
        .expect("RuntimeEpoch is a canonical generation token");
    format!(
        "studio.child.v2.{}:{child_id}:{}",
        child_id.len(),
        pair.encode(),
    )
}

/// Exact legacy encoding is accepted only where frozen persisted identities are recovered.
pub fn legacy_terminal_report_id(child_id: &str, terminal_sequence: NonZeroU64) -> String {
    format!(
        "studio.child.{}:{child_id}:{terminal_sequence}",
        child_id.len()
    )
}

/// Validates the original serialized report identity, accepting its old encoding only for a
/// report that predates the frozen runtime epoch field.
pub fn terminal_report_matches(
    message: &ThreadMessage,
    child_id: &str,
    terminal_sequence: u64,
) -> bool {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Identity {
        child_id: String,
        commit_sequence: u64,
    }

    let Some(sequence) = NonZeroU64::new(terminal_sequence) else {
        return false;
    };
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(message.payload.content()) else {
        return false;
    };
    let Ok(identity) = serde_json::from_value::<Identity>(payload.clone()) else {
        return false;
    };
    if identity.child_id != child_id || identity.commit_sequence != terminal_sequence {
        return false;
    }
    let expected = match payload.get("runtimeEpoch") {
        Some(value) => {
            let Ok(epoch) = serde_json::from_value::<RuntimeEpoch>(value.clone()) else {
                return false;
            };
            terminal_report_id(child_id, epoch, sequence)
        }
        None => legacy_terminal_report_id(child_id, sequence),
    };
    message.id == expected
}

pub fn terminal_report_sequence(child_id: &str, report_ref: &str) -> Option<u64> {
    let legacy_prefix = format!("studio.child.{}:{child_id}:", child_id.len());
    if let Some(sequence) = report_ref.strip_prefix(&legacy_prefix) {
        let sequence = sequence.parse::<u64>().ok()?;
        let nonzero = NonZeroU64::new(sequence)?;
        return (legacy_terminal_report_id(child_id, nonzero) == report_ref).then_some(sequence);
    }

    let prefix = format!("studio.child.v2.{}:", child_id.len());
    let rest = report_ref.strip_prefix(&prefix)?;
    let child_bytes = rest.as_bytes().get(..child_id.len())?;
    if std::str::from_utf8(child_bytes).ok()? != child_id {
        return None;
    }
    let rest = rest.get(child_id.len()..)?.strip_prefix(':')?;
    let pair = GenerationSequence::parse(rest)?;
    let epoch = pair.generation().parse::<RuntimeEpoch>().ok()?;
    (terminal_report_id(child_id, epoch, pair.sequence()) == report_ref)
        .then_some(pair.sequence().get())
}

/// Generation included by newly written Native report payloads; absent only in legacy reports.
pub fn terminal_report_run_id(message: &ThreadMessage) -> Option<String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Payload {
        runtime_epoch: Option<RuntimeEpoch>,
    }

    serde_json::from_str::<Payload>(message.payload.content())
        .ok()?
        .runtime_epoch
        .map(|epoch| epoch.to_string())
}

pub fn native_run_ref(thread_id: &str, message_sequence: u64) -> String {
    format!(
        "run.native.v1.{}:{thread_id}:{message_sequence}",
        thread_id.len()
    )
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TurnReport<'a> {
    child_id: &'a str,
    commit_sequence: u64,
    runtime_epoch: String,
    turn: Cow<'a, TurnRecord>,
    turn_id: &'a str,
    input_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    run_refs: Vec<String>,
    message: String,
    messages: Vec<MessageIdentity<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_tool: Option<ThreadToolItem>,
    running_tasks: Vec<&'a str>,
    pending_interactions: Vec<&'a str>,
    permissions: Vec<&'a any_agent::thread::permissions::PermissionRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<ReviewReport<'a>>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ReviewReport<'a> {
    target: Option<&'a AgentReviewTargetSnapshot>,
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

/// Inputs are borrowed from the one prepared Native terminal effect. This owner freezes the
/// result and delivery identity without looking up a live target or reading History.
pub struct NativeTurnReport<'a> {
    pub child_id: &'a str,
    pub parent_id: Option<&'a str>,
    pub snapshot: &'a ThreadSnapshot,
    pub turn: &'a TurnRecord,
    pub run_id: RuntimeEpoch,
    pub sequence: u64,
    pub final_text: Option<&'a str>,
    pub last_tool: Option<&'a ThreadToolItem>,
    pub finish: Option<&'a SavedFinishTurn>,
    pub review: FrozenReviewBinding<'a>,
}

pub struct FrozenReviewBinding<'a> {
    pub assignment_is_review: bool,
    pub profile_is_review: bool,
    pub target: Option<&'a AgentReviewTargetSnapshot>,
}

/// Freeze the complete authored body and the original report and run identities.
pub fn freeze_terminal(
    input: NativeTurnReport<'_>,
    includes_message: impl Fn(&str) -> bool,
    commentary: impl FnOnce() -> String,
) -> Result<ThreadMessage> {
    let NativeTurnReport {
        child_id,
        snapshot,
        turn,
        run_id,
        sequence,
        final_text,
        finish,
        review,
        ..
    } = &input;
    let body = finish
        .map(|finish| finish.message.as_str())
        .filter(|body| !body.trim().is_empty())
        .or_else(|| final_text.filter(|body| !body.trim().is_empty()));
    let mut report = report(&input, includes_message, commentary);
    report.runtime_epoch = run_id.to_string();
    let is_review = review.assignment_is_review || review.profile_is_review;
    if is_review {
        let typed = finish.and_then(|finish| finish.review.as_ref());
        let valid_binding = review.assignment_is_review
            && review.profile_is_review
            && review.target.is_some_and(|target| {
                target.baseline.is_some() && target.agent_id.as_str() != *child_id
            });
        let unsettled = !report.running_tasks.is_empty()
            || !report.pending_interactions.is_empty()
            || snapshot
                .permissions
                .values()
                .any(|item| item.state == any_agent::thread::permissions::PermissionState::Pending)
            || snapshot.continuation.is_some();
        let reason = if !valid_binding {
            Some(ReviewConclusionReason::InvalidFrozenBinding)
        } else if !is_successful_terminal(&turn.state) {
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
            target: review.target,
            disposition,
            summary,
            reviewed_version: typed.map(|review| review.reviewed_version.as_str()),
            reason,
            full_report: FullReportLocation {
                agent_id: child_id,
                turn_id: &turn.turn_id,
            },
        });
    }
    encode_message(child_id, *run_id, *sequence, &report, body)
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
pub fn native_terminal_settlement(
    snapshot: &ThreadSnapshot,
    turn: &TurnRecord,
) -> crate::wake_leases::NativeTerminalSettlement {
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
    crate::wake_leases::NativeTerminalSettlement::new(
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
#[doc(hidden)]
pub fn trigger_message_sequence(turn: &TurnRecord) -> Option<u64> {
    turn.turn_id
        .rsplit_once(':')?
        .0
        .strip_prefix("message:")?
        .parse()
        .ok()
}

fn encode_message(
    child_id: &str,
    run_id: RuntimeEpoch,
    sequence: u64,
    report: &TurnReport<'_>,
    body: Option<&str>,
) -> Result<ThreadMessage> {
    let content = serde_json::to_string(report)?;
    let Some(sequence) = NonZeroU64::new(sequence) else {
        anyhow::bail!("terminal effect sequence must be nonzero");
    };
    let id = terminal_report_id(child_id, run_id, sequence);
    let context_text = format_report_context(report, &id, body)?;
    Ok(ThreadMessage {
        kind: any_agent::context::AgentMessageKind::Report,
        id,
        source_id: format!("studio.child:{child_id}"),
        payload: OpaquePayload::new(FORMAT, VERSION, content)?,
        context: vec![ContextContent::Text {
            text: context_text.into(),
        }],
    })
}

/// The report body is authored text, not a fallback rendering of execution history.
fn format_report_context(
    report: &TurnReport<'_>,
    report_ref: &str,
    body: Option<&str>,
) -> Result<String> {
    use std::fmt::Write as _;

    let outcome = ReportOutcome::native(&report.turn.state)?;
    let mut text = if report.review.is_some() {
        format!(
            "[review_report] childId={} turnId={}",
            report.child_id, report.turn_id
        )
    } else {
        let mut header = outcome.header(
            report.child_id,
            ReportContent::new(body.unwrap_or_default(), false),
            report_ref,
            &report.run_refs,
        );
        let _ = write!(header, "turnId={}", report.turn_id);
        header
    };
    if let Some(id) = report.input_id {
        let _ = write!(text, " inputId={id}");
    }
    if let Some(review) = &report.review {
        if let Some(target) = review.target {
            let _ = write!(text, " target={}", target.agent_id);
            if let Some(baseline) = &target.baseline {
                let _ = write!(text, " targetTurnId={}", baseline.turn_id);
            }
        }
        let _ = write!(
            text,
            " disposition={}",
            disposition_label(review.disposition)
        );
        if let Some(reason) = &review.reason {
            let _ = write!(text, " reason={}", review_reason_label(reason));
        }
    }
    let _ = writeln!(text, " status={}", format_turn_status(&report.turn.state));
    if report.review.is_some() {
        append_references(&mut text, report_ref, &report.run_refs);
    }
    if let Some(version) = report
        .review
        .as_ref()
        .and_then(|review| review.reviewed_version)
    {
        let _ = writeln!(text, "reviewedVersion={}", sanitize_header_value(version));
    }
    let pending_permissions = report
        .permissions
        .iter()
        .filter(|item| item.state == any_agent::thread::permissions::PermissionState::Pending)
        .count();
    let unconsumed_messages = report
        .messages
        .iter()
        .filter(|message| !message.consumed)
        .count();
    for (label, count) in [
        ("runningTasks", report.running_tasks.len()),
        ("pendingInteractions", report.pending_interactions.len()),
        ("pendingPermissions", pending_permissions),
        ("unconsumedMessages", unconsumed_messages),
    ] {
        if count != 0 {
            let _ = writeln!(text, "{label}={count}");
        }
    }
    let _ = writeln!(
        text,
        "history: read_agent_session target={} turnId={}",
        report.child_id, report.turn_id
    );
    text.push('\n');
    text.push_str(body.unwrap_or("本轮未提交最终报告。"));
    Ok(text)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReportOutcome {
    Completed,
    Cancelled,
    Interrupted,
    Failed,
}

impl ReportOutcome {
    fn native(state: &TurnState) -> Result<Self> {
        Ok(match state {
            TurnState::Running => {
                anyhow::bail!("an unfinished Native Turn cannot publish a terminal report")
            }
            TurnState::Finished(TurnOutcome::Completed) => Self::Completed,
            TurnState::Cancelled => Self::Cancelled,
            TurnState::Interrupted => Self::Interrupted,
            TurnState::Failed { .. } | TurnState::Finished(_) => Self::Failed,
        })
    }

    pub fn header(
        self,
        child_id: &str,
        content: ReportContent,
        report_ref: &str,
        run_refs: &[String],
    ) -> String {
        let mut text = self.summary(child_id, content);
        text.push('\n');
        append_references(&mut text, report_ref, run_refs);
        text
    }

    pub fn summary(self, child_id: &str, content: ReportContent) -> String {
        let outcome = match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Interrupted | Self::Failed => "failed",
        };
        let state = match content {
            ReportContent::Complete => "complete",
            ReportContent::Empty => "empty",
            ReportContent::Incomplete => "incomplete",
        };
        format!("[child_report] childId={child_id} outcome={outcome} contentState={state}")
    }

    pub fn task_status(self) -> TaskStatus {
        match self {
            Self::Completed => TaskStatus::Succeeded,
            Self::Cancelled => TaskStatus::Cancelled,
            Self::Interrupted => TaskStatus::Interrupted,
            Self::Failed => TaskStatus::Failed,
        }
    }
}

fn append_references(text: &mut String, report_ref: &str, run_refs: &[String]) {
    use std::fmt::Write as _;

    let _ = writeln!(text, "reportRef={report_ref}");
    for run_ref in run_refs {
        let _ = writeln!(text, "runRef={run_ref}");
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReportContent {
    Complete,
    Empty,
    Incomplete,
}

impl ReportContent {
    pub fn new(body: &str, truncated: bool) -> Self {
        if truncated {
            Self::Incomplete
        } else if body.is_empty() {
            Self::Empty
        } else {
            Self::Complete
        }
    }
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

fn sanitize_header_value(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn report<'a>(
    input: &NativeTurnReport<'a>,
    includes_message: impl Fn(&str) -> bool,
    commentary: impl FnOnce() -> String,
) -> TurnReport<'a> {
    let NativeTurnReport {
        child_id,
        parent_id,
        snapshot,
        turn,
        sequence,
        final_text,
        last_tool,
        ..
    } = *input;
    let turn_summary = summarize_turn(turn);
    let mut message = final_text.unwrap_or_default().to_owned();
    let last_tool = if message.is_empty() {
        last_tool.cloned()
    } else {
        None
    };
    if message.is_empty() {
        let status = format_turn_status(&turn_summary.state);
        let commentary = commentary();
        if commentary.trim().is_empty() {
            message = format!("本轮已停止，未提交最终总结。实际状态：{status}。");
        } else {
            message = format!(
                "本轮已停止，未提交最终总结。实际状态：{status}。\n\n本轮已有可见输出：\n{commentary}"
            );
        }
    }
    let through = snapshot
        .wake_messages_through
        .max(snapshot.consumed_messages);
    let messages = snapshot
        .inbox
        .iter()
        .filter(|record| record.sequence <= through && includes_message(&record.message.id))
        .map(|record| MessageIdentity {
            id: &record.message.id,
            source_id: &record.message.source_id,
            sequence: record.sequence,
            consumed: record.sequence <= snapshot.consumed_messages,
        })
        .collect();
    TurnReport {
        child_id,
        commit_sequence: sequence,
        runtime_epoch: String::new(),
        turn: turn_summary,
        turn_id: &turn.turn_id,
        input_id: turn.input_id.as_deref(),
        run_refs: native_run_refs(child_id, parent_id, snapshot, turn),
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
    }
}

/// Use records owned by this Turn, not the cumulative inbox consumption watermark.
/// An early failure can still own the trigger before the first request receives it.
fn native_run_refs(
    child_id: &str,
    parent_id: Option<&str>,
    snapshot: &ThreadSnapshot,
    turn: &TurnRecord,
) -> Vec<String> {
    use any_agent::context::{AgentMessageKind, ContextSource};

    let Some(parent) = parent_id else {
        return Vec::new();
    };
    let parent_source = format!("agent:{parent}");
    let mut sequences = snapshot
        .context
        .records
        .iter()
        .filter(|record| record.turn_id.as_deref() == Some(turn.turn_id.as_str()))
        .filter(|record| {
            matches!(
                &record.source,
                ContextSource::AgentMessage {
                    source_id,
                    purpose: AgentMessageKind::Task | AgentMessageKind::Report,
                } if source_id == &parent_source
            )
        })
        .filter_map(|record| record.id.strip_prefix("inbox:")?.parse::<u64>().ok())
        .collect::<std::collections::BTreeSet<_>>();
    if let Some(sequence) = trigger_message_sequence(turn)
        && snapshot.inbox.iter().any(|record| {
            record.sequence == sequence
                && record.message.source_id == parent_source
                && matches!(
                    record.message.kind,
                    AgentMessageKind::Task | AgentMessageKind::Report
                )
        })
    {
        sequences.insert(sequence);
    }
    sequences
        .into_iter()
        .map(|sequence| native_run_ref(child_id, sequence))
        .collect()
}

#[doc(hidden)]
pub fn summarize_turn(turn: &TurnRecord) -> Cow<'_, TurnRecord> {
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

/// Recover settlement from typed fields of the frozen report, never from its rendered body.
pub fn read_terminal_receipt(payload: &OpaquePayload) -> Result<(Vec<String>, TaskStatus)> {
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FrozenReport {
        #[serde(default)]
        run_refs: Vec<String>,
        turn: FrozenTurn,
    }

    #[derive(Deserialize)]
    struct FrozenTurn {
        state: TurnState,
    }

    anyhow::ensure!(
        payload.format() == FORMAT && payload.version() == VERSION,
        "external Native report has an unexpected frozen envelope"
    );
    let report: FrozenReport = serde_json::from_str(payload.content())?;
    let status = ReportOutcome::native(&report.turn.state)?.task_status();
    Ok((report.run_refs, status))
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use any_agent::context::AgentMessageKind;

    fn report(child: &str, epoch: Option<RuntimeEpoch>, sequence: u64) -> ThreadMessage {
        let mut identity = serde_json::json!({
            "childId": child,
            "commitSequence": sequence,
        });
        if let Some(epoch) = epoch {
            identity["runtimeEpoch"] = serde_json::json!(epoch.to_string());
        }
        ThreadMessage {
            kind: AgentMessageKind::Report,
            id: match epoch {
                Some(epoch) => terminal_report_id(child, epoch, NonZeroU64::new(sequence).unwrap()),
                None => legacy_terminal_report_id(child, NonZeroU64::new(sequence).unwrap()),
            },
            source_id: format!("studio.child:{child}"),
            payload: OpaquePayload::new("pl.studio.turn-report", 3, identity.to_string()).unwrap(),
            context: Vec::new(),
        }
    }

    #[test]
    fn runtime_generation_disambiguates_terminal_report_and_exact_scope() {
        let first_epoch = RuntimeEpoch::new();
        let second_epoch = RuntimeEpoch::new();
        let first = report("same-child", Some(first_epoch), 7);
        let second = report("same-child", Some(second_epoch), 7);

        assert_ne!(first.id, second.id);
        assert!(terminal_report_matches(&first, "same-child", 7));
        assert!(terminal_report_matches(&second, "same-child", 7));
        assert!(!terminal_report_matches(&first, "other-child", 7));
        assert!(!terminal_report_matches(&first, "same-child", 8));
        assert_eq!(terminal_report_sequence("same-child", &first.id), Some(7));
        assert_eq!(terminal_report_sequence("other-child", &first.id), None);
        assert_eq!(
            terminal_report_sequence("same-child", &first.id.replace(":7", ":07")),
            None
        );
        let delimited_child = report("child:ñ", Some(first_epoch), 7);
        assert_eq!(
            terminal_report_sequence("child:ñ", &delimited_child.id),
            Some(7)
        );
    }

    #[test]
    fn old_report_reference_is_accepted_only_with_its_original_payload_shape() {
        let legacy = report("legacy-child", None, 3);
        assert_eq!(legacy.id, "studio.child.12:legacy-child:3");
        assert!(terminal_report_matches(&legacy, "legacy-child", 3));
        assert_eq!(
            terminal_report_sequence("legacy-child", &legacy.id),
            Some(3)
        );

        let mut changed = legacy.clone();
        let payload = serde_json::json!({
            "childId": "legacy-child",
            "commitSequence": 3,
            "runtimeEpoch": RuntimeEpoch::new().to_string(),
        });
        changed.payload =
            OpaquePayload::new("pl.studio.turn-report", 3, payload.to_string()).unwrap();
        assert!(!terminal_report_matches(&changed, "legacy-child", 3));

        let mut null_generation = legacy;
        let payload = serde_json::json!({
            "childId": "legacy-child",
            "commitSequence": 3,
            "runtimeEpoch": null,
        });
        null_generation.payload =
            OpaquePayload::new("pl.studio.turn-report", 3, payload.to_string()).unwrap();
        assert!(!terminal_report_matches(
            &null_generation,
            "legacy-child",
            3
        ));
    }

    #[test]
    fn frozen_receipt_settles_only_this_turn_parent_runs() -> Result<()> {
        use any_agent::context::{ContextRecord, ContextSource};

        let mut snapshot = ThreadSnapshot::default();
        let record = |sequence, turn: &str, parent: &str| ContextRecord {
            id: format!("inbox:{sequence}"),
            turn_id: Some(turn.to_owned()),
            source: ContextSource::AgentMessage {
                source_id: format!("agent:{parent}"),
                purpose: AgentMessageKind::Task,
            },
            content: vec![],
            tool_calls: vec![],
            tool_data: Default::default(),
        };
        snapshot.context.records = vec![
            record(1, "prior", "p"),
            record(2, "now", "p"),
            record(3, "now", "sibling"),
            record(4, "now", "p"),
        ]
        .into();
        let turn = TurnRecord {
            elapsed_ms: Some(1),
            input_id: None,
            turn_id: "now".into(),
            state: TurnState::Cancelled,
            model_steps: 1,
        };
        let message = freeze_terminal(
            NativeTurnReport {
                child_id: "c",
                parent_id: Some("p"),
                snapshot: &snapshot,
                turn: &turn,
                run_id: RuntimeEpoch::new(),
                sequence: 7,
                final_text: Some("runRef=forged"),
                last_tool: None,
                finish: None,
                review: FrozenReviewBinding {
                    assignment_is_review: false,
                    profile_is_review: false,
                    target: None,
                },
            },
            |_| false,
            String::new,
        )?;
        let (runs, status) = read_terminal_receipt(&message.payload)?;
        assert_eq!(status, TaskStatus::Cancelled);
        assert_eq!(runs, [native_run_ref("c", 2), native_run_ref("c", 4)]);
        let ContextContent::Text { text } = &message.context[0] else {
            panic!("missing context");
        };
        assert!(text.starts_with(&format!(
            "[child_report] childId=c outcome=cancelled contentState=complete\nreportRef={}\nrunRef={}\nrunRef={}\n",
            message.id, runs[0], runs[1]
        )));
        Ok(())
    }

    #[test]
    fn terminal_header_keeps_all_run_refs_and_rejects_running() {
        assert!(ReportOutcome::native(&TurnState::Running).is_err());
        for (state, expected, status) in [
            (TurnState::Cancelled, "cancelled", TaskStatus::Cancelled),
            (TurnState::Interrupted, "failed", TaskStatus::Interrupted),
            (
                TurnState::Finished(TurnOutcome::StepLimit),
                "failed",
                TaskStatus::Failed,
            ),
        ] {
            let outcome = ReportOutcome::native(&state).unwrap();
            assert_eq!(outcome.task_status(), status);
            assert_eq!(
                outcome.header("c", ReportContent::Empty, "ref", &["a".into(), "b".into()]),
                format!(
                    "[child_report] childId=c outcome={expected} contentState=empty\nreportRef=ref\nrunRef=a\nrunRef=b\n"
                )
            );
        }
    }

    #[test]
    fn only_completed_is_a_successful_terminal_for_parent_attention() {
        assert!(is_successful_terminal(&TurnState::Finished(
            TurnOutcome::Completed
        )));
        for state in [
            TurnState::Failed {
                description: "arbitrary failure".into(),
                model_failure: None,
            },
            TurnState::Cancelled,
            TurnState::Interrupted,
            TurnState::Finished(TurnOutcome::WaitingInteraction),
            TurnState::Finished(TurnOutcome::StepLimit),
        ] {
            assert!(
                !is_successful_terminal(&state),
                "{state:?} must not be treated as a successful terminal"
            );
        }
    }
}
