//! Owned stage waits, shared deadline and retained service completions.

use futures::stream::StreamExt;

use super::run::ShutdownRun;
use crate::studio::StudioRuntime;
use crate::studio::runtime::observation_lifecycle::{
    ObservationCloseError, RuntimeObservationOwner,
};
use crate::{ShutdownResourceDomain, ShutdownResourceId, StudioPendingPersistence};
use anyhow::Result;
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use pl_lifecycle::TaskCompletion;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One deadline for a shutdown attempt. An exit caller may place a deadline
/// on an already-running strict attempt; it cannot extend an existing deadline.
#[derive(Debug, Clone)]
pub(super) struct ShutdownBudget {
    deadline: Arc<tokio::sync::watch::Sender<Option<Instant>>>,
}

impl ShutdownBudget {
    pub(super) fn at_deadline(deadline: Instant) -> Self {
        Self {
            deadline: Arc::new(tokio::sync::watch::channel(Some(deadline)).0),
        }
    }

    pub(super) fn unbounded() -> Self {
        Self {
            deadline: Arc::new(tokio::sync::watch::channel(None).0),
        }
    }

    pub(super) fn set_deadline(&self, deadline: Instant) {
        self.deadline.send_if_modified(|current| {
            if current.is_none_or(|present| deadline < present) {
                *current = Some(deadline);
                true
            } else {
                false
            }
        });
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        *self.deadline.borrow()
    }

    pub(super) fn remaining(&self) -> Option<Duration> {
        self.deadline().map(|deadline| {
            deadline.saturating_duration_since(tokio::time::Instant::now().into_std())
        })
    }

    pub(super) fn expired(&self) -> bool {
        self.deadline()
            .is_some_and(|deadline| tokio::time::Instant::now() >= deadline.into())
    }

    pub(super) fn observe_wait(&self, limit: Duration) -> Option<Duration> {
        match self.remaining() {
            None => Some(limit),
            Some(remaining) if remaining.is_zero() => None,
            Some(remaining) => Some(limit.min(remaining)),
        }
    }

    /// Bounds observation, not ownership. The existing wait future is polled
    /// across a deadline update; it is not restarted.
    pub(super) async fn wait<F: Future>(
        &self,
        limit: Option<Duration>,
        future: F,
    ) -> Option<F::Output> {
        let stage_limit = limit.map(|limit| tokio::time::Instant::now() + limit);
        let mut deadlines = self.deadline.subscribe();
        tokio::pin!(future);
        loop {
            let deadline = deadlines
                .borrow_and_update()
                .map(tokio::time::Instant::from_std);
            let effective = deadline.into_iter().chain(stage_limit).min();
            tokio::select! {
                biased;
                value = &mut future => return Some(value),
                () = async {
                    if let Some(deadline) = effective {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => return None,
                result = deadlines.changed() => {
                    if result.is_err() {
                        return None;
                    }
                }
            }
        }
    }
}

/// 一次外部服务关闭任务真实结果；可多次观测，不因等待超时丢失。
#[derive(Debug, thiserror::Error)]
pub(crate) enum ServiceStopFailure {
    /// 服务自身确认失败（含 worker 明确拒绝）。
    #[error("{0}")]
    Failed(#[source] anyhow::Error),
    /// owned 关闭任务 panic / 被取消。
    #[error(transparent)]
    Panicked(Arc<tokio::task::JoinError>),
}

/// 外部服务关闭的共享完成句柄。
///
/// 关闭任务在 runtime 中只启动一次并常驻于 `ServiceStopSlot`；重复严格关闭 / 重试只再次观测
/// 同一个共享 completion，不重启 stop，也不因等待超时而丢失 owner 或句柄。底层 owned task 与
/// completion 都由 slot 常驻持有；原任务继续运行，等待者负责观测并缓存其结果。
/// 保留 `ServiceStopFailure` 作为 join 的错误接口，供启动失败清理直接转成 anyhow 错误。

#[derive(Clone)]
pub(crate) struct ServiceStopJob {
    completion: Arc<TaskCompletion<Result<(), Arc<ServiceStopFailure>>>>,
}

impl ServiceStopJob {
    pub(crate) fn spawn<Fut>(future: Fut) -> Self
    where
        Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let handle = tokio::spawn(async move {
            future
                .await
                .map_err(|error| Arc::new(ServiceStopFailure::Failed(error)))
        });
        Self {
            completion: Arc::new(TaskCompletion::from_join_handle(handle)),
        }
    }

    pub(super) fn is_same_job(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.completion, &other.completion)
    }

    /// 观测关闭结果；多个调用者共享同一 completion，超时只放弃等待。
    pub(crate) async fn join(&self) -> Result<(), Arc<ServiceStopFailure>> {
        match self.completion.join().await {
            Ok(result) => result.as_ref().clone(),
            Err(join) => Err(Arc::new(ServiceStopFailure::Panicked(join))),
        }
    }
}

/// 单个服务关闭任务的常驻槽位；被 runtime 持有，跨阶段与跨重试保留。
pub(crate) type ServiceStopSlot = Arc<tokio::sync::Mutex<Option<ServiceStopJob>>>;

/// runtime 常驻的执行资源关闭槽位。
#[derive(Clone, Default)]
pub(crate) struct ServiceStopSlots {
    pub(crate) lsp: ServiceStopSlot,
    pub(crate) ssh: ServiceStopSlot,
    pub(crate) executor: ServiceStopSlot,
}

/// 一个并发阶段的真实结果。
///
/// 阶段在各自分支内产生本结构，回到编排线程后按 `order` 统一聚合。它不持有
/// `ShutdownCollector`，因此多个独立阶段可以真正并发发起与并发等待，而不是被一把共享锁串行化。
/// `elapsed` 是该阶段自身的收束耗时，用于日志确认独立阶段确实并发完成。
#[derive(Clone)]
pub(super) struct StageOutcome {
    pub(super) order: usize,
    pub(super) stage: &'static str,
    pub(super) status: StageStatus,
    pub(super) elapsed: Duration,
}

impl StageOutcome {
    pub(super) fn not_started(order: usize, stage: &'static str) -> Self {
        Self {
            order,
            stage,
            status: StageStatus::Skipped,
            elapsed: Duration::ZERO,
        }
    }

