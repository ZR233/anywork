//! Bind Git operations to the execution workspace selected by the host.
use crate::command::WorkspaceExecutionBinding;
use any_agent::tool::{ToolOutput, opaque::ToolError};
use pl_agent_tool::{Tool, ToolDefinition};
pub use pl_tool_git::GitToolKind;
use std::sync::Arc;

#[derive(Debug)]
pub struct GitTool {
    kind: GitToolKind,
    binding: WorkspaceExecutionBinding,
    definition: ToolDefinition,
}

#[derive(Debug, thiserror::Error)]
#[error("Git execution outcome unknown. Inspect the workspace before retrying.")]
struct OutcomeUnknown;

impl GitTool {
    pub fn new(
        kind: GitToolKind,
        binding: WorkspaceExecutionBinding,
        definition: ToolDefinition,
    ) -> Self {
        Self {
            kind,
            binding,
            definition,
        }
    }
    /// Transfers this statically adapted instance under the host's policy identity.
    pub fn registration(
        self,
        prepared: any_agent::tool::opaque::PreparedRegistration,
        authorization: any_agent::tool::opaque::ToolAuthorization,
    ) -> any_agent::tool::opaque::Registration {
        prepared
            .attach(pl_agent_tool::ToolHandle::new(
                crate::binding::NativeWorkspaceTool::new(self),
            ))
            .with_authorization(authorization)
    }
}

impl Tool for GitTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = crate::invocation::WorkspaceInvocation;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: any_agent::context::OpaquePayload,
        context: crate::invocation::WorkspaceInvocation,
    ) -> Result<ToolOutput, ToolError> {
        let input = any_agent::binding::json_input_text(&input).map_err(ToolError::new)?;
        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        let request = self.kind.decode(input).map_err(ToolError::new)?;
        let executor = self.binding.executor();
        let root = executor.path(self.binding.root()).map_err(ToolError::new)?;
        let pl_remote_helper::git::Response::Tool(outcome) = executor
            .git(&root, pl_remote_helper::git::Action::Tool(request))
            .await
            .map_err(|_| ToolError::new(OutcomeUnknown))?
            .map_err(ToolError::new)?
        else {
            return Err(ToolError::new(OutcomeUnknown));
        };
        Ok(dynamic_output(outcome))
    }
}

fn dynamic_output(outcome: serde_json::Value) -> ToolOutput {
    use any_agent::context::ContextContent;
    let description = outcome.to_string();
    let preview = pl_output::bounded_text(&description, 12 * 1024, 0);
    let context = if preview.truncated {
        format!(
            "{}\n[Git preview omitted {} bytes; full result retained in history.]",
            preview.text, preview.bytes_omitted
        )
    } else {
        preview.text
    };
    ToolOutput::from_data(
        outcome,
        vec![ContextContent::Text {
            text: Arc::from(context),
        }],
    )
}
