//! Lua's narrow binding to the original Thread owner; no direct executor access.
mod process;
mod progress;

use any_agent::{
    binding::{BindingError, ToolCallPolicy, prepare_registration},
    context::{ContextContent, OpaquePayload, ResourceAccess},
    control::ProgramTiming,
    model::{ModelToolDeclaration, ToolPresentationContract},
    thread::{TaskAccess, ThreadError, ToolOutcome},
    tool::{
        ToolOutput,
        opaque::{CallContext, ExecutionMode, Registration, ToolError, ToolFailureKind},
    },
};
use pl_agent_tool::{InputFormat, Tool, ToolDefinition};
use pl_tool_lua::{ProcessCall, ProcessError, ProcessOutput, ResultProjection};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub use pl_tool_lua::{BindingKind, ExecInput, TOOL_RUN_CODE, ValidatedRunCodeInput};

pub const PRESENTATION_CONTRACT: &str = "builtin.run_code@3";

/// The same binding classification drives execution and discovery guidance.
fn binding_kind(definition: &ToolDefinition) -> BindingKind {
    match definition.input() {
        InputFormat::JsonSchema(_) if crate::mcp::is_external_mcp_name(definition.name()) => {
            BindingKind::McpJson
        }
        InputFormat::JsonSchema(_) => BindingKind::JsonValue,
        InputFormat::Text | InputFormat::Grammar { .. } => BindingKind::Text,
    }
}

