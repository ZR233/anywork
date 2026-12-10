//! Opt-in transport diagnostics. Program source, result bodies and cursors are private.
use super::HostResult;
use pl_acp::session::RunId;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub(super) const VERSION: u32 = 4;

/// The production trace keeps lifecycle records separate from the legacy V4
/// result projection so old readers can continue to consume it unchanged.
pub(super) fn start(
    correlation: &str,
    caller_agent_id: &str,
    runtime_instance: Option<u64>,
    run: Option<RunId>,
    tool: &str,
) -> Value {
    json!({
        "kind": "acp_host_call_start",
        "version": VERSION,
        "correlation": correlation,
        "callerAgentId": caller_agent_id,
        "origin": Value::Null,
        "runtimeInstance": runtime_instance,
        "run": run_identity(run),
        "pid": std::process::id(),
        "toolId": tool,
    })
}

pub(super) fn terminal(
    correlation: &str,
    caller_agent_id: &str,
    runtime_instance: Option<u64>,
    run: Option<RunId>,
    tool: &str,
    outcome: &str,
) -> Value {
    json!({
        "kind": "acp_host_call_terminal",
        "version": VERSION,
        "correlation": correlation,
        "callerAgentId": caller_agent_id,
        "origin": Value::Null,
        "runtimeInstance": runtime_instance,
        "run": run_identity(run),
        "pid": std::process::id(),
        "toolId": tool,
        "outcome": outcome,
    })
}

/// Emits exactly one terminal record. If the invocation future is dropped
/// before the boundary returns, Drop records only a directly observed
/// cancellation; otherwise the outcome remains unknown.
pub(super) struct LifecycleGuard {
    correlation: String,
    caller_agent_id: String,
    runtime_instance: Option<u64>,
    run: Option<RunId>,
    tool: String,
    cancellation: CancellationToken,
    terminal: bool,
}

impl LifecycleGuard {
    pub(super) fn start(
        correlation: String,
        caller_agent_id: String,
        runtime_instance: Option<u64>,
        run: Option<RunId>,
        tool: String,
        cancellation: CancellationToken,
    ) -> Self {
        tracing::trace!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            record_json = %start(
                &correlation,
                &caller_agent_id,
                runtime_instance,
                run,
                &tool,
            ),
            "host_mcp_call_start"
        );
        Self {
            correlation,
            caller_agent_id,
            runtime_instance,
            run,
            tool,
            cancellation,
            terminal: false,
        }
    }

    pub(super) fn correlation(&self) -> &str {
        &self.correlation
    }

    pub(super) fn caller_agent_id(&self) -> &str {
        &self.caller_agent_id
    }

    pub(super) fn run_identity(&self) -> Option<Value> {
        run_identity(self.run)
    }

    pub(super) fn cancellation_is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    pub(super) fn runtime_instance(&self) -> Option<u64> {
        self.runtime_instance
    }

    pub(super) fn finish(&mut self, outcome: &str) {
        if self.terminal {
            return;
        }
        self.terminal = true;
        tracing::trace!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            record_json = %terminal(
                &self.correlation,
                &self.caller_agent_id,
                self.runtime_instance,
                self.run,
                &self.tool,
                outcome,
            ),
            "host_mcp_call_terminal"
        );
    }
}

impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        if !self.terminal {
            let outcome = if self.cancellation.is_cancelled() {
                "cancelled"
            } else {
                "unknown"
            };
            self.finish(outcome);
        }
    }
}

fn run_identity(run: Option<RunId>) -> Option<Value> {
    run.map(|run| json!({"instance": run.instance, "sequence": run.sequence}))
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

/// Project only settled product identities, never the client's raw target list.
pub(super) fn all_wait_settled(arguments: &Value, result: &HostResult) -> Option<Value> {
    if arguments["until"] != "all" || result.is_error {
        return None;
    }
    let data = result.result.data()?;
    if data["reason"] != "conditionMet" {
        return None;
    }
    let pairs: Vec<_> = data["settledTargets"]
        .as_array()?
        .iter()
        .filter_map(|target| {
            let run = target["runRef"].as_str().filter(|s| !s.is_empty())?;
            let report = target["reportRef"].as_str().filter(|s| !s.is_empty())?;
            (target["status"] == "succeeded").then(|| json!({"runRef":run,"reportRef":report}))
        })
        .collect();
    (!pairs.is_empty()).then(|| json!(pairs))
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
                "hasOriginalResult": data.get("result").is_some_and(|v| {
                    v.is_object() && v["unavailable"] != true && v["truncated"] != true
                }),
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

#[cfg(test)]
mod wait_fact_tests {
    use super::*;

    #[test]
    fn all_wait_fact_projects_only_completed_product_run_reports() {
        let args = json!({"until":"all"});
        let result = HostResult::json(
            json!({
                "reason":"conditionMet", "settledTargets":[
                    {"runRef":"run-1","reportRef":"report-1","status":"succeeded","secret":"omit"},
                    {"taskId":"task-1","status":"succeeded"},
                    {"runRef":"run-2","reportRef":"report-2","status":"failed"}
                ],
                "events":[{"body":"secret"}]
            }),
            false,
        );
        assert_eq!(
            all_wait_settled(&args, &result),
            Some(json!([{"runRef":"run-1","reportRef":"report-1"}]))
        );
        assert_eq!(all_wait_settled(&json!({"until":"any"}), &result), None);
        let idle = HostResult::json(json!({"reason":"idle", "settledTargets":[]}), false);
        assert_eq!(all_wait_settled(&args, &idle), None);
        let error = HostResult::json(json!({"reason":"conditionMet", "settledTargets":[]}), true);
        assert_eq!(all_wait_settled(&args, &error), None);
    }
}
