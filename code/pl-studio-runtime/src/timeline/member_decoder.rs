//! Shared decoders and state mergers for `WorkGroupMember` items across `TimelineDataLayer`
//! and `LiveStatusDataLayer`, ensuring live and cold timelines share one source of truth.

use crate::ChatTerminalOutcome;
use crate::history::{
    EventDisplayHead, EventPayloadEnvelope, HistoryEntityKind, HistoryEntityState,
    HistoryEventKind, HistoryEventMeta, HistoryEventRecord, decode_event_envelope,
};

use super::models::{MemberHeadKind, WorkGroupMember, WorkMemberHead};
use pl_studio_storage::resource_store::ResourceReference;
use serde_json::Value;

pub(crate) fn named_content<'a>(
    envelope: &'a EventPayloadEnvelope,
    key: &str,
) -> Option<&'a Value> {
    envelope.fields.get(key).or_else(|| {
        envelope
            .fields
            .get("content")
            .and_then(|value| value.get(key))
    })
}

pub(super) fn content_text(envelope: &EventPayloadEnvelope, key: &str) -> Option<String> {
    named_content(envelope, key)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub(super) fn content_ref(envelope: &EventPayloadEnvelope, key: &str) -> Option<ResourceReference> {
    serde_json::from_value(named_content(envelope, key)?.clone()).ok()
}

pub(crate) fn outcome_label(state: &HistoryEntityState) -> &'static str {
    match state {
        HistoryEntityState::Unknown => "unknown",
        HistoryEntityState::KnownActive { .. } => "active",
        HistoryEntityState::KnownTerminal { outcome } => match outcome {
            ChatTerminalOutcome::Completed => "completed",
            ChatTerminalOutcome::Failed => "failed",
            ChatTerminalOutcome::Cancelled => "cancelled",
            ChatTerminalOutcome::Transferred => "transferred",
        },
    }
}

fn non_empty_str(value: Option<&serde_json::Value>) -> Option<&str> {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[must_use]
pub fn fallback_work_group_member(
    record: &HistoryEventRecord,
    id: String,
    reason: String,
) -> WorkGroupMember {
    WorkGroupMember::Fallback {
        id,
        seq: record.seq,
        event_id: record.event_id.clone(),
        event_kind: record.kind.as_str().to_owned(),
        reason,
        occurred_at_ms: record.occurred_at.or(Some(record.recorded_at)),
    }
}

fn decode_reasoning_member(
    record: &HistoryEventRecord,
    envelope: &EventPayloadEnvelope,
    entity_id: String,
    occurred_at_ms: Option<i64>,
) -> WorkGroupMember {
    let text = content_text(envelope, "text")
        .or_else(|| content_text(envelope, "part.reasoningText.0"))
        .unwrap_or_default();
    let summary = envelope
        .head
        .as_ref()
        .and_then(|head| head.preview.as_ref())
        .and_then(|preview| preview["summary"].as_str())
        .map(str::to_owned)
        .or_else(|| content_text(envelope, "part.summaryText.0"))
        .unwrap_or_else(|| text.chars().take(120).collect());
    let content_ref =
        content_ref(envelope, "text").or_else(|| content_ref(envelope, "part.reasoningText.0"));
    WorkGroupMember::Reasoning {
        id: entity_id,
        seq: record.seq,
        text,
        summary,
        content_ref,
        payload_json: record.payload_json.clone(),
        outcome: reasoning_outcome(&record.kind, &envelope.meta.state, &envelope.data).to_owned(),
        started_at_ms: envelope.meta.started_at.or(occurred_at_ms),
        finished_at_ms: envelope.meta.finished_at,
    }
}

pub(crate) fn decode_execution(value: &serde_json::Value) -> Option<crate::ToolExecutionMetadata> {
    let metadata: crate::ToolExecutionMetadata = serde_json::from_value(value.clone()).ok()?;
    (!metadata.domain.trim().is_empty()).then_some(metadata)
}

fn decode_tool_call_member(
    record: &HistoryEventRecord,
    envelope: &EventPayloadEnvelope,
    entity_id: String,
    occurred_at_ms: Option<i64>,
) -> WorkGroupMember {
    let (call_id, tool_name) = tool_identity(record, &envelope.meta, &entity_id);
    let call_id = call_id.to_owned();
    let tool_name = tool_name.to_owned();
    let arguments = content_text(envelope, "arguments");
    let result_preview = content_text(envelope, "result");
    let wait_json = envelope
        .data
        .get("wait")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::to_string(v).ok());
    WorkGroupMember::ToolCall {
        id: format!("call:{call_id}"),
        seq: record.seq,
        call_id,
        turn_id: record.turn_id.clone(),
        tool_name: tool_name.clone(),
        presentation_contract: envelope.meta.presentation_contract.clone(),
        execution: envelope
            .data
            .get("execution")
            .and_then(decode_execution)
            .map(Box::new),
        status: envelope.head.as_ref().map_or_else(
            || tool_status(&record.kind, &envelope.meta.state, &envelope.data).to_owned(),
            |head| head.status.clone(),
        ),
        summary: tool_name,
        arguments,
        result_preview,
        payload_json: record.payload_json.clone(),

        wait_json,
        started_at_ms: envelope.meta.started_at.or(occurred_at_ms),
        finished_at_ms: envelope.meta.finished_at,
    }
}

