//! Captures the product's existing Host MCP evidence trace.
//!
//! The runtime already emits an opt-in, allowlisted trace for every Host MCP
//! call (`pl_studio_runtime::acp_host_call_evidence`) and for the served tool
//! catalog (`pl_studio_runtime::acp_host_catalog_evidence`). The harness reads
//! that trace instead of inventing a second fact source: it gives the grouped
//! host call counts, the empty waits, the observation deadlines and the cursor
//! acknowledgements for a real backend, and the served schemas that decide
//! which protocol the backend actually speaks.
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use serde::Serialize;
use serde_json::Value;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

use super::metrics::HostMcpCalls;

pub const CALL_TARGET: &str = "pl_studio_runtime::acp_host_call_evidence";
pub const CATALOG_TARGET: &str = "pl_studio_runtime::acp_host_catalog_evidence";

/// The schemas the served catalog exposes, reduced to the facts the harness
/// needs. The variant label never decides the protocol; these do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub run_code_mode: bool,
    pub wait_until: bool,
    pub wait_park: bool,
    pub wait_task_ids: bool,
    pub wait_run_refs: bool,
}

impl Capabilities {
    pub fn park_supported(&self) -> bool {
        self.run_code_mode && self.wait_park
    }
}

/// Grouped facts read out of the trace.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TraceSummary {
    /// The evidence schema version of the runtime that produced the trace.
    pub version: Option<u32>,
    pub calls: HostMcpCalls,
    pub empty_waits: Option<u64>,
    pub observation_deadlines: Option<u64>,
    pub waits_with_cursor: Option<u64>,
    pub run_code_with_request_id: Option<u64>,
    pub started_count: Option<u64>,
    pub terminal_unique_count: Option<u64>,
    pub all_count: Option<u64>,
    pub parked_count: Option<u64>,
    pub task_target_count: Option<u64>,
    pub run_target_count: Option<u64>,
    pub settled_target_count: Option<u64>,
    pub task_tick_count: Option<u64>,
    pub capabilities: Option<Capabilities>,
    pub complete_v4: bool,
    pub wait_strategy: Option<&'static str>,
    pub auto_result_inline: Option<bool>,
}

#[derive(Clone, Default)]
pub struct Evidence {
    records: Arc<Mutex<Vec<Value>>>,
    init_error: Option<String>,
}

impl Evidence {
    /// Installs the process wide capture once. A second call reuses it.
    pub fn install() -> Self {
        static CAPTURE: OnceLock<Evidence> = OnceLock::new();
        CAPTURE
            .get_or_init(|| {
                let mut capture = Evidence::default();
                let outcome = tracing_subscriber::registry()
                    .with(
                        tracing_subscriber::filter::Targets::new()
                            .with_target(CALL_TARGET, tracing::Level::TRACE)
                            .with_target(
                                "any_agent::program_terminal_evidence",
                                tracing::Level::TRACE,
                            )
                            .with_target(CATALOG_TARGET, tracing::Level::TRACE),
                    )
                    .with(EvidenceLayer {
                        records: capture.records.clone(),
                    })
                    .try_init();
                if let Err(error) = outcome {
                    capture.init_error = Some(error.to_string());
                }
                capture
            })
            .clone()
    }

    /// The reason the global capture could not be installed, if any.
    pub fn init_error(&self) -> Option<&str> {
        self.init_error.as_deref()
    }

    /// Emits one synthetic record and reports whether the capture received it.
    pub fn self_check(&self) -> bool {
        let before = self.len();
        tracing::trace!(
            target: CALL_TARGET,
            record_json = %"{\"kind\":\"acp_live_self_check\"}",
            "acp_live_self_check"
        );
        self.len() > before
    }

    pub fn len(&self) -> usize {
        self.records
            .lock()
            .map(|records| records.len())
            .unwrap_or(0)
    }

    pub fn since(&self, offset: usize) -> Vec<Value> {
        self.records
            .lock()
            .map(|records| records.iter().skip(offset).cloned().collect())
            .unwrap_or_default()
    }
}