    pub(super) fn blocked(
        order: usize,
        stage: &'static str,
        dependencies: &[StageOutcome],
    ) -> Option<Self> {
        let blockers: Vec<_> = dependencies
            .iter()
            .filter(|outcome| !outcome.is_released())
            .map(Self::resource)
            .collect();
        Self::blocked_resources(order, stage, blockers)
    }

    pub(super) fn blocked_resources(
        order: usize,
        stage: &'static str,
        blockers: Vec<ShutdownResourceId>,
    ) -> Option<Self> {
        (!blockers.is_empty()).then_some(Self {
            order,
            stage,
            status: StageStatus::Blocked(blockers),
            elapsed: Duration::ZERO,
        })
    }

    pub(super) fn is_released(&self) -> bool {
        matches!(
            self.status,
            StageStatus::Done | StageStatus::ReleasedWithIssue(_)
        )
    }

    /// 该阶段是否真实确认收束（用于写入链的成功判定）。
    pub(super) fn resource(&self) -> ShutdownResourceId {
        use ShutdownResourceDomain as Domain;
        let domain = match self.order {
            stage_order::AGENT_FRAMEWORK => Domain::Session,
            stage_order::PERSISTENCE | stage_order::DIRECTORY_PREFIX => Domain::Directory,
            stage_order::HISTORY_PREFIX => Domain::History,
            stage_order::CURRENT_PREFIX => Domain::Current,
            stage_order::LIFECYCLE => Domain::Lifecycle,
            stage_order::THREAD_DELIVERY => Domain::ReliableDelivery,
            stage_order::MODEL_CATALOG | stage_order::TOOL_REFRESH => Domain::Catalog,
            stage_order::RECOVERY => Domain::Recovery,
            stage_order::TITLE => Domain::Titles,
            stage_order::LSP_STATE | stage_order::LSP_STOPPED => Domain::Observation,
            stage_order::LSP_STOP => Domain::Lsp,
            stage_order::SSH => Domain::Ssh,
            stage_order::CHATGPT_AUTH | stage_order::ACP_AUTH => Domain::Authentication,
            #[cfg(feature = "bot")]
            stage_order::BOTS => Domain::Bot,
            stage_order::ACP_INSTALL | stage_order::ACP_LOCAL_DETECTION => Domain::Acp,
            stage_order::ACCOUNT_USAGE | stage_order::CALLS_WRITER | stage_order::CALLS_PREFIX => {
                Domain::Calls
            }
            stage_order::STATISTICS_PROJECTION => Domain::Observation,
            stage_order::EXECUTOR => Domain::LocalExecutor,
            stage_order::STORE => Domain::ProductDatabase,
            stage_order::CALLS_STORE => Domain::CallsDatabase,
            _ => Domain::Runtime,
        };
        ShutdownResourceId {
            domain,
            owner_id: self.stage.to_owned(),
            agent_id: None,
            epoch: None,
            resource_id: None,
        }
    }

