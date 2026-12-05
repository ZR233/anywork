//! Producer envelopes acquire Schema 27 atomic event serialization and 16 KiB hybrid bodies.
use super::*;
use crate::history::{
    EventPayloadEnvelope, HistoryBodyRole, HistoryEntityState, HistoryEvent, HistoryEventMeta,
    HistorySingleVisibility, HistoryTimelineRole, HistoryWaitHead, PendingBody,
    milliseconds_from_seconds, pack_bodies,
};
use anyhow::Context as _;
use serde_json::{Value, json};

/// The existing chat presentation adapter prepares its own historical card
/// input. The same adapter is applied once to supported legacy event material.
pub(crate) fn history_display_head(
    record: &crate::history::HistoryEventRecord,
    envelope: &EventPayloadEnvelope,
) -> Option<crate::history::EventDisplayHead> {
    use crate::history::HistoryEntityKind as Kind;
    use crate::timeline::member_decoder::{
        agent_labels, agent_status, file_label, reasoning_outcome, skill_labels, tool_status,
    };
    let meta = &envelope.meta;
    let data = &envelope.data;
    let (status, preview) = match meta.entity_kind {
        Kind::ToolCall | Kind::Interaction => {
            let status = tool_status(&record.kind, &meta.state, data);
            let output = &data["state"]["output"];
            let mut preview = serde_json::Map::new();
            if let Some(exit_code) = output["exitCode"].as_i64() {
                preview.insert("exitCode".into(), json!(exit_code));
            }
            if let Some(ids) = output["forwardedCallIds"].as_array()
                && ids.len() <= 64
                && ids.iter().enumerate().all(|(index, value)| {
                    value.as_str().is_some_and(|id| !id.trim().is_empty())
                        && !ids[..index].contains(value)
                })
            {
                preview.insert("forwardedCallIds".into(), Value::Array(ids.clone()));
            }
            if meta.presentation_contract.as_deref()
                == Some(pl_tool::file_display::FILE_DISPLAY_PRESENTATION)
                && envelope
                    .bodies
                    .iter()
                    .any(|body| body.key == TOOL_OUTPUT_ARTIFACTS_FIELD)
            {
                preview.insert("hasOutputArtifacts".into(), Value::Bool(true));
            }
            let preview = output
                .get("displayHead")
                .cloned()
                .or_else(|| (!preview.is_empty()).then_some(Value::Object(preview)));
            (status, preview)
        }
        Kind::Reasoning => {
            let summary = envelope
                .bodies
                .iter()
                .find(|entry| entry.role == HistoryBodyRole::ReasoningSummary.as_str())
                .and_then(|entry| entry.inline_text.as_deref());
            let reason = json!({
                "summary": summary.map(|text| text.chars().take(120).collect::<String>()),
                "hasBody": envelope.bodies.iter().any(|entry| entry.role == "body"),
            });
            (
                reasoning_outcome(&record.kind, &meta.state, data),
                Some(reason),
            )
        }
        Kind::Agent => {
            let (id, name, summary) = agent_labels(record, data, &meta.entity_id);
            let summary = summary.chars().take(200).collect::<String>();
            let preview = json!({"agentId": id, "name": name, "summary": summary});
            (agent_status(&record.kind, &meta.state, data), Some(preview))
        }
        Kind::FileChange => ("", Some(json!({"summary": file_label(data)}))),
        Kind::Skill => {
            let (name, summary) = skill_labels(data);
            let summary = summary.chars().take(200).collect::<String>();
            ("", Some(json!({"name": name, "summary": summary})))
        }
        _ => return None,
    };
    Some(crate::history::EventDisplayHead {
        status: status.to_owned(),
        preview,
    })
}

pub(crate) fn prepare_product_history(
    event: &mut HistoryEvent,
    database_id: &str,
    mut envelope: EventPayloadEnvelope,
) -> crate::history::Result<()> {
    if envelope.head.is_none() {
        envelope.head = history_display_head(&event.to_record(), &envelope).or_else(|| {
            (event.timeline_role == HistoryTimelineRole::Work).then(|| {
                crate::history::EventDisplayHead {
                    status: crate::timeline::member_decoder::outcome_label(&envelope.meta.state)
                        .into(),
                    preview: None,
                }
            })
        });
    }
    if envelope.meta.entity_id.is_empty() {
        return Err(crate::history::HistoryError::InvalidEvent(
            "product history requires an entity identity".into(),
        ));
    }
    if event.entity_id.as_deref().is_none_or(str::is_empty) {
        event.entity_id = Some(envelope.meta.entity_id.clone());
    }
    if event.call_id.as_deref().is_none_or(str::is_empty)
        && matches!(
            envelope.meta.entity_kind,
            crate::history::HistoryEntityKind::ToolCall
                | crate::history::HistoryEntityKind::Interaction
        )
    {
        event.call_id = Some(
            envelope
                .meta
                .tool
                .as_ref()
                .map(|tool| tool.call_id.as_str())
                .filter(|call| !call.is_empty())
                .unwrap_or(&envelope.meta.entity_id)
                .to_owned(),
        );
    }
    if let Some(tool) = &mut envelope.meta.tool
        && let Some(call) = &event.call_id
    {
        tool.call_id.clone_from(call);
    }
    crate::history::prepare_event_envelope(event, database_id, envelope)
}