fn result_projection(declaration: &ModelToolDeclaration) -> ResultProjection {
    let contract = declaration
        .presentation_contract
        .as_ref()
        .map(ToolPresentationContract::as_str);
    match (declaration.tool_id.as_str(), contract) {
        ("list_agents", Some("builtin.list_agents@1")) => ResultProjection::ListAgents,
        ("wait_agent", Some("builtin.wait_agent@1")) => ResultProjection::WaitAgent,
        ("spawn_agent", Some("builtin.spawn_agent@1")) => ResultProjection::SpawnAgent,
        ("close_agent", Some("builtin.close_agent@1")) => ResultProjection::CloseAgent,
        ("lsp_status", Some("builtin.lsp_status@1")) => ResultProjection::LspStatus,
        ("lsp_query", Some("builtin.lsp_query@1")) => ResultProjection::LspQuery,
        ("show_files", Some(crate::file_display::FILE_DISPLAY_PRESENTATION)) => {
            ResultProjection::ShowFiles
        }
        ("web_search", Some("builtin.web_search@1")) => ResultProjection::WebSearch,
        ("skill_view", Some(crate::skill::SKILL_VIEW_PRESENTATION)) => ResultProjection::SkillView,
        _ => ResultProjection::Preserve,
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
    processes: Option<process::ProcessBackend>,
}
impl LuaTool {
    /// Pure pre-registration validation for the Thread Owner.
    pub fn validate_input(input: &OpaquePayload) -> Result<ProgramTiming, ToolError> {
        let validated = validated_input(input)?;
        Ok(ProgramTiming {
            wake_interval: validated.wake_interval(),
            timeout: validated.timeout(),
        })
    }

    pub fn new() -> Self {
        Self {
            definition: pl_tool_lua::run_code_definition(),
            processes: None,
        }
    }

    pub fn description_for_entry(discover_tool: &str, task_tool: &str) -> String {
        pl_tool_lua::run_code_description_for_entry(discover_tool, task_tool)
    }

    /// Prepares the framework control from this Lua author and its frozen process capability.
    pub fn registration(self) -> Result<Registration, BindingError> {
        let prepared =
            prepare_registration(TOOL_RUN_CODE, self.definition(), ToolCallPolicy::DirectOnly)?;
        Ok(any_agent::control::register_run_code(
            prepared
                .attach(pl_agent_tool::ToolHandle::new(self))
                .with_presentation_contract(ToolPresentationContract::new(PRESENTATION_CONTRACT)),
            Self::validate_input,
        )?)
    }

    /// Shares the same physical process manager and domain routes as this Thread's exec author.
    pub fn with_processes(
        mut self,
        processes: Arc<
            crate::command::CommandProcessManager<crate::command::ExecutorCommandBackend>,
        >,
        domains: Arc<crate::execution_domain::ThreadExecutionDomains>,
        resources: ResourceAccess,
    ) -> Self {
        self.processes = Some(process::ProcessBackend::new(processes, domains, resources));
        self
    }
}

impl Default for LuaTool {
    fn default() -> Self {
        Self::new()
    }
}

struct Binding {
    id: String,
    kind: BindingKind,
    projection: ResultProjection,
    parallel: bool,
    execution: ExecutionMode,
}
struct Host {
    tasks: TaskAccess,
    bindings: BTreeMap<String, Binding>,
    cancellation: CancellationToken,
    resources: Arc<Mutex<HostResources>>,
    processes: Option<process::ProcessBackend>,
    preview: watch::Sender<Arc<str>>,
}

#[derive(Default)]
struct HostResources {
    content: Vec<ContextContent>,
    has_non_text: bool,
    has_spawned_process: bool,
}

impl Host {
    fn retain_resources<'a>(&self, content: impl IntoIterator<Item = &'a ContextContent>) {
        let mut saved = self
            .resources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for part in content {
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
    fn result_projection(&self, name: &str) -> ResultProjection {
        self.bindings
            .get(name)
            .map_or(ResultProjection::Preserve, |binding| binding.projection)
    }

    fn output_preview(&self) -> Option<watch::Sender<Arc<str>>> {
        Some(self.preview.clone())
    }

    async fn call(
        &self,
        name: String,
        arguments: String,
    ) -> Result<Option<serde_json::Value>, pl_tool_lua::CallFailure> {
        let binding = self.bindings.get(&name).ok_or("unknown program tool")?;
        let arguments = match binding.kind {
            BindingKind::Text => OpaquePayload::text(arguments),
            BindingKind::JsonValue | BindingKind::McpJson => {
                OpaquePayload::new("application/json", 1, arguments).map_err(|e| e.to_string())?
            }
        };
        match binding.execution {
            ExecutionMode::Spawned => {
                let receipt = self
                    .tasks
                    .spawn_nested(binding.id.clone(), arguments)
                    .await
                    .map_err(thread_failure)?;
                self.resources
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .has_spawned_process = true;
                return Ok(Some(serde_json::Value::String(receipt.id)));
            }
            ExecutionMode::Awaited => {}
            ExecutionMode::Inline => {
                return Err("inline controls are unavailable in Lua".into());
            }
        }
        let completion = self
            .tasks
            .call_nested(binding.id.clone(), arguments, self.cancellation.clone())
            .await
            .map_err(thread_failure)?;
        let observed = completion.output();
        let output = observed.and_then(ToolOutput::data).cloned();
        let diagnostic = match completion.outcome() {
            ToolOutcome::Succeeded => None,
            ToolOutcome::Failed(error) if error.kind() == ToolFailureKind::Operation => None,
            ToolOutcome::Failed(error) => Some((error.control_error_code(), error.to_string())),
            outcome @ (ToolOutcome::Cancelled
            | ToolOutcome::TimedOut
            | ToolOutcome::Interrupted) => {
                let (code, message) = match outcome {
                    ToolOutcome::Cancelled => ("cancelled", "tool execution cancelled"),
                    ToolOutcome::TimedOut => ("timed_out", "tool execution timed out"),
                    ToolOutcome::Interrupted => ("interrupted", "tool execution interrupted"),
                    _ => unreachable!("match limits the outcome to cancellation or interruption"),
                };
                let mut message = message.to_owned();
                if let Some(cause) = completion.error() {
                    message.push_str(&format!(": {cause}"));
                }
                Some((code, message))
            }
        };
        let Some((code, mut message)) = diagnostic else {
            if let Some(observed) = observed {
                self.retain_resources(observed.content());
            }
            return Ok(output);
        };
        if let Some(observed) = observed {
            append_invocation_diagnostic(&mut message, observed);
        }
        Err(pl_tool_lua::CallFailure {
            message,
            code: Some(code),
            output,
        })
    }

    async fn process(&self, call: ProcessCall) -> Result<ProcessOutput<'_>, ProcessError> {
        let backend = self.processes.as_ref().ok_or_else(|| {
            ProcessError::new("not_available", "managed processes are unavailable")
        })?;
        backend.execute(self, call).await
    }
}

fn thread_failure(error: ThreadError) -> pl_tool_lua::CallFailure {
    pl_tool_lua::CallFailure {
        message: error.to_string(),
        code: Some(error.control_error_code()),
        output: None,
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

fn selected_text(result: &pl_tool_lua::ExecOutput, task_id: &str) -> (String, bool) {
    let maximum = result.model_output_bytes;
    let mut text = result.output.clone();
    if let Some(error) = &result.error {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(error);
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
        "[{status}Output truncated; originalBytes={}; originalLines={original_lines}; use task with op=read, id={}, cursor=0]\n",
        text.len(),
        serde_json::to_string(task_id).expect("task identity encodes as JSON")
    );
    // The completion event carries the task ID even when the preview has room only for output.
    let mut selected = if notice.len() <= maximum {
        notice
    } else {
        String::new()
    };
    let preview = pl_output::OutputExcerpt::from_parts(text.into_bytes(), Vec::new(), 0)
        .project(maximum.saturating_sub(selected.len()));
    selected.push_str(&preview.content);
    (selected, true)
}

fn validated_input(input: &OpaquePayload) -> Result<ValidatedRunCodeInput, ToolError> {
    if input.format() != "text/plain" || input.version() != 1 {
        let error = pl_agent_tool::typed::ArgumentError::UnsupportedPayload {
            format: input.format().into(),
            version: input.version(),
        };
        return Err(ToolError::new(
            <serde_json::Error as serde::de::Error>::custom(format_args!(
                "{error}; 0 child operations started."
            )),
        ));
    }
    ValidatedRunCodeInput::parse_source(input.content())
        .map_err(|error| ToolError::new(<serde_json::Error as serde::de::Error>::custom(error)))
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
        let input = validated_input(&input)?;
        let tasks = context
            .tasks
            .ok_or_else(|| ToolError::new(std::io::Error::other("missing Lua task scope")))?;
        let mut bindings = BTreeMap::new();
        for tool in tasks.nested_tools() {
            let definition = &tool.declaration.definition;
            let projection = result_projection(&tool.declaration);
            bindings.insert(
                definition.name().to_owned(),
                Binding {
                    id: tool.declaration.tool_id,
                    kind: binding_kind(definition),
                    projection,
                    parallel: tool.parallel,
                    execution: tool.execution,
                },
            );
        }
        let scope = context.cancellation.child_token();
        let resources = Arc::new(Mutex::new(HostResources::default()));
        let (preview, previews) = watch::channel(Arc::from(""));
        let program = pl_tool_lua::execute_admitted(
            input,
            Host {
                tasks: tasks.clone(),
                bindings,
                cancellation: scope.clone(),
                resources: resources.clone(),
                processes: self.processes.clone(),
                preview,
            },
            scope.clone(),
        );
        let result = progress::drive(program, previews, &tasks).await;
        scope.cancel();
        tasks.drain_nested().await.map_err(ToolError::new)?;
        let result = result.map_err(ToolError::new)?;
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
            && !resources.has_spawned_process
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

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn discovered_call_form_round_trips_a_native_tool_name() {
        use super::{BindingKind, ExecInput, ToolDefinition};
        use any_agent::control::discover_tools::call_form;
        use pl_tool_lua::{Binding, CallFailure, ToolHost};
        use serde_json::{Value, json};

        let name = "搜索 \"a\\b\"\n\u{0}12";

        struct EchoName(String);
        impl ToolHost for EchoName {
            fn bindings(&self) -> Vec<Binding> {
                vec![Binding {
                    name: self.0.clone(),
                    kind: BindingKind::Text,
                    parallel: false,
                }]
            }

            async fn call(&self, name: String, _: String) -> Result<Option<Value>, CallFailure> {
                Ok(Some(json!(name)))
            }
        }

        let definition = ToolDefinition::text(name, "Echo tool name").unwrap();
        let input: ExecInput = serde_json::from_value(json!({
            "code": format!("local text = 'probe'; return {}", call_form(&definition)),
        }))
        .unwrap();
        let result = pl_tool_lua::execute(input, EchoName(name.to_owned()), Default::default())
            .await
            .unwrap();
        assert_eq!(result.error, None);
        assert_eq!(result.output, name);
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
    fn program_admission_uses_text_not_a_json_envelope() {
        use any_agent::context::OpaquePayload;
        use std::time::Duration;

        let source = OpaquePayload::text("--! wake_ms=-1\n--! timeout_ms=70\nreturn 1");
        let timing = super::LuaTool::validate_input(&source).unwrap();
        assert_eq!(timing.wake_interval, None);
        assert_eq!(timing.timeout, Some(Duration::from_millis(70)));
        let old = OpaquePayload::new("application/json", 1, r#"{"code":"return 1"}"#).unwrap();
        assert!(super::LuaTool::validate_input(&old).is_err());
    }

    #[test]
    fn registered_program_has_the_spawned_control_and_versioned_presentation() {
        use any_agent::tool::opaque::{ExecutionMode, ToolExposure};

        let registration = super::LuaTool::new().registration().unwrap();
        assert_eq!(registration.tool_id(), "run_code");
        assert_eq!(registration.exposure(), ToolExposure::Control);
        assert_eq!(registration.execution_mode(), ExecutionMode::Spawned);
        assert_eq!(
            registration.declaration().presentation_contract.as_ref(),
            Some(&any_agent::model::ToolPresentationContract::new(
                "builtin.run_code@3"
            )),
        );
    }

    #[test]
    fn truncated_output_includes_complete_task_recovery_notice_when_it_fits() {
        let task_id = "task:model-call:36:3c170a19-9bba-4ed1-923f-d8c70588b052:37:call_e5cb";
        for error in [None, Some("EXPECTED_FAILURE".into())] {
            let mut result = pl_tool_lua::ExecOutput {
                output: "中文🧭".repeat(4096),
                model_output_bytes: 256,
                error,
                forwarded_nested_count: 0,
            };
            let (text, truncated) = super::selected_text(&result, task_id);
            assert!(truncated);
            assert!(text.len() <= 256);
            assert!(text.contains(&format!(
                r#"use task with op=read, id="{task_id}", cursor=0"#
            )));

            for budget in [1, 8, 64, 128] {
                result.model_output_bytes = budget;
                let (text, truncated) = super::selected_text(&result, task_id);
                assert!(truncated);
                assert!(text.len() <= budget);
                assert!(!text.contains("use task"));
            }
        }
    }

    #[test]
    fn selected_output_preserves_process_json_and_parallel_result_order() {
        use serde_json::json;

        let exited = json!({
            "pid": "task:p1", "domain": "workspace", "status": "exited",
            "elapsedMs": 12, "cancelRequested": false, "code": 7, "signal": null,
            "stdout": "first\n\"quoted\"", "stderr": "boom\n",
            "stdoutTruncated": false, "stderrTruncated": true, "stderrRef": "capture:stderr",
        });
        let timed_out = json!({
            "pid": "task:p2", "domain": "host", "status": "running", "timedOut": true,
        });
        let batch = json!([timed_out, null, exited]);
        for value in [exited, batch] {
            let raw = value.to_string();
            let result = pl_tool_lua::ExecOutput {
                output: raw.clone(),
                model_output_bytes: 32 * 1024,
                error: None,
                forwarded_nested_count: 0,
            };
            assert_eq!(super::selected_text(&result, "task:outer"), (raw, false));
        }
    }
}
