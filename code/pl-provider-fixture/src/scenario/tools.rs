use crate::{
    CompletionEvent, completion_event, png_image_matches, program_image_receipt_matches,
    request_items, runtime_event_name, runtime_message, text_part, user_text,
};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::borrow::Cow;

#[cfg(test)]
pub(crate) fn test_completion(id: &str, status: &str, result: &str) -> Value {
    let header = json!({"event":"task_completed","id":id,"kind":"program","status":status});
    json!({"role":"user","content":[{"type":"input_text","text":header.to_string()},{"type":"input_text","text":result}]})
}

#[cfg(test)]
pub(crate) fn tool_running_receipt(call_id: &str) -> String {
    json!({"id": format!("task:{call_id}"), "status": "running"}).to_string()
}

/// Task identity comes from the exact wire call's accepted receipt.
pub(crate) fn running_task_id(body: &Value, call_id: &str) -> Option<String> {
    program_receipt(body, call_id).map(|(_, id)| id)
}

pub(crate) fn program_receipt(body: &Value, call_id: &str) -> Option<(usize, String)> {
    let items = request_items(body)?;
    let mut calls = items
        .iter()
        .enumerate()
        .flat_map(|(index, item)| calls_in_item(item, call_id).map(move |name| (index, name)));
    let (call, "run_code") = calls.next()? else {
        return None;
    };
    if calls.next().is_some() {
        return None;
    }
    let mut receipts = items
        .iter()
        .enumerate()
        .filter(|(_, item)| is_output_for(item, call_id));
    let (index, receipt) = receipts.next()?;
    if index <= call || receipts.next().is_some() {
        return None;
    }
    let output = if receipt["role"] == "tool" {
        &receipt["content"]
    } else {
        &receipt["output"]
    };
    let text = match output {
        Value::String(text) => text.as_str(),
        Value::Array(parts) if parts.len() == 1 => text_part(&parts[0])?,
        _ => return None,
    };
    Some((index, parse_running_receipt(text)?))
}

pub(crate) fn parse_running_receipt(text: &str) -> Option<String> {
    let receipt: Value = serde_json::from_str(text).ok()?;
    if receipt.as_object()?.len() != 2 || receipt["status"] != "running" {
        return None;
    }
    receipt["id"]
        .as_str()
        .filter(|id| !id.is_empty() && !id.chars().any(char::is_whitespace))
        .map(str::to_owned)
}

/// The command Program returns `ProcessResult`, including a deliberate nonzero exit.
pub(crate) fn tool_scroll_pending(body: &Value, call_ids: &[String]) -> Option<Vec<String>> {
    let mut pending = Vec::new();
    for call_id in call_ids {
        let Some((_, event)) = program_terminal_message(body, call_id) else {
            pending.push(running_task_id(body, call_id)?);
            continue;
        };
        if event.status != "succeeded" {
            return None;
        }
        let output: Value = serde_json::from_str(&observed_tool_output(body, call_id)?).ok()?;
        if call_id.starts_with("scroll-call-")
            && !matches!(
                call_id.as_str(),
                "scroll-call-a" | "scroll-call-b" | "scroll-call-c"
            )
        {
            let success = call_id != "scroll-call-failed";
            if output["status"] != "exited"
                || output["code"]
                    .as_i64()
                    .is_none_or(|code| (code == 0) != success)
            {
                return None;
            }
        } else {
            let digest = output["resource"]["contentDigest"]
                .as_str()?
                .strip_prefix("sha256:")?;
            let (delivery, _) = program_terminal_message(body, call_id)?;
            let parts = delivery["content"].as_array()?;
            if parts.len() != 3
                || !program_image_receipt_matches(&output.to_string(), digest)
                || !png_image_matches(&parts[2], digest)
            {
                return None;
            }
        }
    }
    Some(pending)
}

pub(crate) fn is_responses_tool_call(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some("function_call" | "custom_tool_call")
    )
}

pub(crate) fn calls_in_item<'a>(item: &'a Value, id: &'a str) -> impl Iterator<Item = &'a str> {
    let responses = (is_responses_tool_call(item) && item["call_id"] == id)
        .then(|| item["name"].as_str())
        .flatten();
    let chat = item["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |call| item["role"] == "assistant" && call["id"] == id)
        .filter_map(|call| call["function"]["name"].as_str());
    responses.into_iter().chain(chat)
}

pub(crate) fn call_tool_name<'a>(body: &'a Value, id: &str) -> Option<&'a str> {
    request_items(body)?.iter().find_map(|item| {
        if is_responses_tool_call(item) && item["call_id"] == id {
            item["name"].as_str()
        } else if item["role"] == "assistant" {
            item["tool_calls"]
                .as_array()?
                .iter()
                .find(|call| call["id"] == id)?["function"]["name"]
                .as_str()
        } else {
            None
        }
    })
}

