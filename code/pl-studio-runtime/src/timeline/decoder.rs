//! Stateless decoders turning Schema 28 `HistoryEventRecord` rows into typed `TimelineItem`
//! and folded `WorkGroupMember` presentation models with single-row Fallback resilience.

use std::collections::{BTreeMap, HashSet};

use crate::history::{
    HistoryEntityKind, HistoryEventKind, HistoryEventRecord, decode_event_envelope,
};
use crate::{ChatSourceId, ThreadTextChannel};

use super::member_decoder::{
    WorkGroupMemberHead, content_ref, content_text, outcome_label, work_group_member_head,
};
use super::models::{TimelineItem, TimelineItemId, WorkGroupStatus};
#[cfg(test)]
use super::{
    member_decoder::{
        decode_work_group_member, fallback_work_group_member, merge_work_group_member,
    },
    models::WorkGroupMember,
};

pub fn boundary_item_id(seq: u64) -> TimelineItemId {
    format!("msg:{seq}")
}

pub fn work_group_item_id(first_seq: u64) -> TimelineItemId {
    format!("work:{first_seq}")
}

fn fallback_boundary(record: &HistoryEventRecord, reason: String) -> TimelineItem {
    TimelineItem::Fallback {
        id: boundary_item_id(record.seq),
        seq: record.seq,
        event_id: record.event_id.clone(),
        event_kind: record.kind.as_str().to_owned(),
        reason,
        raw_preview: (!record.payload_json.is_empty())
            .then(|| record.payload_json.chars().take(240).collect()),
        occurred_at_ms: record.occurred_at.or(Some(record.recorded_at)),
    }
}

/// Decodes one `timeline_role = 2` (`Boundary`) record into a `TimelineItem`.
/// Never fails the entire page on a single corrupt/unknown record: returns `TimelineItem::Fallback`.
#[must_use]
pub fn decode_boundary_item(record: &HistoryEventRecord) -> TimelineItem {
    if record.payload_schema != crate::history::EVENT_SCHEMA {
        return fallback_boundary(
            record,
            format!("unsupported payload_schema {}", record.payload_schema),
        );
    }

    let envelope = match decode_event_envelope(record) {
        Ok(env) => env,
        Err(error) => {
            return fallback_boundary(record, format!("invalid event envelope: {error}"));
        }
    };

    decode_boundary_content(record, &envelope)
}

