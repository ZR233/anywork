//! Producer envelopes and the write-ahead conversion of event material.
use super::*;
use crate::history::{
    EVENT_SCHEMA, EventPayloadEnvelope, HistoryEntityState, HistoryEvent, HistoryEventMeta,
    HistorySingleVisibility, HistoryTimelineRole, HistoryWaitHead, milliseconds_from_seconds,
};
use anyhow::Context as _;
use serde_json::{Value, json};

/// The existing chat presentation adapter prepares its own historical card
/// input. The same adapter is applied once to supported legacy event material.
pub fn history_display_head(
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
            let contract = meta.presentation_contract.as_deref();
            let tool_name = record
                .tool_name
                .as_deref()
                .or_else(|| meta.tool.as_ref().map(|tool| tool.name.as_str()));
            let is_exec = matches!(contract, Some("builtin.exec@3" | "builtin.exec@2"))
                || (matches!(contract, None | Some(""))
                    && matches!(tool_name, Some("exec" | "exec_command")));
            let has_input_target = is_exec
                || matches!(
                    contract,
                    Some(
                        "builtin.deepseek_web_search@1"
                            | "builtin.lsp_query@1"
                            | "builtin.lsp_capabilities@1"
                    )
                );
            let args = has_input_target
                .then(|| {
                    envelope
                        .fields
                        .get("arguments")
                        .and_then(Value::as_str)
                        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                })
                .flatten();
            if is_exec {
                if let Some(purpose) = envelope
                    .fields
                    .get("purpose")
                    .or_else(|| args.as_ref()?.get("purpose"))
                    .and_then(Value::as_str)
                    .filter(|purpose| !purpose.trim().is_empty())
                {
                    preview.insert(
                        "purpose".into(),
                        json!(purpose.chars().take(200).collect::<String>()),
                    );
                } else if let Some(command) = envelope
                    .fields
                    .get("command")
                    .or_else(|| args.as_ref()?.get("command"))
                    .and_then(Value::as_str)
                    .filter(|command| !command.trim().is_empty())
                {
                    preview.insert(
                        "command".into(),
                        json!(command.chars().take(200).collect::<String>()),
                    );
                }
                if let Some(domain) = data
                    .get("execution")
                    .and_then(|execution| execution.get("domain"))
                    .or_else(|| envelope.fields.get("domain"))
                    .or_else(|| args.as_ref()?.get("domain"))
                    .and_then(Value::as_str)
                    .filter(|domain| !domain.trim().is_empty())
                {
                    preview.insert("domain".into(), json!(domain));
                }
            }
            if contract == Some("builtin.deepseek_web_search@1")
                && let Some(queries) = args.as_ref().and_then(|args| args["queries"].as_array())
            {
                let mut queries = queries.iter().filter_map(head_target_text);
                if let Some(first) = queries.next() {
                    let count = 1 + queries.count();
                    preview.insert("query".into(), json!(first));
                    preview.insert("queryCount".into(), json!(count));
                }
            }
            if matches!(
                contract,
                Some("builtin.lsp_query@1" | "builtin.lsp_capabilities@1")
            ) && let Some(args) = &args
            {
                for key in ["operation", "query", "languageId"] {
                    if let Some(text) = args.get(key).and_then(head_target_text) {
                        preview.insert(key.into(), json!(text));
                    }
                }
                if let Some(path) = args.get("filePath").and_then(Value::as_str) {
                    // Retain the basename even when a remote absolute path is very long.
                    let tail = path.trim().chars().rev().take(200).collect::<Vec<_>>();
                    let path = tail.into_iter().rev().collect::<String>();
                    if !path.is_empty() {
                        preview.insert("filePath".into(), json!(path));
                    }
                }
                if let Some(line) = args.get("line").and_then(Value::as_u64) {
                    preview.insert("line".into(), json!(line));
                }
            }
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
                && envelope.fields.contains_key("outputArtifacts")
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
                .fields
                .get("content")
                .and_then(|content| content.get("part.summaryText.0"))
                .and_then(Value::as_str);
            let reason = json!({
                "summary": summary.map(|text| text.chars().take(120).collect::<String>()),
                "hasBody": envelope.fields.contains_key("text") || envelope.fields.get("content").and_then(Value::as_object).is_some_and(|content| content.keys().any(|key| key.starts_with("part.reasoningText."))),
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
            let source = data
                .pointer("/activation/source")
                .and_then(serde_json::Value::as_str);
            (
                "",
                Some(json!({"name": name, "summary": summary, "source": source})),
            )
        }
        _ => return None,
    };
    Some(crate::history::EventDisplayHead {
        status: status.to_owned(),
        preview,
    })
}

