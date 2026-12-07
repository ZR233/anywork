//! 信号源适配与通用观察帧概念。

use std::future::Future;

use pl_bus::{Signal, Subscription};
use tokio::sync::watch;

use crate::pull::PullSignal;

/// 信号源已关闭：观察等待不再恢复。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalClosed;

impl std::fmt::Display for SignalClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("pull signal closed")
    }
}

impl std::error::Error for SignalClosed {}

/// 既有 Owner watch 直接适配为拉取信号：不经 Bus，也不启动搬运任务。
impl<T: Send + Sync> PullSignal for watch::Receiver<T> {
    fn changed(&mut self) -> impl Future<Output = Result<(), SignalClosed>> + Send {
        async {
            watch::Receiver::changed(self)
                .await
                .map_err(|_| SignalClosed)
        }
    }

    fn mark_current(&mut self) {
        self.borrow_and_update();
    }
}

/// 总线 Signal 订阅适配为拉取信号。
impl PullSignal for Subscription<(), Signal> {
    fn changed(&mut self) -> impl Future<Output = Result<(), SignalClosed>> + Send {
        async { Subscription::changed(self).await.map_err(|_| SignalClosed) }
    }

    fn mark_current(&mut self) {
        Subscription::mark_current(self);
    }
}

/// 通用观察帧概念：领域按需选择实际承载的变体。
///
/// `Snapshot` 是权威基线；`Lagged` 仅用于逐条流；`Deleted` 是领域终态、
/// `Closed` 是资源终态；临时读取失败用 `Failure` 表达并按领域规则恢复。
/// stamp/value/error 由具体领域提供，本库不定义业务版本语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationFrame<Stamp, Value, Error> {
    /// 权威基线帧。
    Snapshot {
        /// 与 value 同一切面的版本标记。
        stamp: Stamp,
        /// 已提交切面的值。
        value: Value,
    },
    /// 逐条流落后：`missed` 是明确缺失的帧数。
    Lagged {
        /// 缺失帧数；无精确计数时领域应选择其他变体而不是伪造。
        missed: u64,
    },
    /// 领域删除终态。
    Deleted {
        /// 删除发生时的版本标记（若有）。
        stamp: Option<Stamp>,
    },
    /// 类型化的临时读取失败。
    Failure(Error),
    /// 观察资源正常结束。
    Closed,
}
