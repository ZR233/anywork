use std::sync::{Arc, Mutex};

use any_agent::context::OpaquePayload;
use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, PreparedRegistration, Registration, RegistryError, ToolError},
};
use pl_agent_tool::ToolDefinition;

#[derive(Debug)]
struct RecordingTool {
    log: Arc<Mutex<Vec<String>>>,
}

impl pl_agent_tool::Tool for RecordingTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text(
                    "RecordingTool",
                    "Text tool for core runtime tests",
                )
                .expect("valid definition")
            });
        &DEFINITION
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.log.lock().expect("tool log").push(context.call_id);
        Ok(ToolOutput::from_data(
            serde_json::Value::String(input.content().to_owned()),
            vec![crate::support::text(input.content())],
        ))
    }
}

pub fn prepare_text(
    id: &str,
    description: impl Into<String>,
) -> Result<PreparedRegistration, RegistryError> {
    let definition = ToolDefinition::text(id, description).expect("valid fixture definition");
    Registration::prepare(id.into(), definition, false)
}

pub fn tool(id: &str, log: &Arc<Mutex<Vec<String>>>) -> Registration {
    prepare_text(id, format!("Tool {id}"))
        .expect("valid tool identity")
        .attach(any_agent::tool::opaque::RuntimeTool::new(RecordingTool {
            log: log.clone(),
        }))
}

pub fn recording_program(log: &Arc<Mutex<Vec<String>>>) -> Registration {
    crate::native_program::program(RecordingTool { log: log.clone() })
}
