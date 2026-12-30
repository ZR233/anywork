use crate::{call_tool_name, program_terminal_message, tool_output_contains};
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;

pub(crate) fn prompt(body: &Value) -> Option<&str> {
    if body.get("stream") != Some(&Value::Bool(true)) {
        return None;
    }
    let messages = request_items(body)?;
    let user = messages.iter().rev().find(|item| {
        item.get("role").and_then(Value::as_str) == Some("user")
            && !user_text(item).is_some_and(|text| text.starts_with("[当前宿主事实："))
    })?;
    user_text(user)
}

pub(crate) fn request_items(body: &Value) -> Option<&[Value]> {
    Some(
        body.get("input")
            .or_else(|| body.get("messages"))?
            .as_array()?,
    )
}

#[derive(Deserialize)]
pub(crate) struct CompletionEvent {
    #[serde(rename = "event")]
    _event: CompletionKind,
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) status: String,
}

#[derive(Deserialize)]
enum CompletionKind {
    #[serde(rename = "task_completed")]
    TaskCompleted,
}

pub(crate) fn completion_event(item: &Value) -> Option<CompletionEvent> {
    let event: CompletionEvent = serde_json::from_str(runtime_event_header(item)?).ok()?;
    (!event.id.is_empty()
        && matches!(event.kind.as_str(), "program" | "process")
        && matches!(
            event.status.as_str(),
            "succeeded" | "failed" | "cancelled" | "timedOut" | "interrupted"
        ))
    .then_some(event)
}

pub(crate) fn text_part(part: &Value) -> Option<&str> {
    matches!(part["type"].as_str(), Some("input_text" | "text"))
        .then(|| part["text"].as_str())
        .flatten()
}

/// Responses preserves content parts; Chat joins text-only parts with newlines.
pub(crate) fn runtime_message(item: &Value) -> Option<(&str, Cow<'_, str>)> {
    if item["role"] != "user" {
        return None;
    }
    match &item["content"] {
        Value::String(text) => {
            let (header, output) = text.split_once('\n').unwrap_or((text, ""));
            Some((header, Cow::Borrowed(output)))
        }
        Value::Array(parts) => {
            let (head, tail) = parts.split_first()?;
            Some((
                text_part(head)?,
                Cow::Owned(
                    tail.iter()
                        .filter_map(text_part)
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
            ))
        }
        _ => None,
    }
}

pub(crate) fn user_messages_contain(body: &Value, marker: &str) -> bool {
    request_items(body).is_some_and(|items| {
        items
            .iter()
            .rev()
            .take_while(|item| {
                item["role"] != "user"
                    || runtime_event_name(item).is_some()
                    || user_text(item).is_some_and(|text| text.starts_with("[当前宿主事实："))
            })
            .any(|item| {
                let Some(event) = completion_event(item) else {
                    return false;
                };
                if marker != "task_completed" && marker != event.id {
                    return false;
                }
                if event.status != "succeeded" {
                    return false;
                }
                if event.kind == "process" {
                    return marker == event.id;
                }
                items
                    .iter()
                    .filter(|call| call["name"] == "run_code")
                    .filter_map(|call| call["call_id"].as_str())
                    .chain(
                        items
                            .iter()
                            .filter(|message| message["role"] == "assistant")
                            .flat_map(|message| {
                                message["tool_calls"].as_array().into_iter().flatten()
                            })
                            .filter(|call| call["function"]["name"] == "run_code")
                            .filter_map(|call| call["id"].as_str()),
                    )
                    .any(|call| {
                        program_terminal_message(body, call)
                            .is_some_and(|(paired, _)| std::ptr::eq(paired, item))
                    })
            })
    })
}

pub(crate) fn runtime_event_header(item: &Value) -> Option<&str> {
    if item["role"] != "user" {
        return None;
    }
    match &item["content"] {
        Value::String(text) => text.lines().next(),
        Value::Array(parts) => text_part(parts.first()?),
        _ => None,
    }
}

pub(crate) fn runtime_event_name(item: &Value) -> Option<String> {
    let event: Value = serde_json::from_str(runtime_event_header(item)?).ok()?;
    event["event"].as_str().map(str::to_owned)
}

/// Whether the request carries a child report with exact runtime identities in its header.
pub(crate) fn agent_report_identity(body: &Value, child_id: &str, turn_id: &str) -> bool {
    prompt(body)
        .filter(|text| text.starts_with("[child_report] "))
        .and_then(|text| crate::delegation::parse_report_context(0, text.to_owned()).ok())
        .is_some_and(|report| report.child_id == child_id && report.turn_id == turn_id)
}

/// Whether the request carries a formatted child-agent terminal report (`[child_report]` / `[review_report]`) for `marker`.
pub(crate) fn agent_report_contains(body: &Value, marker: &str) -> bool {
    prompt(body).is_some_and(|text| {
        (text.starts_with("[child_report] ") || text.starts_with("[review_report] "))
            && text.contains(marker)
    })
}

pub(crate) fn user_text(item: &Value) -> Option<&str> {
    let content = item.get("content")?;
    content
        .as_str()
        .or_else(|| content.as_array()?.first()?.get("text")?.as_str())
}

pub(crate) fn tool_delivery_contains(
    body: &Value,
    call_id: &str,
    _tool_id: &str,
    marker: &str,
) -> bool {
    call_tool_name(body, call_id) == Some("run_code") && tool_output_contains(body, call_id, marker)
}

#[cfg(test)]
mod report_identity_tests {
    use super::agent_report_identity;
    use serde_json::json;

    #[test]
    fn exact_turn_comes_from_native_diagnostics_not_authored_text() {
        let text = concat!(
            "[child_report] childId=c outcome=completed contentState=complete\n",
            "reportRef=exact\nrunRef=a\nrunRef=b\n",
            "turnId=current status=completed\n",
            "history: read_agent_session target=c turnId=current\n\n",
            "turnId=prior status=completed\nchildId=another"
        );
        let request = json!({
            "stream": true,
            "input": [{"role": "user", "content": [{"type": "input_text", "text": text}]}]
        });
        assert!(agent_report_identity(&request, "c", "current"));
        assert!(!agent_report_identity(&request, "c", "prior"));
        assert!(!agent_report_identity(&request, "another", "current"));
    }
}