fn head_target_text(value: &Value) -> Option<String> {
    let line = value.as_str()?.split('\n').next()?.trim();
    (!line.is_empty()).then(|| line.chars().take(200).collect())
}

pub fn prepare_product_history(
    event: &mut HistoryEvent,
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
    event.payload_schema = EVENT_SCHEMA.into();
    event.payload_json = serde_json::to_string(&envelope)?;
    Ok(())
}

fn put_field(fields: &mut serde_json::Map<String, Value>, key: &str, value: Value) {
    match key {
        "body" => {
            fields.insert("text".into(), value);
        }
        TOOL_ARGUMENTS_FIELD => {
            fields.insert("arguments".into(), value);
        }
        TOOL_RESULT_FIELD => {
            fields.insert("result".into(), value);
        }
        TOOL_OUTPUT_ARTIFACTS_FIELD => {
            fields.insert("outputArtifacts".into(), value);
        }
        key => {
            if let Value::Object(content) = fields.entry("content").or_insert_with(|| json!({})) {
                content.insert(key.into(), value);
            }
        }
    }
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

pub fn build_event_from_draft(
    event: &mut HistoryEvent,
    atom: &crate::ChatAtom,
    draft: &CompletionDraft,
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
    let mut fields = serde_json::Map::new();
    for content in &draft.contents {
        let key = &content.descriptor.key.key;
        let value = match &content.data {
            ContentData::Text(_) => {
                let text = content.data.range(0, content.data.len())?;
                if key == TOOL_OUTPUT_ARTIFACTS_FIELD {
                    serde_json::from_slice(text.as_bytes())?
                } else {
                    Value::String(std::str::from_utf8(text.as_bytes())?.to_owned())
                }
            }
            ContentData::Bytes(bytes) => Value::String(std::str::from_utf8(bytes)?.to_owned()),
        };
        put_field(&mut fields, key, value);
    }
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
        contract: EVENT_SCHEMA.into(),
        item_type,
        meta: event_meta(atom, presentation_contract, single_visibility)?,
        data,
        receipt_ref: None,
        fields,
        source_order: atom.source_order,
        turn_id,
        captured_at: None,
    };
    prepare_product_history(event, envelope)?;
    if let Some(cut) = &draft.private_input_cut {
        let mut stored: Value = serde_json::from_str(&event.payload_json)?;
        stored[pl_studio_storage::history::event::PRIVATE_INPUT_CUT_FIELD] = cut.clone();
        event.payload_json = serde_json::to_string(&stored)?;
    }
    Ok(())
}

pub fn build_active_tool_event(
    event: &mut HistoryEvent,
    atom: &crate::ChatAtom,
    item: &ExecutionItem,
    cancel_requested: bool,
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
    let mut fields = serde_json::Map::new();
    for (key, block) in content_fields(item.state())? {
        if atom_content_role(&key).is_some() {
            let data = ContentData::text(block);
            put_field(
                &mut fields,
                &key.as_key(),
                Value::String(
                    std::str::from_utf8(data.range(0, data.len())?.as_bytes())?.to_owned(),
                ),
            );
        }
    }
    let envelope = EventPayloadEnvelope {
        head: None,
        contract: EVENT_SCHEMA.into(),
        item_type,
        meta: event_meta(atom, presentation_contract, None)?,
        data,
        receipt_ref: None,
        fields,
        source_order: atom.source_order,
        turn_id: atom.turn_id.clone(),
        captured_at: event.occurred_at,
    };
    prepare_product_history(event, envelope)?;
    Ok(())
}

pub fn build_active_state_event(
    event: &mut HistoryEvent,
    atom: &crate::ChatAtom,
    item_type: &str,
    data: serde_json::Value,
) -> Result<()> {
    let envelope = EventPayloadEnvelope {
        head: None,
        contract: EVENT_SCHEMA.into(),
        item_type: item_type.to_owned(),
        meta: event_meta(atom, None, None)?,
        data,
        receipt_ref: None,
        fields: Default::default(),
        source_order: atom.source_order,
        turn_id: atom.turn_id.clone(),
        captured_at: event.occurred_at,
    };
    prepare_product_history(event, envelope)?;
    Ok(())
}

pub fn build_connection_event(
    event: &mut HistoryEvent,
    entity_id: String,
    data: serde_json::Value,
) -> Result<()> {
    let envelope = EventPayloadEnvelope {
        head: None,
        contract: EVENT_SCHEMA.into(),
        item_type: "connection".into(),
        meta: HistoryEventMeta {
            entity_id: entity_id.clone(),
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
        receipt_ref: None,
        fields: Default::default(),
        source_order: None,
        turn_id: event.turn_id.clone(),
        captured_at: None,
    };
    event.entity_id = Some(entity_id);
    prepare_product_history(event, envelope)?;
    Ok(())
}
