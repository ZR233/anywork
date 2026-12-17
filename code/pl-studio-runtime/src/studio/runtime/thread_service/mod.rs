//! Thread/Project 生命周期命令目录页：对外命令入口与 projects/threads 子模块组织。

mod model_route;

mod archive;
mod archive_freeze;
mod archive_host;
mod archive_worktrees;
mod delete;
mod projects;

mod threads;
mod worktree_service;

use anyhow::{Context, Result};

use super::{StudioRuntime, StudioStartNewThreadRequest, StudioStartNewThreadResponse};

impl super::SessionCommandOwner {
    pub(in crate::studio::runtime) fn run_thread_lifecycle_operation<T: Send + 'static>(
        &self,
        operation: impl std::future::Future<Output = Result<T>> + Send + 'static,
    ) -> impl std::future::Future<Output = Result<T>> + Send {
        // A lifecycle worker retains the whole archive/delete state while waiting for admission.
        // Composer publications are tracked by staging and ordered by the target's own permit.
        // Allocate before constructing that waiter, so its initial state and the caller's future
        // do not also inline the worker. This remains the same awaited, supervised operation.
        let operation = Box::pin(operation);
        async move {
            let lifecycle = self.domain.thread_lifecycle_admission().await?;
            // Lifecycle admission also serializes slot replacement. Observe the previous completion
            // before replacing it; cancellation while joining leaves that same future retained.
            let joined = super::background_task::finish(&self.thread_lifecycle_task).await;
            self.thread_lifecycle_task.lock().await.take();
            joined.context("previous Thread lifecycle operation failed to join")?;
            let (publication, result) = tokio::sync::oneshot::channel();
            let mut slot = self.thread_lifecycle_task.lock().await;
            *slot = Some(super::background_task::BackgroundTask::new(tokio::spawn(
                async move {
                    let _lifecycle = lifecycle;
                    let outcome = operation.await;
                    let _ = publication.send(outcome);
                },
            )));
            drop(slot);
            result
                .await
                .context("Thread lifecycle worker stopped without a conclusion")?
        }
    }
}

impl StudioRuntime {
    /// Creates a root Thread and accepts its first Turn from the shared API request.
    pub async fn create_thread_command(
        &self,
        workspace_id: String,
        request: crate::CreateThreadRequest,
        preparation_observer: Option<super::ThreadPreparationObserver>,
    ) -> Result<StudioStartNewThreadResponse> {
        let mode = crate::mode::ThreadModeId::new(request.mode.trim()).map_err(|_| {
            anyhow::Error::new(crate::StudioError::invalid_argument(
                "mode must be an available mode.* id",
            ))
        })?;
        Box::pin(self.start_new_thread(StudioStartNewThreadRequest {
            workspace_id,
            title: request.title,
            input: request.input,
            mode,
            route: request.route,
            service_tier: request.service_tier,
            delegation_mode: request.delegation_mode,
            delegation_preference: request.delegation_preference,
            workspace_mode: request.workspace_mode,
            worktree_base_ref: None,
            options: super::StudioSubmitPromptOptions::default(),
            preparation_observer,
        }))
        .await
    }
}

#[cfg(test)]
mod archive_tests;
#[cfg(test)]
mod delete_tests;
#[cfg(all(test, target_os = "linux"))]
mod process_close_tests;
#[cfg(test)]
pub(super) mod test_support;
