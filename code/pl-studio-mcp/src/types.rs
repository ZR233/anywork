use std::fmt;

use pl_agent_tool::{ToolDiagnostic, ToolResult};
use rmcp::model::{CallToolResult, ContentBlock, MetaObject};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

pub(crate) const PENDING_STATUS: &str = "running";

/// Consumer projection of the runtime's author-owned tool declaration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostTool {
    /// Exact identity from this instance's prepared catalog, not a permission grant.
    pub tool_id: String,
    pub description: String,
    pub input_schema: Map<String, Value>,
    /// MCP projection of the author output, with a pending branch when the binding can hand off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Map<String, Value>>,
}

pub type HostCatalog = Vec<HostTool>;

/// A domain invocation. Trusted identity and call IDs are assigned inside the runtime.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostInvocation {
    pub tool_id: String,
    pub arguments: Map<String, Value>,
    /// Opaque continuation identity supplied by the client and validated by the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_state: Option<String>,
}

impl fmt::Debug for HostInvocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostInvocation")
            .field("tool_id", &self.tool_id)
            .finish_non_exhaustive()
    }
}

/// One explicitly authored MCP content block.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum HostContent {
    Text(String),
    Image {
        /// Base64-encoded image data.
        data: String,
        mime_type: String,
    },
}

impl fmt::Debug for HostContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(_) => f.write_str("Text(..)"),
            Self::Image { .. } => f.write_str("Image { .. }"),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostResult {
    pub result: ToolResult<HostContent>,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<ToolDiagnostic>,
    /// Session-bound identity supplied by the owner after registering an interaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction_id: Option<String>,
}

impl HostResult {
    /// Authors a JSON result with its default model-readable representation.
    pub fn json(value: Value, is_error: bool) -> Self {
        let content = vec![HostContent::Text(value.to_string())];
        Self {
            result: ToolResult::from_data(value, content),
            is_error,
            diagnostic: None,
            interaction_id: None,
        }
    }

    /// Projects original tool content and program data for both replies and queries.
    /// The owner must restrict tool details to values safe to expose to the caller.
    pub fn into_call_tool_result(self, call_id: Option<&str>) -> CallToolResult {
        let content = self
            .result
            .content()
            .iter()
            .map(|content| match content {
                HostContent::Text(text) => ContentBlock::text(text.clone()),
                HostContent::Image { data, mime_type } => {
                    ContentBlock::image(data.clone(), mime_type.clone())
                }
            })
            .collect();
        let mut response = if self.is_error {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        };
        // ToolProjection applies the output schema for this transport field.
        response.structured_content = self.result.data().map(|value| match value {
            Value::Object(_) => value.clone(),
            _ => serde_json::json!({"result": value}),
        });
        let mut meta = call_metadata(call_id);
        if let Some(details) = self.result.details() {
            meta.0.insert("io.anywork/details".into(), details.clone());
        }
        if let Some(diagnostic) = self.diagnostic {
            meta.0
                .insert("io.anywork/error".into(), serde_json::json!(diagnostic));
        }
        response.meta = (!meta.0.is_empty()).then_some(meta);
        response
    }
}

pub(crate) fn call_metadata(call_id: Option<&str>) -> MetaObject {
    let mut meta = MetaObject::new();
    if let Some(call_id) = call_id {
        meta.0.insert("io.anywork/callId".into(), call_id.into());
        meta.0.insert("io.anywork/taskId".into(), call_id.into());
    }
    meta
}

impl fmt::Debug for HostResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostResult")
            .field("is_error", &self.is_error)
            .field("content", &self.result.content())
            .finish_non_exhaustive()
    }
}

/// Safe adapter diagnostics. Business failures are returned as `HostResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum HostError {
    #[error("host service is closed")]
    Closed,
    #[error("host IPC connection failed")]
    Transport,
    #[error("host IPC authentication failed")]
    Unauthorized,
    #[error("invalid host request")]
    InvalidRequest,
    #[error("{0}")]
    InvalidToolInput(ToolDiagnostic),
    #[error("host message exceeds the size limit")]
    TooLarge,
    #[error("the original host result is no longer available")]
    ResultUnavailable,
    /// The current session cannot locate or recover the original task.
    #[error(
        "No original task with this ID is available in this session. Its result cannot be recovered here."
    )]
    CallUnavailable,
}

/// Direct management replies and calls admitted by the original session owner.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum HostCallOutcome {
    Direct(HostResult),
    Accepted(HostCall),
}

/// A session-bound call snapshot. The timestamps are ISO 8601.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostCall {
    pub call_id: String,
    pub created_at: String,
    pub updated_at: String,
    pub ttl_ms: Option<u64>,
    pub poll_interval_ms: Option<u64>,
    pub state: HostCallState,
}

impl fmt::Debug for HostCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostCall")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Business state as observed at the owner. A tool error can still carry its original result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum HostCallState {
    Pending,
    /// Studio owns the decision. The payload is the current business receipt.
    AwaitingInteraction(HostResult),
    Complete(HostResult),
    Failed(HostError),
    ExecutionFailed {
        status: String,
        diagnostic: Box<ToolDiagnostic>,
        original: HostResult,
    },
    Cancelled {
        partial_result: Option<HostResult>,
    },
}

/// Transport-independent access to the original runtime; implementations never select a caller
/// from request arguments. Cancellation ends this observation, not already-owned business work.
pub trait HostTools: Clone + Send + Sync + 'static {
    fn catalog(&self) -> impl Future<Output = Result<HostCatalog, HostError>> + Send;

    fn invoke(
        &self,
        request: HostInvocation,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<HostCallOutcome, HostError>> + Send;

    fn get_call(
        &self,
        call_id: String,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<HostCall, HostError>> + Send;

    /// Delivers an explicit cancellation request to the owner.
    fn cancel_call(
        &self,
        call_id: String,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<(), HostError>> + Send;
}
