//! Lua's narrow binding to the original Thread owner; no direct executor access.
use pl_agent_tool::{Tool, ToolDefinition};
use pl_core::{
    context::{ContextContent, OpaquePayload},
    thread::{TaskAccess, ToolOutcome},
    tool::{
        ToolOutput,
        opaque::{CallContext, ToolError, ToolFailureKind},
    },
};
use pl_model::completion::ToolSpec;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

pub use pl_tool_lua::{BindingKind, ExecInput};

/// Single-source binding kind classification shared between Lua execution and SDK projection.
fn binding_kind(spec: &ToolSpec) -> Option<BindingKind> {
    match spec {
        ToolSpec::Custom { .. } => Some(BindingKind::Text),
        ToolSpec::Function { name, .. } if crate::mcp::is_external_mcp_name(name) => {
            Some(BindingKind::McpJson)
        }
        ToolSpec::Function { .. } => Some(BindingKind::JsonValue),
        _ => None,
    }
}

/// Reads owner-assigned child identities from the details of a committed Lua result.
pub fn saved_nested_call_ids(
    details: Option<&serde_json::Value>,
) -> Result<Option<Vec<String>>, ToolError> {
    details
        .and_then(|details| details.get("nestedCallIds"))
        .map(|ids| serde_json::from_value(ids.clone()).map_err(ToolError::new))
        .transpose()
}

/// Recovers the original child identities only when Lua proved its output was redundant.
pub fn saved_forwarded_call_ids(details: Option<&serde_json::Value>) -> Vec<String> {
    if details.and_then(|details| details.get("forwardsNestedResults"))
        == Some(&serde_json::Value::Bool(true))
    {
        saved_nested_call_ids(details)
            .ok()
            .flatten()
            .unwrap_or_default()
    } else {
        Vec::new()
    }
}

#[derive(Debug)]
pub struct LuaTool {
    definition: ToolDefinition,
}
impl LuaTool {
    pub fn requests_background(input: &OpaquePayload) -> bool {
        input.format() == "application/json"
            && input.version() == 1
            && pl_agent_tool::typed::decode_json::<ExecInput>(input.content())
                .is_ok_and(|input| input.background)
    }

    pub fn new(sdk: &str) -> Self {
        Self {
            definition: pl_tool_lua::definition(sdk),
        }
    }
}

struct Binding {
    id: String,
    kind: BindingKind,
    parallel: bool,
}
struct Host {
    tasks: TaskAccess,
    bindings: BTreeMap<String, Binding>,
    cancellation: CancellationToken,
    resources: Arc<Mutex<HostResources>>,
    max_child_output_bytes: Arc<AtomicUsize>,
}

#[derive(Default)]
struct HostResources {
    content: Vec<ContextContent>,
    has_non_text: bool,
}

impl Host {
    fn retain_resources(&self, output: &ToolOutput) {
        let mut saved = self
            .resources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for part in output.content() {
            saved.has_non_text |= !matches!(part, ContextContent::Text { .. });
            if matches!(
                part,
                ContextContent::Resource { .. } | ContextContent::Media { .. }
            ) && !saved.content.contains(part)
            {
                saved.content.push(part.clone());
            }
        }
    }
}