fn decode_agent_member(
    record: &HistoryEventRecord,
    envelope: &EventPayloadEnvelope,
    entity_id: String,
    occurred_at_ms: Option<i64>,
) -> WorkGroupMember {
    let (agent_id, name, summary) = agent_labels(record, &envelope.data, &entity_id);
    let preview = envelope
        .head
        .as_ref()
        .and_then(|head| head.preview.as_ref());
    WorkGroupMember::Agent {
        id: entity_id,
        seq: record.seq,
        agent_id: display_label(preview, "agentId", agent_id),
        name: display_label(preview, "name", name),
        status: envelope.head.as_ref().map_or_else(
            || agent_status(&record.kind, &envelope.meta.state, &envelope.data).to_owned(),
            |head| head.status.clone(),
        ),
        summary: display_label(preview, "summary", summary),
        payload_json: record.payload_json.clone(),
        started_at_ms: envelope.meta.started_at.or(occurred_at_ms),
        finished_at_ms: envelope.meta.finished_at,
    }
}

pub(crate) fn agent_labels(
    record: &HistoryEventRecord,
    data: &serde_json::Value,
    entity_id: &str,
) -> (String, String, String) {
    let identity = data.get("identity");
    let agent_id = non_empty_str(identity.and_then(|i| i.get("agentId")))
        .or_else(|| non_empty_str(identity.and_then(|i| i.get("id"))))
        .or_else(|| non_empty_str(data.get("agentId")))
        .unwrap_or(entity_id)
        .to_owned();
    let role = non_empty_str(identity.and_then(|i| i.get("role")))
        .or_else(|| non_empty_str(data.get("role")));
    let name = non_empty_str(identity.and_then(|i| i.get("name")))
        .or_else(|| non_empty_str(identity.and_then(|i| i.get("displayName"))))
        .or(role)
        .or_else(|| non_empty_str(identity.and_then(|i| i.get("path"))))
        .or_else(|| non_empty_str(data.get("name")))
        .or_else(|| {
            record
                .tool_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("Agent")
        .to_owned();

    let summary = non_empty_str(identity.and_then(|i| i.get("taskSummary")))
        .or_else(|| non_empty_str(identity.and_then(|i| i.get("task_summary"))))
        .or_else(|| non_empty_str(identity.and_then(|i| i.get("task"))))
        .or_else(|| non_empty_str(data.get("taskSummary")))
        .or_else(|| non_empty_str(data.get("task_summary")))
        .or_else(|| non_empty_str(data.get("summary")))
        .or_else(|| {
            data.get("outcome")
                .and_then(|o| o.get("data"))
                .and_then(|d| {
                    non_empty_str(d.get("summary"))
                        .or_else(|| non_empty_str(d.get("reason")))
                        .or_else(|| non_empty_str(d.get("error")))
                })
        })
        .unwrap_or(&name)
        .to_owned();

    (agent_id, name, summary)
}

fn decode_file_change_member(
    record: &HistoryEventRecord,
    envelope: &EventPayloadEnvelope,
    entity_id: String,
    occurred_at_ms: Option<i64>,
) -> WorkGroupMember {
    WorkGroupMember::FileChange {
        id: entity_id,
        seq: record.seq,
        summary: envelope
            .head
            .as_ref()
            .and_then(|head| head.preview.as_ref())
            .and_then(|preview| non_empty_str(preview.get("summary")))
            .unwrap_or_else(|| file_label(&envelope.data))
            .to_owned(),
        payload_json: record.payload_json.clone(),

        occurred_at_ms,
    }
}

pub(crate) fn file_label(data: &serde_json::Value) -> &str {
    non_empty_str(data.get("path"))
        .or_else(|| non_empty_str(data.get("summary")))
        .unwrap_or("File change")
}

fn decode_skill_member(
    record: &HistoryEventRecord,
    envelope: &EventPayloadEnvelope,
    entity_id: String,
    occurred_at_ms: Option<i64>,
) -> WorkGroupMember {
    let (name, summary) = skill_labels(&envelope.data);
    let preview = envelope
        .head
        .as_ref()
        .and_then(|head| head.preview.as_ref());
    WorkGroupMember::Skill {
        id: entity_id,
        seq: record.seq,
        name: display_label(preview, "name", name),
        summary: display_label(preview, "summary", summary),
        payload_json: record.payload_json.clone(),
        occurred_at_ms,
    }
}

fn display_label(preview: Option<&serde_json::Value>, key: &str, fallback: String) -> String {
    non_empty_str(preview.and_then(|value| value.get(key))).map_or(fallback, str::to_owned)
}

pub(crate) fn skill_labels(data: &serde_json::Value) -> (String, String) {
    let activation = data.get("activation");
    let name = non_empty_str(activation.and_then(|a| a.get("name")))
        .or_else(|| non_empty_str(data.get("name")))
        .unwrap_or("Skill")
        .to_owned();
    let summary = non_empty_str(activation.and_then(|a| a.get("summary")))
        .or_else(|| non_empty_str(activation.and_then(|a| a.get("description"))))
        .or_else(|| non_empty_str(data.get("summary")))
        .unwrap_or(&name)
        .to_owned();
    (name, summary)
}

fn tool_identity<'a>(
    record: &'a HistoryEventRecord,
    meta: &'a HistoryEventMeta,
    entity_id: &'a str,
) -> (&'a str, &'a str) {
    let call = record
        .call_id
        .as_deref()
        .or_else(|| meta.tool.as_ref().map(|tool| tool.call_id.as_str()))
        .unwrap_or(entity_id);
    let name = record
        .tool_name
        .as_deref()
        .or_else(|| meta.tool.as_ref().map(|tool| tool.name.as_str()))
        .unwrap_or("tool");
    (call, name)
}

pub(crate) fn reasoning_outcome<'a>(
    kind: &HistoryEventKind,
    state: &HistoryEntityState,
    data: &'a serde_json::Value,
) -> &'a str {
    match non_empty_str(data.get("outcome").and_then(|o| o.get("kind"))) {
        Some("succeeded" | "completed") => "completed",
        Some("failed") => "failed",
        Some("cancelled") => "cancelled",
        Some("streaming") => "running",
        _ => {
            let label = outcome_label(state);
            if *kind == HistoryEventKind::ReasoningCompleted
                && matches!(label, "active" | "unknown")
            {
                "completed"
            } else {
                label
            }
        }
    }
}