pub(crate) fn decode_boundary_content(
    record: &HistoryEventRecord,
    envelope: &crate::history::EventPayloadEnvelope,
) -> TimelineItem {
    let id = boundary_item_id(record.seq);
    let occurred_at_ms = record.occurred_at.or(Some(record.recorded_at));
    let turn_id = record.turn_id.clone();
    if record.kind == HistoryEventKind::ConnectionDisconnected
        || record.kind == HistoryEventKind::ConnectionReconnected
        || envelope.item_type == "connection"
    {
        let data = &envelope.data;
        let entity_id = (!envelope.meta.entity_id.is_empty())
            .then(|| envelope.meta.entity_id.clone())
            .or_else(|| record.entity_id.clone());
        let scope = data
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("model")
            .to_owned();
        let state = data
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or(record.kind.as_str())
            .to_owned();
        let transport = data
            .get("transport")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let fallback_transport = data
            .get("fallbackTransport")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let target = data
            .get("target")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let code = data
            .get("code")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let attempt = data.get("attempt").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let max_attempts = data
            .get("maxAttempts")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let recoverable = data
            .get("recoverable")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let reason_kind = data
            .get("reasonKind")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let reason = data
            .get("reason")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let duration_ms = data.get("durationMs").and_then(|v| v.as_u64());
        return TimelineItem::ConnectionNotice {
            id,
            seq: record.seq,
            turn_id,
            entity_id,
            scope,
            state,
            transport,
            fallback_transport,
            target,
            code,
            attempt,
            max_attempts,
            recoverable,
            reason_kind,
            reason,
            reason_ref: serde_json::from_value(data["reason"].clone()).ok(),
            duration_ms,
            incident_resolved: false,
            disconnected_at_ms: None,
            disconnect_attempt: None,
            reconnected_at_ms: None,
            occurred_at_ms,
        };
    }

    if record.kind == HistoryEventKind::CompactionCompleted
        || envelope.meta.entity_kind == HistoryEntityKind::Compaction
        || envelope.item_type == "contextCompaction"
    {
        let data = &envelope.data;
        let summary = data
            .get("summary")
            .and_then(|v| v.as_str())
            .or_else(|| data.get("reason").and_then(|v| v.as_str()))
            .unwrap_or("Context compacted")
            .to_owned();
        let tokens_before = data.get("tokensBefore").and_then(|v| v.as_u64());
        let tokens_after = data.get("tokensAfter").and_then(|v| v.as_u64());
        return TimelineItem::Compaction {
            id,
            seq: record.seq,
            turn_id,
            summary,
            outcome: outcome_label(&envelope.meta.state).to_owned(),
            tokens_before,
            tokens_after,
            occurred_at_ms,
        };
    }

    if record.kind == HistoryEventKind::PlanResolved
        || envelope.meta.entity_kind == HistoryEntityKind::Plan
        || envelope.item_type == "plan"
    {
        let data = &envelope.data;
        let decision = data
            .get("decision")
            .and_then(|v| v.as_str())
            .unwrap_or("resolved")
            .to_owned();
        let document = content_text(envelope, "plan.document");
        let document_ref = content_ref(envelope, "plan.document");
        let feedback = content_text(envelope, "plan.feedback");
        return TimelineItem::PlanResolution {
            id,
            seq: record.seq,
            turn_id,
            decision,
            document,
            document_ref,
            feedback,
            feedback_ref: content_ref(envelope, "plan.feedback"),
            occurred_at_ms,
        };
    }

    if record.kind == HistoryEventKind::TurnReceiptRecorded
        || envelope.meta.entity_kind == HistoryEntityKind::TurnReceipt
        || envelope.item_type == "turn"
    {
        let data = &envelope.data;
        let input_id = match &record.source {
            Some(ChatSourceId::Input { input_id }) => Some(input_id.clone()),
            _ => None,
        }
        .or_else(|| {
            data.get("inputId")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        });
        let outcome = data
            .get("outcome")
            .and_then(|o| o.get("kind"))
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| outcome_label(&envelope.meta.state));
        let outcome = match (outcome, data.pointer("/outcome/data/cause/kind")) {
            ("cancelled", Some(cause)) if cause.as_str() == Some("interrupted") => "interrupted",
            (outcome, _) => outcome,
        }
        .to_owned();
        let message = data
            .get("outcome")
            .and_then(|o| o.get("data"))
            .and_then(|d| {
                d.get("reason")
                    .or_else(|| d.get("message"))
                    .or_else(|| d.get("error").and_then(|e| e.get("message")))
            })
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let turn_failure = data
            .get("outcome")
            .and_then(|o| o.get("data"))
            .and_then(|d| d.get("failure"))
            .and_then(|value| serde_json::from_value::<crate::TurnFailure>(value.clone()).ok())
            .map(Box::new);
        return TimelineItem::TurnOutcome {
            id,
            seq: record.seq,
            turn_id,
            input_id,
            outcome,
            message,
            turn_failure,
            message_ref: serde_json::from_value(data["message"].clone()).ok(),
            occurred_at_ms,
        };
    }

    if record.kind == HistoryEventKind::InputAccepted
        || record.kind == HistoryEventKind::InboxMessageReceived
        || envelope.meta.entity_kind == HistoryEntityKind::Input
        || (envelope.meta.entity_kind == HistoryEntityKind::Text
            && matches!(
                envelope.meta.text_channel,
                Some(ThreadTextChannel::User | ThreadTextChannel::ParentAgent)
            ))
    {
        let text = content_text(envelope, "text").unwrap_or_default();
        let input_id = match &record.source {
            Some(ChatSourceId::Input { input_id }) => Some(input_id.clone()),
            _ => None,
        };
        let channel = match envelope.meta.text_channel {
            Some(ThreadTextChannel::ParentAgent) => "parentAgent",
            _ => "user",
        }
        .to_owned();
        let attachments = envelope
            .data
            .get("attachments")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        return TimelineItem::UserMessage {
            id,
            seq: record.seq,
            turn_id,
            input_id,
            channel,
            text,
            content_ref: content_ref(envelope, "text"),
            attachments,
            occurred_at_ms,
        };
    }

    if matches!(
        envelope.meta.entity_kind,
        HistoryEntityKind::ToolCall | HistoryEntityKind::Interaction
    ) || envelope.item_type == "tool"
    {
        let call_id = record
            .call_id
            .clone()
            .or_else(|| envelope.meta.tool.as_ref().map(|t| t.call_id.clone()))
            .or_else(|| {
                envelope
                    .data
                    .get("invocation")
                    .and_then(|i| i.get("toolCallId"))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| envelope.meta.entity_id.clone());
        let tool_name = record
            .tool_name
            .clone()
            .or_else(|| envelope.meta.tool.as_ref().map(|t| t.name.clone()))
            .or_else(|| {
                envelope
                    .data
                    .get("invocation")
                    .and_then(|i| i.get("name"))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "tool".into());
        let state = envelope
            .data
            .get("state")
            .and_then(|s| s.get("kind"))
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| outcome_label(&envelope.meta.state))
            .to_owned();
        return TimelineItem::StandaloneTool {
            id,
            seq: record.seq,
            turn_id,
            call_id,
            tool_name: tool_name.clone(),
            presentation_contract: envelope.meta.presentation_contract.clone(),
            state,
            summary: tool_name,
            payload_json: serde_json::to_string(envelope)
                .unwrap_or_else(|_| record.payload_json.clone()),
            occurred_at_ms,
        };
    }

    if record.kind == HistoryEventKind::TextCompleted
        || envelope.meta.entity_kind == HistoryEntityKind::Text
        || envelope.item_type == "text"
    {
        let channel = match envelope.meta.text_channel {
            Some(ThreadTextChannel::Commentary) => "commentary",
            Some(ThreadTextChannel::Final) => "final",
            Some(ThreadTextChannel::ParentAgent) => "parentAgent",
            Some(ThreadTextChannel::User) => "user",
            None => "final",
        };
        let text = content_text(envelope, "text").unwrap_or_default();
        let model_recovery_failure_ref = content_ref(envelope, "modelRecoveryFailureRef");
        let content_ref = content_ref(envelope, "text");
        let outcome = outcome_label(&envelope.meta.state).to_owned();
        return TimelineItem::AssistantText {
            id,
            seq: record.seq,
            turn_id,
            attempt_id: record.attempt_id.clone(),
            channel: channel.to_owned(),
            text,
            content_ref,
            is_final_turn_delivery: channel == "final" && outcome == "completed",
            outcome,
            model_recovery: envelope.meta.model_recovery.clone().map(Box::new),
            model_recovery_failure_ref,
            occurred_at_ms,
        };
    }

    fallback_boundary(
        record,
        format!("unhandled timeline boundary kind {}", record.kind.as_str()),
    )
}