impl pl_tool_lua::ToolHost for Host {
    fn bindings(&self) -> Vec<pl_tool_lua::Binding> {
        self.bindings
            .iter()
            .map(|(name, binding)| pl_tool_lua::Binding {
                name: name.clone(),
                parallel: binding.parallel,
                kind: binding.kind,
            })
            .collect()
    }
    async fn call(
        &self,
        name: String,
        arguments: String,
    ) -> Result<Option<serde_json::Value>, pl_tool_lua::CallFailure> {
        let binding = self.bindings.get(&name).ok_or("unknown program tool")?;
        let requested_child_chars = (name == "exec_command")
            .then(|| {
                serde_json::from_str::<serde_json::Value>(&arguments)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("maxOutputChars")
                            .and_then(serde_json::Value::as_u64)
                    })
            })
            .flatten();
        let arguments = match binding.kind {
            BindingKind::Text => OpaquePayload::text(arguments),
            BindingKind::JsonValue | BindingKind::McpJson => {
                OpaquePayload::new("application/json", 1, arguments).map_err(|e| e.to_string())?
            }
        };
        let completion = self
            .tasks
            .call_nested(binding.id.clone(), arguments, self.cancellation.clone())
            .await
            .map_err(|error| error.to_string())?;
        let observed = completion.output();
        if let Some(requested) = requested_child_chars {
            let approved = observed
                .and_then(ToolOutput::details)
                .and_then(|details| details.get("command"))
                .and_then(|command| command.get("effectiveBodyBytes"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(requested)
                .min(65_536) as usize;
            self.max_child_output_bytes
                .fetch_max(approved, Ordering::AcqRel);
        }
        let output = observed.and_then(ToolOutput::data).cloned();
        let message = match completion.outcome() {
            ToolOutcome::Succeeded => None,
            ToolOutcome::Failed(error) if error.kind() == ToolFailureKind::Operation => None,
            ToolOutcome::Failed(error) => Some(error.to_string()),
            outcome @ (ToolOutcome::Cancelled | ToolOutcome::Interrupted) => {
                let mut message = if matches!(outcome, ToolOutcome::Cancelled) {
                    String::from("tool execution cancelled")
                } else {
                    String::from("tool execution interrupted")
                };
                if let Some(cause) = completion.error() {
                    message.push_str(&format!(": {cause}"));
                }
                Some(message)
            }
        };
        let Some(mut message) = message else {
            if let Some(observed) = observed {
                self.retain_resources(observed);
            }
            return Ok(output);
        };
        if let Some(observed) = observed {
            append_invocation_diagnostic(&mut message, observed);
        }
        Err(pl_tool_lua::CallFailure { message, output })
    }
}

/// Authors can select explicit text blocks for failed invocations, without exposing unselected content.
fn append_invocation_diagnostic(message: &mut String, output: &ToolOutput) {
    let Some(selection) = output
        .details()
        .and_then(|details| details.get("invocationDiagnosticContent"))
        .and_then(serde_json::Value::as_array)
    else {
        return;
    };
    for index in selection {
        if let Some(index) = index.as_u64().and_then(|index| usize::try_from(index).ok())
            && let Some(ContextContent::Text { text }) = output.content().get(index)
        {
            message.push('\n');
            message.push_str(text);
        }
    }
}

fn compact_exec_command_text(raw: &str) -> Option<String> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
        match value {
            serde_json::Value::Object(ref map) => compact_exec_command_object(map),
            serde_json::Value::Array(ref items) => compact_exec_command_array(items),
            _ => None,
        }
    } else {
        None
    }
}

fn compact_exec_command_array(items: &[serde_json::Value]) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let mut has_exec = false;
    let mut sections = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        match item {
            serde_json::Value::Null => {
                sections.push(format!("=== [{}] null ===", idx + 1));
            }
            serde_json::Value::Object(map) => {
                let compact = compact_exec_command_object(map)?;
                has_exec = true;
                let (header, body) = compact
                    .split_once('\n')
                    .map_or((compact.as_str(), ""), |(h, b)| (h, b));
                if body.is_empty() {
                    sections.push(format!("=== [{}] {header} ===", idx + 1));
                } else {
                    sections.push(format!("=== [{}] {header} ===\n{body}", idx + 1));
                }
            }
            _ => return None,
        }
    }
    has_exec.then(|| sections.join("\n"))
}