pub(crate) fn tool_status<'a>(
    kind: &HistoryEventKind,
    state: &HistoryEntityState,
    data: &'a serde_json::Value,
) -> &'a str {
    match kind {
        HistoryEventKind::ToolCalled => "running",
        HistoryEventKind::ToolWaitingApproval => "awaitingApproval",
        HistoryEventKind::ToolBackgrounded => "backgrounded",
        HistoryEventKind::ToolCancelRequested => "cancelling",
        _ => data
            .get("state")
            .and_then(|s| s.get("kind"))
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| outcome_label(state)),
    }
}

pub(crate) fn agent_status(
    kind: &HistoryEventKind,
    state: &HistoryEntityState,
    data: &serde_json::Value,
) -> &'static str {
    match non_empty_str(data.get("outcome").and_then(|o| o.get("kind"))) {
        Some("queued" | "running") => "running",
        Some("succeeded" | "completed") => "completed",
        Some("failed" | "denied") => "failed",
        Some("cancelled") => "cancelled",
        _ => match kind {
            HistoryEventKind::AgentSpawned => "running",
            _ => match state {
                HistoryEntityState::Unknown | HistoryEntityState::KnownActive { .. } => "running",
                HistoryEntityState::KnownTerminal { outcome } => match outcome {
                    ChatTerminalOutcome::Completed | ChatTerminalOutcome::Transferred => {
                        "completed"
                    }
                    ChatTerminalOutcome::Failed => "failed",
                    ChatTerminalOutcome::Cancelled => "cancelled",
                },
            },
        },
    }
}

