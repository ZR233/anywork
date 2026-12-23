//! Common History fixtures for the Session projection and Runtime feed assembly tests.
use anyhow::Result;
use pl_studio_protocol::{ChatDeliveryKind, ChatSourceId, ChatTerminalOutcome, ThreadTextChannel};
use pl_studio_storage::history::{
    EVENT_SCHEMA, EventPayloadEnvelope, HistoryEntityKind, HistoryEntityState, HistoryEvent,
    HistoryEventKind, HistoryEventMeta, HistoryTimelineRole,
};
use pl_studio_storage::resource_store::{FileResourceStore, spill_oversized_json_leaves};
use serde_json::{Value, json};

pub(super) fn prepare_event(
    event: &mut HistoryEvent,
    resources: &FileResourceStore,
    envelope: EventPayloadEnvelope,
) -> Result<()> {
    pl_studio_session::chat_item::prepare_product_history(event, envelope)?;
    let mut value: Value = serde_json::from_str(&event.payload_json)?;
    spill_oversized_json_leaves(&mut value, resources)?;
    event.payload_json = serde_json::to_string(&value)?;
    Ok(())
}

pub(super) fn make_text_event(
    id: &str,
    kind: HistoryEventKind,
    channel: Option<ThreadTextChannel>,
    text: &str,
    turn_id: &str,
    resources: &FileResourceStore,
) -> Result<HistoryEvent> {
    let (role, entity_kind) = match kind {
        HistoryEventKind::InputAccepted => {
            (HistoryTimelineRole::Boundary, HistoryEntityKind::Input)
        }
        HistoryEventKind::TextCompleted => (HistoryTimelineRole::Boundary, HistoryEntityKind::Text),
        HistoryEventKind::ReasoningCompleted => {
            (HistoryTimelineRole::Work, HistoryEntityKind::Reasoning)
        }
        _ => unreachable!("unsupported text fixture event"),
    };
    let mut event = HistoryEvent::new(id, kind, role, 1_000_000);
    event.occurred_at = Some(1_000_000);
    event.run_id = Some("run-1".into());
    event.turn_id = Some(turn_id.into());
    event.entity_id = Some(id.into());
    if entity_kind == HistoryEntityKind::Input {
        event.source = Some(ChatSourceId::Input {
            input_id: id.into(),
        });
    }
    let envelope = EventPayloadEnvelope {
        head: None,
        contract: EVENT_SCHEMA.into(),
        item_type: if entity_kind == HistoryEntityKind::Reasoning {
            "thinking".into()
        } else {
            "text".into()
        },
        meta: HistoryEventMeta {
            entity_id: id.into(),
            entity_kind,
            delivery: if role == HistoryTimelineRole::Work {
                ChatDeliveryKind::Foreground
            } else {
                ChatDeliveryKind::Independent
            },
            state: HistoryEntityState::KnownTerminal {
                outcome: ChatTerminalOutcome::Completed,
            },
            started_at: Some(1_000_000),
            finished_at: Some(1_000_500),
            text_channel: channel,
            model_recovery: None,
            single_visibility: None,
            presentation_contract: None,
            source_order: Some(1),
            content_present: Some(!text.is_empty()),
            wait: None,
            tool: None,
        },
        data: serde_json::json!({ "channel": channel }),
        fields: serde_json::Map::from_iter([("text".into(), json!(text))]),
        receipt_ref: None,
        source_order: Some(1),
        turn_id: Some(turn_id.into()),
        captured_at: Some(1_000_000),
    };
    prepare_event(&mut event, resources, envelope)?;
    Ok(event)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_tool_event(
    event_id: &str,
    call_id: &str,
    tool_name: &str,
    kind: HistoryEventKind,
    arguments: &str,
    output: Option<&str>,
    turn_id: &str,
    resources: &FileResourceStore,
) -> Result<HistoryEvent> {
    let mut event = HistoryEvent::new(event_id, kind, HistoryTimelineRole::Work, 1_000_100);
    event.occurred_at = Some(1_000_100);
    event.run_id = Some("run-1".into());
    event.turn_id = Some(turn_id.into());
    event.call_id = Some(call_id.into());
    event.entity_id = Some(format!("tool:{}:{call_id}", call_id.len()));
    event.tool_name = Some(tool_name.into());

    let mut fields = serde_json::Map::new();
    if !arguments.is_empty() {
        fields.insert("arguments".into(), json!(arguments));
    }
    if let Some(output) = output {
        fields.insert("result".into(), json!(output));
    }
    let envelope = EventPayloadEnvelope {
        head: None,
        contract: EVENT_SCHEMA.into(),
        item_type: "tool".into(),
        meta: HistoryEventMeta {
            entity_id: event.entity_id.clone().unwrap(),
            entity_kind: HistoryEntityKind::ToolCall,
            delivery: ChatDeliveryKind::Foreground,
            state: if output.is_some() {
                HistoryEntityState::KnownTerminal {
                    outcome: ChatTerminalOutcome::Completed,
                }
            } else {
                HistoryEntityState::KnownActive {
                    status: pl_studio_protocol::ChatActiveStatus::Running,
                }
            },
            started_at: Some(1_000_100),
            finished_at: output.map(|_| 1_000_200),
            text_channel: None,
            model_recovery: None,
            single_visibility: None,
            presentation_contract: Some("shell@1".into()),
            source_order: Some(2),
            content_present: Some(true),
            wait: None,
            tool: Some(pl_studio_protocol::ChatToolIdentity {
                call_id: call_id.into(),
                name: tool_name.into(),
            }),
        },
        data: serde_json::json!({
            "invocation": { "toolCallId": call_id, "name": tool_name },
            "state": { "kind": if output.is_some() { "succeeded" } else { "running" } }
        }),
        fields,
        receipt_ref: None,
        source_order: Some(2),
        turn_id: Some(turn_id.into()),
        captured_at: Some(1_000_100),
    };
    prepare_event(&mut event, resources, envelope)?;
    Ok(event)
}
