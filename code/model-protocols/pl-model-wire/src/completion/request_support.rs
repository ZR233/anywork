//! Shared request validation, body merging and tool-history helpers
//! reused across wire codecs.

use std::collections::{BTreeMap, VecDeque};

use pl_protocol::{PureError, Result};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::completion::{
    ContentPart, Message, MessageContent, MessageRole, ModelContextItem, ReasoningConfig,
    ToolCallCaller, ToolCallKind, ToolMediaContext,
};
use crate::model::info::ModelDefinition;

fn protocol_error(message: impl Into<String>) -> PureError {
    crate::provider_error::invalid_request(format!("request protocol error: {}", message.into()))
        .into()
}

pub fn sent_model_from_wire_body(body: &Map<String, Value>) -> Result<String> {
    match body.get("model") {
        Some(Value::String(model)) if !model.trim().is_empty() => Ok(model.clone()),
        Some(Value::String(_)) => Err(protocol_error("final request body model must not be blank")),
        Some(_) => Err(protocol_error("final request body model must be a string")),
        None => Err(protocol_error("final request body model is required")),
    }
}

pub fn messages_after_last_compaction(input: &[ModelContextItem]) -> Vec<Message> {
    let start = input
        .iter()
        .rposition(ModelContextItem::is_compaction)
        .map_or(0, |index| index + 1);
    input[start..]
        .iter()
        .filter_map(ModelContextItem::as_message)
        .cloned()
        .collect()
}

pub fn to_object_map<T: Serialize>(value: &T) -> Result<Map<String, Value>> {
    let serialized = serde_json::to_value(value)?;
    match serialized {
        Value::Object(map) => Ok(map),
        _ => Err(protocol_error(
            "typed request body must serialize to a JSON object",
        )),
    }
}

pub fn finalize_body(
    body: &mut Map<String, Value>,
    model: &ModelDefinition,
    reasoning: &Option<ReasoningConfig>,
) {
    merge_base_body(body, &model.extra.binding.request.body);
    apply_parameters(body, model, reasoning);
}

pub fn merge_base_body(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (key, value) in source {
        match (target.get_mut(key), value) {
            (Some(Value::Object(target_inner)), Value::Object(source_inner)) => {
                merge_base_body(target_inner, source_inner);
            }
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

pub fn apply_parameters(
    body: &mut Map<String, Value>,
    model: &ModelDefinition,
    reasoning: &Option<ReasoningConfig>,
) {
    for parameter in model.parameters() {
        let selected = if parameter.name == "effort" {
            reasoning
                .as_ref()
                .and_then(|config| config.effort.as_deref())
        } else {
            None
        };
        if let Some(value) = selected
            && let Some(wire) = parameter.wire_for(value)
        {
            wire.apply_to(body);
        }
    }
}

pub fn validate_tool_history(messages: &[Message]) -> Result<()> {
    let mut expected_outputs = VecDeque::new();

    for message in messages {
        match message.role {
            MessageRole::Assistant => {
                for tool_call in message.tool_calls.iter().flatten() {
                    expected_outputs.push_back(ExpectedToolOutput {
                        item_id: tool_call.item_id.clone(),
                        call_id: tool_call.call_id.clone(),
                        name: tool_call.name.clone(),
                        kind: tool_call.kind,
                    });
                }
            }
            MessageRole::Tool => {
                let Some(tool_result) = message.tool_result.as_ref() else {
                    return Err(protocol_error(
                        "tool result message missing typed tool_result record",
                    ));
                };
                let Some(expected) = expected_outputs.pop_front() else {
                    return Err(protocol_error(
                        "tool result has no preceding assistant tool call",
                    ));
                };
                if tool_result.item_id != expected.item_id {
                    return Err(protocol_error(format!(
                        "tool result item_id {} does not match assistant tool call item_id {}",
                        tool_result.item_id, expected.item_id
                    )));
                }
                if tool_result.call_id != expected.call_id {
                    return Err(protocol_error(format!(
                        "tool result call_id {} does not match assistant tool call call_id {}",
                        tool_result.call_id, expected.call_id
                    )));
                }
                if tool_result.kind != expected.kind {
                    return Err(protocol_error(format!(
                        "tool result kind {} does not match assistant tool call kind {}",
                        tool_result.kind.as_str(),
                        expected.kind.as_str()
                    )));
                }
                if tool_result.name != expected.name {
                    return Err(protocol_error(format!(
                        "tool result name does not match the assistant tool call: {} != {}",
                        tool_result.name, expected.name
                    )));
                }
            }
            MessageRole::System | MessageRole::User => {}
        }
    }

    if let Some(expected) = expected_outputs.front() {
        return Err(protocol_error(format!(
            "assistant tool call {} is missing tool output",
            expected.item_id
        )));
    }

    Ok(())
}

pub fn tool_callers_by_result_position(
    items: &[ModelContextItem],
) -> BTreeMap<usize, ToolCallCaller> {
    let mut calls = VecDeque::new();
    let mut results = BTreeMap::new();
    for (position, item) in items.iter().enumerate() {
        if item.is_compaction() {
            calls.clear();
        }
        let Some(message) = item.as_message() else {
            continue;
        };
        match message.role {
            MessageRole::Assistant => calls.extend(message.tool_calls.iter().flatten()),
            MessageRole::Tool => {
                if let (Some(call), Some(result)) =
                    (calls.pop_front(), message.tool_result.as_ref())
                    && call.item_id == result.item_id
                    && call.call_id == result.call_id
                    && call.kind == result.kind
                    && call.name == result.name
                    && let Some(caller) = &call.caller
                {
                    results.insert(position, caller.clone());
                }
            }
            MessageRole::System | MessageRole::User => {}
        }
    }
    results
}

pub fn record_arguments_text(arguments: &Value) -> String {
    match arguments {
        Value::String(raw) => raw.clone(),
        value => serde_json::to_string(value).unwrap_or_default(),
    }
}

pub fn record_custom_input(arguments: &Value) -> String {
    arguments.as_str().unwrap_or_default().to_string()
}

struct ExpectedToolOutput {
    item_id: String,
    call_id: String,
    name: String,
    kind: ToolCallKind,
}

pub fn message_content_text(content: &MessageContent) -> String {
    content.text_value()
}

pub fn tool_media_content(items: &[ToolMediaContext]) -> MessageContent {
    let mut parts = Vec::with_capacity(items.len().saturating_mul(2));
    for item in items {
        parts.push(ContentPart::Text {
            text: format!(
                "Image from view_image call {}: {}",
                item.call_id, item.label
            ),
        });
        parts.push(ContentPart::Attachment {
            attachment_id: item.attachment.id.clone(),
            modality: item.attachment.modality,
            media_type: item.attachment.media_type.clone(),
            filename: item.attachment.filename.clone(),
        });
    }
    MessageContent::new(parts)
}
