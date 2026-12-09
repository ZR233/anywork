//! Captures the product's existing Host MCP evidence trace.
//!
//! The runtime already emits an opt-in, allowlisted trace for every Host MCP
//! call (`pl_studio_runtime::acp_host_call_evidence`) and for the served tool
//! catalog (`pl_studio_runtime::acp_host_catalog_evidence`). The harness reads
//! that trace instead of inventing a second fact source: it gives the grouped
//! host call counts, the empty waits, the observation deadlines and the cursor
//! acknowledgements for a real backend, and the served schemas that decide
//! which protocol the backend actually speaks.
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
/// opaque correlation; legacy V3/V4 result records remain valid inputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedCall {
    pub correlation: Option<String>,
    pub origin: Option<String>,
    pub instance: Option<u64>,
    pub tool: String,
    pub started: bool,
    pub terminal: Option<String>,
}

#[derive(Debug, Default)]
struct Reducer {
    calls: Vec<NormalizedCall>,
    summary: TraceSummary,
}

impl Reducer {
    fn push(&mut self, record: &Value) {
        match record["kind"].as_str() {
            Some("acp_host_call_start") => {
                let Some(correlation) = record["correlation"].as_str() else {
                    return;
                };
                self.calls.push(NormalizedCall {
                    correlation: Some(correlation.to_owned()),
                    origin: record["origin"].as_str().map(str::to_owned),
                    instance: record["instance"].as_u64(),
                    tool: normalize_tool(record["toolId"].as_str().unwrap_or_default()).to_owned(),
                    started: true,
                    terminal: None,
                });
            }
            Some("acp_host_call_terminal") => {
                let Some(correlation) = record["correlation"].as_str() else {
                    return;
                };
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|call| call.correlation.as_deref() == Some(correlation))
                {
                    // A duplicate terminal is not a second call and cannot replace
                    // the first terminal fact.
                    if call.terminal.is_none() {
                        call.terminal = record["outcome"].as_str().map(str::to_owned);
                    }
                } else {
                    self.calls.push(NormalizedCall {
                        correlation: Some(correlation.to_owned()),
                        origin: record["origin"].as_str().map(str::to_owned),
                        instance: record["instance"].as_u64(),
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
        self.calls.push(NormalizedCall {
            correlation: None,
            origin: record["callerAgentId"].as_str().map(str::to_owned),
            instance: record["pid"].as_u64(),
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
        match tool.as_str() {
            "run_code" => {
                self.summary.calls.run_code = Some(self.summary.calls.run_code.unwrap_or(0) + 1);
                if arguments["hasClientRequestId"].as_bool().is_some_and(|v| v) {
                    self.summary.run_code_with_request_id =
                        Some(self.summary.run_code_with_request_id.unwrap_or(0) + 1);
                } else if arguments.get("hasClientRequestId").is_some() {
                    self.summary.run_code_with_request_id.get_or_insert(0);
                }
            }
            "wait" => {
                self.summary.calls.wait = Some(self.summary.calls.wait.unwrap_or(0) + 1);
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
            "task" => self.summary.calls.task = Some(self.summary.calls.task.unwrap_or(0) + 1),
            "discover_tools" => {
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
        if self.summary.calls.is_empty() && legacy == 0 && started > 0 {
            self.summary.calls.run_code = None;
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
