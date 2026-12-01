//! Narrow author context and trusted registration policy.
use super::{
    CallContext, DefinitionError, PreparedJsonTool, Registration, ToolCallPolicy, ToolError,
    TypedTool, prepare_json_tool,
};
use crate::{
    context::OpaquePayload,
    thread::{extensions::ExtensionRecord, permissions::PermissionDecision},
    tool::execution_policy::{ExecutionGrant, ExecutionPolicy, ExecutionPolicyHandle},
};
use std::{collections::BTreeMap, sync::Arc};
use tokio_util::sync::CancellationToken;

/// Frozen call identity, cancellation and read-only host extensions.
/// Scheduler capabilities and runtime-private state are not exposed to authors.
#[derive(Debug, Clone)]
pub struct ToolContext {
    call_id: String,
    thread_id: String,
    cancellation: CancellationToken,
    extensions: Arc<BTreeMap<String, ExtensionRecord>>,
}

impl ToolContext {
    pub fn call_id(&self) -> &str {
        &self.call_id
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    pub fn extensions(&self) -> &BTreeMap<String, ExtensionRecord> {
        &self.extensions
    }
}

impl From<CallContext> for ToolContext {
    fn from(context: CallContext) -> Self {
        Self {
            call_id: context.call_id,
            thread_id: context.thread_id,
            cancellation: context.cancellation,
            extensions: context.extensions,
        }
    }
}

impl From<ToolContext> for () {
    fn from(_: ToolContext) {}
}

/// Chosen by the trusted host at registration, never read from tool arguments.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ApprovalPolicy {
    #[default]
    Allow,
    RequireApproval,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ToolOptions {
    approval: ApprovalPolicy,
    call_policy: ToolCallPolicy,
}

impl ToolOptions {
    pub fn approval(mut self, approval: ApprovalPolicy) -> Self {
        self.approval = approval;
        self
    }

    pub fn call_policy(mut self, policy: ToolCallPolicy) -> Self {
        self.call_policy = policy;
        self
    }

    pub fn tool_call_policy(&self) -> ToolCallPolicy {
        self.call_policy
    }

    /// Applies admission policy to the same registration and executor owner.
    pub fn apply(self, registration: Registration) -> Registration {
        match self.approval {
            ApprovalPolicy::Allow => registration,
            ApprovalPolicy::RequireApproval => {
                registration.with_execution_policy(ExecutionPolicyHandle::new(RequireApproval))
            }
        }
    }
}

/// Prepares a JSON author with either no context (`()`) or [`ToolContext`].
/// The tool instance remains with the caller until `attach`.
pub fn prepare_tool<T>() -> Result<PreparedJsonTool<T>, DefinitionError>
where
    T: TypedTool,
    T::Context: From<ToolContext>,
    T::Output: serde::Serialize,
{
    prepare_json_tool(
        |context| T::Context::from(ToolContext::from(context)),
        author_error,
    )
}

fn author_error<E: std::error::Error + Send + Sync + 'static>(error: E) -> ToolError {
    let error = ToolError::new(error);
    if error.source.is::<ToolError>() {
        // A native error already owns its observed output and failure classification.
        // Preserve that owner instead of nesting it in an invocation failure.
        *error.source.downcast::<ToolError>().expect("type checked")
    } else {
        error
    }
}

#[derive(Debug)]
struct RequireApproval;

#[derive(Debug, thiserror::Error)]
enum ApprovalError {
    #[error("tool approval requires a live execution context")]
    MissingRuntime,
    #[error("tool execution was denied by the host")]
    Denied,
}

impl ExecutionPolicy for RequireApproval {
    async fn authorize(
        &self,
        input: &OpaquePayload,
        context: &CallContext,
    ) -> Result<ExecutionGrant, ToolError> {
        let access = context
            .tasks
            .as_ref()
            .ok_or_else(|| ToolError::new(ApprovalError::MissingRuntime))?;
        let prompt = OpaquePayload::new(
            "any.agent.tool-approval",
            1,
            serde_json::to_string(&serde_json::json!({
                "callId": context.call_id,
                "input": input,
            }))
            .map_err(ToolError::new)?,
        )
        .map_err(ToolError::new)?;
        match access
            .request_execution_permission(prompt, context.cancellation.clone())
            .await
            .map_err(ToolError::new)?
        {
            PermissionDecision::Allow => Ok(ExecutionGrant::default()),
            PermissionDecision::Deny => Err(ToolError::new(ApprovalError::Denied)),
        }
    }
}