fn work_kind_matches(record: &HistoryEventRecord, kind: &HistoryEntityKind) -> bool {
    !matches!(
        record.kind,
        HistoryEventKind::ToolCalled
            | HistoryEventKind::ToolWaitingApproval
            | HistoryEventKind::ToolBackgrounded
            | HistoryEventKind::ToolCancelRequested
            | HistoryEventKind::ToolCompleted
    ) || matches!(
        kind,
        HistoryEntityKind::ToolCall | HistoryEntityKind::Interaction
    )
}

#[derive(Debug)]
pub(super) enum WorkGroupMemberHead {
    Tool {
        name: String,
        failed: bool,
        cancelled: bool,
        start: i64,
        end: Option<i64>,
    },
    Reasoning {
        failed: bool,
        cancelled: bool,
    },
    Agent {
        failed: bool,
        cancelled: bool,
    },
    Other,
    Invalid,
}

impl WorkGroupMemberHead {
    pub(super) fn merge(&mut self, mut next: Self) {
        if matches!(next, Self::Invalid) {
            return;
        }
        if let (
            Self::Tool {
                name, start, end, ..
            },
            Self::Tool {
                name: next_name,
                start: next_start,
                end: next_end,
                ..
            },
        ) = (&*self, &mut next)
        {
            next_name.clone_from(name);
            *next_start = *start;
            *next_end = next_end.or(*end);
        }
        *self = next;
    }
}

// The summary and member list receive projections of this same envelope.
#[derive(serde::Deserialize)]
struct HeadEnvelope {
    #[serde(rename = "contract")]
    _contract: String,
    #[serde(rename = "type")]
    _item_type: String,
    meta: HistoryEventMeta,
    head: Option<EventDisplayHead>,
}

/// The one canonical read of a work event's display head: schema, envelope and display head
/// are decided here, and the group summary and the member list only narrow these facts.
struct WorkHeadFacts {
    meta: HistoryEventMeta,
    display: EventDisplayHead,
}

/// Reads display state without deserializing the body manifest or constructing detail DTOs.
fn work_head_facts(record: &HistoryEventRecord) -> Option<WorkHeadFacts> {
    if record.payload_schema != crate::history::EVENT_SCHEMA {
        return None;
    }
    let HeadEnvelope { meta, head, .. } = serde_json::from_str(&record.payload_json).ok()?;
    Some(WorkHeadFacts {
        meta,
        display: head?,
    })
}

