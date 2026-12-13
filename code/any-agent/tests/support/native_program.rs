use any_agent::context::OpaquePayload;
use any_agent::control::{ProgramTiming, register_run_code};
use any_agent::thread::{ThreadError, ToolOutcome};
use any_agent::tool::ToolOutput;
use any_agent::tool::opaque::{CallContext, Registration, RuntimeTool, ToolError};
use any_agent::{Agent, AgentBuilder, ModelTarget, Tool, ToolDefinition};
use serde_json::Value;
use std::sync::LazyLock;

/// A deterministic Program author that invokes one registered business tool.
/// Its JSON is a fixture input, independent of the Lua host's language and schema.
#[derive(Debug)]
pub struct CallTool;

impl Tool for CallTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        definition()
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let input: Value = serde_json::from_str(input.content()).map_err(ToolError::new)?;
        let tool = input["tool"]
            .as_str()
            .ok_or_else(|| ToolError::new(std::io::Error::other("expected fixture tool name")))?;
        let arguments = match input["arguments"].as_str() {
            Some(text) => OpaquePayload::text(text.to_owned()),
            None => OpaquePayload::new("application/json", 1, input["arguments"].to_string())
                .map_err(ToolError::new)?,
        };
        let access = context.tasks.expect("Program task access");
        if input["spawn"] == true {
            let receipt = access
                .spawn_nested(tool.into(), arguments)
                .await
                .map_err(ToolError::new)?;
            return Ok(ToolOutput::json(serde_json::to_value(receipt).unwrap()));
        }
        let result = access
            .call_nested(tool.to_owned(), arguments, context.cancellation)
            .await
            .map_err(ToolError::new)?;
        match result.outcome() {
            ToolOutcome::Succeeded => Ok(result.output().expect("successful tool output").clone()),
            ToolOutcome::Failed(error) => {
                Err(ToolError::new(std::io::Error::other(error.to_string())))
            }
            _ => Err(ToolError::new(ThreadError::TaskInterrupted)),
        }
    }
}

pub fn definition() -> &'static ToolDefinition {
    static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
        ToolDefinition::json(
            "run_code",
            "Invoke one deterministic fixture tool",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "tool": {"type": "string"},
                    "arguments": {},
                    "spawn": {"type": "boolean"}
                },
                "required": ["tool", "arguments"]
            }),
        )
        .expect("valid fixture definition")
    });
    &DEFINITION
}

pub fn program(
    tool: impl Tool<
        Input = OpaquePayload,
        Context = CallContext,
        Output = ToolOutput,
        Error = ToolError,
    >,
) -> Registration {
    let prepared = Registration::prepare("run_code".into(), definition().clone(), false).unwrap();
    register_run_code(prepared.attach(RuntimeTool::new(tool)), |_| {
        Ok(ProgramTiming {
            wake: Default::default(),
            timeout: None,
        })
    })
    .unwrap()
}

pub fn builder(target: ModelTarget) -> AgentBuilder {
    Agent::builder(target).register_tool(program(CallTool))
}

#[allow(dead_code)]
pub fn controls(mut registrations: Vec<Registration>) -> Vec<Registration> {
    if !registrations
        .iter()
        .any(|tool| tool.tool_id() == "run_code")
    {
        registrations.push(program(CallTool));
    }
    registrations.push(any_agent::control::discover_tools::register().unwrap());
    registrations.push(any_agent::control::task_control::register().unwrap());
    registrations.push(any_agent::control::return_control_now::register().unwrap());
    registrations.push(any_agent::control::wait::register().unwrap());
    registrations
}

pub fn assert_controls(body: &Value) {
    let mut names: Vec<_> = body["tools"]
        .as_array()
        .expect("provider tool declarations")
        .iter()
        .map(|tool| tool["name"].as_str().expect("function name"))
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "discover_tools",
            "return_control_now",
            "run_code",
            "task",
            "wait"
        ],
        "{body}"
    );
}
