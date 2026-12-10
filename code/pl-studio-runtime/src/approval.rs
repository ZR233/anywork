//! Product permission modes, approval requests and automatic review contracts.
use futures::future::BoxFuture;
pub use pl_studio_config::desired::PermissionMode;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// 单次工具调用审批请求。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolApprovalRequest {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    pub working_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
}

/// 单次工具调用审批结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ToolApprovalDecision {
    Approved,
    Denied { reason: String },
}

/// Immutable inputs supplied to a host-owned automatic reviewer.
#[derive(Debug, Clone)]
pub struct ToolReviewRequest {
    pub thread_id: String,
    /// Reliable receipt capability of the exact running tool invocation.
    pub task: any_agent::thread::TaskAccess,
    pub tool: ToolApprovalRequest,
    pub permission_mode: PermissionMode,
    pub workspace_access: pl_tool::approval::WorkspaceAccess,
    pub workspace_root: std::path::PathBuf,
    pub cancellation_token: Option<CancellationToken>,
}

/// Produces an explicit framework decision; response payload parsing belongs to the host.
/// Reviewers must honor the supplied cancellation token and finish request cleanup and accounting
/// before returning. The owner waits for that completion and ignores approvals after cancellation.
pub type ToolReviewCallback =
    Arc<dyn Fn(ToolReviewRequest) -> BoxFuture<'static, ToolApprovalDecision> + Send + Sync>;