struct EvidenceLayer {
    records: Arc<Mutex<Vec<Value>>>,
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for EvidenceLayer {
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let mut visitor = RecordVisitor::default();
        event.record(&mut visitor);
        let Some(raw) = visitor.record_json else {
            return;
        };
        let Ok(value) = serde_json::from_str::<Value>(&raw) else {
            return;
        };
        if let Ok(mut records) = self.records.lock() {
            records.push(value);
        }
    }
}

#[derive(Default)]
struct RecordVisitor {
    record_json: Option<String>,
}

impl Visit for RecordVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "record_json" {
            self.record_json = Some(value.to_string());
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        // The runtime records the payload with the display sigil, which the
        // tracing visitor receives as a debug value.
        if field.name() == "record_json" {
            self.record_json = Some(format!("{value:?}"));
        }
    }
}

/// A normalized, body-free lifecycle fact. New lifecycle records use an
/// opaque correlation; legacy V3/V4 result records remain valid inputs. PID is
/// never projected as a runtime or SDK run instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceRun {
    pub instance: u64,
    pub sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedCall {
    pub correlation: Option<String>,
    pub caller_agent_id: Option<String>,
    pub origin: Option<String>,
    pub runtime_instance: Option<u64>,
    pub run: Option<TraceRun>,
    pub tool: String,
    pub started: bool,
    pub terminal: Option<String>,
}

impl NormalizedCall {
    fn matches_identity(&self, record: &Value) -> bool {
        self.runtime_instance == record["runtimeInstance"].as_u64()
            && self.run == trace_run(record.get("run"))
            && self.caller_agent_id.as_deref() == record["callerAgentId"].as_str()
            && Some(self.tool.as_str()) == record["toolId"].as_str().map(normalize_tool)
    }
}

#[derive(Debug, Default)]
struct Reducer {
    calls: Vec<NormalizedCall>,
    correlated_results: HashSet<String>,
    lifecycle_terminals: HashSet<String>,
    invalid_coverage: bool,
    auto_results: u64,
    detach_results: u64,
    observe_results: u64,
    wait_results: u64,
    summary: TraceSummary,
}

