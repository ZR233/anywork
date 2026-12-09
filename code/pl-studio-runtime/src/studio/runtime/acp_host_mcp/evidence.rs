//! Opt-in transport diagnostics. Program source, result bodies and cursors are private.
use super::HostResult;
use serde_json::{Value, json};

pub(super) const VERSION: u32 = 4;

/// The production trace keeps lifecycle records separate from the legacy V4
/// result projection so old readers can continue to consume it unchanged.
pub(super) fn start(correlation: &str, origin: &str, instance: u32, tool: &str) -> Value {
    json!({
        "kind": "acp_host_call_start",
        "version": VERSION,
        "correlation": correlation,
        "origin": origin,
        "instance": instance,
        "toolId": tool,
    })
}

pub(super) fn terminal(
    correlation: &str,
    origin: &str,
    instance: u32,
    tool: &str,
    outcome: &str,
) -> Value {
    json!({
        "kind": "acp_host_call_terminal",
        "version": VERSION,
        "correlation": correlation,
        "origin": origin,
        "instance": instance,
        "toolId": tool,
        "outcome": outcome,
    })
}

pub(super) fn arguments(tool: &str, input: &Value, continued: bool) -> Value {
    if continued {
        return json!({});
    }
    match tool {
        "anywork_run_code" => json!({
            "sourceBytes": input["input"].as_str().map(str::len),
            "hasClientRequestId": input.get("clientRequestId").is_some(),
            "mode": input["mode"].as_str().filter(|mode| matches!(*mode, "auto" | "detach")),
            "hasCursor": input.get("cursor").is_some(),
        }),
        "anywork_wait" => json!({
            "timeoutMs": input["timeoutMs"].as_u64(),
            "mode": input["mode"].as_str().filter(|mode| matches!(*mode, "observe" | "park")),
            "until": input["until"].as_str().filter(|until| matches!(*until, "any" | "all")),
            "taskTargetCount": input["taskIds"].as_array().map(Vec::len),
            "runTargetCount": input["runRefs"].as_array().map(Vec::len),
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
        "anywork_run_code" | "anywork_wait" => {
            let events = data["events"].as_array()?;
            let reason = data["reason"].as_str().filter(|reason| {
                matches!(
                    *reason,
                    "conditionMet"
                        | "actionableEvent"
                        | "detached"
                        | "observationDeadline"
                        | "idle"
                        | "parked"
                )
            })?;
            Some(json!({
                "id": task_id(&data["id"]),
                "status": status(&data["status"]),
                "reason": reason,
                "eventCount": events.len(),
                "settledTargetCount": data["settledTargets"].as_array().map_or(0, Vec::len),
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
