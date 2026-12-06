//! Owned background diagnostics; frontend readiness does not wait for cold histories or Git.
use super::super::{
    StudioRuntime,
    background_task::{self, BackgroundTask},
};
use anyhow::Result;

impl StudioRuntime {
    /// Starts or retries diagnostics; concurrent requests share the current scan.
    pub async fn retry_recovery(&self) -> Result<crate::StudioRecoveryStateSnapshot> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        anyhow::ensure!(
            self.runtime_state.snapshot().state.is_ready(),
            "runtime is not ready"
        );
        self.start_recovery_scan().await;
        for (_, thread) in self.sessions.observed_threads() {
            if !thread.snapshot().tool_cleanup.failures.is_empty() {
                thread.retry_tool_cleanup().await?;
            }
        }
        if let Some(issues) = self.recovery.state().value() {
            for issue in issues {
                if issue.category == crate::StudioRecoveryIssueCategory::ToolCatalog
                    && let Some(id) = &issue.thread_id
                {
                    self.thread_factory.retry_tool_refresh(id);
                }
            }
        }
        Ok(self.read_recovery_state())
    }

    pub fn read_recovery_state(&self) -> crate::StudioRecoveryStateSnapshot {
        crate::StudioRecoveryStateSnapshot {
            state: self.recovery.state(),
        }
    }

    pub(super) async fn start_recovery_scan(&self) {
        let mut slot = self.recovery_task.lock().await;
        if slot.as_ref().is_some_and(|task| !task.is_finished()) {
            return;
        }
        self.recovery.begin();
        self.publish_recovery();
        let runtime = self.clone();
        *slot = Some(BackgroundTask::new(tokio::spawn(async move {
            let mut issues = Vec::new();
            let result = async {
                if let Err(error) = runtime.resume_agent_closes().await {
                    // Only new, durable explicit grants are resumed, with their original policy.
                    // The retained collaboration owner outlives cancellation of this scan.
                    tracing::warn!(%error, "explicit child retirement recovery remains pending");
                }
                runtime
                    .append_agent_close_recovery_issues(&mut issues)
                    .await?;
                let stage = crate::startup_timing::Stage::new("recover_worktrees");
                runtime.append_worktree_recovery_issues(&mut issues).await?;
                drop(stage);
                runtime
                    .append_unavailable_project_recovery_issues(&mut issues)
                    .await?;
                runtime
                    .append_thread_execution_recovery_issues(&mut issues)
                    .await?;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            match result {
                Ok(()) => {
                    issues.retain(|issue| issue.worktree.as_ref().is_none_or(|preview| {
                        runtime.agent_facility.worktrees.get(&preview.owner_thread_id)
                            .is_some_and(|lease| lease.revision == preview.lease_revision
                                && (lease.state != crate::studio::worktree::worktree_lease::WorktreeLeaseState::Cleaned
                                    || !runtime.agent_facility.worktrees.is_durable(&lease)))
                    }));
                    runtime.recovery.replace(issues);
                }
                Err(error) => {
                    tracing::warn!(
                        error_bytes = error.to_string().len(),
                        "background recovery failed"
                    );
                    runtime.recovery.fail(crate::StateError {
                        code: "recoveryCheckFailed".into(),
                        message: format!("{error:#}"),
                        retryable: true,
                    });
                }
            }
            runtime.publish_recovery();
        })));
    }
    fn publish_recovery(&self) {
        self.agent_facility
            .product_events
            .emit_recovery_state(self.recovery.state());
    }
    pub(in crate::studio::runtime) async fn stop_recovery_scan(&self) -> Result<()> {
        background_task::stop(&self.recovery_task)
            .await
            .map_err(|error| anyhow::anyhow!("recovery task failed: {error}"))?;
        self.recovery.stop();
        self.publish_recovery();
        Ok(())
    }
}