fn role(key: &str, presentation_contract: Option<&str>) -> HistoryBodyRole {
    match atom_content_role_by_key(key) {
        Some(crate::ChatContentRole::Body) => HistoryBodyRole::Body,
        Some(crate::ChatContentRole::ReasoningSummary) => HistoryBodyRole::ReasoningSummary,
        Some(crate::ChatContentRole::ToolArguments) => HistoryBodyRole::ToolArguments,
        Some(crate::ChatContentRole::ToolOutput) => HistoryBodyRole::ToolOutput,
        // The receipt is bounded JSON metadata. Its archive references still
        // resolve to separately owned file bytes.
        None if key == TOOL_OUTPUT_ARTIFACTS_FIELD
            && presentation_contract == Some(pl_tool::file_display::FILE_DISPLAY_PRESENTATION) =>
        {
            HistoryBodyRole::Other {
                name: "file_display_receipt".into(),
            }
        }
        None if key == TOOL_OUTPUT_ARTIFACTS_FIELD => HistoryBodyRole::Attachment,
        None => HistoryBodyRole::Other {
            name: "producer_detail".into(),
        },
    }
}

fn content_bytes(content: &ChatContent) -> Result<Arc<[u8]>> {
    Ok(match &content.data {
        ContentData::Bytes(bytes) => bytes.clone(),
        ContentData::Text(_) => content
            .data
            .range(0, content.data.len())?
            .as_bytes()
            .to_vec()
            .into(),
    })
}

fn block_bytes(block: Arc<ContentBlock>) -> Result<Vec<u8>> {
    let data = ContentData::text(block);
    Ok(data.range(0, data.len())?.as_bytes().to_vec())
}

fn event_meta(
    atom: &crate::ChatAtom,
    presentation_contract: Option<String>,
    single_visibility: Option<HistorySingleVisibility>,
) -> Result<HistoryEventMeta> {
    let state = match atom.lifecycle {
        crate::ChatAtomLifecycle::Active { status, .. } => {
            HistoryEntityState::KnownActive { status }
        }
        crate::ChatAtomLifecycle::Terminal { outcome, .. } => {
            HistoryEntityState::KnownTerminal { outcome }
        }
    };
    Ok(HistoryEventMeta {
        entity_id: atom.id.clone(),
        entity_kind: atom.kind,
        delivery: atom.delivery,
        state,
        started_at: atom.started_at.map(milliseconds_from_seconds).transpose()?,
        finished_at: atom
            .finished_at
            .map(milliseconds_from_seconds)
            .transpose()?,
        text_channel: atom.text_channel,
        model_recovery: atom.model_recovery.clone(),
        single_visibility,
        presentation_contract,
        source_order: atom.source_order,
        content_present: atom.content_present,
        wait: atom
            .wait
            .clone()
            .map(|presentation| HistoryWaitHead::Inline { presentation }),
        tool: atom.tool.clone(),
    })
}