fn compact_exec_command_object(map: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    const ALLOWED_KEYS: &[&str] = &[
        "taskId",
        "exitCode",
        "signal",
        "stdout",
        "stderr",
        "diagnostic",
        "captureStatus",
        "archiveStatus",
        "stdoutFile",
        "stderrFile",
        "stdoutWasTruncated",
        "stdoutOmittedBytes",
        "stdoutTextLossy",
        "stderrWasTruncated",
        "stderrOmittedBytes",
        "stderrTextLossy",
    ];
    if !map.keys().all(|key| ALLOWED_KEYS.contains(&key.as_str())) {
        return None;
    }
    let exit_code_num = match map.get("exitCode")? {
        serde_json::Value::Number(num) => Some(num.as_i64()?),
        serde_json::Value::Null => None,
        _ => return None,
    };
    let stdout = map.get("stdout")?.as_str()?;
    let stderr = map.get("stderr")?.as_str()?;
    let task_id = match map.get("taskId")? {
        serde_json::Value::String(id) => Some(id.as_str()),
        serde_json::Value::Null => None,
        _ => return None,
    };
    let signal = map.get("signal").and_then(serde_json::Value::as_i64);

    let mut out = String::new();
    match exit_code_num {
        Some(code) => out.push_str(&format!("exitCode: {code}")),
        None => out.push_str("exitCode: null"),
    }
    if let Some(sig) = signal {
        out.push_str(&format!(" signal: {sig}"));
    }
    if let Some(id) = task_id {
        out.push_str(&format!(" taskId: {id}"));
    }

    if !stdout.is_empty() && stderr.is_empty() {
        out.push('\n');
        out.push_str(stdout);
    } else {
        if !stdout.is_empty() {
            out.push_str("\nstdout:\n");
            out.push_str(stdout);
        }
        if !stderr.is_empty() {
            out.push_str("\nstderr:\n");
            out.push_str(stderr);
        }
    }

    let mut meta_lines = Vec::new();
    for (flag, omitted_key, file_key, lossy_key, label) in [
        (
            "stdoutWasTruncated",
            "stdoutOmittedBytes",
            "stdoutFile",
            "stdoutTextLossy",
            "stdout",
        ),
        (
            "stderrWasTruncated",
            "stderrOmittedBytes",
            "stderrFile",
            "stderrTextLossy",
            "stderr",
        ),
    ] {
        let truncated = map.get(flag) == Some(&serde_json::Value::Bool(true));
        let lossy = map.get(lossy_key) == Some(&serde_json::Value::Bool(true));
        if truncated || lossy {
            let mut parts = Vec::new();
            if truncated {
                if let Some(omitted) = map.get(omitted_key).and_then(serde_json::Value::as_u64) {
                    parts.push(format!("truncated(omittedBytes={omitted})"));
                } else {
                    parts.push("truncated".to_string());
                }
            }
            if lossy {
                parts.push("textLossy".to_string());
            }
            if let Some(file) = map.get(file_key).and_then(serde_json::Value::as_str) {
                parts.push(format!("file={file}"));
            }
            meta_lines.push(format!("{label}: {}", parts.join(", ")));
        }
    }
    for key in ["captureStatus", "archiveStatus"] {
        if let Some(value) = map.get(key).and_then(serde_json::Value::as_str) {
            meta_lines.push(format!("{key}: {value}"));
        }
    }
    if let Some(diag) = map.get("diagnostic").and_then(serde_json::Value::as_object) {
        let code = diag
            .get("code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let detail = diag
            .get("detail")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if detail.is_empty() {
            meta_lines.push(format!("diagnostic: {code}"));
        } else {
            meta_lines.push(format!("diagnostic: {code}: {detail}"));
        }
    }
    if !meta_lines.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&meta_lines.join("\n"));
    }
    Some(out)
}