pub(crate) fn pending_programs(body: &Value, outputs: &[(String, String)]) -> Option<Vec<String>> {
    let mut pending = Vec::new();
    for (id, marker) in outputs {
        if tool_output_contains(body, id, marker) {
            continue;
        }
        if call_tool_name(body, id).is_none() || program_terminal_message(body, id).is_some() {
            return None;
        }
        pending.push(running_task_id(body, id)?);
    }
    Some(pending)
}
pub(crate) fn program_batch_pending(body: &Value, outputs: &[(String, String)]) -> bool {
    pending_programs(body, outputs).is_some_and(|pending| !pending.is_empty())
        && has_program_completion(body, outputs.iter().map(|(id, _)| id.as_str()))
}

pub(crate) fn has_program_completion<'a>(
    body: &Value,
    calls: impl Iterator<Item = &'a str>,
) -> bool {
    calls
        .filter_map(|id| program_terminal_message(body, id))
        .any(|(item, event)| event.status == "succeeded" && current_program_delivery(body, item))
}

pub(crate) fn program_terminal_message<'a>(
    body: &'a Value,
    id: &str,
) -> Option<(&'a Value, CompletionEvent)> {
    let (receipt, task_id) = program_receipt(body, id)?;
    let items = request_items(body)?;
    let mut deliveries = items[receipt + 1..].iter().filter_map(|item| {
        let event = completion_event(item)?;
        (event.kind == "program" && event.id == task_id).then_some((item, event))
    });
    let delivery = deliveries.next()?;
    deliveries.next().is_none().then_some(delivery)
}

pub(crate) fn successful_program_output<'a>(body: &'a Value, id: &str) -> Option<Cow<'a, str>> {
    let (item, event) = program_terminal_message(body, id)?;
    let (_, output) = runtime_message(item)?;
    (event.status == "succeeded" && !output.is_empty()).then_some(output)
}

pub(crate) fn tool_output_contains(body: &Value, call_id: &str, marker: &str) -> bool {
    if call_tool_name(body, call_id) == Some("run_code") {
        let Some((delivery, event)) = program_terminal_message(body, call_id) else {
            return false;
        };
        return event.status == "succeeded"
            && current_program_delivery(body, delivery)
            && runtime_message(delivery)
                .is_some_and(|(_, output)| !output.is_empty() && output.contains(marker));
    }
    observed_tool_output(body, call_id).is_some_and(|output| output.contains(marker))
}

pub(crate) fn current_program_delivery(body: &Value, delivery: &Value) -> bool {
    request_items(body).is_some_and(|items| {
        items
            .iter()
            .rev()
            .take_while(|item| {
                if item["role"] != "user" {
                    return true;
                }
                if completion_event(item).is_some()
                    || runtime_event_name(item).as_deref() == Some("task_tick")
                {
                    return true;
                }
                user_text(item).is_some_and(|text| {
                    text.starts_with("[当前宿主事实：")
                        || text.starts_with("[child_report] ")
                        || text.starts_with("[review_report] ")
                })
            })
            .any(|item| std::ptr::eq(item, delivery))
    })
}

/// Reads the exact call's synchronous result or successful Program payload.
/// A running acknowledgement and completion envelope carry no result evidence.
pub fn observed_tool_output(body: &Value, call_id: &str) -> Option<String> {
    if call_tool_name(body, call_id) == Some("run_code") {
        return successful_program_output(body, call_id).map(Cow::into_owned);
    }
    let output = direct_tool_output(body, call_id)?;
    parse_running_receipt(&output)
        .is_none()
        .then(|| output.into_owned())
}

pub(crate) fn is_output_for(item: &Value, call_id: &str) -> bool {
    (matches!(
        item["type"].as_str(),
        Some("function_call_output" | "custom_tool_call_output")
    ) && item["call_id"] == call_id)
        || (item["role"] == "tool" && item["tool_call_id"] == call_id)
}

pub(crate) fn direct_tool_output<'a>(body: &'a Value, call_id: &str) -> Option<Cow<'a, str>> {
    body.get("input")
        .or_else(|| body.get("messages"))?
        .as_array()?
        .iter()
        .rev()
        .find_map(|item| {
            if matches!(
                item["type"].as_str(),
                Some("function_call_output" | "custom_tool_call_output")
            ) && item["call_id"] == call_id
            {
                responses_output_text(&item["output"])
            } else if item["role"] == "tool" && item["tool_call_id"] == call_id {
                item["content"].as_str().map(Cow::Borrowed)
            } else {
                None
            }
        })
}

/// Reads text from a Responses output string or its ordered `input_text` blocks.
/// Media stays in the original request; this observation does not decode tool data.
pub fn responses_output_text(output: &Value) -> Option<Cow<'_, str>> {
    match output {
        Value::String(text) => Some(Cow::Borrowed(text)),
        Value::Array(parts) => Some(Cow::Owned(
            parts
                .iter()
                .filter(|part| part["type"] == "input_text")
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        )),
        _ => None,
    }
}