impl Reducer {
    fn push(&mut self, record: &Value) {
        match record["kind"].as_str() {
            Some("acp_host_call_start") => {
                self.summary.version = record["version"].as_u64().map(|v| v as u32);
                let Some(correlation) = record["correlation"].as_str() else {
                    self.invalid_coverage = true;
                    return;
                };
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|call| call.correlation.as_deref() == Some(correlation))
                {
                    self.invalid_coverage |= !call.matches_identity(record);
                    call.started = true;
                    return;
                }
                self.calls.push(NormalizedCall {
                    correlation: Some(correlation.to_owned()),
                    caller_agent_id: record["callerAgentId"].as_str().map(str::to_owned),
                    origin: record["origin"].as_str().map(str::to_owned),
                    runtime_instance: record["runtimeInstance"].as_u64(),
                    run: trace_run(record.get("run")),

                    tool: normalize_tool(record["toolId"].as_str().unwrap_or_default()).to_owned(),
                    started: true,
                    terminal: None,
                });
            }
            Some("acp_host_call_terminal") => {
                self.summary.version = record["version"].as_u64().map(|v| v as u32);
                let Some(correlation) = record["correlation"].as_str() else {
                    self.invalid_coverage = true;
                    return;
                };
                self.lifecycle_terminals.insert(correlation.to_owned());
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|call| call.correlation.as_deref() == Some(correlation))
                {
                    self.invalid_coverage |= !call.matches_identity(record);
                    // A duplicate terminal is not a second call and cannot replace
                    // the first terminal fact.
                    if call.terminal.is_none() {
                        call.terminal = record["outcome"].as_str().map(str::to_owned);
                    }
                } else {
                    self.calls.push(NormalizedCall {
                        correlation: Some(correlation.to_owned()),
                        caller_agent_id: record["callerAgentId"].as_str().map(str::to_owned),
                        origin: record["origin"].as_str().map(str::to_owned),
                        runtime_instance: record["runtimeInstance"].as_u64(),
                        run: trace_run(record.get("run")),
                        tool: normalize_tool(record["toolId"].as_str().unwrap_or_default())
                            .to_owned(),
                        started: false,
                        terminal: record["outcome"].as_str().map(str::to_owned),
                    });
                }
            }
            Some("acp_host_call_result") => self.push_legacy(record),
            Some("acp_host_catalog") => {
                self.summary.capabilities = Some(catalog_capabilities(record))
            }
            _ => {}
        }
    }

    fn push_legacy(&mut self, record: &Value) {
        self.summary.version = record["version"].as_u64().map(|v| v as u32);
        let tool = normalize_tool(record["toolId"].as_str().unwrap_or_default()).to_owned();
        let arguments = &record["arguments"];
        let data = record.get("data");
        let is_legacy = record["correlation"].as_str().is_none();
        let correlation = record["correlation"].as_str();
        if let Some(correlation) = correlation {
            if !self.correlated_results.insert(correlation.to_owned()) {
                return;
            }
            if let Some(call) = self
                .calls
                .iter_mut()
                .find(|call| call.correlation.as_deref() == Some(correlation))
            {
                self.invalid_coverage |= !call.matches_identity(record);
                if call.terminal.is_none() {
                    call.terminal = Some(
                        if record["isError"].as_bool().unwrap_or(false) {
                            "protocol_error"
                        } else {
                            "result"
                        }
                        .into(),
                    );
                }
            } else {
                self.calls.push(NormalizedCall {
                    correlation: Some(correlation.to_owned()),
                    caller_agent_id: record["callerAgentId"].as_str().map(str::to_owned),
                    origin: record["origin"].as_str().map(str::to_owned),
                    runtime_instance: record["runtimeInstance"].as_u64(),
                    run: trace_run(record.get("run")),
                    tool: tool.clone(),
                    started: false,
                    terminal: Some(
                        if record["isError"].as_bool().unwrap_or(false) {
                            "protocol_error"
                        } else {
                            "result"
                        }
                        .into(),
                    ),
                });
            }
        } else {
            self.calls.push(NormalizedCall {
                correlation: record["correlation"].as_str().map(str::to_owned),
                caller_agent_id: record["callerAgentId"].as_str().map(str::to_owned),
                origin: record["origin"].as_str().map(str::to_owned),
                runtime_instance: record["runtimeInstance"].as_u64(),
                run: trace_run(record.get("run")),
                tool: tool.clone(),
                started: false,
                terminal: Some(
                    if record["isError"].as_bool().unwrap_or(false) {
                        "protocol_error"
                    } else {
                        "result"
                    }
                    .into(),
                ),
            });
        }
        match tool.as_str() {
            "run_code" => {
                if record["version"] == 4 && record["isError"] == false {
                    match data.and_then(|v| v["reason"].as_str()) {
                        Some("detached") => self.detach_results += 1,
                        Some("conditionMet")
                            if data.is_some_and(|v| {
                                v["status"] == "succeeded" && v["hasOriginalResult"] == true
                            }) && arguments["mode"] != "detach" =>
                        {
                            self.auto_results += 1;
                        }
                        _ => {}
                    }
                }
                if is_legacy {
                    self.summary.calls.run_code =
                        Some(self.summary.calls.run_code.unwrap_or(0) + 1);
                }
                if arguments["hasClientRequestId"].as_bool().is_some_and(|v| v) {
                    self.summary.run_code_with_request_id =
                        Some(self.summary.run_code_with_request_id.unwrap_or(0) + 1);
                } else if arguments.get("hasClientRequestId").is_some() {
                    self.summary.run_code_with_request_id.get_or_insert(0);
                }
            }
            "wait" => {
                self.wait_results += 1;
                if record["version"] == 4
                    && record["isError"] == false
                    && arguments["mode"] != "park"
                    && arguments["taskTargetCount"].as_u64().is_some_and(|n| n > 0)
                {
                    self.observe_results += 1;
                }
                if is_legacy {
                    self.summary.calls.wait = Some(self.summary.calls.wait.unwrap_or(0) + 1);
                }
                if arguments["hasCursor"].as_bool().is_some_and(|v| v) {
                    self.summary.waits_with_cursor =
                        Some(self.summary.waits_with_cursor.unwrap_or(0) + 1);
                } else if arguments.get("hasCursor").is_some() {
                    self.summary.waits_with_cursor.get_or_insert(0);
                }
                let known_data = data.is_some_and(|v| v.is_object());
                if let Some(reason) = data.and_then(|v| v["reason"].as_str()) {
                    if reason == "observationDeadline" {
                        self.summary.observation_deadlines =
                            Some(self.summary.observation_deadlines.unwrap_or(0) + 1);
                    }
                    if reason == "idle" && data.and_then(|v| v["eventCount"].as_u64()) == Some(0) {
                        self.summary.empty_waits = Some(self.summary.empty_waits.unwrap_or(0) + 1);
                    }
                    if reason == "parked" {
                        self.summary.parked_count =
                            Some(self.summary.parked_count.unwrap_or(0) + 1);
                    }
                    if reason == "conditionMet" && arguments["until"].as_str() == Some("all") {
                        self.summary.all_count = Some(self.summary.all_count.unwrap_or(0) + 1);
                    }
                } else if known_data {
                    if record["version"].as_u64() == Some(3) {
                        if data.and_then(|v| v["timedOut"].as_bool()) == Some(true) {
                            self.summary.observation_deadlines =
                                Some(self.summary.observation_deadlines.unwrap_or(0) + 1);
                        } else if data.and_then(|v| v["eventCount"].as_u64()) == Some(0) {
                            self.summary.empty_waits =
                                Some(self.summary.empty_waits.unwrap_or(0) + 1);
                        }
                    } else {
                        self.summary.empty_waits.get_or_insert(0);
                        self.summary.observation_deadlines.get_or_insert(0);
                    }
                }
                if let Some(n) = arguments["taskTargetCount"].as_u64() {
                    self.summary.task_target_count =
                        Some(self.summary.task_target_count.unwrap_or(0) + n);
                }
                if let Some(n) = arguments["runTargetCount"].as_u64() {
                    self.summary.run_target_count =
                        Some(self.summary.run_target_count.unwrap_or(0) + n);
                }
                if let Some(n) = data.and_then(|v| v["settledTargetCount"].as_u64()) {
                    self.summary.settled_target_count =
                        Some(self.summary.settled_target_count.unwrap_or(0) + n);
                }
                if let Some(events) = data.and_then(|v| v["programEvents"].as_array()) {
                    self.summary.task_tick_count = Some(
                        self.summary.task_tick_count.unwrap_or(0)
                            + events
                                .iter()
                                .filter(|e| e["type"].as_str() == Some("task_tick"))
                                .count() as u64,
                    );
                }
            }
            "task" if is_legacy => {
                self.summary.calls.task = Some(self.summary.calls.task.unwrap_or(0) + 1)
            }
            "discover_tools" if is_legacy => {
                self.summary.calls.discover = Some(self.summary.calls.discover.unwrap_or(0) + 1)
            }
            _ => {}
        }
    }

    fn finish(mut self) -> TraceSummary {
        let legacy = self
            .calls
            .iter()
            .filter(|c| c.correlation.is_none())
            .count() as u64;
        let started = self.calls.iter().filter(|c| c.started).count() as u64;
        let terminals = self.calls.iter().filter(|c| c.terminal.is_some()).count() as u64;
        for call in self.calls.iter().filter(|call| call.correlation.is_some()) {
            let slot = match call.tool.as_str() {
                "run_code" => &mut self.summary.calls.run_code,
                "wait" => &mut self.summary.calls.wait,
                "task" => &mut self.summary.calls.task,
                "discover_tools" => &mut self.summary.calls.discover,
                _ => continue,
            };
            *slot = Some(slot.unwrap_or(0) + 1);
        }
        if started > 0 {
            self.summary.started_count = Some(started);
        }
        if terminals > 0 {
            self.summary.terminal_unique_count = Some(terminals);
        }
        self.summary.complete_v4 = self.summary.version == Some(4)
            && started > 0
            && !self.invalid_coverage
            && legacy == 0
            && self.calls.iter().all(|call| {
                call.started
                    && call.run.is_some()
                    && call.runtime_instance.is_some()
                    && call
                        .correlation
                        .as_ref()
                        .is_some_and(|key| self.lifecycle_terminals.contains(key))
            });
        if self.summary.complete_v4 {
            for count in [
                &mut self.summary.calls.run_code,
                &mut self.summary.calls.wait,
                &mut self.summary.calls.task,
                &mut self.summary.calls.discover,
            ] {
                count.get_or_insert(0);
            }
        }
        self.summary.wait_strategy = if self.summary.parked_count.unwrap_or(0) > 0 {
            Some("explicit_park")
        } else if !self.summary.complete_v4 {
            None
        } else if self.detach_results > 0 && self.observe_results > 0 {
            Some("detached_observe")
        } else if self.auto_results > 0 {
            Some("auto_inline")
        } else {
            Some("other")
        };
        if self.auto_results > 0 {
            self.summary.auto_result_inline = Some(true);
        }
        if self.summary.complete_v4 && self.summary.calls.wait == Some(self.wait_results) {
            self.summary.empty_waits.get_or_insert(0);
            self.summary.observation_deadlines.get_or_insert(0);
        }
        self.summary
    }
}