fn selected_text(result: &pl_tool_lua::ExecOutput, task_id: &str) -> (String, bool) {
    let maximum = result.model_output_bytes;
    let mut text = if result.error.is_none() {
        compact_exec_command_text(&result.output).unwrap_or_else(|| result.output.clone())
    } else {
        result.output.clone()
    };
    if let Some(error) = &result.error {
        text.push_str(&format!("\nLua execution failed: {error}"));
    }
    if text.is_empty() {
        return (
            pl_output::bounded_text("Lua execution completed with no output.", maximum, 0).text,
            false,
        );
    }
    if text.len() <= maximum {
        return (text, false);
    }
    let status = if result.error.is_some() {
        "Lua execution failed; "
    } else {
        ""
    };
    let original_lines = text.lines().count();
    let notice = format!(
        "[{status}Output truncated; originalBytes={}; originalLines={original_lines}; tools.get_tool_task({{taskId={},resultCursor=0}})]\n",
        text.len(),
        serde_json::to_string(task_id).expect("task identity encodes as JSON")
    );
    // The original cannot be recovered if its identity or paging arguments are cut off.
    // A budget smaller than this control receipt leaves no room for a content preview.
    let mut selected = notice;
    let preview = pl_output::OutputExcerpt::from_parts(text.into_bytes(), Vec::new(), 0)
        .project(maximum.saturating_sub(selected.len()));
    selected.push_str(&preview.content);
    (selected, true)
}

impl Tool for LuaTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        if input.format() != "application/json" || input.version() != 1 {
            return Err(ToolError::new(std::io::Error::other(
                "Lua exec requires application/json@1 arguments",
            )));
        }
        let tasks = context
            .tasks
            .ok_or_else(|| ToolError::new(std::io::Error::other("missing Lua task scope")))?;
        let mut bindings = BTreeMap::new();
        for tool in tasks.nested_tools() {
            let spec: ToolSpec = serde_json::from_str(tool.declaration.declaration.content())
                .map_err(ToolError::new)?;
            let Some(kind) = binding_kind(&spec) else {
                continue;
            };
            bindings.insert(
                spec.name().to_owned(),
                Binding {
                    id: tool.declaration.tool_id,
                    kind,
                    parallel: tool.parallel,
                },
            );
        }
        let explicit_max_output_bytes = serde_json::from_str::<serde_json::Value>(input.content())
            .ok()
            .and_then(|value| value.get("maxOutputBytes").cloned())
            .is_some_and(|value| !value.is_null());
        let scope = context.cancellation.child_token();
        let resources = Arc::new(Mutex::new(HostResources::default()));
        let max_child_output_bytes = Arc::new(AtomicUsize::new(0));
        let result = pl_tool_lua::ExecTool::<Host>::new(self.definition.clone())
            .execute(
                input.content().to_owned(),
                pl_tool_lua::ExecContext {
                    host: Host {
                        tasks: tasks.clone(),
                        bindings,
                        cancellation: scope.clone(),
                        resources: resources.clone(),
                        max_child_output_bytes: max_child_output_bytes.clone(),
                    },
                    cancellation: scope.clone(),
                },
            )
            .await;
        scope.cancel();
        tasks.drain_nested().await.map_err(ToolError::new)?;
        let mut result = result.map_err(ToolError::new)?;
        if !explicit_max_output_bytes {
            let child_budget = max_child_output_bytes.load(Ordering::Acquire).min(65_536);
            if child_budget > result.model_output_bytes {
                result.model_output_bytes = child_budget;
            }
        }
        let (text, truncated) = selected_text(&result, tasks.current_task_id());
        let nested_call_ids = tasks.nested_call_ids();
        let resources = resources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut details = serde_json::json!({
            "nestedCallIds": nested_call_ids,
            "modelOutputBytes": result.model_output_bytes,
        });
        if result.error.is_none()
            && !resources.has_non_text
            && !truncated
            && result.forwarded_nested_count != 0
            && result.forwarded_nested_count == nested_call_ids.len()
        {
            details["forwardsNestedResults"] = serde_json::Value::Bool(true);
        }
        let selected_resources: Vec<_> = resources
            .content
            .iter()
            .filter(|part| match part {
                ContextContent::Resource { reference } => {
                    result.output.contains(reference.id()) && text.contains(reference.id())
                }
                ContextContent::Media { .. } => true,
                _ => false,
            })
            .cloned()
            .collect();
        let mut content = vec![ContextContent::Text { text: text.into() }];
        content.extend(selected_resources);
        let output = ToolOutput::from_data(
            serde_json::json!({"output": result.output, "error": result.error}),
            content,
        )
        .with_details(details);
        match result.error {
            Some(_) => Err(ToolError::new(std::io::Error::other(
                "Lua execution failed; original diagnostic retained in task result",
            ))
            .with_output(output)),
            None => Ok(output),
        }
    }
}