    pub(super) fn is_done(&self) -> bool {
        matches!(&self.status, StageStatus::Done)
    }
}

/// 并发阶段的终态；失败原因保留 typed / JoinError 事实，留待统一聚合时脱敏记录。
#[derive(Clone)]
pub(super) enum StageStatus {
    /// 阶段真实完成并确认收束。
    Done,
    /// 阶段自身返回错误。
    Failed(Arc<anyhow::Error>),
    ReleasedWithIssue(Arc<anyhow::Error>),
    /// 外部服务关闭任务确认失败。
    ServiceFailure(Arc<ServiceStopFailure>),
    /// Operation was not started because a real upstream resource is not released.
    Blocked(Vec<ShutdownResourceId>),
    /// 阶段未在上限内收束；是否保留 owner/handle 取决于具体阶段。
    TimedOut,
    /// 共享预算已耗尽，取消已广播但未 join。
    Skipped,
}

/// 一次并发阶段推进的汇总结果；回到 `execute_shutdown` 后再写入单一 collector。
///
/// 阶段本身不直接修改 collector，因此它们可以真正并发；这里的字段与 issue 一并由编排线程按
/// 稳定顺序聚合，保证 writer ack 与持久化判定仍由同一 finalize 前置条件决定。
pub(super) struct StageReport {
    pub(super) outcomes: Vec<StageOutcome>,
    pub(super) writer_reclaimed: bool,
    pub(super) calls_reclaimed: bool,
    pub(super) domains: Vec<crate::ResourceCloseReport>,
    pub(super) persistence: StudioPendingPersistence,
}

/// 一个独立阶段分支的并发句柄：完成后返回它贡献的阶段结果。
pub(super) type StageBranch = BoxFuture<'static, Vec<StageOutcome>>;

/// 并发 poll 一组阶段分支直至全部收束，收集它们贡献的阶段结果。
///
/// `FuturesUnordered` 首次 poll 时会把全部已入队的分支一起推进，因此同一依赖层内的阶段在同一
/// 时刻发起，并共享同一首次绝对期限的剩余预算。
pub(super) async fn drain_stage_branches(
    branches: &mut FuturesUnordered<StageBranch>,
) -> Vec<StageOutcome> {
    let mut outcomes = Vec::new();
    while let Some(mut produced) = branches.next().await {
        outcomes.append(&mut produced);
    }
    outcomes
}

/// The shutdown run retains the original stage completion across bounded waits.
pub(super) async fn run_stage_owned<Fut>(
    runtime: StudioRuntime,
    budget: ShutdownBudget,
    order: usize,
    stage: &'static str,
    limit: Option<Duration>,
    // factory 被持有在 async fn 状态里跨 await，必须 `Send`，否则整个 owned 阶段 future 不是
    // `Send`，无法放进要求跨线程的 `BoxFuture`（`StageBranch`）与 `tokio::spawn`。
    make: impl FnOnce(StudioRuntime) -> Fut + Send,
) -> StageOutcome
where
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    if budget.expired() {
        return StageOutcome {
            order,
            stage,
            status: StageStatus::Skipped,
            elapsed: Duration::ZERO,
        };
    }
    let owner = runtime.lifecycle.shutdown_run.clone();
    let job = ShutdownRun::start_stage(runtime, order, make);
    let outcome = join_service_outcome(budget, order, stage, job.clone(), limit).await;
    if let StageStatus::ServiceFailure(failure) = &outcome.status
        && let ServiceStopFailure::Failed(error) = failure.as_ref()
        && super::diagnostics::shutdown_issue_from_error(stage, error).retryable
    {
        owner.forget_retryable_stage(order, &job);
    }
    outcome
}

/// 直接观测已受 scope 监督的 observer，不再 spawn 第二套清理任务。
/// observer 严格路径真实无界，退出路径直接消费同一首次绝对期限。
pub(super) async fn run_observer_stage(
    observations: Arc<RuntimeObservationOwner>,
    budget: ShutdownBudget,
    order: usize,
) -> StageOutcome {
    let started = Instant::now();
    let report = budget.wait(None, observations.close(None)).await;
    let status = match report {
        Some(report) if report.is_clean() => StageStatus::Done,
        Some(report) if !report.failures.is_empty() => {
            let released = report.sealed
                && report.workers_finished
                && report.pending.is_empty()
                && report.failures.iter().all(|failure| !failure.retained);
            let error = Arc::new(ObservationCloseError(report).into());
            if released {
                StageStatus::ReleasedWithIssue(error)
            } else {
                StageStatus::Failed(error)
            }
        }
        _ => StageStatus::TimedOut,
    };
    StageOutcome {
        order,
        stage: "lspState",
        status,
        elapsed: started.elapsed(),
    }
}

