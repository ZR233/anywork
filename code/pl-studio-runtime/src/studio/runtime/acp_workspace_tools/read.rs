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
    workspace_file::{ExecutorWorkspaceFileBackend, WorkspaceFileBackend, read_regular_file},
};
use serde_json::Value;
use std::sync::Arc;

const MAX_TEXT_BYTES: usize = 256 * 1024;
// Leaves room for base64 and the MCP/IPC envelopes within the 4 MiB IPC limit.
const MAX_IMAGE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
enum ReadKind {
    Text,
    Image,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct TextInput {
    /// File path in the current workspace. Use a workspace-relative POSIX path for SSH.
    path: String,
}

struct ReadTool {
    definition: ToolDefinition,
    kind: ReadKind,
    backend: Arc<ExecutorWorkspaceFileBackend>,
}

pub(super) fn bind(
    backend: Arc<ExecutorWorkspaceFileBackend>,
    sink: &mut McpWorkspaceSink<'_>,
) -> anyhow::Result<()> {
    let definitions = [
        (
            ReadKind::Text,
            ToolDefinition::json(
                "read_text_file",
                "Read a UTF-8 file from the current local or SSH workspace (up to 256 KiB).",
                input_schema_for::<TextInput>(),
            )?
            .with_output_schema(pl_agent_tool::typed::output_schema_for::<String>())?,
        ),
        (
            ReadKind::Image,
            ToolDefinition::json(
                TOOL_VIEW_IMAGE,
                "View a PNG, JPEG, WebP or GIF image from the current local or SSH workspace. Returns image content for visual inspection.",
                input_schema_for::<ViewImageInput>(),
            )?,
        ),
    ];
    for (kind, definition) in definitions {
        // These tools may return an execution receipt at the foreground handoff.
        let projection = prepare_binding(sink.tools, &definition, JsonInput::Object, false)?;
        let tool = ReadTool {
            definition,
            kind,
            backend: Arc::clone(&backend),
        };
        sink.attach_operation(
            projection,
            tool,
            InvocationPolicy {
                domain: OperationDomain::Workspace,
                authorization: Some(sink.owner.binding.workspace.authorization()),
            },
            |_, content| {
                let data = match &content {
                    HostContent::Text(text) => ToolData::Value(Value::String(text.clone())),
                    HostContent::Image { .. } => ToolData::Absent,
                };
                Ok(HostResult {
                    result: ToolResult::new(data, vec![content]),
                    is_error: false,
                    interaction_id: None,
                })
            },
        );
    }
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
        match self.kind {
            ReadKind::Text => {
                let TextInput { path } = args.decode()?;
                let bytes = tokio::select! {
                    biased;
                    () = context.cancellation.cancelled() => {
                        return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
                    }
                    result = read_regular_file(backend.as_ref(), path, MAX_TEXT_BYTES) => {
                        result.map_err(ToolError::new)?
                    }
                };
                let text = String::from_utf8(bytes).map_err(ToolError::new)?;
                Ok(HostContent::Text(text))
            }
            ReadKind::Image => {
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
    }
}
