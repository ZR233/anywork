//! The freeform patch route shares the frozen domain catalog with commands.
use std::sync::Arc;

use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::ToolExecutionMetadata,
    tool::{ToolOutput, opaque::ToolError},
};
use serde_json::{Value, json};

use crate::{
    command::{CommandBackend, ExecutorCommandBackend},
    execution_domain::{ExecutionDomainError, PatchTarget, ThreadExecutionDomains},
    invocation::WorkspaceInvocation,
};

use super::executor::WorkspacePatchError;

#[derive(Debug)]
pub struct ThreadWorkspaceFileTool<B: CommandBackend = ExecutorCommandBackend> {
    definition: pl_agent_tool::ToolDefinition,
    domains: Arc<ThreadExecutionDomains<B>>,
}

impl<B: CommandBackend> ThreadWorkspaceFileTool<B> {
    pub fn new(
        domains: Arc<ThreadExecutionDomains<B>>,
        definition: pl_agent_tool::ToolDefinition,
    ) -> Self {
        Self {
            definition,
            domains,
        }
    }
}

impl<B: CommandBackend> pl_agent_tool::Tool for ThreadWorkspaceFileTool<B> {
    type Input = OpaquePayload;
    type Context = WorkspaceInvocation;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: WorkspaceInvocation,
    ) -> Result<ToolOutput, ToolError> {
        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        if input.format() != "text/plain" {
            return Err(ToolError::new(crate::tool_error(
                super::TOOL_APPLY_PATCH,
                "apply_patch only accepts raw patch text",
            )));
        }
        // Core retains this raw invocation for history, including wrapper and routing line.
        let raw_patch = input.content();
        let (requested, patch) = pl_patch::split_patch_domain(raw_patch).map_err(reject_patch)?;
        let PatchTarget {
            backend,
            workspace,
            execution,
            admission,
        } = self
            .domains
            .patch(requested.as_deref())
            .map_err(|error| reject_domain(error, None))?;
        context.report_execution_metadata(execution.clone()).await?;
        let _guard = match workspace
            .write_lock_until_cancelled(&context.cancellation)
            .await
        {
            Ok(guard) => guard,
            Err(error) => {
                let output =
                    patch_output(Ok(rejection_data(&error.to_string())), Some(&execution))?;
                return Err(ToolError::new(error).with_output(output));
            }
        };
        // The selected backend observes cancellation through validation. Once submitted, keep the
        // write lease until the target operation settles and any confirmed changes are reported.
        let cwd = execution
            .resolved_cwd
            .as_ref()
            .expect("patch domain has a default directory");
        match backend
            .execute_patch(cwd.clone(), &patch, &context.cancellation, Some(&admission))
            .await
        {
            Ok(report) => patch_output(
                serde_json::to_value(report.into_output(".".into())),
                Some(&execution),
            ),
            Err(WorkspacePatchError::Target(error)) => Err(reject_domain(error, Some(&execution))),
            Err(WorkspacePatchError::Patch(failure)) => {
                let mut data = serde_json::to_value(&failure).map_err(ToolError::new)?;
                data["cwd"] = ".".into();
                let output = patch_output(Ok(data), Some(&execution))?;
                let error = if context.cancellation.is_cancelled()
                    && !failure.changes_may_be_incomplete
                    && failure.applied_changes.is_empty()
                {
                    ToolError::new(any_agent::thread::ThreadError::Cancelled)
                } else {
                    ToolError::new(failure)
                };
                Err(error.with_output(output))
            }
        }
    }
}

fn reject_patch(error: impl std::error::Error + Send + Sync + 'static) -> ToolError {
    let data = rejection_data(&error.to_string());
    rejected(error, data, None)
}

fn reject_domain(
    error: ExecutionDomainError,
    execution: Option<&ToolExecutionMetadata>,
) -> ToolError {
    let mut data = rejection_data(&error.to_string());
    if matches!(error, ExecutionDomainError::Unavailable { .. }) {
        data["code"] = "apply_patch.target_unavailable".into();
    }
    rejected(error, data, execution)
}

fn rejected(
    error: impl std::error::Error + Send + Sync + 'static,
    data: Value,
    execution: Option<&ToolExecutionMetadata>,
) -> ToolError {
    match patch_output(Ok(data), execution) {
        Ok(output) => ToolError::new(error).with_output(output),
        Err(error) => error,
    }
}

fn rejection_data(diagnostic: &str) -> Value {
    json!({ "diagnostic": diagnostic, "applied_changes": [], "changes_may_be_incomplete": false })
}

fn patch_output(
    data: Result<Value, serde_json::Error>,
    execution: Option<&ToolExecutionMetadata>,
) -> Result<ToolOutput, ToolError> {
    let mut data = data.map_err(ToolError::new)?;
    let details = execution.map(|execution| {
        let execution = json!(execution);
        data["execution"] = execution.clone();
        json!({"execution": execution})
    });
    let content = ContextContent::Text {
        text: pl_output::bounded_text(&data.to_string(), 64 * 1024, 0)
            .text
            .into(),
    };
    let result = pl_agent_tool::ToolResult::from_data(data, vec![content]);
    Ok(ToolOutput::new(match details {
        Some(details) => result.with_details(details),
        None => result,
    }))
}
