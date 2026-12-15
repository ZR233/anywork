//! Anywork binding for the independent dynamic MCP executor.
use super::{McpRuntimeToolDescriptor, McpTurnLease};
use crate::media::{DomainMediaHost, ToolMediaHost, image_limits};
use any_agent::{
    context::{ContextContent, OpaquePayload},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use pl_agent_tool::Tool;
use pl_tool_mcp::support::{
    Content, FrozenTool, McpContext, McpError, McpOutput, Observed, ResultKind,
};
use std::sync::Arc;

pub struct ThreadMcpTool<H> {
    authorization: any_agent::tool::opaque::ToolAuthorization,
    computer_use: bool,
    inner: pl_tool_mcp::tool::McpTool<McpTurnLease, DomainMediaHost<H>>,
}

impl<H: ToolMediaHost> ThreadMcpTool<H> {
    pub fn new(lease: McpTurnLease, tool_id: &str, media: Arc<H>) -> Result<Self, ToolError> {
        let authorization = lease.authorization();
        let computer_use = lease
            .tools()
            .iter()
            .any(|t| t.exposed_name == tool_id && t.computer_use);
        let inner =
            pl_tool_mcp::tool::McpTool::new(lease, tool_id, Arc::new(DomainMediaHost(media)))
                .map_err(|error| map_error(error, |content| content))?;
        Ok(Self {
            authorization,
            computer_use,
            inner,
        })
    }

    pub fn registration(
        self,
        prepared: any_agent::tool::opaque::PreparedRegistration,
    ) -> Registration {
        let authorization = self.authorization.clone();
        let computer_use = self.computer_use;
        let registration = prepared
            .attach(pl_agent_tool::ToolHandle::new(self))
            .with_authorization(authorization);
        if computer_use {
            registration.with_interactions()
        } else {
            registration
        }
    }
}

impl McpRuntimeToolDescriptor {
    /// Preserves the complete frozen remote schema, without normalizing or rediscovering it.
    pub fn definition(
        &self,
    ) -> Result<pl_agent_tool::ToolDefinition, pl_agent_tool::DefinitionError> {
        FrozenTool::from(self).definition()
    }
}

impl<H: ToolMediaHost> Tool for ThreadMcpTool<H> {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        self.inner.definition()
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let input = any_agent::binding::json_input_text(&input)
            .map_err(ToolError::new)?
            .to_owned();
        let context = (mcp_context(&context)?, context.tasks);
        self.inner
            .execute(input, context)
            .await
            .map_err(|error| map_error(error, |content| content))
            .map(|output| map_output(output, |content| content))
    }

    async fn close(&self) -> Result<(), ToolError> {
        self.inner
            .close()
            .await
            .map_err(|error| map_error(error, |content| content))
    }
}

pub(super) fn mcp_context(context: &CallContext) -> Result<McpContext, ToolError> {
    Ok(McpContext {
        image_limits: image_limits(context.model_projection.as_ref())?,
        cancellation: context.cancellation.clone(),
    })
}

pub(super) fn map_output<P>(
    output: McpOutput<P>,
    media: impl Fn(P) -> Vec<ContextContent>,
) -> ToolOutput {
    ToolOutput::new(output.into_result(|content| match content {
        Content::Text(text) => vec![ContextContent::Text { text: text.into() }],
        Content::Media(projection) => media(projection),
    }))
}

pub(super) fn map_error<P: std::fmt::Debug>(
    error: McpError<P>,
    media: impl Fn(P) -> Vec<ContextContent>,
) -> ToolError {
    let message = error.to_string();
    let source = ToolError::from_boxed(error.source);
    match error.observed {
        Some(Observed::Projected(output)) => source.with_output(map_output(output, media)),
        Some(Observed::Unarchived { protocol, kind }) => {
            let (data, note) = match kind {
                ResultKind::Tool => (
                    protocol.get("structuredContent").cloned(),
                    "MCP result was received, but its resources could not be prepared",
                ),
                ResultKind::Resources => {
                    (None, "MCP resource was received but could not be prepared")
                }
            };
            let data = data.map_or(
                pl_agent_tool::ToolData::Absent,
                pl_agent_tool::ToolData::Value,
            );
            let result = pl_agent_tool::ToolResult::new(
                data,
                vec![ContextContent::Text {
                    text: format!("{note}: {message}").into(),
                }],
            )
            .with_details(protocol);
            source.with_output(ToolOutput::new(result))
        }
        None => source,
    }
}
