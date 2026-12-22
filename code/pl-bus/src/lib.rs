//! 进程内类型化通道总线：通道按需创建、按代次回收，与业务完全无关。
//!
//! 总线只认识 [`ChannelFamily`] 声明的通道键，不维护业务副本、不执行业务
//! 回调、不持久化任何消息。`K` 只需要 `Clone + Eq + Hash + Send + Sync +
//! 'static`，`T` 只需要 `Send + Sync + 'static`：不要求事件 trait、`Clone`
//! 或序列化；值通过 [`Arc<T>`](std::sync::Arc) 共享。
//!
//! **值消息合同（调用者义务，非类型系统能证明的性质）**：`K`/`T` 是消息
//! 值/不可变事实，不直接或间接持有 Bus、订阅、receiver、任务/执行/IO 等
//! 业务资源的强句柄，不携带执行任意用户回调的能力；`K`/`T` 的 `Drop`
//! （含字段最终析构）不得阻塞、不得重入总线或反向获取可能与发送/接收
//! 冲突的业务锁。正常释放内存与无重入的自定义 `Drop`（例如计数）允许。
//! 需要引用会话/执行等身份时发送 ID 或无所有权的值描述。完整合同与
//! 架构反例见 [`channel`] 模块文档。
//!
//! 交付策略由声明处的类型标记决定：
//!
//! | 策略 | 语义 |
//! | --- | --- |
//! | [`Latest`] | 保存最近一个值；中间值可合并；新观察可获得当前缓冲值，但不是跨空闲期的业务缓存 |
//! | [`Broadcast`] | 有界逐条交付，按同一通道发送顺序；慢消费者得到显式 [`RecvError::Lagged`] |
//! | [`Signal`] | 只传递可合并的变化唤醒，消息固定为 `()` |
//!
//! 关键合同：
//!
//! - **惰性与回收**：无订阅者的发布不创建 family 或 entry，也不为消息构造
//!   `Arc`；最后一个接收者释放后按登记代次回收 entry，空表回收 family；
//!   不设全局清扫任务。[`ChannelFamily::at`] 只构造键，不分配、不查表。
//! - **显式关闭**：[`Bus::close`] 同步拒绝所有新准入并唤醒等待者，幂等。
//!   关闭先在 registry gate 内置位并摘除通道表，再经独立关闭信号唤醒
//!   等待者。接收端获取候选后在同一 gate 内与关闭裁决先后：关闭先发生
//!   则弃候选返回 [`RecvError::Closed`]（即使 Tokio 缓冲里还有帧），已
//!   先完成接纳的帧不被撤销。关闭只作逻辑失效：不强行回收调用者仍持有
//!   的 receiver 或已交付的 `Arc`，受管观察自行 join 并 drop 自己的
//!   receiver。[`PublishOutcome::Delivered`] 只表示接纳发生在关闭之前，
//!   不代表消费、确认或持久化。最后一个总线强引用自然释放同样令订阅
//!   正常结束。`has_subscribers` 只是优化提示，不构成正确性前提。
//! - **代次防 ABA**：旧代次的回收凭证只能回收自己创建的那一代 entry；
//!   回收与新登记交错时旧凭证不会删除新代次。
//! - **取消安全**：取消一次 `recv`/`changed` 等待不注销订阅，也不消费尚未
//!   交付的值。
//!
//! 基础库禁止出现业务类型、字符串通道约定、全局实例或作用域校验：键的
//! 语义检查由业务 Owner 在总线之外完成。可靠任务队列、持久化与跨进程
//! 传输不属于本库。

mod bus;
mod channel;
mod family;
mod subscription;

pub use bus::{Bus, BusStats};
pub use channel::{Policy, ValuePolicy};
pub use family::{Broadcast, ChannelFamily, ChannelKey, Latest, Signal};
pub use subscription::Subscription;

/// `subscribe`/`publish`/`notify` 被已关闭的总线拒绝。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusClosed;

impl std::fmt::Display for BusClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("bus is closed")
    }
}

impl std::error::Error for BusClosed {}

/// 一次发布的接纳结果。
///
/// 成功只表示当前代次的通道接纳了值：不承诺任何接收者读过，`receivers`
/// 不是精确送达清单，也不代表业务完成或持久化。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcome {
    /// 值被当前代次的通道接纳；`receivers` 是发送时刻的接收者数。
    ///
    /// `receivers` 是接纳瞬间的近似值：最后一个接收者刚 drop、其代次回收尚未
    /// 取得 registry gate 的窗口内，Latest 与 Signal 可能出现 `receivers: 0`
    /// （watch 发送不检查接收者数），此时值仍被该代次通道接纳。Broadcast 不会
    /// 出现 `receivers: 0`：接收者已消失时 Tokio `broadcast::Sender::send`
    /// 返回 `SendError`，本库映射为 [`PublishOutcome::NoSubscribers`]。
    Delivered {
        /// 发送时刻的接收者数。
        receivers: usize,
    },
    /// 通道没有接收者：不创建 family 或 entry，值不进入任何缓冲。
    NoSubscribers,
}

impl std::fmt::Display for PublishOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PublishOutcome::Delivered { receivers } => {
                write!(f, "delivered to {receivers} receivers")
            }
            PublishOutcome::NoSubscribers => f.write_str("no subscribers"),
        }
    }
}

/// 等待接收的错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecvError {
    /// 总线已显式关闭或最后一个强引用已释放：未交付的缓冲被作废。
    Closed,
    /// 逐条交付的接收者落后：`missed` 是被覆盖而跳过的帧数。
    Lagged {
        /// 被覆盖而未交付的帧数。
        missed: u64,
    },
}

impl std::fmt::Display for RecvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecvError::Closed => f.write_str("channel closed"),
            RecvError::Lagged { missed } => {
                write!(f, "receiver lagged behind by {missed} frames")
            }
        }
    }
}

impl std::error::Error for RecvError {}

/// 非等待接收的错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TryRecvError {
    /// 当前没有可交付的帧。
    Empty,
    /// 总线已显式关闭或最后一个强引用已释放：未交付的缓冲被作废。
    Closed,
    /// 逐条交付的接收者落后：`missed` 是被覆盖而跳过的帧数。
    Lagged {
        /// 被覆盖而未交付的帧数。
        missed: u64,
    },
}

impl std::fmt::Display for TryRecvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TryRecvError::Empty => f.write_str("no frame available"),
            TryRecvError::Closed => f.write_str("channel closed"),
            TryRecvError::Lagged { missed } => {
                write!(f, "receiver lagged behind by {missed} frames")
            }
        }
    }
}

impl std::error::Error for TryRecvError {}
