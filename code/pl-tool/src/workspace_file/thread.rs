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
        let guard = match workspace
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
        let result = backend
            .execute_patch(cwd.clone(), &patch, &context.cancellation, Some(&admission))
            .await;
        // The target operation settled and its confirmed changes are recorded in write
        // order. Release the cooperative write lease before the possibly blocking
        // language-service sync, which still delivers those records in order.
        drop(guard);
        workspace.flush_file_notifications().await;
        match result {
            Ok(report) => {
                let files = patch_file_summary(&patch, &report.changes);
                let mut data =
                    serde_json::to_value(report.into_output(".".into())).map_err(ToolError::new)?;
                data["files"] = files.into();
                patch_output(Ok(data), Some(&execution))
            }
            Err(WorkspacePatchError::Target(error)) => Err(reject_domain(error, Some(&execution))),
            Err(WorkspacePatchError::Patch(failure)) => {
                let mut data = serde_json::to_value(&failure).map_err(ToolError::new)?;
                data["cwd"] = ".".into();
                data["files"] = patch_file_summary(&patch, &failure.applied_changes).into();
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

/// Counts only explicit diff lines in the already parsed patch, and uses the backend report
/// for actual operation and path. A delete header does not carry the previous file's length.
fn patch_file_summary(patch: &str, applied: &[pl_patch::PatchChange]) -> Vec<Value> {
    use pl_patch::PatchChange;
    let mut hunks = Vec::<(&str, &str, usize, usize)>::new();
    for line in patch.lines() {
        let header = line.trim();
        let path = ["*** Add File: ", "*** Update File: ", "*** Delete File: "]
            .iter()
            .find_map(|prefix| header.strip_prefix(prefix));
        if let Some(path) = path {
            hunks.push((path, path, 0, 0));
        } else if let Some((_, target, added, removed)) = hunks.last_mut() {
            if let Some(destination) = header.strip_prefix("*** Move to: ") {
                *target = destination;
            } else if line.starts_with('+') {
                *added += 1;
            } else if line.starts_with('-') {
                *removed += 1;
            }
        }
    }
    applied
        .iter()
        .map(|change| {
            let (path, op, source) = match change {
                PatchChange::Add { path } => (path, "add", path),
                PatchChange::Update { path } => (path, "update", path),
                PatchChange::Delete { path } => (path, "delete", path),
                PatchChange::Move { source, target } => (target, "move", source),
            };
            let normalize = |path: &str| path.replace('\\', "/");
            let source = normalize(source);
            let target = normalize(path);
            let (added, removed) = hunks
                .iter()
                .filter(|(from, to, _, _)| {
                    normalize(from).trim_start_matches("./") == source.trim_start_matches("./")
                        && normalize(to).trim_start_matches("./") == target.trim_start_matches("./")
                })
                .fold((0, 0), |(a, r), (_, _, added, removed)| {
                    (a + added, r + removed)
                });
            json!({"path":path, "op":op, "addedLines":added, "removedLines":removed})
        })
        .collect()
}

/// Projects the confirmed changes of a saved apply_patch result. Only migration needs to
/// recover summaries from outcomes authored before the `files` field existed.
pub fn saved_patch_files(raw_patch: &str, data: Option<&Value>) -> Result<Vec<Value>, ToolError> {
    let Some(data) = data else {
        return Ok(Vec::new());
    };
    use pl_patch::PatchChange;
    let changes = if let Some(applied) = data.get("applied_changes") {
        serde_json::from_value::<Vec<PatchChange>>(applied.clone()).map_err(ToolError::new)?
    } else {
        let mut changes = Vec::new();
        for (key, op) in [
            ("added", "add"),
            ("updated", "update"),
            ("deleted", "delete"),
        ] {
            for path in data[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let path = path.to_owned();
                changes.push(match op {
                    "add" => PatchChange::Add { path },
                    "update" => PatchChange::Update { path },
                    _ => PatchChange::Delete { path },
                });
            }
        }
        for item in data["moved"].as_array().into_iter().flatten() {
            let (Some(source), Some(target)) = (item["from"].as_str(), item["to"].as_str()) else {
                return Err(ToolError::new(std::io::Error::other(
                    "invalid saved patch move",
                )));
            };
            changes.push(PatchChange::Move {
                source: source.to_owned(),
                target: target.to_owned(),
            });
        }
        changes
    };
    if changes.is_empty() {
        return Ok(Vec::new());
    }
    if raw_patch.is_empty() {
        return Ok(patch_file_summary("", &changes));
    }
    let (_, patch) = pl_patch::split_patch_domain(raw_patch).map_err(ToolError::new)?;
    Ok(patch_file_summary(&patch, &changes))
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

#[cfg(test)]
mod tests {
    use super::*;
    use pl_patch::PatchChange;

    #[test]
    fn structured_files_describe_applied_changes_not_unapplied_hunks() {
        let patch = "*** Begin Patch\n*** Update File: old.txt\n*** Move to: new.txt\n@@\n-before\n+after\n+extra\n*** Add File: omitted.txt\n+not applied\n*** End Patch";
        let changes = [PatchChange::Move {
            source: "old.txt".into(),
            target: "new.txt".into(),
        }];
        let files = patch_file_summary(patch, &changes);
        assert_eq!(
            files,
            [json!({"path":"new.txt","op":"move","addedLines":2,"removedLines":1})]
        );
    }
}