fn extract_presentation_contract(data: &serde_json::Value) -> Option<String> {
    data.get("invocation")
        .and_then(|invocation| invocation.get("presentationContract"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

pub(crate) fn build_event_from_draft(
    event: &mut HistoryEvent,
    atom: &crate::ChatAtom,
    draft: &CompletionDraft,
    database_id: &str,
    extra_bodies: Vec<PendingBody>,
) -> Result<()> {
    let obj = &draft.payload;
    let item_type = obj
        .get("type")
        .and_then(serde_json::Value::as_str)
        .context("canonical producer type is missing")?
        .to_owned();
    let data = obj
        .get("data")
        .cloned()
        .context("canonical producer data is missing")?;
    let presentation_contract = extract_presentation_contract(&data);
    let mut pending = Vec::with_capacity(draft.contents.len() + extra_bodies.len());
    for content in &draft.contents {
        let key = content.descriptor.key.key.clone();
        pending.push(PendingBody::new(
            key.clone(),
            role(&key, presentation_contract.as_deref()),
            content.descriptor.media_type.clone(),
            content_bytes(content)?,
        ));
    }
    pending.extend(extra_bodies);
    let manifest = pack_bodies(event, pending, database_id)?;
    let single_visibility = if atom.kind == crate::ChatAtomKind::Text
        && event.timeline_role == HistoryTimelineRole::Boundary
    {
        Some(HistorySingleVisibility::Content)
    } else {
        None
    };
    let turn_id = obj
        .get("turnId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .or_else(|| atom.turn_id.clone());

    let envelope = EventPayloadEnvelope {
        head: None,
        data_ref: None,
        content_catalog: None,
        contract: "anywork.event/1".into(),
        item_type,
        meta: event_meta(atom, presentation_contract, single_visibility)?,
        data,
        bodies: manifest,
        source_order: atom.source_order,
        turn_id,
        captured_at: None,
    };
    prepare_product_history(event, database_id, envelope)?;
    Ok(())
}

pub(crate) fn build_active_tool_event(
    event: &mut HistoryEvent,
    atom: &crate::ChatAtom,
    item: &ExecutionItem,
    cancel_requested: bool,
    database_id: &str,
) -> Result<()> {
    let descriptor = serde_json::to_value(descriptor::observation_descriptor(
        item.state(),
        &item.thread_id,
    )?)?;
    let envelope_val = payload_envelope(item.state(), descriptor, Vec::new(), 0)?;
    let item_type = envelope_val
        .get("type")
        .and_then(serde_json::Value::as_str)
        .context("active tool envelope has no type")?
        .to_owned();
    let mut data = envelope_val
        .get("data")
        .cloned()
        .context("active tool envelope has no data")?;
    if cancel_requested {
        if let Some(state_obj) = data
            .get_mut("state")
            .and_then(serde_json::Value::as_object_mut)
        {
            state_obj.insert("cancelRequested".into(), serde_json::Value::Bool(true));
        }
        if let Some(data_obj) = data.as_object_mut() {
            data_obj.insert("cancelRequested".into(), serde_json::Value::Bool(true));
        }
    }

    let presentation_contract = extract_presentation_contract(&data);
    let mut fields = content_fields(item.state())?;
    fields.retain(|key, _| atom_content_role(key).is_some());
    let mut pending = Vec::with_capacity(fields.len());
    for (key, block) in fields {
        let key_str = key.as_key();
        pending.push(PendingBody::new(
            key_str.clone(),
            role(&key_str, presentation_contract.as_deref()),
            Some("text/plain; charset=utf-8".into()),
            block_bytes(block)?,
        ));
    }
    let manifest = pack_bodies(event, pending, database_id)?;
    let envelope = EventPayloadEnvelope {
        head: None,
        data_ref: None,
        content_catalog: None,
        contract: "anywork.event/1".into(),
        item_type,
        meta: event_meta(atom, presentation_contract, None)?,
        data,
        bodies: manifest,
        source_order: atom.source_order,
        turn_id: atom.turn_id.clone(),
        captured_at: event.occurred_at,
    };
    prepare_product_history(event, database_id, envelope)?;
    Ok(())
}

pub(crate) fn build_active_state_event(
    event: &mut HistoryEvent,
    atom: &crate::ChatAtom,
    item_type: &str,
    data: serde_json::Value,
    database_id: &str,
) -> Result<()> {
    let envelope = EventPayloadEnvelope {
        head: None,
        data_ref: None,
        content_catalog: None,
        contract: "anywork.event/1".into(),
        item_type: item_type.to_owned(),
        meta: event_meta(atom, None, None)?,
        data,
        bodies: Vec::new(),
        source_order: atom.source_order,
        turn_id: atom.turn_id.clone(),
        captured_at: event.occurred_at,
    };
    prepare_product_history(event, database_id, envelope)?;
    Ok(())
}

pub(crate) fn build_connection_event(
    event: &mut HistoryEvent,
    data: serde_json::Value,
    database_id: &str,
) -> Result<()> {
    let envelope = EventPayloadEnvelope {
        head: None,
        data_ref: None,
        content_catalog: None,
        contract: "anywork.event/1".into(),
        item_type: "connection".into(),
        meta: HistoryEventMeta {
            entity_id: event.event_id.clone(),
            entity_kind: crate::ChatAtomKind::TurnReceipt,
            delivery: crate::ChatDeliveryKind::Independent,
            state: HistoryEntityState::KnownTerminal {
                outcome: crate::ChatTerminalOutcome::Completed,
            },
            started_at: event.occurred_at,
            finished_at: event.occurred_at,
            text_channel: None,
            single_visibility: None,
            presentation_contract: None,
            source_order: None,
            content_present: Some(false),
            model_recovery: None,
            wait: None,
            tool: None,
        },
        data,
        bodies: Vec::new(),
        source_order: None,
        turn_id: event.turn_id.clone(),
        captured_at: None,
    };
    event.entity_id = Some(event.event_id.clone());
    prepare_product_history(event, database_id, envelope)?;
    Ok(())
}
