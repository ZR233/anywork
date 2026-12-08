//! 信号源适配。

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
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        watch::Receiver::changed(self)
            .await
            .map_err(|_| SignalClosed)
    }

    fn mark_current(&mut self) {
        self.borrow_and_update();
    }
}

/// 总线 Signal 订阅适配为拉取信号。
impl PullSignal for Subscription<(), Signal> {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        Subscription::changed(self).await.map_err(|_| SignalClosed)
    }

    fn mark_current(&mut self) {
        Subscription::mark_current(self);
    }
}
