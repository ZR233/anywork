use super::{InvocationPolicy, McpWorkspaceSink, OperationDomain};
use crate::studio::runtime::acp_host_mcp::prepare_binding;
use crate::tool_json::JsonToolInput;
use any_agent::{context::OpaquePayload, tool::opaque::ToolError};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use pl_agent_tool::{Tool, ToolData, ToolDefinition, ToolResult, typed::input_schema_for};
use pl_studio_mcp::{HostContent, HostResult, JsonInput};
use pl_tool::{
    image::{ImageOutputLimits, TOOL_VIEW_IMAGE, ViewImageInput, prepare_workspace_image},
    invocation::WorkspaceInvocation,
    workspace_file::{ExecutorWorkspaceFileBackend, WorkspaceFileBackend},
};
use std::sync::Arc;

// Leaves room for base64 and the MCP/IPC envelopes within the 4 MiB IPC limit.
const MAX_IMAGE_BYTES: u64 = 2 * 1024 * 1024;

struct ReadTool {
    definition: ToolDefinition,
    backend: Arc<ExecutorWorkspaceFileBackend>,
}

pub(super) fn bind(
    backend: Arc<ExecutorWorkspaceFileBackend>,
    sink: &mut McpWorkspaceSink<'_>,
) -> anyhow::Result<()> {
    let definition = ToolDefinition::json(
        TOOL_VIEW_IMAGE,
        "View a PNG, JPEG, WebP or GIF image from the current local or SSH workspace. Returns image content for visual inspection.",
        input_schema_for::<ViewImageInput>(),
    )?;
    let projection = prepare_binding(sink.tools, &definition, JsonInput::Object, true)?;
    let tool = ReadTool {
        definition,
        backend,
    };
    sink.attach_operation(
        projection,
        tool,
        InvocationPolicy {
            domain: OperationDomain::Workspace,
            authorization: Some(sink.owner.binding.workspace.authorization()),
        },
        |_, content| {
            Ok(HostResult {
                result: ToolResult::new(ToolData::Absent, vec![content]),
                is_error: false,
                interaction_id: None,
            })
        },
    );
    Ok(())
}

impl Tool for ReadTool {
    type Input = OpaquePayload;
    type Context = WorkspaceInvocation;
    type Output = HostContent;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: WorkspaceInvocation,
    ) -> Result<HostContent, ToolError> {
        let args = JsonToolInput::new(&input)?;
        let backend = self
            .backend
            .for_grant(&context.grant)
            .map_or_else(|| Arc::clone(&self.backend), Arc::new);
        let image = prepare_workspace_image(
            backend,
            args.decode()?,
            ImageOutputLimits {
                max_bytes: Some(MAX_IMAGE_BYTES),
                ..Default::default()
            },
            context.cancellation,
        )
        .await?;
        Ok(HostContent::Image {
            data: STANDARD.encode(image.bytes),
            mime_type: image.media_type,
        })
    }
}
