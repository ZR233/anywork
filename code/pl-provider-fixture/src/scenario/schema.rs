use crate::{Reply, ScriptState, WebSocketAction};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(crate) const INVALID_FUNCTION_OUTPUT: &str = "Invalid function_call_output.output: expected a JSON string or a content array because the function declares output_schema.";

// Responses output_schema describes JSON encoded in string outputs; it does not
// describe content-array outputs. See the official Responses create reference:
// https://developers.openai.com/api/reference/resources/responses/methods/create
// Only check that boundary for visible declarations and call identities. This
// fixture does not validate arbitrary JSON Schema or all content-block fields.
pub(crate) fn invalid_schema_function_output(body: &Value, script: &ScriptState) -> bool {
    let items = body.get("input").and_then(Value::as_array);
    let declarations = body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(
            items
                .into_iter()
                .flatten()
                .filter(|item| item["type"] == "additional_tools")
                .filter_map(|item| item.get("tools").and_then(Value::as_array))
                .flatten(),
        );
    let schema_tools: HashSet<&str> = declarations
        .filter(|tool| {
            tool["type"] == "function"
                && tool
                    .get("output_schema")
                    .is_some_and(|value| !value.is_null())
        })
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .collect();
    let Some(items) = items.filter(|_| !schema_tools.is_empty()) else {
        return false;
    };
    let mut calls: HashMap<&str, &str> = items
        .iter()
        .filter(|item| item["type"] == "function_call")
        .filter_map(|item| Some((item.get("call_id")?.as_str()?, item.get("name")?.as_str()?)))
        .collect();
    // WebSocket continuation may send only new outputs and reference the previous
    // response. Resolve its calls from already-consumed fixture replies.
    if let Some(previous) = body.get("previous_response_id").and_then(Value::as_str) {
        for step in &script.steps[..script.cursor] {
            let events: Vec<&Value> = match &step.reply {
                Reply::Sse(events) | Reply::WebSocket(events) => events.iter().collect(),
                Reply::WebSocketScript(actions) => actions
                    .iter()
                    .filter_map(|action| match action {
                        WebSocketAction::Event(event) => Some(event),
                        _ => None,
                    })
                    .collect(),
                _ => continue,
            };
            if !events
                .iter()
                .any(|event| event["response"]["id"].as_str() == Some(previous))
            {
                continue;
            }
            for event in events {
                let item = &event["item"];
                if item["type"] == "function_call"
                    && let (Some(id), Some(name)) =
                        (item["call_id"].as_str(), item["name"].as_str())
                {
                    calls.entry(id).or_insert(name);
                }
            }
        }
    }
    items.iter().any(|item| {
        item["type"] == "function_call_output"
            && item
                .get("call_id")
                .and_then(Value::as_str)
                .and_then(|id| calls.get(id))
                .is_some_and(|name| schema_tools.contains(name))
            && match item.get("output") {
                Some(Value::String(output)) => serde_json::from_str::<Value>(output).is_err(),
                Some(Value::Array(_)) => false,
                _ => true,
            }
    })
}