/// Projects the same authored schemas used for dispatch, in deterministic catalog order.
pub fn sdk(
    declarations: impl IntoIterator<Item = (String, OpaquePayload)>,
) -> Result<String, serde_json::Error> {
    let mut tools = BTreeMap::new();
    for (id, payload) in declarations {
        let spec: ToolSpec = serde_json::from_str(payload.content())?;
        let Some(kind) = binding_kind(&spec) else {
            continue;
        };
        let line = match (&spec, kind) {
            (
                ToolSpec::Function {
                    name,
                    description,
                    input_schema,
                    output_schema,
                    ..
                },
                BindingKind::JsonValue,
            ) => {
                let mut line = format!(
                    "tools[{name:?}](args) -- {description}\ninput: {}",
                    sdk_schema(input_schema)
                );
                if let Some(output) = output_schema {
                    line.push_str(&format!("\noutput: {}", sdk_schema(output)));
                }
                line
            }
            (
                ToolSpec::Function {
                    name,
                    description,
                    input_schema,
                    output_schema,
                    ..
                },
                BindingKind::McpJson,
            ) => {
                let mut line = format!(
                    "mcp.call({name:?}, json_text) -> json_text | nil -- {description}\ninput: {}",
                    sdk_schema(input_schema)
                );
                if let Some(output) = output_schema {
                    line.push_str(&format!("\noutput: {}", sdk_schema(output)));
                }
                line
            }
            (
                ToolSpec::Custom {
                    name,
                    description,
                    output_schema,
                    ..
                },
                BindingKind::Text,
            ) => {
                let mut line = format!("tools[{name:?}](text) -- {description}\ninput: Lua string");
                if let Some(output) = output_schema {
                    line.push_str(&format!("\noutput: {}", sdk_schema(output)));
                }
                line
            }
            _ => continue,
        };
        tools.insert(id, line);
    }
    Ok(tools.into_values().collect::<Vec<_>>().join("\n"))
}

// Embedded SDK declarations are model input too. Reuse the model's schema-position-aware
// projection; never recursively filter arbitrary JSON data or mutate authored declarations.
fn sdk_schema(schema: &serde_json::Value) -> String {
    let mut schema = schema.clone();
    pl_model::completion::tool_schema::project_schema_for_model(&mut schema);
    schema.to_string()
}

/// Pure declaration projection over the frozen visible set (including newly discovered tools).
pub fn project_catalog(declarations: &[pl_core::model::ModelToolDeclaration]) -> OpaquePayload {
    let sdk = sdk(declarations
        .iter()
        .map(|tool| (tool.tool_id.clone(), tool.declaration.clone())))
    .expect("host prepared valid tool specifications");
    let definition = pl_tool_lua::definition(&sdk);
    let spec = pl_model::completion::tool_definition_to_spec(
        &definition,
        pl_model::completion::ToolCallPolicy::DirectOnly,
    );
    pl_model::runtime::thread_tool_declaration(&spec).expect("host Lua declaration encodes")
}

#[cfg(test)]
mod tests {
    #[test]
    fn sdk_omits_nested_generator_metadata_but_keeps_named_properties_and_references() {
        let schema = serde_json::json!({
            "$schema":"https://json-schema.org/draft/2020-12/schema",
            "title":"GeneratedInput", "type":"object",
            "$defs":{"Item":{"type":"string","title":"ReferencedItem"},"Unused":{"type":"number"}},
            "properties":{
                "title":{"type":"string","description":"User supplied title"},
                "$schema":{"$ref":"#/$defs/Item"},
                "literal":{"const":{"title":"literal value","default":7}},
                "count":{"type":"integer","minimum":1,"default":3,"examples":[4]}
            },
            "required":["title"], "additionalProperties":false
        });
        let original = schema.to_string();
        let projected: serde_json::Value =
            serde_json::from_str(&super::sdk_schema(&schema)).unwrap();
        assert!(projected.get("title").is_none());
        assert!(projected.get("$schema").is_none());
        for key in ["type", "required", "additionalProperties"] {
            assert_eq!(projected[key], schema[key]);
        }
        assert_eq!(
            projected["properties"]["title"],
            schema["properties"]["title"]
        );
        assert_eq!(
            projected["properties"]["$schema"],
            schema["properties"]["$schema"]
        );
        assert_eq!(
            projected["properties"]["literal"],
            schema["properties"]["literal"]
        );
        assert_eq!(
            projected["properties"]["count"],
            serde_json::json!({"type":"integer","minimum":1})
        );
        assert_eq!(
            projected["$defs"],
            serde_json::json!({"Item":{"type":"string"}})
        );
        assert_eq!(schema.to_string(), original);
    }

