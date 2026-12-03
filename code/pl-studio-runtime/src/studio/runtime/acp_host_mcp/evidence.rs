//! Opt-in transport diagnostics. Program source, result bodies and cursors are private.
use super::HostResult;
use serde_json::{Value, json};

pub(super) const VERSION: u32 = 3;

pub(super) fn arguments(tool: &str, input: &Value, continued: bool) -> Value {
    if continued {
        return json!({});
    }
    match tool {
        "anywork_run_code" => json!({
            "sourceBytes": input["input"].as_str().map(str::len),
            "hasClientRequestId": input.get("clientRequestId").is_some(),
        }),
        "anywork_wait" => json!({
            "timeoutMs": input["timeoutMs"].as_u64(),
            "hasCursor": input.get("cursor").is_some(),
        }),
        "anywork_task" => json!({
            "operation": input["op"].as_str().filter(|op| ["list","get","read","cancel"].contains(op)),
        }),
        _ => json!({}),
    }
}

pub(super) fn data(tool: &str, _: &str, _: &Value, result: &HostResult, _: bool) -> Option<Value> {
    if result.is_error {
        return None;
    }
    let data = result.result.data()?;
    match tool {
        "anywork_run_code" => Some(json!({
            "id": task_id(&data["id"])?,
            "status": status(&data["status"])?,
        })),
        "anywork_wait" => {
            let events = data["events"].as_array()?;
            Some(json!({
                "timedOut": data["timedOut"].as_bool()?,
                "eventCount": events.len(),
                "programEvents": events.iter().filter_map(|event| {
                    let kind = event["type"].as_str()?;
                    if !matches!(kind, "task_tick" | "task_completed") {
                        return None;
                    }
                    Some(json!({
                        "type": kind,
                        "id": task_id(&event["id"])?,
                        "status": status(&event["status"])?,
                    }))
                }).collect::<Vec<_>>(),
            }))
        }
        "anywork_task" => Some(json!({
            "id": task_id(&data["id"]),
            "status": status(&data["status"]),
            "terminal": data["terminal"].as_bool(),
        })),
        _ => None,
    }
}

fn status(value: &Value) -> Option<any_agent::thread::task::TaskStatus> {
    serde_json::from_value(value.clone()).ok()
}

fn task_id(value: &Value) -> Option<&str> {
    let id = value.as_str()?;
    let (epoch, call) = id.strip_prefix("task:external:")?.split_once(':')?;
    uuid::Uuid::parse_str(epoch).ok()?;
    uuid::Uuid::parse_str(call).ok()?;
    Some(id)
}
