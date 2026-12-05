//! Shared decoders and state mergers for `WorkGroupMember` items across `TimelineDataLayer`
//! and `LiveStatusDataLayer`, ensuring live and cold timelines share one source of truth.

use crate::ChatTerminalOutcome;
use crate::history::{
    EventPayloadEnvelope, HistoryBodyManifestEntry, HistoryBodyRole, HistoryEntityKind,
    HistoryEntityState, HistoryEventKind, HistoryEventMeta, HistoryEventRecord,
    decode_event_envelope,
};

use super::models::{BodyRef, MemberHeadKind, WorkGroupMember, WorkMemberHead};

pub(super) fn manifest_to_body_ref(
    entry: &HistoryBodyManifestEntry,
    _owner_event_id: &str,
) -> Option<BodyRef> {
    if let Some(reference) = &entry.reference {
        return Some(BodyRef {
            database_id: reference.database_id.clone(),
            body_id: reference.body_id.clone(),
            owner_event_id: reference.owner_event_id.clone(),
            body_key: reference.body_key.clone(),
            logical_key: (entry.key != reference.body_key).then(|| entry.key.clone()),
            role: entry.role.clone(),
            byte_length: entry.byte_length,
            media_type: entry.media_type.clone(),
            inline_text: entry.inline_text.clone(),
        });
    }
    None
}

pub(crate) fn data_body_ref(reference: &crate::history::HistoryEventBodyRef) -> BodyRef {
    BodyRef {
        database_id: reference.database_id.clone(),
        body_id: reference.body_id.clone(),
        owner_event_id: reference.owner_event_id.clone(),
        body_key: reference.body_key.clone(),
        logical_key: None,
        role: reference.body_key.clone(),
        byte_length: reference.byte_length,
        media_type: Some("application/json".into()),
        inline_text: None,
    }
}

pub(crate) fn manifest_content(entry: &HistoryBodyManifestEntry, owner_event_id: &str) -> BodyRef {
    manifest_to_body_ref(entry, owner_event_id).unwrap_or_else(|| BodyRef {
        database_id: String::new(),
        body_id: String::new(),
        owner_event_id: owner_event_id.to_owned(),
        body_key: entry.key.clone(),
        logical_key: None,
        role: entry.role.clone(),
        byte_length: entry.byte_length,
        media_type: entry.media_type.clone(),
        inline_text: Some(entry.inline_text.clone().unwrap_or_default()),
    })
}

pub(super) fn manifest_bodies(
    envelope: &EventPayloadEnvelope,
    owner_event_id: &str,
) -> Vec<BodyRef> {
    envelope
        .bodies
        .iter()
        .filter_map(|entry| manifest_to_body_ref(entry, owner_event_id))
        .collect()
}

pub(super) fn find_inline_text(
    envelope: &EventPayloadEnvelope,
    roles: &[&str],
    keys: &[&str],
) -> Option<String> {
    for key in keys {
        if let Some(inline) = envelope
            .bodies
            .iter()
            .find(|b| b.key == *key)
            .and_then(|b| b.inline_text.as_ref())
        {
            return Some(inline.clone());
        }
    }
    for role in roles {
        let joined: Vec<&str> = envelope
            .bodies
            .iter()
            .filter(|b| b.role == *role)
            .filter_map(|b| b.inline_text.as_deref())
            .collect();
        if !joined.is_empty() {
            return Some(joined.join(""));
        }
    }
    None
}

