//! Stateless decoders turning Schema 27 `HistoryEventRecord` rows into typed `TimelineItem`
//! and folded `WorkGroupMember` presentation models with single-row Fallback resilience.

use std::collections::{BTreeMap, HashSet};

use crate::history::{
    HistoryBodyRole, HistoryEntityKind, HistoryEventKind, HistoryEventRecord, decode_event_envelope,
};
use crate::{ChatSourceId, ThreadTextChannel};

use super::member_decoder::{
    WorkGroupMemberHead, find_inline_text, find_primary_body_ref, manifest_bodies, outcome_label,
    work_group_member_head,
};
use super::models::{DeferredBoundaryContent, TimelineItem, TimelineItemId, WorkGroupStatus};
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

fn fallback_boundary(
    record: &HistoryEventRecord,
    reason: String,
    deferred: Option<Box<DeferredBoundaryContent>>,
) -> TimelineItem {
    TimelineItem::Fallback {
        id: boundary_item_id(record.seq),
        seq: record.seq,
        deferred,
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
    if !matches!(
        record.payload_schema.as_str(),
        crate::history::EVENT_SCHEMA | "anywork.event/1"
    ) {
        return fallback_boundary(
            record,
            format!("unsupported payload_schema {}", record.payload_schema),
            None,
        );
    }

    let envelope = match decode_event_envelope(record) {
        Ok(env) => env,
        Err(error) => {
            return fallback_boundary(record, format!("invalid event envelope: {error}"), None);
        }
    };

    decode_boundary_content(record, &envelope, None)
}

pub(crate) fn decode_boundary_content(
    record: &HistoryEventRecord,
    envelope: &crate::history::EventPayloadEnvelope,
    catalog: Option<String>,
) -> TimelineItem {
    let id = boundary_item_id(record.seq);
    let occurred_at_ms = record.occurred_at.or(Some(record.recorded_at));
    let turn_id = record.turn_id.clone();
    let deferred = (envelope.data_ref.is_some() || envelope.content_catalog.is_some()).then(|| {
        Box::new(DeferredBoundaryContent {
            event_id: record.event_id.clone(),
            catalog,
            data_ref: envelope
                .data_ref
                .as_ref()
                .map(super::member_decoder::data_body_ref),
        })
    });

    if record.kind == HistoryEventKind::ConnectionDisconnected
        || record.kind == HistoryEventKind::ConnectionReconnected
        || envelope.item_type == "connection"
    {
        let data = &envelope.data;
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
            .unwrap_or("http")
            .to_owned();
        let fallback_transport = data
            .get("fallbackTransport")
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
        let reason = data
            .get("reason")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let duration_ms = data.get("durationMs").and_then(|v| v.as_u64());
        return TimelineItem::ConnectionNotice {
            id,
            seq: record.seq,
            deferred,
            turn_id,
            scope,
            state,
            transport,
            fallback_transport,
            attempt,
            max_attempts,
            recoverable,
            reason,
            duration_ms,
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
            deferred,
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
        let document = find_inline_text(envelope, &[], &["plan.document"]);
        let document_ref = find_primary_body_ref(envelope, &record.event_id, &["plan.document"]);
        let feedback = find_inline_text(envelope, &[], &["plan.feedback"]);
        return TimelineItem::PlanResolution {
            id,
            seq: record.seq,
            deferred,
            turn_id,
            decision,
            document,
            document_ref,
            feedback,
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
            deferred,
            turn_id,
            input_id,
            outcome,
            message,
            turn_failure,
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
        let body = envelope.bodies.iter().find(|entry| entry.key == "body");
        let text = body
            .and_then(|entry| entry.inline_text.clone())
            .unwrap_or_default();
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
            deferred,
            turn_id,
            input_id,
            channel,
            text,
            body_ref: body.and_then(|entry| {
                super::member_decoder::manifest_to_body_ref(entry, &record.event_id)
            }),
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
            deferred: deferred.filter(|_| envelope.content_catalog.is_some()),
            turn_id,
            call_id,
            tool_name: tool_name.clone(),
            presentation_contract: envelope.meta.presentation_contract.clone(),
            state,
            summary: tool_name,
            payload_json: serde_json::to_string(envelope)
                .unwrap_or_else(|_| record.payload_json.clone()),
            bodies: manifest_bodies(envelope, &record.event_id),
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
        let text = find_inline_text(envelope, &[HistoryBodyRole::Body.as_str()], &["body"])
            .unwrap_or_default();
        let body_ref = find_primary_body_ref(envelope, &record.event_id, &["body"]);
        let outcome = outcome_label(&envelope.meta.state).to_owned();
        return TimelineItem::AssistantText {
            id,
            seq: record.seq,
            deferred,
            turn_id,
            attempt_id: record.attempt_id.clone(),
            channel: channel.to_owned(),
            text,
            body_ref,
            is_final_turn_delivery: channel == "final" && outcome == "completed",
            outcome,
            model_recovery: envelope.meta.model_recovery.clone().map(Box::new),
            occurred_at_ms,
        };
    }

    fallback_boundary(
        record,
        format!("unhandled timeline boundary kind {}", record.kind.as_str()),
        deferred,
    )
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
