use super::{InvocationPolicy, McpWorkspaceSink, OperationDomain};
use crate::{
    studio::{runtime::acp_host_mcp::prepare_binding, store::StudioStore},
    thread_assembler::media::MediaHost,
    tool_json::JsonToolInput,
};
use any_agent::{context::OpaquePayload, tool::opaque::ToolError};
use pl_agent_tool::{Tool, ToolDefinition};
use pl_studio_mcp::{HostResult, JsonInput};
use pl_tool::{
    file_display::{
        ShowFilesInput, UnsupportedArchivedFileLookup, execute_show_files,
        thread_show_files_tool_definition,
    },
    invocation::WorkspaceInvocation,
    workspace_file::{ExecutorWorkspaceFileBackend, WorkspaceFileBackend},
};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
#[error("{0:#}")]
struct DisplayToolError(#[from] anyhow::Error);

struct DisplayTool {
    definition: ToolDefinition,
    backend: Arc<ExecutorWorkspaceFileBackend>,
    media: Arc<MediaHost>,
    thread_id: String,
    studio_store: Option<StudioStore>,
}

pub(super) fn bind(
    backend: Arc<ExecutorWorkspaceFileBackend>,
    sink: &mut McpWorkspaceSink<'_>,
) -> anyhow::Result<()> {
    let definition = thread_show_files_tool_definition();
    let projection = prepare_binding(sink.tools, &definition, JsonInput::Object, false)?;
    let tool = DisplayTool {
        definition,
        backend,
        media: Arc::new(MediaHost(sink.owner.binding.store.clone())),
        thread_id: sink.owner.thread_id.clone(),
        studio_store: sink.owner.binding.studio_store.clone(),
    };
    sink.attach_operation(
        projection,
        tool,
        InvocationPolicy {
            domain: OperationDomain::Workspace,
            authorization: Some(sink.owner.binding.workspace.authorization()),
        },
        |_, value| Ok(HostResult::json(value, false)),
    );
    Ok(())
}

impl Tool for DisplayTool {
    type Input = OpaquePayload;
    type Context = WorkspaceInvocation;
    type Output = Value;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: WorkspaceInvocation,
    ) -> Result<Value, ToolError> {
        let args: ShowFilesInput = JsonToolInput::new(&input)?.decode()?;
        let studio_store = self.studio_store.as_ref().ok_or_else(|| {
            ToolError::new(DisplayToolError(anyhow::anyhow!(
                "host persistence is unavailable"
            )))
        })?;
        let backend = self
            .backend
            .for_grant(&context.grant)
            .map_or_else(|| Arc::clone(&self.backend), Arc::new);
        let executed = execute_show_files(
            backend,
            Arc::clone(&self.media),
            UnsupportedArchivedFileLookup,
            args,
            context.cancellation,
        )
        .await?;
        let display_id = format!("disp-{}", uuid::Uuid::new_v4());
        studio_store
            .save_acp_file_display(&self.thread_id, &display_id, &executed.receipt)
            .await
            .map_err(|error| ToolError::new(DisplayToolError(error)))?;
        Ok(json!({
            "displayId": display_id,
            "caption": executed.receipt.caption,
            "summary": executed.summary,
            "files": executed.data["files"],
        }))
    }
}
