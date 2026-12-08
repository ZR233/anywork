//! Responses request inspection, confined to this synthetic observation.
use super::AgentPhase;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
#[cfg(test)]
use std::borrow::Cow;

pub(super) fn phase(body: &Value) -> Result<AgentPhase> {
    ensure!(
        body.get("stream").and_then(Value::as_bool) == Some(true),
        "Responses stream required"
    );
    let items = body
        .get("input")
        .and_then(Value::as_array)
        .context("Responses input missing")?;
    let prompt = items
        .iter()
        .rev()
        .filter(|item| authored(item))
        .find_map(text)
        .context("authored input missing")?;
    if prompt.ends_with("请根据以上完整上下文生成压缩摘要。") {
        let main = items
            .iter()
            .filter_map(text)
            .any(|text| text.contains(AgentPhase::MainFirst.marker()));
        let feishu = items
            .iter()
            .filter_map(text)
            .any(|text| text.contains(AgentPhase::FeishuFirst.marker()));
        ensure!(main != feishu, "compaction has ambiguous root context");
        return Ok(if main {
            AgentPhase::CompactMain
        } else {
            AgentPhase::CompactFeishu
        });
    }
    let found = AgentPhase::ALL
        .iter()
        .filter(|phase| {
            !matches!(phase, AgentPhase::CompactMain | AgentPhase::CompactFeishu)
                && prompt.starts_with(phase.marker())
        })
        .copied()
        .collect::<Vec<_>>();
    ensure!(
        found.len() == 1,
        "unknown or ambiguous Agent observation marker"
    );
    Ok(found[0])
}

fn authored(item: &Value) -> bool {
    item.get("role").and_then(Value::as_str) == Some("user")
        && crate::runtime_event_name(item).is_none()
        && text(item).is_some_and(|text| {
            !text.starts_with("[当前宿主事实：")
                && !text.starts_with("[child_report] ")
                && !text.starts_with("[review_report] ")
        })
}

pub(super) fn text(item: &Value) -> Option<String> {
    let content = item.get("content")?;
    if let Some(text) = content.as_str() {
        return Some(text.into());
    }
    let parts = content.as_array()?;
    Some(
        parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[cfg(test)]
pub(super) fn tool_output<'a>(body: &'a Value, call_id: &str) -> Result<Cow<'a, str>> {
    let outputs = body
        .get("input")
        .and_then(Value::as_array)
        .context("tool input missing")?
        .iter()
        .filter(|item| {
            item.get("type").and_then(Value::as_str) == Some("function_call_output")
                && item.get("call_id").and_then(Value::as_str) == Some(call_id)
        })
        .collect::<Vec<_>>();
    ensure!(
        outputs.len() == 1,
        "current call {call_id} has {} outputs, expected exactly one",
        outputs.len()
    );
    outputs[0]
        .get("output")
        .and_then(crate::responses_output_text)
        .context("tool output is not text")
}

pub(super) fn has_child_report(body: &Value, id: &str) -> bool {
    let expected = format!("childId={id}");
    crate::request_items(body).is_some_and(|items| {
        items.iter().any(|item| {
            item["role"] == "user"
                && text(item).is_some_and(|text| {
                    text.lines().next().is_some_and(|line| {
                        (line.starts_with("[child_report] ")
                            || line.starts_with("[review_report] "))
                            && line.split_whitespace().any(|token| token == expected)
                    })
                })
        })
    })
}

pub(super) fn child_report(body: &Value, id: &str, turn_id: &str, report: &str) -> Result<()> {
    let mut matching = Vec::new();
    for item in body
        .get("input")
        .and_then(Value::as_array)
        .context("report input missing")?
    {
        if item.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(text) = text(item) else {
            continue;
        };
        if !text.starts_with("[child_report] ") {
            continue;
        }
        let (header_block, message) = text
            .split_once("\n\n")
            .context("malformed child report block")?;
        let mut lines = header_block.lines();
        let first = lines.next().context("malformed child report header")?;
        let tokens: Vec<&str> = first
            .strip_prefix("[child_report] ")
            .context("missing [child_report] prefix")?
            .split_whitespace()
            .collect();
        let child_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("childId="))
            .context("child report header missing childId")?;
        let parsed_turn_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("turnId="))
            .context("child report header missing turnId")?;
        let status = tokens
            .iter()
            .find_map(|token| token.strip_prefix("status="))
            .unwrap_or_default();
        let alerts: Vec<&str> = lines.collect();
        if child_id == id && parsed_turn_id == turn_id {
            matching.push((
                status.to_owned(),
                alerts.into_iter().map(str::to_owned).collect::<Vec<_>>(),
                message.to_owned(),
            ));
        }
    }
    ensure!(
        matching.len() == 1,
        "current child {id} Turn {turn_id} report missing/duplicated"
    );
    let (status, alerts, message) = &matching[0];
    let has_running = alerts.iter().any(|line| line.starts_with("runningTasks="));
    let has_pending = alerts
        .iter()
        .any(|line| line.starts_with("pendingInteractions="));
    ensure!(
        status == "completed" && message == report && !has_running && !has_pending,
        "current child report is incomplete or has wrong body"
    );
    Ok(())
}

pub(super) fn declared(body: &Value, name: &str) -> bool {
    body.get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools
                .iter()
                .any(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
        })
}

#[cfg(test)]
mod tests {
    use super::tool_output;
    use serde_json::{Value, json};

    #[test]
    fn responses_tool_output_preserves_content_and_unique_call_identity() {
        for output in [
            json!("{\"messageAccepted\": true}"),
            json!([
                {"type":"input_text", "text":"{\"messageAccepted\":"},
                {"type":"input_text", "text":"true}"}
            ]),
        ] {
            let mut body = json!({"input":[
                {"type":"function_call_output", "call_id":"other", "output":"wrong"},
                {"type":"function_call_output", "call_id":"action", "output":output}
            ]});
            let text = tool_output(&body, "action").unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap(),
                json!({"messageAccepted":true})
            );
            assert!(tool_output(&body, "missing").is_err());
            let duplicate = body["input"][1].clone();
            body["input"].as_array_mut().unwrap().push(duplicate);
            assert!(tool_output(&body, "action").is_err());
        }
    }
}