/// Tool members are keyed by `call:<id>`; an indexed id that disagrees with the envelope call
/// cannot be projected from this event.
fn tool_head_identity(
    record: &HistoryEventRecord,
    meta: &HistoryEventMeta,
    indexed_id: Option<&str>,
) -> Option<(String, String)> {
    let (call, name) = tool_identity(record, meta, &meta.entity_id);
    indexed_id
        .is_none_or(|id| id.strip_prefix("call:") == Some(call))
        .then(|| (call.to_owned(), name.to_owned()))
}

pub(super) fn work_group_member_head(
    record: &HistoryEventRecord,
    member_id: Option<String>,
) -> (String, WorkGroupMemberHead) {
    use WorkGroupMemberHead as Head;
    let fallback = || {
        (
            member_id
                .clone()
                .or_else(|| record.entity_id.clone())
                .unwrap_or_else(|| record.event_id.clone()),
            Head::Invalid,
        )
    };
    let Some(WorkHeadFacts { meta, display }) = work_head_facts(record) else {
        return fallback();
    };
    if member_id.is_some() && !work_kind_matches(record, &meta.entity_kind) {
        return fallback();
    }
    let entity = member_id
        .as_deref()
        .or(record.entity_id.as_deref())
        .unwrap_or(&meta.entity_id);
    match meta.entity_kind {
        HistoryEntityKind::ToolCall | HistoryEntityKind::Interaction => {
            let Some((call, name)) = tool_head_identity(record, &meta, member_id.as_deref()) else {
                return fallback();
            };
            let status = display.status.as_str();
            (
                format!("call:{call}"),
                Head::Tool {
                    name,
                    failed: matches!(status, "failed" | "denied"),
                    cancelled: matches!(status, "cancelled" | "interrupted"),
                    start: meta
                        .started_at
                        .or(record.occurred_at)
                        .unwrap_or(record.recorded_at),
                    end: meta.finished_at,
                },
            )
        }
        HistoryEntityKind::Reasoning => {
            let status = display.status.as_str();
            (
                entity.to_owned(),
                Head::Reasoning {
                    failed: status == "failed",
                    cancelled: status == "cancelled",
                },
            )
        }
        HistoryEntityKind::Agent => {
            let status = display.status.as_str();
            (
                entity.to_owned(),
                Head::Agent {
                    failed: matches!(status, "failed" | "denied"),
                    cancelled: status == "cancelled",
                },
            )
        }
        HistoryEntityKind::FileChange | HistoryEntityKind::Skill => {
            (entity.to_owned(), Head::Other)
        }
        _ => fallback(),
    }
}

pub(crate) fn decode_work_member_list_head(
    record: &HistoryEventRecord,
    id: String,
) -> WorkMemberHead {
    let occurred = record.occurred_at.or(Some(record.recorded_at));
    let mut head = WorkMemberHead {
        reference: String::new(),
        id,
        first_seq: record.seq,
        started_at_ms: occurred,
        finished_at_ms: None,
        kind: MemberHeadKind::Fallback {
            event_id: record.event_id.clone(),
            event_kind: record.kind.as_str().into(),
            reason: "Invalid or unsupported work event".into(),
        },
    };
    let Some(WorkHeadFacts { meta, display }) = work_head_facts(record) else {
        return head;
    };
    if !work_kind_matches(record, &meta.entity_kind) {
        return head;
    }
    head.started_at_ms = meta.started_at.or(occurred);
    head.finished_at_ms = meta.finished_at;
    head.kind = match meta.entity_kind {
        HistoryEntityKind::ToolCall | HistoryEntityKind::Interaction => {
            let Some((call, name)) = tool_head_identity(record, &meta, Some(&head.id)) else {
                return head;
            };
            MemberHeadKind::ToolCall {
                call_id: call,
                tool_name: name,
                status: display.status,
                presentation_contract: meta.presentation_contract,
                preview: display.preview,
            }
        }
        HistoryEntityKind::Reasoning => {
            let preview = display.preview.unwrap_or_default();
            MemberHeadKind::Reasoning {
                has_detail: preview["hasBody"].as_bool().unwrap_or(false),
                outcome: display.status,
                preview: non_empty_str(preview.get("summary"))
                    .unwrap_or_default()
                    .into(),
            }
        }
        HistoryEntityKind::Agent => {
            let preview = display.preview.unwrap_or_default();
            MemberHeadKind::Agent {
                agent_id: non_empty_str(preview.get("agentId"))
                    .unwrap_or(&head.id)
                    .into(),
                name: non_empty_str(preview.get("name")).unwrap_or("Agent").into(),
                status: display.status,
                preview: non_empty_str(preview.get("summary"))
                    .unwrap_or("Agent")
                    .into(),
            }
        }
        HistoryEntityKind::FileChange => {
            let preview = display.preview.unwrap_or_default();
            MemberHeadKind::FileChange {
                preview: non_empty_str(preview.get("summary"))
                    .unwrap_or("File change")
                    .into(),
            }
        }
        HistoryEntityKind::Skill => {
            let preview = display.preview.unwrap_or_default();
            MemberHeadKind::Skill {
                name: non_empty_str(preview.get("name")).unwrap_or("Skill").into(),
                preview: non_empty_str(preview.get("summary"))
                    .unwrap_or("Skill")
                    .into(),
            }
        }
        _ => return head,
    };
    head
}

