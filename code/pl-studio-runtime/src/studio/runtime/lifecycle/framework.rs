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
            self.session_commands
                .thread_factory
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
    /// A join error is diagnostic; the original task is no longer running.
    pub(super) async fn finish_thread_lifecycle(&self) -> Result<()> {
        let lifecycle = background_task::finish(&self.lifecycle.thread_lifecycle_task).await;
        self.lifecycle.thread_lifecycle_task.lock().await.take();
        lifecycle.context("failed to join Thread lifecycle operation")
    }

    pub(super) async fn settle_session_execution(
        &self,
    ) -> pl_studio_session::shutdown::SessionShutdownReport {
        self.sessions().shutdown().await
    }

    pub(super) async fn finish_thread_delivery(&self) -> Result<()> {
        self.thread_observations.finish().await
    }

    /// Independently wait for the directory records already accepted, even
    /// while Session producers retain permission to publish terminal records.
    pub(super) async fn flush_directory_prefix(&self) -> Result<()> {
        let repository = self.lifecycle.persistence.lock().await.clone();
        if let Some(repository) = repository {
            let target = repository.freeze_write_target();
            repository.flush_write_target(&target).await?;
        }
        Ok(())
    }

    pub(super) async fn flush_history_prefix(&self) -> Result<()> {
        let coordinator = self.store.product().thread_persistence();
        prefix_results(coordinator.flush_admitted_history().await)
    }

    pub(super) async fn flush_current_prefix(&self) -> Result<()> {
        let coordinator = self.store.product().thread_persistence();
        prefix_results(coordinator.flush_admitted_current().await)
    }

    /// 排空 agent framework 的 write-behind 队列并停止 writer。
    pub(super) async fn flush_persistence(&self) -> Result<()> {
        let (history, current) =
            futures::join!(self.flush_history_prefix(), self.flush_current_prefix());
        history?;
        current?;
        let repository = self.lifecycle.persistence.lock().await.clone();
        if let Some(repository) = repository {
            let target = repository.freeze_write_target();
            repository.flush_write_target(&target).await?;
            repository.shutdown().await?;
            self.lifecycle.persistence.lock().await.take();
        }
        Ok(())
    }

    /// 当前尚未落库的 pending commit 数量（关机进度用）。
    pub(super) async fn pending_persistence_commits(&self) -> usize {
        let repository = self.lifecycle.persistence.lock().await.clone();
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

#[derive(Debug, thiserror::Error)]
#[error("{count} write target(s) could not be confirmed", count = .0.len())]
pub(super) struct PrefixWriteFailures(pub(super) Vec<(String, anyhow::Error)>);

fn prefix_results<T>(results: std::collections::BTreeMap<String, Result<T>>) -> Result<()> {
    let failures: Vec<_> = results
        .into_iter()
        .filter_map(|(thread, result)| result.err().map(|error| (thread, error)))
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(PrefixWriteFailures(failures).into())
    }
}
