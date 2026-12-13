//! Product-owned configuration refresh, bound to one physical Thread MCP owner.

use std::sync::{Arc, Weak};

use crate::{McpScope, ThreadMcpStateSnapshot};
use any_agent::tool::opaque::{CallContext, Registration, ToolError};
use pl_agent_tool::ToolHandle;
use pl_agent_tool::typed::TypedTool;
use pl_tool::binding::{ToolCallPolicy, prepare_json_tool, prepare_registration};

use super::{StudioThreadFactory, mcp::ThreadMcpOwner};
use crate::thread_assembler::ThreadAssemblyError;

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct RefreshMcpInput {}

/// Runtime discovery and catalog installation are deliberately separate facts.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ThreadMcpRefreshReceipt {
    pub scope: McpScope,
    pub catalog_revision: u64,
    pub discovery: pl_tool::mcp::McpToolRefreshReport,
    pub state: ThreadMcpStateSnapshot,
    pub tool_catalog: McpToolCatalogStatus,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum McpToolCatalogStatus {
    RefreshScheduled,
}

struct RefreshMcpTool {
    factory: StudioThreadFactory,
    owner: Weak<ThreadMcpOwner>,
}

#[derive(Debug, thiserror::Error)]
enum RefreshMcpError {
    #[error("MCP owner is no longer active")]
    InactiveOwner,
    #[error("MCP refresh belongs to a different Thread")]
    WrongThread,
    #[error(transparent)]
    Refresh(anyhow::Error),
}

impl TypedTool for RefreshMcpTool {
    const NAME: &'static str = "refresh_mcp";
    const DESCRIPTION: &'static str = "Reload this thread's MCP configuration and rediscover tools without restarting unchanged servers.\n\nUses the calling thread's configuration scope, including host inheritance for SSH. Reports the catalog revision, connection state and discovery outcomes separately from scheduled catalog installation. Use api after the refresh to inspect available tools. Use reconnect_mcp for a transport failure.";
    type Args = RefreshMcpInput;
    type Context = CallContext;
    type Output = ThreadMcpRefreshReceipt;
    type Error = ToolError;

    async fn execute(
        &self,
        _: Self::Args,
        context: CallContext,
    ) -> Result<Self::Output, Self::Error> {
        let owner = self
            .owner
            .upgrade()
            .ok_or_else(|| ToolError::new(RefreshMcpError::InactiveOwner))?;
        if context.thread_id != owner.thread_id {
            return Err(ToolError::new(RefreshMcpError::WrongThread));
        }
        self.factory
            .refresh_mcp_for_owner(&owner, context.cancellation)
            .await
            .map_err(|error| ToolError::new(RefreshMcpError::Refresh(error)))
    }
}

pub(in crate::studio) fn registration(
    factory: StudioThreadFactory,
    owner: &Arc<ThreadMcpOwner>,
) -> Result<Registration, ThreadAssemblyError> {
    let tool = prepare_json_tool::<RefreshMcpTool>(std::convert::identity, std::convert::identity)?;
    let prepared =
        prepare_registration("refresh_mcp", tool.definition(), ToolCallPolicy::DirectOnly)?;
    Ok(prepared
        .attach(ToolHandle::new(tool.attach(RefreshMcpTool {
            factory,
            owner: Arc::downgrade(owner),
        })))
        .with_group("mcp"))
}