pub(crate) fn merge_work_member_list_head(previous: &mut WorkMemberHead, mut next: WorkMemberHead) {
    if matches!(next.kind, MemberHeadKind::Fallback { .. }) {
        return;
    }
    match (&previous.kind, &mut next.kind) {
        (
            MemberHeadKind::ToolCall {
                tool_name,
                presentation_contract,
                preview,
                ..
            },
            MemberHeadKind::ToolCall {
                tool_name: next_name,
                presentation_contract: next_contract,
                preview: next_preview,
                ..
            },
        ) => {
            next_name.clone_from(tool_name);
            if next_contract.is_none() {
                next_contract.clone_from(presentation_contract);
            }
            if next_preview.is_none() {
                next_preview.clone_from(preview);
            }
        }
        (
            MemberHeadKind::Agent { name, preview, .. },
            MemberHeadKind::Agent {
                name: next_name,
                preview: next_preview,
                ..
            },
        ) => {
            if next_name == "Agent" {
                next_name.clone_from(name);
            }
            if next_preview == "Agent" {
                next_preview.clone_from(preview);
            }
        }
        _ => {}
    }
    next.started_at_ms = previous.started_at_ms.or(next.started_at_ms);
    next.finished_at_ms = next.finished_at_ms.or(previous.finished_at_ms);
    *previous = next;
}

/// Decodes one `HistoryEventRecord` into a `WorkGroupMember`. Returns `None` when the record
/// has no valid `anywork.event/3` envelope or represents a non-member entity kind.
#[must_use]
pub fn decode_work_group_member(record: &HistoryEventRecord) -> Option<WorkGroupMember> {
    decode_member(record, &decode_event_envelope(record).ok()?, None)
}

pub(crate) fn decode_history_work_member(
    record: &HistoryEventRecord,
    envelope: &EventPayloadEnvelope,
    id: &str,
) -> Option<WorkGroupMember> {
    decode_member(record, envelope, Some(id))
}

fn decode_member(
    record: &HistoryEventRecord,
    envelope: &EventPayloadEnvelope,
    member_id: Option<&str>,
) -> Option<WorkGroupMember> {
    if member_id.is_some() && !work_kind_matches(record, &envelope.meta.entity_kind) {
        return None;
    }
    let occurred_at_ms = record.occurred_at.or(Some(record.recorded_at));
    let entity_id = member_id
        .map(str::to_owned)
        .or_else(|| record.entity_id.clone())
        .unwrap_or_else(|| envelope.meta.entity_id.clone());

    match envelope.meta.entity_kind {
        HistoryEntityKind::Reasoning => Some(decode_reasoning_member(
            record,
            envelope,
            entity_id,
            occurred_at_ms,
        )),
        HistoryEntityKind::ToolCall | HistoryEntityKind::Interaction => {
            let member = decode_tool_call_member(record, envelope, entity_id, occurred_at_ms);
            member_id
                .is_none_or(|id| id == member.id())
                .then_some(member)
        }
        HistoryEntityKind::Agent => Some(decode_agent_member(
            record,
            envelope,
            entity_id,
            occurred_at_ms,
        )),
        HistoryEntityKind::FileChange => Some(decode_file_change_member(
            record,
            envelope,
            entity_id,
            occurred_at_ms,
        )),
        HistoryEntityKind::Skill => Some(decode_skill_member(
            record,
            envelope,
            entity_id,
            occurred_at_ms,
        )),
        _ => None,
    }
}