/// 并发观测 `ensure_service_stops` 启动的常驻关闭 job；消费真实 typed 结果。
///
/// 多个服务的 join 由调用方用 `FuturesUnordered` 并发 poll，因此它们的等待共享同一首次绝对期限
/// 的剩余预算，一个服务的挂起不占用其他服务的收束预算。超时 / 预算耗尽只放弃等待：共享 completion
/// 与 owned task 由 runtime 槽位常驻持有，后续严格重试可再次观测同一结果，不重启 stop。
pub(super) async fn join_service_outcome(
    budget: ShutdownBudget,
    order: usize,
    stage: &'static str,
    job: ServiceStopJob,
    limit: Option<Duration>,
) -> StageOutcome {
    tracing::info!(
        pid = std::process::id(),
        stage,
        resource = "service",
        "Studio shutdown stage started"
    );
    let started = Instant::now();
    let status = wait_stage(budget, limit, async move {
        match job.join().await {
            Ok(()) => StageStatus::Done,
            Err(failure)
                if order == stage_order::LSP_STOP
                    && matches!(failure.as_ref(), ServiceStopFailure::Failed(error)
                    if matches!(error.downcast_ref::<pl_lsp::runtime::LspRuntimeError>(),
                        Some(pl_lsp::runtime::LspRuntimeError::ReleasedWithIssues { .. }))) =>
            {
                StageStatus::ReleasedWithIssue(Arc::new(anyhow::Error::new(failure)))
            }
            Err(failure) => StageStatus::ServiceFailure(failure),
        }
    })
    .await;
    StageOutcome {
        order,
        stage,
        status,
        elapsed: started.elapsed(),
    }
}

/// 报告内阶段的稳定排序权重；与完成先后无关，保证并发收束下报告顺序可复现。
pub(super) mod stage_order {
    pub(in crate::studio::runtime::lifecycle::shutdown) const AGENT_FRAMEWORK: usize = 0;
    pub(in crate::studio::runtime::lifecycle::shutdown) const PERSISTENCE: usize = 1;
    pub(in crate::studio::runtime::lifecycle::shutdown) const MODEL_CATALOG: usize = 2;
    pub(in crate::studio::runtime::lifecycle::shutdown) const RECOVERY: usize = 3;
    pub(in crate::studio::runtime::lifecycle::shutdown) const TITLE: usize = 5;
    pub(in crate::studio::runtime::lifecycle::shutdown) const LSP_STATE: usize = 10;
    pub(in crate::studio::runtime::lifecycle::shutdown) const LSP_STOP: usize = 11;
    pub(in crate::studio::runtime::lifecycle::shutdown) const LSP_STOPPED: usize = 12;
    pub(in crate::studio::runtime::lifecycle::shutdown) const TOOL_REFRESH: usize = 13;
    pub(in crate::studio::runtime::lifecycle::shutdown) const SSH: usize = 15;
    pub(in crate::studio::runtime::lifecycle::shutdown) const CHATGPT_AUTH: usize = 17;
    pub(in crate::studio::runtime::lifecycle::shutdown) const ACP_AUTH: usize = 18;
    #[cfg(feature = "bot")]
    pub(in crate::studio::runtime::lifecycle::shutdown) const BOTS: usize = 19;
    pub(in crate::studio::runtime::lifecycle::shutdown) const ACP_INSTALL: usize = 20;
    pub(in crate::studio::runtime::lifecycle::shutdown) const ACCOUNT_USAGE: usize = 21;
    pub(in crate::studio::runtime::lifecycle::shutdown) const ACP_LOCAL_DETECTION: usize = 22;
    pub(in crate::studio::runtime::lifecycle::shutdown) const EXECUTOR: usize = 23;
    pub(in crate::studio::runtime::lifecycle::shutdown) const STORE: usize = 24;
    pub(in crate::studio::runtime::lifecycle::shutdown) const CALLS_STORE: usize = 25;
    pub(in crate::studio::runtime::lifecycle::shutdown) const LIFECYCLE: usize = 26;
    pub(in crate::studio::runtime::lifecycle::shutdown) const THREAD_DELIVERY: usize = 27;
    pub(in crate::studio::runtime::lifecycle::shutdown) const DIRECTORY_PREFIX: usize = 28;
    pub(in crate::studio::runtime::lifecycle::shutdown) const CALLS_WRITER: usize = 29;
    pub(in crate::studio::runtime::lifecycle::shutdown) const CALLS_PREFIX: usize = 30;
    pub(in crate::studio::runtime::lifecycle::shutdown) const STATISTICS_PROJECTION: usize = 31;
    pub(in crate::studio::runtime::lifecycle::shutdown) const HISTORY_PREFIX: usize = 32;
    pub(in crate::studio::runtime::lifecycle::shutdown) const CURRENT_PREFIX: usize = 33;
}

