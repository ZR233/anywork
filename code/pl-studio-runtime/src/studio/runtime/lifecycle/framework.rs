use anyhow::{Context, Result};

use super::super::SessionReadOwner;
use super::super::StudioRuntime;
use super::super::background_task;

impl StudioRuntime {
    pub(in crate::studio::runtime) fn check_thread_read_access(
        &self,
        thread: &crate::Thread,
    ) -> Result<()> {
        self.recovery.ensure_thread_read_access(thread)
    }

    pub(in crate::studio::runtime) fn check_thread_execution_access(
        &self,
        thread: &crate::Thread,
    ) -> Result<()> {
        self.recovery.ensure_thread_execution_access(thread)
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
        self.session_reads.read_protocol_thread(thread_id).await
    }
}

impl SessionReadOwner {
    pub(in crate::studio::runtime) async fn read_protocol_thread(
        &self,
        thread_id: &str,
    ) -> Result<crate::Thread> {
        if let Some(thread) = self.directory.thread_snapshot(thread_id)? {
            return Ok(thread);
        }
        // 冷数据回源：未驻留 Thread 的目录元数据只从 `catalog.toml` 读取。
        let Some(record) = self.store.read_thread(thread_id).await? else {
            // An unknown Thread is an API-visible rejection: answering it as an internal failure
            // would hide a deleted or foreign identity behind a redacted 500.
            return Err(anyhow::Error::new(crate::StudioError::not_found("session")));
        };
        Ok(crate::Thread::from(record))
    }
}

impl StudioRuntime {
    /// 淘汰超出 LRU 容量且已保存的空闲驻留 actor；未保存时保留内存。
    pub(in crate::studio::runtime) async fn enforce_residency_limit(&self) {
        let candidates = self.residency.over_capacity();
        if candidates.is_empty() {
            return;
        }
        for thread_id in candidates {
            if self.residency.is_pinned(&thread_id)
                || self
                    .agent_facility
                    .worktrees
                    .get(&thread_id)
                    .is_some_and(|lease| {
                        lease.state
                            != crate::studio::worktree::worktree_lease::WorktreeLeaseState::Cleaned
                    })
            {
                continue;
            }
            // Eviction retains the full resource/storage close state. Keep that state out of
            // activation's ancestry future without detaching this caller's cancellation or join.
            let Some(session) = self.session_of(&thread_id) else {
                continue;
            };
            match Box::pin(session.evict_idle(&thread_id)).await {
                Ok(true) => {
                    self.residency.remove(&thread_id);
                }
                Ok(false) => self.residency.touch(&thread_id),
                Err(error) => {
                    tracing::warn!(%thread_id, %error, "idle Thread eviction failed; owner retained")
                }
            }
        }
    }

    pub(super) async fn shutdown_agent_framework(&self) -> Result<()> {
        // Shutdown already owns lifecycle admission; an accepted archive/cleanup releases it only after
        // its full operation and terminal commit conclude. Join the retained task before storage stops.
        let lifecycle = background_task::finish(&self.thread_lifecycle_task).await;
        self.thread_lifecycle_task.lock().await.take();
        lifecycle.context("failed to join Thread lifecycle operation")?;
        // Close each session while in-flight publications settle their own writes.
        // The writer/store cannot stop until both owners have joined.
        let (thread_failures, ()) = tokio::join!(
            self.sessions.join_closes(),
            self.composer_staging.close_and_wait_for_publications(),
        );
        if !thread_failures.is_empty() {
            return Err(ThreadCloseFailures(thread_failures).into());
        }
        self.thread_observations.finish().await?;
        Ok(())
    }

    /// 排空 agent framework 的 write-behind 队列并停止 writer。
    pub(super) async fn flush_persistence(&self) -> Result<()> {
        self.store.thread_persistence().wait_for_drain().await?;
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
        // Call statistics are a lossy projection; they never hold up authoritative history.
        // The one statistics service closes agent admission, settles the final agent snapshots
        // and then closes the global projection it owns; no second owner closes it again.
        self.store.calls().stop_best_effort();
        self.statistics.close().await?;
        Ok(())
    }

    /// 当前尚未落库的 pending commit 数量（关机进度用）。
    pub(super) async fn pending_persistence_commits(&self) -> usize {
        let repository = self.agent_facility.persistence.lock().await.clone();
        repository.map_or(0, |repository| repository.pending_commit_count())
            + usize::try_from(self.store.thread_persistence().progress().pending_commits)
                .unwrap_or(usize::MAX)
    }
}

#[derive(Debug)]
struct ThreadCloseFailures(
    Vec<(
        String,
        std::sync::Arc<crate::thread_assembler::ThreadAssemblyError>,
    )>,
);
impl std::fmt::Display for ThreadCloseFailures {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Thread shutdown failures")?;
        for (id, error) in &self.0 {
            write!(formatter, "; {id}: {error}")?;
        }
        Ok(())
    }
}
impl std::error::Error for ThreadCloseFailures {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0
            .first()
            .map(|(_, error)| error as &(dyn std::error::Error + 'static))
    }
}
