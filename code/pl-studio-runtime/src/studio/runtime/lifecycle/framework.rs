use anyhow::{Context, Result};

use super::super::StudioRuntime;
use super::super::background_task;

impl StudioRuntime {
    pub(in crate::studio::runtime) fn check_thread_read_access(
        &self,
        thread: &crate::Thread,
    ) -> Result<()> {
        self.session_commands.check_thread_read_access(thread)
    }

    pub(in crate::studio::runtime) fn check_thread_execution_access(
        &self,
        thread: &crate::Thread,
    ) -> Result<()> {
        self.session_commands.check_thread_execution_access(thread)
    }

    pub(in crate::studio::runtime) async fn verify_thread_execution_preparation(
        &self,
        thread: &crate::Thread,
        snapshot: Option<&any_agent::thread::ThreadSnapshot>,
    ) -> Result<()> {
        Box::pin(
            self.thread_factory
                .verify_and_report_execution_workspace(thread, snapshot),
        )
        .await
    }

    pub(in crate::studio::runtime) async fn read_protocol_thread(
        &self,
        thread_id: &str,
    ) -> Result<crate::Thread> {
        self.sessions().read_thread(thread_id).await
    }
}

impl StudioRuntime {
    pub(super) async fn shutdown_agent_framework(&self) -> Result<()> {
        // Shutdown already owns lifecycle admission; an accepted archive/cleanup releases it only after
        // its full operation and terminal commit conclude. Join the retained task before storage stops.
        let lifecycle = background_task::finish(&self.thread_lifecycle_task).await;
        self.thread_lifecycle_task.lock().await.take();
        lifecycle.context("failed to join Thread lifecycle operation")?;
        self.sessions().shutdown().await?;
        self.thread_observations.finish().await?;
        Ok(())
    }

    /// 排空 agent framework 的 write-behind 队列并停止 writer。
    pub(super) async fn flush_persistence(&self) -> Result<()> {
        self.store
            .product()
            .thread_persistence()
            .wait_for_drain()
            .await?;
        let repository = self.agent_facility.persistence.lock().await.clone();
        if let Some(repository) = repository {
            repository
                .flush()
                .await
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            repository
                .shutdown()
                .await
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            self.agent_facility.persistence.lock().await.take();
        }
        // Seal and join the optional statistics writer after draining authoritative History.
        // Keep the committed ledger readable until the shutdown exporter has reconciled it.
        self.statistics.calls().stop_best_effort();
        self.statistics.close_projections().await?;
        Ok(())
    }

    /// 当前尚未落库的 pending commit 数量（关机进度用）。
    pub(super) async fn pending_persistence_commits(&self) -> usize {
        let repository = self.agent_facility.persistence.lock().await.clone();
        repository.map_or(0, |repository| repository.pending_commit_count())
            + usize::try_from(
                self.store
                    .product()
                    .thread_persistence()
                    .progress()
                    .pending_commits,
            )
            .unwrap_or(usize::MAX)
    }
}