/// Normalize V3/V4 result records and the opt-in lifecycle records into one
/// reducer output. Missing evidence stays `None`; no counter is inferred from
/// an absent field.
pub fn summarize(records: &[Value]) -> TraceSummary {
    let mut reducer = Reducer::default();
    for record in records {
        reducer.push(record);
    }
    reducer.finish()
}

fn trace_run(value: Option<&Value>) -> Option<TraceRun> {
    let value = value?.as_object()?;
    Some(TraceRun {
        instance: value.get("instance")?.as_u64()?,
        sequence: value.get("sequence")?.as_u64()?,
    })
}

/// Reduce one caller and, when available, one exact ACP runtime/run identity.
///
/// `runtime_instance=None` is intentionally a low-confidence compatibility
/// fallback: callers must provide a fresh root trace slice (their own offset)
/// and a caller identity. Only legacy V3 records with no runtime instance are
/// retained in that mode; no PID or agent id is promoted to an instance.
pub fn summarize_for(
    records: &[Value],
    caller_agent_id: &str,
    runtime_instance: Option<u64>,
    run: Option<TraceRun>,
) -> TraceSummary {
    let filtered: Vec<_> = records
        .iter()
        .filter(|record| record["callerAgentId"].as_str() == Some(caller_agent_id))
        .filter(|record| match runtime_instance {
            Some(expected) => record["runtimeInstance"].as_u64() == Some(expected),
            None => record["runtimeInstance"].is_null() && record["version"].as_u64() == Some(3),
        })
        .filter(|record| {
            run.as_ref()
                .is_none_or(|expected| trace_run(record.get("run")).as_ref() == Some(expected))
        })
        .cloned()
        .collect();
    summarize(&filtered)
}

