//! Owned background diagnostics; frontend readiness does not wait for cold histories or Git.
use super::super::{
    StudioRuntime,
    background_task::{self, BackgroundTask},
};
use anyhow::Result;

impl StudioRuntime {
    /// Starts or retries diagnostics; concurrent requests share the current scan.
    pub async fn retry_recovery(&self) -> Result<crate::StudioRecoveryStateSnapshot> {
        self.sessions()
            .serialize_directory_change(async {
                anyhow::ensure!(
                    self.lifecycle.runtime_state.snapshot().state.is_ready(),
                    "runtime is not ready"
                );
                self.start_recovery_scan().await;
                for (_, thread) in self.session_commands.domain.table().observed_threads() {
                    if !thread.snapshot().tool_cleanup.failures.is_empty() {
                        thread.retry_tool_cleanup().await?;
                    }
                }
                if let Some(issues) = self.lifecycle.recovery.state().value() {
                    for issue in issues {
                        if issue.category == crate::StudioRecoveryIssueCategory::ToolCatalog
                            && let Some(id) = &issue.thread_id
                        {
                            self.session_commands.thread_factory.retry_tool_refresh(id);
                        }
                    }
                }
                Ok(self.read_recovery_state())
            })
            .await
    }

    pub fn read_recovery_state(&self) -> crate::StudioRecoveryStateSnapshot {
        crate::StudioRecoveryStateSnapshot {
            state: self.lifecycle.recovery.state(),
        }
    }

    pub(super) async fn start_recovery_scan(&self) {
        let mut slot = self.lifecycle.recovery_task.lock().await;
        if slot.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        self.lifecycle.recovery.begin();
        let commands = self.session_commands.clone();
        let workspace = self.workspaces.workspace_recovery.clone();
        *slot = Some(BackgroundTask::new(tokio::spawn(async move {
            let mut issues = Vec::new();
            let result = async {
                commands
                    .resume_native_terminal_deliveries(&mut issues)
                    .await;
                if let Err(error) = commands.resume_agent_closes().await {
                    // Only new, durable explicit grants are resumed, with their original policy.
                    // The retained collaboration owner outlives cancellation of this scan.
                    tracing::warn!(%error, "explicit child retirement recovery remains pending");
                }
                commands
                    .append_agent_close_recovery_issues(&mut issues)
                    .await?;
                let stage = crate::startup_timing::Stage::new("recover_worktrees");
                workspace
                    .append_worktree_recovery_issues(&mut issues)
                    .await?;
                drop(stage);
                commands
                    .append_unavailable_project_recovery_issues(&mut issues)
                    .await?;
                commands
                    .append_thread_execution_recovery_issues(&mut issues)
                    .await?;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            match result {
                Ok(()) => {
                    issues.retain(|issue| issue.worktree.as_ref().is_none_or(|preview| {
                        workspace.worktrees.get(&preview.owner_thread_id)
                            .is_some_and(|lease| lease.revision == preview.lease_revision
                                && (lease.state != crate::studio::worktree::worktree_lease::WorktreeLeaseState::Cleaned
                                    || !workspace.worktrees.is_durable(&lease)))
                    }));
                    workspace.recovery.replace(issues);
                }
                Err(error) => {
                    tracing::warn!(
                        error_bytes = error.to_string().len(),
                        "background recovery failed"
                    );
                    workspace.recovery.fail(crate::StateError {
                        code: "recoveryCheckFailed".into(),
                        message: format!("{error:#}"),
                        retryable: true,
                    });
                }
            }
        })));
    }
    pub(in crate::studio::runtime) async fn stop_recovery_scan(&self) -> Result<()> {
        background_task::stop(&self.lifecycle.recovery_task)
            .await
            .map_err(|error| anyhow::anyhow!("recovery task failed: {error}"))?;
        self.lifecycle.recovery.stop();
        Ok(())
    }
}
