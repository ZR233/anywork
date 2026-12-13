//! Retained shutdown completion, fixed exit deadline and admission latch.

use futures::FutureExt;
use tracing::Instrument;

use super::diagnostics::panic_text;
use super::stages::{ServiceStopJob, ShutdownBudget};
use crate::studio::{StudioRuntime, StudioRuntimeSnapshot};
use crate::{StudioShutdownIssue, StudioShutdownOutcome, StudioShutdownReport};
use pl_lifecycle::TaskCompletion;
use std::collections::BTreeMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(crate) const EXIT_CLEANUP_BUDGET: Duration = Duration::from_secs(28);

impl StudioRuntime {
    /// Stops all Studio runtime services (strict contract).
    /// Every stage must succeed for this to return `Ok`; a failed or timed-out run keeps the
    /// runtime in `Failed` with the owners/handles retained so the caller can retry explicitly.
    pub async fn shutdown_runtime(&self) -> anyhow::Result<StudioRuntimeSnapshot> {
        // Seal before waiting for an admitted archive/cleanup, without aborting its worker.
        self.seal_shutdown_admission();
        self.execute_strict_shutdown().await?;
        self.runtime_snapshot().await
    }

    /// Application-exit shutdown: returns a typed report and accepts `Degraded`.
    /// The desktop host holds the single 30s deadline and passes its remaining cleanup budget;
    /// this entry never extends that deadline and never fakes `Stopped` or persistence success.
    /// `external_issues` are the deterministic failures the caller already observed before
    /// entering the runtime orchestration — most importantly, bridge- and Dart-owned subscription
    /// or update cancellations that did not confirm. They are folded into the single shutdown
    /// orchestration as success preconditions rather than merged afterwards, so a `Degraded`
    /// result on either side can never publish `Stopped` or release the instance lock.
    pub async fn shutdown_runtime_for_exit(
        &self,
        remaining_ms: u32,
        external_issues: Vec<StudioShutdownIssue>,
    ) -> StudioShutdownReport {
        self.execute_exit_shutdown(remaining_ms, external_issues)
            .await
    }

    pub(super) fn seal_shutdown_admission(&self) {
        self.sessions().seal_admission();
    }

    /// Whether this runtime has committed to shutdown (one-way latch).
    pub(crate) fn shutdown_committed(&self) -> bool {
        self.sessions().shutdown_committed()
    }

    /// 订阅关机阶段进度；通道随 runtime 共享，并发 shutdown 共享同一次序列。
    pub async fn subscribe_shutdown_progress(
        &self,
    ) -> tokio::sync::broadcast::Receiver<crate::StudioShutdownProgress> {
        self.lifecycle.shutdown_progress.subscribe()
    }
}

/// Owns one live shutdown attempt for both strict and exit callers. The stage
/// table outlives an attempt so a retry can join previously started work.
#[derive(Clone)]
struct ShutdownAttempt {
    budget: ShutdownBudget,
    completion: Arc<TaskCompletion<StudioShutdownReport>>,
}

#[derive(Clone)]
pub(crate) struct ShutdownRun {
    attempt: Arc<Mutex<Option<ShutdownAttempt>>>,
    deadline: Arc<OnceLock<Instant>>,
    cancellation: Arc<OnceLock<TaskCompletion<()>>>,
    stages: Option<Arc<Mutex<BTreeMap<usize, ServiceStopJob>>>>,
}

impl Default for ShutdownRun {
    fn default() -> Self {
        Self {
            attempt: Arc::default(),
            deadline: Arc::default(),
            cancellation: Arc::default(),
            stages: Some(Arc::default()),
        }
    }
}