pub(super) fn find_primary_body_ref(
    envelope: &EventPayloadEnvelope,
    owner_event_id: &str,
    preferred_keys: &[&str],
) -> Option<BodyRef> {
    for key in preferred_keys {
        if let Some(entry) = envelope.bodies.iter().find(|b| b.key == *key)
            && let Some(r) = manifest_to_body_ref(entry, owner_event_id)
        {
            return Some(r);
        }
    }
    envelope
        .bodies
        .iter()
        .find(|b| b.role == HistoryBodyRole::Body.as_str())
        .and_then(|b| manifest_to_body_ref(b, owner_event_id))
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
    let text = find_inline_text(envelope, &[HistoryBodyRole::Body.as_str()], &["body"])
        .unwrap_or_default();
    let summary = find_inline_text(
        envelope,
        &[HistoryBodyRole::ReasoningSummary.as_str()],
        &["part.summaryText.0"],
    )
    .unwrap_or_else(|| text.chars().take(120).collect());
    let body_ref = find_primary_body_ref(envelope, &record.event_id, &["body"]);
    WorkGroupMember::Reasoning {
        id: entity_id,
        seq: record.seq,
        text,
        summary,
        body_ref,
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
    let arguments = find_inline_text(
        envelope,
        &[HistoryBodyRole::ToolArguments.as_str()],
        &["tool.arguments"],
    );
    let result_preview = find_inline_text(
        envelope,
        &[HistoryBodyRole::ToolOutput.as_str()],
        &["tool.result"],
    );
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
        bodies: manifest_bodies(envelope, &record.event_id),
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
        bodies: manifest_bodies(envelope, &record.event_id),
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
    head: Option<crate::history::EventDisplayHead>,
}

// Read display state without deserializing the body manifest or constructing detail DTOs.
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
    if record.payload_schema != crate::history::EVENT_SCHEMA {
        return fallback();
    }
    let Ok(HeadEnvelope {
        meta,
        head: Some(display),
        ..
    }) = serde_json::from_str(&record.payload_json)
    else {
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
            let (call, name) = tool_identity(record, &meta, &meta.entity_id);
            if member_id
                .as_deref()
                .is_some_and(|id| id.strip_prefix("call:") != Some(call))
            {
                return fallback();
            }
            let status = display.status.as_str();
            (
                format!("call:{call}"),
                Head::Tool {
                    name: name.to_owned(),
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
    if record.payload_schema != crate::history::EVENT_SCHEMA {
        return head;
    }
    let Ok(HeadEnvelope {
        meta,
        head: Some(display),
        ..
    }) = serde_json::from_str(&record.payload_json)
    else {
        return head;
    };
    if !work_kind_matches(record, &meta.entity_kind) {
        return head;
    }
    head.started_at_ms = meta.started_at.or(occurred);
    head.finished_at_ms = meta.finished_at;
    head.kind = match meta.entity_kind {
        HistoryEntityKind::ToolCall | HistoryEntityKind::Interaction => {
            let (call, name) = tool_identity(record, &meta, &meta.entity_id);
            if head.id.strip_prefix("call:") != Some(call) {
                return head;
            }
            MemberHeadKind::ToolCall {
                call_id: call.into(),
                tool_name: name.into(),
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
/// has no valid `anywork.event/1` envelope or represents a non-member entity kind.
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

/// Named content expected by the existing card adapters.
pub(crate) fn work_card_content_keys(member: &WorkGroupMember) -> &'static [&'static str] {
    match member {
        WorkGroupMember::ToolCall { .. } => {
            &["tool.arguments", "tool.result", "tool.output-artifacts"]
        }
        WorkGroupMember::FileChange { .. } => &["body"],
        _ => &[],
    }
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

/// Merges an incoming `WorkGroupMember` update into an existing folded member entry,
/// preserving initial discovery fields (`started_at_ms`, `arguments`, `bodies`, etc.).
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
                bodies,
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
                bodies: new_bodies,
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
            for (inline, incoming_text, key) in [
                (arguments, new_args, "tool.arguments"),
                (result_preview, new_res, "tool.result"),
            ] {
                if incoming_text.is_some() {
                    *inline = incoming_text;
                    bodies.retain(|body| body.content_key() != key);
                } else if new_bodies.iter().any(|body| body.content_key() == key) {
                    *inline = None;
                }
            }
            *payload_json = new_payload;
            for body in new_bodies {
                if let Some(existing_body) = bodies
                    .iter_mut()
                    .find(|existing_body| existing_body.content_key() == body.content_key())
                {
                    *existing_body = body;
                } else {
                    bodies.push(body);
                }
            }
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