/// 在常驻槽位上只启动一次真正的 stop 工作；已存在则返回同一共享句柄。
pub(super) async fn ensure_service_stop(
    slot: &ServiceStopSlot,
    start: impl FnOnce() -> ServiceStopJob,
) -> ServiceStopJob {
    let mut guard = slot.lock().await;
    if let Some(job) = guard.as_ref() {
        return job.clone();
    }
    let job = start();
    *guard = Some(job.clone());
    job
}

async fn wait_stage(
    budget: ShutdownBudget,
    limit: Option<Duration>,
    wait: impl Future<Output = StageStatus>,
) -> StageStatus {
    budget
        .wait(limit, wait)
        .await
        .unwrap_or(StageStatus::TimedOut)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test(start_paused = true)]
    async fn exit_deadline_bounds_an_existing_strict_wait_without_cancelling_the_job() {
        let budget = ShutdownBudget::unbounded();
        let (release, released) = oneshot::channel();
        let job = ServiceStopJob::spawn(async move {
            released.await?;
            Ok(())
        });
        let observing =
            join_service_outcome(budget.clone(), stage_order::SSH, "ssh", job.clone(), None);
        tokio::pin!(observing);
        assert!(futures::poll!(&mut observing).is_pending());

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        budget.set_deadline(deadline.into_std());
        budget.set_deadline((deadline + Duration::from_secs(20)).into_std());
        assert!(futures::poll!(&mut observing).is_pending());
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(matches!(observing.await.status, StageStatus::TimedOut));
        assert!(!job.completion.is_finished());

        release.send(()).unwrap();
        assert!(job.join().await.is_ok());
    }

    #[tokio::test]
    async fn timed_out_service_wait_retains_original_business_error_for_retry() {
        let slot = ServiceStopSlot::default();
        let (release, gate) = oneshot::channel();
        let job = ensure_service_stop(&slot, || {
            ServiceStopJob::spawn(async move {
                gate.await.unwrap();
                Err(anyhow::Error::from(std::io::Error::from_raw_os_error(13)))
            })
        })
        .await;
        let outcome = join_service_outcome(
            ShutdownBudget::unbounded(),
            stage_order::SSH,
            "ssh",
            job,
            Some(Duration::ZERO),
        )
        .await;
        assert!(matches!(outcome.status, StageStatus::TimedOut));

        // The slot, not the abandoned stage waiter, owns the original stop.
        let retry = ensure_service_stop(&slot, || panic!("service stop must not restart")).await;
        release.send(()).unwrap();
        let first = tokio::time::timeout(Duration::from_secs(5), retry.join())
            .await
            .expect("original service stop did not finish")
            .unwrap_err();
        let again = retry.join().await.unwrap_err();
        assert!(Arc::ptr_eq(&first, &again));
        let ServiceStopFailure::Failed(error) = first.as_ref() else {
            panic!("business failure was replaced by a join failure");
        };
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .expect("original typed service error")
                .raw_os_error(),
            Some(13)
        );
    }

    #[tokio::test]
    async fn service_panic_replays_original_join_error() {
        let (published, task_id) = oneshot::channel();
        let job = ServiceStopJob::spawn(async move {
            published.send(tokio::task::id()).unwrap();
            panic!("original service stop panic");
        });
        let first = tokio::time::timeout(Duration::from_secs(5), job.join())
            .await
            .expect("panicking service stop did not finish")
            .unwrap_err();
        let again = job.clone().join().await.unwrap_err();
        let (ServiceStopFailure::Panicked(first), ServiceStopFailure::Panicked(again)) =
            (first.as_ref(), again.as_ref())
        else {
            panic!("task panic was replaced by a business failure");
        };
        assert!(first.is_panic());
        assert_eq!(first.id(), task_id.await.unwrap());
        assert!(Arc::ptr_eq(first, again));
        assert!(first.to_string().contains("original service stop panic"));
    }
}