/// Folds an adjacent matching `disconnected` + `reconnected` boundary pair that share the same
/// non-empty `entity_id` into one resolved incident item in place.
pub(super) fn try_pair_connection_notice(prev: &mut TimelineItem, next: &TimelineItem) -> bool {
    let TimelineItem::ConnectionNotice {
        entity_id: Some(prev_eid),
        state: prev_state,
        transport: prev_transport,
        fallback_transport: prev_fallback,
        target: prev_target,
        code: prev_code,
        attempt: prev_attempt,
        max_attempts: prev_max_attempts,
        recoverable: prev_recoverable,
        reason_kind: prev_reason_kind,
        reason: prev_reason,
        reason_ref: prev_reason_ref,
        duration_ms: prev_duration_ms,
        incident_resolved: prev_resolved,
        disconnected_at_ms: prev_disconnected_at,
        disconnect_attempt: prev_disconnect_attempt,
        reconnected_at_ms: prev_reconnected_at,
        occurred_at_ms: prev_occurred_at,
        ..
    } = prev
    else {
        return false;
    };
    let TimelineItem::ConnectionNotice {
        entity_id: Some(next_eid),
        state: next_state,
        transport: next_transport,
        fallback_transport: next_fallback,
        target: next_target,
        code: next_code,
        attempt: next_attempt,
        max_attempts: next_max_attempts,
        reason_kind: next_reason_kind,
        reason: next_reason,
        reason_ref: next_reason_ref,
        duration_ms: next_duration_ms,
        occurred_at_ms: next_occurred_at,
        ..
    } = next
    else {
        return false;
    };
    if *prev_resolved
        || prev_state != "disconnected"
        || next_state != "reconnected"
        || prev_eid.is_empty()
        || prev_eid != next_eid
    {
        return false;
    }

    let disconnected_at = *prev_occurred_at;
    let reconnected_at = *next_occurred_at;
    *prev_disconnected_at = disconnected_at;
    *prev_reconnected_at = reconnected_at;
    *prev_disconnect_attempt = Some(*prev_attempt);
    *prev_state = "reconnected".to_owned();
    *prev_resolved = true;
    *prev_recoverable = true;
    *prev_attempt = (*next_attempt).max(*prev_attempt);
    *prev_max_attempts = (*next_max_attempts).max(*prev_max_attempts);
    if prev_transport.is_empty() && !next_transport.is_empty() {
        *prev_transport = next_transport.clone();
    }
    if next_fallback.is_some() {
        *prev_fallback = next_fallback.clone();
    }
    if prev_target.is_none() {
        *prev_target = next_target.clone();
    }
    if prev_code.is_none() {
        *prev_code = next_code.clone();
    }
    if prev_reason_kind.is_none() {
        *prev_reason_kind = next_reason_kind.clone();
    }
    if prev_reason.is_none() {
        *prev_reason = next_reason.clone();
    }
    if prev_reason_ref.is_none() {
        *prev_reason_ref = next_reason_ref.clone();
    }
    *prev_duration_ms = (*next_duration_ms).or(*prev_duration_ms).or_else(|| {
        match (disconnected_at, reconnected_at) {
            (Some(a), Some(b)) if b >= a => u64::try_from(b - a).ok(),
            _ => None,
        }
    });
    *prev_occurred_at = reconnected_at.or(disconnected_at);
    true
}

