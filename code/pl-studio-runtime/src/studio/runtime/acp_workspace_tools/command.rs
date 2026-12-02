//! ACP command and pipe operations over the session's original process manager.
use any_agent::{
    context::OpaquePayload,
    thread::ThreadError,
    tool::{ToolOutput, opaque::ToolError},
};
use anyhow::Context as _;
use pl_agent_tool::{InputFormat, Tool, ToolDefinition};
use pl_tool::{
    command::{ProcessControl, ProcessError, ProcessErrorCode},
    invocation::{CommandTask, WorkspaceInvocation},
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    thread_assembler::host_workspace_tools::CommandProcesses,
    tool_json::{JsonToolInput, json_output},
};

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum PipeInput {
    Write {
        /// The original command PID, equal to the task ID from an accepted command.
        pid: String,
        /// UTF-8 bytes to write to stdin.
        data: String,
    },
    Close {
        /// The original command PID, equal to the task ID from an accepted command.
        pid: String,
    },
}

pub(super) fn definition(command: &ToolDefinition) -> anyhow::Result<ToolDefinition> {
    let InputFormat::JsonSchema(schema) = command.input() else {
        anyhow::bail!("the ACP command capability requires a JSON input schema");
    };
    let mut properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .context("command start input properties")?;
    let pipe = pl_agent_tool::typed::input_schema_for::<PipeInput>();
    let operations = pipe["oneOf"].as_array().context("pipe operation schemas")?;
    let mut actions = Vec::with_capacity(operations.len());
    for operation in operations {
        let fields = operation["properties"]
            .as_object()
            .context("pipe operation properties")?;
        actions.push(
            fields["action"]["const"]
                .as_str()
                .context("pipe operation action")?,
        );
        for (name, field) in fields.iter().filter(|(name, _)| *name != "action") {
            properties.insert(name.clone(), field.clone());
        }
    }
    properties.insert("action".into(), json!({"type": "string", "enum": actions}));
    // ACP peers can import a flat object without supporting JSON Schema unions.
    // Execution dispatches to the original closed start or pipe decoder.
    Ok(ToolDefinition::json(
        command.name(),
        "Run a managed shell command in the workspace with {command, ...}. The taskId of a pending start is its PID. With interactive=true, use {action: \"write\", pid, data} to write UTF-8 to stdin or {action: \"close\", pid} to send EOF. The operations use the original command and never restart it. Use anywork_wait and anywork_get_tool_task for the original result, and anywork_cancel_tool_task to request cancellation.",
        json!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
        }),
    )?)
}

pub(super) struct Exec<T> {
    pub(super) author: T,
    pub(super) processes: CommandProcesses,
}

fn check_pipe_target(task: &CommandTask) -> Result<(), ToolError> {
    if task.tool_id != pl_tool::exec::TOOL_EXEC {
        return Err(ToolError::new(ThreadError::TaskAccessDenied));
    }
    if task.cancel_requested || task.status.is_terminal() {
        return Err(pipe_target_stopped(task));
    }
    Ok(())
}

fn pipe_target_stopped(task: &CommandTask) -> ToolError {
    ToolError::new(ProcessError::new(
        ProcessErrorCode::NotAvailable,
        format!(
            "stdin is unavailable for command {} (status: {:?}, cancellation requested: {})",
            task.task_id, task.status, task.cancel_requested,
        ),
    ))
}

impl<T> Tool for Exec<T>
where
    T: Tool<
            Input = OpaquePayload,
            Context = WorkspaceInvocation,
            Output = ToolOutput,
            Error = ToolError,
        >,
{
    type Input = OpaquePayload;
    type Context = WorkspaceInvocation;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        self.author.definition()
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: WorkspaceInvocation,
    ) -> Result<ToolOutput, ToolError> {
        let json = JsonToolInput::new(&input)?;
        let fields: serde_json::Map<String, serde_json::Value> = json.decode()?;
        if !fields.contains_key("action") {
            return self.author.execute(input, context).await;
        }
        let operation: PipeInput = json.decode()?;
        let pid = match &operation {
            PipeInput::Write { pid, .. } | PipeInput::Close { pid } => pid,
        };
        let tasks = context
            .tasks
            .as_ref()
            .ok_or_else(|| ToolError::new(ThreadError::TaskAccessDenied))?;
        tasks.validate_execution().await?;
        if tasks.current_receipt().as_deref() == Some(pid.as_str()) {
            return Err(ToolError::new(ThreadError::TaskSelfWait));
        }
        check_pipe_target(&tasks.get(pid)?)?;
        let processes = self.processes.as_ref();
        // An ACP start receipt can arrive before the original process owns its stdin pipe.
        tokio::select! {
            biased;
            () = context.cancellation.cancelled() => {
                return Err(ToolError::new(ThreadError::Cancelled));
            }
            stopped = tasks.wait_until_unavailable(pid) => {
                return Err(pipe_target_stopped(&stopped?));
            }
            registration = processes.wait_for_registration(pid) => registration.map_err(ToolError::new)?,
        }
        tasks.validate_execution().await?;
        check_pipe_target(&tasks.get(pid)?)?;
        match operation {
            PipeInput::Write { pid, data } => {
                let receipt = processes
                    .write(&pid, 0, data.as_bytes(), None, context.cancellation)
                    .await
                    .map_err(ToolError::new)?;
                json_output(&receipt)
            }
            PipeInput::Close { pid } => {
                let receipt = ProcessControl::close(processes, &pid, 0, None, context.cancellation)
                    .await
                    .map_err(ToolError::new)?;
                json_output(&receipt)
            }
        }
    }

    async fn close(&self) -> Result<(), ToolError> {
        self.author.close().await
    }
}
