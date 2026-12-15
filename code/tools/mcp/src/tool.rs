//! Dynamic MCP tools over immutable declarations and one frozen transport generation.
use crate::support::{
    FrozenMcpLease, FrozenTool, LeaseSlot, McpContext, McpError, McpOutput, Observed, ResultKind,
    project_content,
};
use pl_agent_tool::{Tool, ToolDefinition, ToolDiagnostic};
use pl_tool_media_support::MediaHost;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Map, Value};
use std::sync::Arc;

pub struct McpTool<L, H> {
    definition: ToolDefinition,
    descriptor: FrozenTool,
    generation: u64,
    lease: LeaseSlot<L>,
    media: Arc<H>,
}

impl<L: FrozenMcpLease, H: MediaHost> McpTool<L, H> {
    pub fn new(
        lease: L,
        exposed_name: &str,
        media: Arc<H>,
    ) -> Result<Self, McpError<H::Projection>> {
        let descriptor = lease
            .tool(exposed_name)
            .ok_or_else(|| McpError::invalid("tool is absent from the frozen MCP lease"))?;
        let definition = descriptor.definition().map_err(McpError::new)?;
        Ok(Self {
            definition,
            descriptor,
            generation: lease.generation(),
            lease: LeaseSlot::new(lease),
            media,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl<L: FrozenMcpLease, H: MediaHost> Tool for McpTool<L, H> {
    type Input = String;
    type Context = (McpContext, Option<L::Interaction>);
    type Output = McpOutput<H::Projection>;
    type Error = McpError<H::Projection>;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: String,
        (context, interaction): Self::Context,
    ) -> Result<Self::Output, Self::Error> {
        let arguments: Option<Map<String, Value>> =
            pl_agent_tool::typed::decode_json(&input).map_err(McpError::new)?;
        if context.cancellation.is_cancelled() {
            return Err(McpError::new(ToolDiagnostic::new(
                "cancelled",
                "MCP call cancelled before dispatch",
            )));
        }
        let lease = self.lease.acquire()?;
        let result = lease
            .call_tool(
                self.descriptor.server_id.clone(),
                self.descriptor.raw_name.clone(),
                arguments.map_or(Value::Null, Value::Object),
                interaction,
                context.cancellation,
            )
            .await
            .map_err(McpError::new)?;
        let projected =
            match project_content(&result, self.media.as_ref(), context.image_limits).await {
                Ok(projected) => projected,
                Err(error) => {
                    return Err(error.with_unarchived(
                        serde_json::to_value(&result).map_err(McpError::new)?,
                        ResultKind::Tool,
                    ));
                }
            };
        let failure = if result.is_error == Some(true) {
            Some(remote_failure(&result))
        } else if self.descriptor.output_schema.is_some() && result.structured_content.is_none() {
            Some(ToolDiagnostic::new(
                "invalid_tool_result",
                "MCP server returned a successful tool result without structuredContent required by its output schema",
            ))
        } else {
            None
        };
        if let Some(failure) = failure {
            let mut error = McpError::new(failure);
            error.observed = Some(Observed::Projected(projected));
            Err(error)
        } else {
            Ok(projected)
        }
    }

    async fn close(&self) -> Result<(), Self::Error> {
        self.lease.release()
    }
}

fn remote_failure(result: &CallToolResult) -> ToolDiagnostic {
    if let Some(diagnostic) = result
        .meta
        .as_ref()
        .and_then(|meta| meta.0.get("io.anywork/error"))
        .and_then(|value| serde_json::from_value::<ToolDiagnostic>(value.clone()).ok())
    {
        return diagnostic;
    }
    let mut cause = String::new();
    for text in result.content.iter().filter_map(|block| match block {
        ContentBlock::Text(text) if !text.text.trim().is_empty() => Some(&text.text),
        _ => None,
    }) {
        if !cause.is_empty() {
            cause.push('\n');
        }
        cause.push_str(text);
    }
    if cause.is_empty() {
        cause.push_str("MCP server reported a tool execution error without diagnostic text");
    }
    ToolDiagnostic::new("mcp_tool_error", cause)
}