    #[test]
    fn selected_output_including_diagnostics_respects_utf8_byte_budget() {
        for maximum in [256, 8192] {
            for error in [None, Some("错误".repeat(4096))] {
                let result = pl_tool_lua::ExecOutput {
                    output: "中间".repeat(8192),
                    model_output_bytes: maximum,
                    error,
                    forwarded_nested_count: 0,
                };
                let (text, truncated) = super::selected_text(&result, "task:budget-test");
                assert!(truncated);
                assert!(!text.is_empty());
                assert!(text.len() <= maximum);
                assert_eq!(result.output.len(), 49152);
            }
        }
    }

    #[test]
    fn truncated_output_keeps_complete_recovery_receipt_with_a_tiny_budget() {
        let task_id = format!(
            "task:model-call:36:{}:37:call_{}",
            "a".repeat(36),
            "b".repeat(32)
        );
        for (maximum, error) in [1, 8, 64, 128].into_iter().flat_map(|maximum| {
            [None, Some("EXPECTED_FAILURE".into())].map(|error| (maximum, error))
        }) {
            let result = pl_tool_lua::ExecOutput {
                output: "中文🧭".repeat(4096),
                model_output_bytes: maximum,
                error,
                forwarded_nested_count: 0,
            };
            let (text, truncated) = super::selected_text(&result, &task_id);
            assert!(truncated);
            assert!(
                text.contains(&format!("taskId=\"{task_id}\",resultCursor=0}})]\n")),
                "incomplete recovery receipt: {text}"
            );
            assert!(
                !text.contains("中文🧭"),
                "a tiny budget must not include an output preview"
            );
        }
    }

    #[test]
    fn selected_text_renders_compact_plain_text_for_exec_command_receipts() {
        let raw_ok = serde_json::json!({
            "taskId": "task:model-call:36:abc:nested:1",
            "exitCode": 0,
            "stdout": "line1\n\"quoted\"\nline3\n",
            "stderr": ""
        })
        .to_string();
        let ok_result = pl_tool_lua::ExecOutput {
            output: raw_ok,
            model_output_bytes: 32 * 1024,
            error: None,
            forwarded_nested_count: 0,
        };
        let (rendered_ok, truncated) = super::selected_text(&ok_result, "task:outer");
        assert!(!truncated);
        assert_eq!(
            rendered_ok,
            "exitCode: 0 taskId: task:model-call:36:abc:nested:1\nline1\n\"quoted\"\nline3\n"
        );

        let raw_err = serde_json::json!({
            "taskId": "task:model-call:36:abc:nested:2",
            "exitCode": 101,
            "stdout": "head\n",
            "stderr": "boom\n",
            "stdoutWasTruncated": true,
            "stdoutOmittedBytes": 1234,
            "stdoutFile": ".anywork/sessions/s1/temp/commands/k/stdout.log"
        })
        .to_string();
        let err_result = pl_tool_lua::ExecOutput {
            output: raw_err,
            model_output_bytes: 32 * 1024,
            error: None,
            forwarded_nested_count: 0,
        };
        let (rendered_err, truncated) = super::selected_text(&err_result, "task:outer");
        assert!(!truncated);
        assert!(rendered_err.contains("exitCode: 101 taskId: task:model-call:36:abc:nested:2"));
        assert!(rendered_err.contains("stdout:\nhead\n\nstderr:\nboom\n"));
        assert!(rendered_err.contains("stdout: truncated(omittedBytes=1234), file=.anywork/sessions/s1/temp/commands/k/stdout.log"));

        let custom_json = serde_json::json!({"exitCode": 0, "stdout": "hi", "stderr": "", "taskId": "t", "custom": true}).to_string();
        let custom_result = pl_tool_lua::ExecOutput {
            output: custom_json.clone(),
            model_output_bytes: 32 * 1024,
            error: None,
            forwarded_nested_count: 0,
        };
        assert_eq!(
            super::selected_text(&custom_result, "task:outer"),
            (custom_json, false)
        );
    }

