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

/// Reads the grouped facts out of the captured records.
pub fn summarize(records: &[Value]) -> TraceSummary {
    let mut summary = TraceSummary {
        calls: HostMcpCalls::default(),
        ..TraceSummary::default()
    };
    let mut call_records = 0u64;
    let mut empty_waits = 0u64;
    let mut deadlines = 0u64;
    let mut waits_with_cursor = 0u64;
    let mut run_code_with_request_id = 0u64;
    let mut empty_waits_known = false;
    let mut deadlines_known = false;
    let mut cursor_known = false;
    let mut request_id_known = false;
    for record in records {
        match record["kind"].as_str() {
            Some("acp_host_call_result") => {
                summary.version = record["version"].as_u64().map(|value| value as u32);
                call_records += 1;
                let tool = normalize_tool(record["toolId"].as_str().unwrap_or_default());
                let arguments = &record["arguments"];
                let data = record.get("data");
                match tool {
                    "run_code" => {
                        summary.calls.run_code = Some(summary.calls.run_code.unwrap_or(0) + 1);
                        if let Some(has_id) = arguments["hasClientRequestId"].as_bool() {
                            request_id_known = true;
                            if has_id {
                                run_code_with_request_id += 1;
                            }
                        }
                    }
                    "wait" => {
                        summary.calls.wait = Some(summary.calls.wait.unwrap_or(0) + 1);
                        if let Some(has_cursor) = arguments["hasCursor"].as_bool() {
                            cursor_known = true;
                            if has_cursor {
                                waits_with_cursor += 1;
                            }
                        }
                        if let Some(events) = data.and_then(|data| data["eventCount"].as_u64()) {
                            empty_waits_known = true;
                            if events == 0 {
                                empty_waits += 1;
                            }
                        }
                        if let Some(timed_out) = data.and_then(|data| data["timedOut"].as_bool()) {
                            deadlines_known = true;
                            if timed_out {
                                deadlines += 1;
                            }
                        }
                    }
                    "task" => {
                        summary.calls.task = Some(summary.calls.task.unwrap_or(0) + 1);
                    }
                    "discover_tools" => {
                        summary.calls.discover = Some(summary.calls.discover.unwrap_or(0) + 1);
                    }
                    _ => {}
                }
            }
            Some("acp_host_catalog") => {
                summary.capabilities = Some(catalog_capabilities(record));
            }
            _ => {}
        }
    }
    if call_records > 0 {
        // The trace records every Host MCP call, so a missing tool means zero calls.
        summary.calls.run_code = Some(summary.calls.run_code.unwrap_or(0));
        summary.calls.wait = Some(summary.calls.wait.unwrap_or(0));
        summary.calls.task = Some(summary.calls.task.unwrap_or(0));
        summary.calls.discover = Some(summary.calls.discover.unwrap_or(0));
    }
    summary.empty_waits = empty_waits_known.then_some(empty_waits);
    summary.observation_deadlines = deadlines_known.then_some(deadlines);
    summary.waits_with_cursor = cursor_known.then_some(waits_with_cursor);
    summary.run_code_with_request_id = request_id_known.then_some(run_code_with_request_id);
    summary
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