/// The Host MCP tools carry the `anywork_` prefix in the served catalog and in
/// the evidence trace.
fn normalize_tool(name: &str) -> &str {
    name.strip_prefix("anywork_").unwrap_or(name)
}

/// Every property name a schema accepts, including its union branches.
fn schema_properties(schema: &Value) -> Vec<String> {
    let mut names = Vec::new();
    let mut collect = |value: &Value| {
        if let Some(properties) = value.get("properties").and_then(Value::as_object) {
            for name in properties.keys() {
                names.push(name.clone());
            }
        }
    };
    collect(schema);
    for key in ["oneOf", "anyOf"] {
        if let Some(branches) = schema.get(key).and_then(Value::as_array) {
            for branch in branches {
                collect(branch);
            }
        }
    }
    names
}

/// Reads the served schemas and reduces them to the facts the harness needs.
pub fn catalog_capabilities(record: &Value) -> Capabilities {
    let mut capabilities = Capabilities::default();
    let Some(tools) = record["tools"].as_array() else {
        return capabilities;
    };
    for tool in tools {
        let name = normalize_tool(tool["name"].as_str().unwrap_or_default());
        let schema = &tool["inputSchema"];
        let properties = schema_properties(schema);
        match name {
            "run_code" => capabilities.run_code_mode = properties.iter().any(|name| name == "mode"),
            "wait" => {
                capabilities.wait_until = properties.iter().any(|name| name == "until");
                capabilities.wait_task_ids = properties.iter().any(|name| name == "taskIds");
                capabilities.wait_run_refs = properties.iter().any(|name| name == "runRefs");
                capabilities.wait_park = schema_has_park(schema);
            }
            _ => {}
        }
    }
    capabilities
}