fn payload_has_field(payload: &str, key: &str) -> bool {
    serde_json::from_str::<Value>(payload)
        .ok()
        .is_some_and(|value| value.get(key).is_some())
}

/// Merges an incoming `WorkGroupMember` update into an existing folded member entry,
/// preserving initial discovery fields (`started_at_ms`, `arguments`, etc.).
pub fn merge_work_group_member(existing: &mut WorkGroupMember, incoming: WorkGroupMember) {
    if matches!(incoming, WorkGroupMember::Fallback { .. })
        && !matches!(existing, WorkGroupMember::Fallback { .. })
    {
        return;
    }
    match (existing, incoming) {
        (
            WorkGroupMember::ToolCall {
                seq,
                turn_id,
                presentation_contract,
                execution,
                status,
                summary,
                arguments,
                result_preview,
                payload_json,
                wait_json,
                started_at_ms,
                finished_at_ms,
                ..
            },
            WorkGroupMember::ToolCall {
                seq: new_seq,
                turn_id: new_turn_id,
                presentation_contract: new_contract,
                execution: new_execution,
                status: new_status,
                summary: new_summary,
                arguments: new_args,
                result_preview: new_res,
                payload_json: new_payload,
                wait_json: new_wait,
                started_at_ms: new_start,
                finished_at_ms: new_end,
                ..
            },
        ) => {
            *seq = (*seq).max(new_seq);
            if new_turn_id.is_some() {
                *turn_id = new_turn_id;
            }
            if new_contract.is_some() {
                *presentation_contract = new_contract;
            }
            if execution.is_none() {
                *execution = new_execution;
            }
            *status = new_status;
            if !new_summary.is_empty() {
                *summary = new_summary;
            }
            if new_args.is_some() || payload_has_field(&new_payload, "arguments") {
                *arguments = new_args;
            }
            if new_res.is_some() || payload_has_field(&new_payload, "result") || new_end.is_some() {
                *result_preview = new_res;
            }
            *payload_json = new_payload;
            if new_wait.is_some() {
                *wait_json = new_wait;
            }
            if started_at_ms.is_none() {
                *started_at_ms = new_start;
            }
            if new_end.is_some() {
                *finished_at_ms = new_end;
            }
        }
        (
            WorkGroupMember::Agent {
                seq,
                agent_id,
                name,
                status,
                summary,
                payload_json,
                started_at_ms,
                finished_at_ms,
                ..
            },
            WorkGroupMember::Agent {
                seq: new_seq,
                agent_id: new_agent_id,
                name: new_name,
                status: new_status,
                summary: new_summary,
                payload_json: new_payload,
                started_at_ms: new_start,
                finished_at_ms: new_end,
                ..
            },
        ) => {
            *seq = (*seq).max(new_seq);
            if !new_agent_id.is_empty() {
                *agent_id = new_agent_id;
            }
            if !new_name.is_empty() && (new_name != "Agent" || name.is_empty()) {
                *name = new_name;
            }
            *status = new_status;
            if !new_summary.is_empty() && (new_summary != "Agent" || summary.is_empty()) {
                *summary = new_summary;
            }
            *payload_json = new_payload;
            if started_at_ms.is_none() {
                *started_at_ms = new_start;
            }
            if new_end.is_some() {
                *finished_at_ms = new_end;
            }
        }
        (slot, next) => *slot = next,
    }
}
