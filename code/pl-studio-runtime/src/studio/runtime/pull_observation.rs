//! 产品侧对 [`pl_observation`] 的薄适配。
//!
//! 门控算法（先登记 → `mark_current` → 读 owner、单在途、关闭先撤销准入再 join
//! 已接纳读取并释放登记）以及信号关闭错误类型全部复用 `pl-observation`；本模块
//! 只保留产品自有信号源的 `PullSignal` 实现，不再重复定义一套生命周期 gate。

use std::future::Future;

use pl_observation::{PullSignal, SignalClosed};

use crate::studio::product_event_bus::ThreadMetadataSignal;

impl PullSignal for ThreadMetadataSignal {
    fn changed(&mut self) -> impl Future<Output = Result<(), SignalClosed>> + Send {
        async move { self.receiver().changed().await.map_err(|_| SignalClosed) }
    }

    fn mark_current(&mut self) {
        self.receiver().borrow_and_update();
    }
}