/// Whether the wait schema offers the explicit park mode.
fn schema_has_park(schema: &Value) -> bool {
    fn has_park(root: &Value, mode: &Value) -> bool {
        let resolved = mode["$ref"]
            .as_str()
            .and_then(|reference| reference.strip_prefix('#'))
            .and_then(|pointer| root.pointer(pointer))
            .unwrap_or(mode);
        resolved["const"].as_str() == Some("park")
            || resolved["enum"]
                .as_array()
                .is_some_and(|values| values.iter().any(|value| value.as_str() == Some("park")))
    }

    has_park(schema, &schema["properties"]["mode"])
        || ["oneOf", "anyOf"].iter().any(|key| {
            schema[key].as_array().is_some_and(|branches| {
                branches
                    .iter()
                    .any(|branch| has_park(schema, &branch["properties"]["mode"]))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_complete_v4_lifecycle_evidence_turns_an_absent_tool_into_known_zero() {
        let start = json!({
            "kind":"acp_host_call_start", "version":4, "correlation":"auto",
            "callerAgentId":"root", "runtimeInstance":8, "run":{"instance":3,"sequence":1},
            "toolId":"anywork_run_code"
        });
        let mut terminal = start.clone();
        terminal["kind"] = json!("acp_host_call_terminal");
        terminal["outcome"] = json!("result");
        let mut result = start.clone();
        result["kind"] = json!("acp_host_call_result");
        result["isError"] = json!(false);
        result["data"] =
            json!({"reason":"conditionMet","status":"succeeded","hasOriginalResult":true});
        let incomplete = summarize(&[start.clone(), result.clone()]);
        assert_eq!(incomplete.calls.wait, None);
        assert_eq!(incomplete.calls.task, None);
        assert_eq!(incomplete.wait_strategy, None);
        let complete = summarize(&[terminal, result, start]);
        assert_eq!(complete.calls.run_code, Some(1));
        assert_eq!(complete.calls.wait, Some(0));
        assert_eq!(complete.calls.task, Some(0));
        assert_eq!(complete.wait_strategy, Some("auto_inline"));
    }

    #[test]
    fn lifecycle_reducer_keeps_unknown_and_deduplicates_terminal() {
        let records = vec![
            json!({"kind":"acp_host_call_start","version":4,"correlation":"opaque-1","origin":"root","instance":7,"toolId":"anywork_wait"}),
            json!({"kind":"acp_host_call_terminal","version":4,"correlation":"opaque-1","origin":"root","instance":7,"toolId":"anywork_wait","outcome":"cancelled"}),
            json!({"kind":"acp_host_call_terminal","version":4,"correlation":"opaque-1","origin":"root","instance":7,"toolId":"anywork_wait","outcome":"result"}),
        ];
        let summary = summarize(&records);
        assert_eq!(summary.started_count, Some(1));
        assert_eq!(summary.terminal_unique_count, Some(1));
        assert_eq!(summary.observation_deadlines, None);
    }

    #[test]
    fn v4_reason_not_empty_batch_is_not_timeout() {
        let records = vec![
            json!({"kind":"acp_host_call_result","version":4,"pid":7,"callerAgentId":"root","hostCallId":"h","toolId":"anywork_wait","arguments":{"mode":"park","until":"all","taskTargetCount":1,"runTargetCount":0,"hasCursor":false},"data":{"reason":"parked","eventCount":0,"settledTargetCount":0},"content":[],"isError":false}),
        ];
        let summary = summarize(&records);
        assert_eq!(summary.empty_waits, None);
        assert_eq!(summary.observation_deadlines, None);
        assert_eq!(summary.parked_count, Some(1));
    }

    #[test]
    fn v3_timed_out_is_counted_for_compatibility() {
        let records = vec![
            json!({"kind":"acp_host_call_result","version":3,"pid":7,"callerAgentId":"root","hostCallId":"h","toolId":"anywork_wait","arguments":{"hasCursor":false},"data":{"timedOut":true,"eventCount":0},"content":[],"isError":false}),
        ];
        let summary = summarize(&records);
        assert_eq!(summary.observation_deadlines, Some(1));
        assert_eq!(summary.empty_waits, None);
    }
}
#[test]
fn result_joins_lifecycle_and_does_not_double_count() {
    let base = serde_json::json!({
        "version": 4, "correlation": "opaque", "callerAgentId": "root",
        "origin": null, "runtimeInstance": 9, "run": null, "pid": 777,
        "toolId": "anywork_wait"
    });
    let mut start = base.clone();
    start["kind"] = serde_json::json!("acp_host_call_start");
    let mut terminal = base.clone();
    terminal["kind"] = serde_json::json!("acp_host_call_terminal");
    terminal["outcome"] = serde_json::json!("result");
    let mut result = base;
    result["kind"] = serde_json::json!("acp_host_call_result");
    result["arguments"] = serde_json::json!({"hasCursor": false});
    result["data"] = serde_json::json!({"reason":"idle","eventCount":0});
    result["content"] = serde_json::json!([]);
    result["isError"] = serde_json::json!(false);
    let summary = summarize(&[
        start.clone(),
        start,
        terminal.clone(),
        terminal,
        result.clone(),
        result,
    ]);
    assert_eq!(summary.calls.wait, Some(1));
    assert_eq!(summary.started_count, Some(1));
    assert_eq!(summary.terminal_unique_count, Some(1));
    assert_eq!(summary.empty_waits, Some(1));
}

#[test]
fn scope_filters_interleaved_callers_and_exact_run_without_pid_guessing() {
    let record = |caller: &str, run: Option<(u64, u64)>| {
        let mut value = serde_json::json!({
            "kind":"acp_host_call_start", "version":4, "correlation":format!("{caller}-{run:?}"),
            "callerAgentId":caller, "origin":null, "runtimeInstance":5,
            "run":null, "pid":99, "toolId":"anywork_wait"
        });
        if let Some((instance, sequence)) = run {
            value["run"] = serde_json::json!({"instance":instance,"sequence":sequence});
        }
        value
    };
    let records = vec![
        record("root", Some((3, 1))),
        record("child", Some((3, 1))),
        record("root", Some((3, 2))),
    ];
    let summary = summarize_for(
        &records,
        "root",
        Some(5),
        Some(TraceRun {
            instance: 3,
            sequence: 1,
        }),
    );
    assert_eq!(summary.started_count, Some(1));
    assert_eq!(summary.calls.wait, Some(1));
    let unknown = summarize_for(&records, "root", Some(5), None);
    assert_eq!(unknown.started_count, Some(2));

    let legacy_v3 = serde_json::json!({
        "kind":"acp_host_call_result", "version":3, "pid":99,
        "callerAgentId":"root", "hostCallId":"legacy",
        "toolId":"anywork_wait", "arguments":{"hasCursor":false},
        "data":{"timedOut":false,"eventCount":0}, "content":[], "isError":false
    });
    let fallback = summarize_for(&[legacy_v3], "root", None, None);
    assert_eq!(fallback.calls.wait, Some(1));
}