    #[test]
    fn selected_text_renders_compact_plain_text_for_parallel_exec_command_arrays() {
        let arr = serde_json::json!([
            {
                "taskId": "task:nested:1",
                "exitCode": 0,
                "stdout": "alpha\n\"beta\"\n",
                "stderr": ""
            },
            serde_json::Value::Null,
            {
                "taskId": "task:nested:3",
                "exitCode": 2,
                "stdout": "",
                "stderr": "warn\n"
            }
        ])
        .to_string();
        let result = pl_tool_lua::ExecOutput {
            output: arr,
            model_output_bytes: 32 * 1024,
            error: None,
            forwarded_nested_count: 0,
        };
        let (rendered, truncated) = super::selected_text(&result, "task:outer");
        assert!(!truncated);
        assert_eq!(
            rendered,
            "=== [1] exitCode: 0 taskId: task:nested:1 ===\nalpha\n\"beta\"\n\n=== [2] null ===\n=== [3] exitCode: 2 taskId: task:nested:3 ===\nstderr:\nwarn\n"
        );
    }

    #[test]
    fn sdk_separates_native_custom_and_external_mcp_declarations() {
        use pl_agent_tool::ToolDefinition;
        use pl_model::completion::{ToolCallPolicy, tool_definition_to_spec};

        let make_payload = |def: ToolDefinition| {
            let spec = tool_definition_to_spec(&def, ToolCallPolicy::DirectOnly);
            pl_model::runtime::thread_tool_declaration(&spec).unwrap()
        };
        let mcp_def = ToolDefinition::json(
            "mcp__srv__query_hash",
            "Query remote items",
            serde_json::json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "$defs": {"Filter": {"type": "string", "title": "FilterItem"}},
                "type": "object",
                "properties": {"filter": {"$ref": "#/$defs/Filter"}},
                "additionalProperties": false
            }),
        )
        .unwrap()
        .with_output_schema(
            serde_json::json!({"type": "object", "properties": {"count": {"type": "integer"}}}),
        )
        .unwrap();
        let mcp_res_def = ToolDefinition::json(
            "list_mcp_resources",
            "Builtin MCP resource facade",
            serde_json::json!({"type": "object"}),
        )
        .unwrap();
        let patch_def =
            ToolDefinition::grammar("apply_patch", "Patch files", "lark", "start: /.*/").unwrap();

        let text = super::sdk([
            ("mcp.binding".into(), make_payload(mcp_def)),
            ("builtin.mcp_res".into(), make_payload(mcp_res_def)),
            ("builtin.patch".into(), make_payload(patch_def)),
        ])
        .unwrap();

        assert!(text.contains(r#"mcp.call("mcp__srv__query_hash", json_text) -> json_text | nil -- Query remote items"#));
        assert!(!text.contains(r#"tools["mcp__srv__query_hash"]"#));
        assert!(text.contains(r#"tools["list_mcp_resources"](args)"#));
        assert!(!text.contains(r#"mcp.call("list_mcp_resources""#));
        assert!(text.contains(r#"tools["apply_patch"](text) -- Patch files"#));
        assert!(text.contains(r#""$ref":"#));
        assert!(text.contains(r#""output:"#) || text.contains("output: {\"properties\""));
    }
}