#[must_use]
pub fn summarize_work_group(
    events: &[HistoryEventRecord],
    after_boundary_seq: Option<u64>,
    before_boundary_seq: Option<u64>,
    active: bool,
) -> Option<TimelineItem> {
    let mut work = WorkGroupSummary::default();
    for event in events {
        work.push(event);
    }
    work.seal(after_boundary_seq, before_boundary_seq, active)
}

/// The open boundary interval keeps its endpoint identities and one folded member per entity.
#[derive(Debug, Default)]
pub(crate) struct WorkGroupSummary {
    first: Option<(u64, i64)>,
    last: (u64, i64),
    members: BTreeMap<String, (u64, WorkGroupMemberHead)>,
}

impl WorkGroupSummary {
    pub(crate) fn push(&mut self, record: &HistoryEventRecord) {
        let (id, member) = work_group_member_head(record, None);
        self.push_head(record, id, member);
    }

    pub(crate) fn push_history(&mut self, record: &HistoryEventRecord, id: String) {
        let (id, member) = work_group_member_head(record, Some(id));
        self.push_head(record, id, member);
    }

    fn push_head(&mut self, record: &HistoryEventRecord, id: String, member: WorkGroupMemberHead) {
        self.last = (record.seq, record.occurred_at.unwrap_or(record.recorded_at));
        self.first.get_or_insert(self.last);
        match self.members.entry(id) {
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                entry.get_mut().1.merge(member)
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert((record.seq, member));
            }
        }
    }

    pub(super) fn seal(
        self,
        after_boundary_seq: Option<u64>,
        before_boundary_seq: Option<u64>,
        active: bool,
    ) -> Option<TimelineItem> {
        let (first_seq, started_at) = self.first?;
        let (last_seq, finished_at) = self.last;
        let member_count = u32::try_from(self.members.len()).unwrap_or(u32::MAX);
        let mut tool_names = HashSet::new();
        let mut tool_preview: Vec<(u64, &str)> = Vec::new();
        let mut has_failed = false;
        let mut has_cancelled = false;
        let mut has_reasoning = false;
        let mut started_at_ms = started_at;
        let mut finished_at_ms = finished_at;

        for (seq, member) in self.members.values() {
            match member {
                WorkGroupMemberHead::Tool {
                    name,
                    failed,
                    cancelled,
                    start,
                    end,
                } => {
                    tool_names.insert(name.as_str());
                    if let Some(existing) = tool_preview.iter_mut().find(|(_, tool)| *tool == name)
                    {
                        existing.0 = existing.0.min(*seq);
                    } else if tool_preview.len() < 3 || tool_preview[2].0 > *seq {
                        tool_preview.push((*seq, name));
                    }
                    tool_preview.sort_unstable_by_key(|(seq, _)| *seq);
                    tool_preview.truncate(3);
                    has_failed |= failed;
                    has_cancelled |= cancelled;
                    started_at_ms = started_at_ms.min(*start);
                    if let Some(end) = end {
                        finished_at_ms = finished_at_ms.max(*end);
                    }
                }
                WorkGroupMemberHead::Reasoning { failed, cancelled } => {
                    has_reasoning = true;
                    has_failed |= failed;
                    has_cancelled |= cancelled;
                }
                WorkGroupMemberHead::Agent { failed, cancelled } => {
                    has_failed |= failed;
                    has_cancelled |= cancelled;
                }
                WorkGroupMemberHead::Other | WorkGroupMemberHead::Invalid => {}
            }
        }

        let status = if active {
            WorkGroupStatus::Active
        } else if has_failed {
            WorkGroupStatus::Failed
        } else if has_cancelled {
            WorkGroupStatus::Cancelled
        } else {
            WorkGroupStatus::Completed
        };

        let summary = if !tool_names.is_empty() {
            if tool_names.len() > 3 {
                format!(
                    "{} +{}",
                    tool_preview
                        .iter()
                        .map(|(_, name)| *name)
                        .collect::<Vec<_>>()
                        .join(", "),
                    tool_names.len() - 3
                )
            } else {
                tool_preview
                    .iter()
                    .map(|(_, name)| *name)
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        } else if has_reasoning {
            "Reasoning".into()
        } else {
            format!("{member_count} work steps")
        };

        Some(TimelineItem::WorkGroup {
            id: work_group_item_id(first_seq),
            first_seq,
            last_seq,
            after_boundary_seq,
            before_boundary_seq,
            member_count,
            summary,
            status,
            started_at_ms: Some(started_at_ms),
            finished_at_ms: Some(finished_at_ms),
        })
    }
}

#[cfg(test)]
/// Folds work events by stable identity in discovery order.
#[must_use]
pub fn fold_work_group_members(events: Vec<HistoryEventRecord>) -> Vec<WorkGroupMember> {
    let mut folded = WorkGroupMembers::default();
    for record in events {
        folded.push_decode(&record);
    }
    folded.items
}

#[cfg(test)]
#[derive(Debug, Default)]
struct WorkGroupMembers {
    positions: BTreeMap<String, usize>,
    items: Vec<WorkGroupMember>,
}

#[cfg(test)]
impl WorkGroupMembers {
    fn push_decode(&mut self, record: &HistoryEventRecord) {
        let member = decode_work_group_member(record).unwrap_or_else(|| {
            fallback_work_group_member(
                record,
                record
                    .entity_id
                    .clone()
                    .unwrap_or_else(|| record.event_id.clone()),
                "invalid or unhandled work member".into(),
            )
        });
        if let Some(&index) = self.positions.get(member.id()) {
            merge_work_group_member(&mut self.items[index], member);
        } else {
            self.positions
                .insert(member.id().to_owned(), self.items.len());
            self.items.push(member);
        }
    }
}
