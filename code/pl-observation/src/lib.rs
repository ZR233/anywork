//! 通用拉取观察：信号唤醒后读取权威 owner，总线与业务状态分离。
//!
//! 本库不存储业务事实、不复制取消状态机：生命周期原语（取消令牌等）复用
//! [`pl_lifecycle`]，唤醒源由 [`pl_bus::Signal`] 订阅或既有 watch 经最小
//! [`PullSignal`](pull::PullSignal) 接口适配。观察算法保持既有不变量：
//!
//! - **先登记，再标记，后读取**：订阅信号在首次读取之前完成；
//!   [`mark_current`](pull::PullSignal::mark_current) 在读取 owner 之前消费
//!   当前唤醒，使读取期间发生的变化仍保留为未读。
//! - **单在途**：同一观察同时只允许一个读取；重入返回调用方提供的
//!   `busy` 错误，不排队、不隐式等待。
//! - **错误恢复**：读取失败或等待被取消后，`needs_read` 保持为真，下一个
//!   调用者负责重读；信号本身不被消费为“已处理”。
//! - **关闭**：`close` 先撤销准入并唤醒等待，再 join 已接纳的读取自然
//!   收束并释放登记；不取消业务 owner。显式关闭、信号源关闭与取消令牌
//!   都令等待返回 `Ok(None)`（观察终止）。
//!
//! 领域义务（不在本库内）：首次打开的身份/权限/只读准入、value 与 stamp
//! 来自同一已提交切面、同一 owner+key 的 revision 不倒退、epoch 改变只由
//! 明确重建基线接纳、`Deleted` 与临时读取错误的区分。错误类型由调用方
//! 提供（`E` 泛型），产品边界负责映射。

pub mod pull;
pub mod source;

pub use pull::{ObservationGate, PullSignal, PullStep};
pub use source::{ObservationFrame, SignalClosed};