impl ShutdownRun {
    pub(super) fn start_stage<Fut>(
        mut runtime: StudioRuntime,
        order: usize,
        make: impl FnOnce(StudioRuntime) -> Fut,
    ) -> ServiceStopJob
    where
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        // A stage receives the domain owners it needs without retaining its own completion table.
        runtime.lifecycle.shutdown_run.attempt = Arc::default();
        let stages = runtime
            .lifecycle
            .shutdown_run
            .stages
            .take()
            .expect("shutdown stage owner");
        let mut stages = stages.lock().expect("shutdown stages are not poisoned");
        stages
            .entry(order)
            .or_insert_with(|| ServiceStopJob::spawn(make(runtime)))
            .clone()
    }

    pub(super) fn forget_retryable_stage(&self, order: usize, job: &ServiceStopJob) {
        let mut stages = self
            .stages
            .as_ref()
            .expect("shutdown stage owner")
            .lock()
            .expect("shutdown stages are not poisoned");
        if stages
            .get(&order)
            .is_some_and(|current| current.is_same_job(job))
        {
            stages.remove(&order);
        }
    }

    /// 首次退出固定绝对期限；重复退出只复用，不延长。
    pub(super) fn fixed_deadline(&self, requested: Duration) -> Instant {
        *self.deadline.get_or_init(|| {
            tokio::time::Instant::now().into_std() + requested.min(EXIT_CLEANUP_BUDGET)
        })
    }

    pub(super) async fn request_stop(
        &self,
        runtime: &StudioRuntime,
    ) -> Result<(), Arc<tokio::task::JoinError>> {
        let stop = self.cancellation.get_or_init(|| {
            let runtime = runtime.clone();
            TaskCompletion::from_join_handle(tokio::spawn(async move {
                runtime.broadcast_cancel().await;
            }))
        });
        stop.join().await.map(|_| ())
    }

    #[cfg(test)]
    pub(super) fn current_attempt(&self) -> Option<Arc<TaskCompletion<StudioShutdownReport>>> {
        self.attempt
            .lock()
            .expect("shutdown attempt slot")
            .as_ref()
            .map(|attempt| attempt.completion.clone())
    }

    /// Start or join the current attempt. Only strict callers may start a
    /// retry, and only once the original task has actually exited.
    pub(super) fn start_or_join(
        &self,
        runtime: &StudioRuntime,
        budget: ShutdownBudget,
        external_issues: Vec<StudioShutdownIssue>,
        allow_retry: bool,
    ) -> Arc<TaskCompletion<StudioShutdownReport>> {
        let mut slot = self.attempt.lock().expect("shutdown attempt slot");
        if let Some(attempt) = slot.as_ref() {
            let retryable = allow_retry
                && attempt.completion.try_join().is_some_and(|result| {
                    result.is_ok_and(|report| {
                        report.outcome == StudioShutdownOutcome::Degraded
                            && report.issues.iter().any(|issue| issue.retryable)
                            && (report.persistence != crate::StudioPendingPersistence::Drained
                                || report.resources.iter().any(|resource| {
                                    matches!(
                                        resource.operation,
                                        crate::ShutdownOperation::Close
                                            | crate::ShutdownOperation::Finalize
                                    ) && !resource.is_released()
                                }))
                    })
                });
            if !retryable {
                if let Some(deadline) = budget.deadline() {
                    attempt.budget.set_deadline(deadline);
                }
                return attempt.completion.clone();
            }
        }

        let runtime = runtime.clone();
        let attempt_budget = budget.clone();
        let attempt_id = pl_studio_protocol::new_id("shutdown");
        let span = tracing::info_span!("studio_shutdown", %attempt_id);
        let job = tokio::spawn(
            async move {
                let guard = budget
                    .wait(None, runtime.sessions().lifecycle_lock().lock())
                    .await;
                let Some(_lifecycle_guard) = guard else {
                    return StudioShutdownReport::deadline_exceeded(
                        "lifecycleLock",
                        crate::StudioError::internal().correlation_id,
                    );
                };
                match AssertUnwindSafe(runtime.execute_shutdown(budget, external_issues))
                    .catch_unwind()
                    .await
                {
                    Ok(report) => report,
                    Err(payload) => {
                        tracing::error!(
                            pid = std::process::id(),
                            panic = %panic_text(&payload),
                            "Studio shutdown orchestration task panicked; reporting Degraded"
                        );
                        StudioShutdownReport::panicked()
                    }
                }
            }
            .instrument(span),
        );
        let completion = Arc::new(TaskCompletion::from_join_handle(job));
        *slot = Some(ShutdownAttempt {
            budget: attempt_budget,
            completion: completion.clone(),
        });
        completion
    }
}
