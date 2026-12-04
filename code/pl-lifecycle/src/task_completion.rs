use std::sync::Arc;

use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use tokio::{
    task::{AbortHandle, JoinError, JoinHandle},
    time::{Instant, timeout_at},
};

type JoinResult<T> = Result<Arc<T>, Arc<JoinError>>;

/// 保留一个 Tokio 任务的真实退出结果，供多个等待者反复读取。
///
/// 只轮询传入的原任务句柄，不启动额外任务，不登记到作用域。丢弃单个等待者
/// 不会丢失结果；丢弃此对象也不会取消原任务。业务取消与资源清理由调用方负责。
pub struct TaskCompletion<T: Send + Sync + 'static> {
    abort: AbortHandle,
    completion: Shared<BoxFuture<'static, JoinResult<T>>>,
}

impl<T: Send + Sync + 'static> TaskCompletion<T> {
    /// 接管已启动任务的唯一 join 句柄。
    pub fn from_join_handle(task: JoinHandle<T>) -> Self {
        let abort = task.abort_handle();
        let completion = async move { task.await.map(Arc::new).map_err(Arc::new) }
            .boxed()
            .shared();
        Self { abort, completion }
    }

    /// 等待原任务退出并重放同一个值或原始 Tokio 错误。
    ///
    /// 每个等待者只克隆结果的 `Arc`，不需要 `T: Clone`。若 `T` 自身包含
    /// 业务错误，原样保留，不与 Tokio 的取消或 panic 合并。
    pub async fn join(&self) -> Result<Arc<T>, Arc<JoinError>> {
        self.completion.clone().await
    }

    /// 等待到绝对截止时刻。若同轮轮询已可获得结果，优先返回该结果。
    ///
    /// `None` 表示本次等待到期，不取消任务、不写入终态，也不记录实际退出时刻。
    ///
    /// # Panics
    ///
    /// 和 Tokio 定时器一样，需要在启用了时间驱动的 Tokio 运行时中等待。
    pub async fn join_until(&self, deadline: Instant) -> Option<Result<Arc<T>, Arc<JoinError>>> {
        timeout_at(deadline, self.join()).await.ok()
    }

    /// 只尝试立即取得原任务的终态，不异步等待。
    ///
    /// `None` 只表示这次没有取得结果：即使原任务已退出，一次轮询也可能因
    /// 并发轮询或 Tokio 协作预算暂时未就绪。
    pub fn try_join(&self) -> Option<Result<Arc<T>, Arc<JoinError>>> {
        if !self.is_finished() {
            return None;
        }
        self.completion.clone().now_or_never()
    }

    /// 原 Tokio 任务已结束（包括任务 future 的析构）。
    ///
    /// 与是否已经读取 join 结果无关，不代表任务启动的其他工作或领域资源已清理。
    pub fn is_finished(&self) -> bool {
        self.abort.is_finished()
    }

    /// 显式请求 Tokio 中止原任务，不等待退出。
    ///
    /// 原任务可能先正常退出；已开始的 `spawn_blocking` 任务不会被该请求中止。
    /// 需要确认真实退出结果时，仍须调用 [`Self::join`] 或其有界版本。
    pub fn abort(&self) {
        self.abort.abort();
    }
}
