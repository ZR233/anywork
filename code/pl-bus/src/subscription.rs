//! 独占订阅：接收、非等待接收、信号标记与代次回收。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use tokio::sync::broadcast;
use tokio::sync::watch;

use crate::bus::{BusInner, unlock_poisoned};
use crate::channel::Policy;
use crate::family::{Broadcast, Latest, Signal};
use crate::{RecvError, TryRecvError};

pub(crate) type Reclaim = Box<dyn FnOnce() + Send + Sync + 'static>;

/// 一个通道的独占订阅凭证。
///
/// `Subscription` 不可克隆：需要另一个消费者时再次订阅。订阅只持有 Tokio
/// 接收端、registry 的弱引用、代次回收凭证、独立关闭信号与代次退役状态，
/// 不强持 Bus 或 sender。取消一次等待不注销登记、不消费未交付值；丢弃凭证
/// 先在 registry 锁外销毁接收端，再按登记代次回收通道（回收不到别人的代次）。
/// 显式 [`Bus::close`](crate::Bus::close)、按键 [`Bus::retire`](crate::Bus::retire)
/// 或最后一个总线强引用释放后，接收端返回 [`RecvError::Closed`]，尚未接纳的
/// 候选（即使 Tokio 缓冲里还有帧）被作废。
pub struct Subscription<T, P: Policy>
where
    T: Send + Sync + 'static,
{
    receiver: Option<P::Receiver<T>>,
    /// 独立关闭信号：close 或 Bus 释放经它唤醒等待中的接收者。`None` 表示已构造为关闭句柄。
    closed_rx: Option<watch::Receiver<bool>>,
    /// 当前代次退役信号：Bus::retire 摘除本代次后在锁外发出唤醒。
    retired_rx: Option<watch::Receiver<bool>>,
    /// 与 registry gate 线性化的本代次退役标志。
    retired_flag: Option<Arc<AtomicBool>>,
    reclaim: Option<Reclaim>,
    bus: Weak<BusInner>,
    /// 首帧可以直接取当前缓冲值；之后严格等待新的变化（仅 Latest 使用）。
    first_frame: bool,
}

impl<T, P: Policy> Subscription<T, P>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn new(
        receiver: P::Receiver<T>,
        reclaim: Reclaim,
        bus: Weak<BusInner>,
        closed_rx: watch::Receiver<bool>,
        retired_flag: Arc<AtomicBool>,
        retired_rx: watch::Receiver<bool>,
    ) -> Self {
        Self {
            receiver: Some(receiver),
            closed_rx: Some(closed_rx),
            retired_rx: Some(retired_rx),
            retired_flag: Some(retired_flag),
            reclaim: Some(reclaim),
            bus,
            first_frame: true,
        }
    }

    /// 构造一个已关闭的订阅句柄（无堆分配、无临时总线）。
    ///
    /// 所有 `recv` / `try_recv` / `changed` 调用立即返回 `Closed`。
    pub fn closed() -> Self {
        Self {
            receiver: None,
            closed_rx: None,
            retired_rx: None,
            retired_flag: None,
            reclaim: None,
            bus: Weak::new(),
            first_frame: false,
        }
    }

    fn receiver(&mut self) -> &mut P::Receiver<T> {
        self.receiver.as_mut().expect("live subscription receiver")
    }

    /// 关闭或本代次退役信号已发出（快速路径）。
    fn closed_signalled(&mut self) -> bool {
        let Some(closed_rx) = self.closed_rx.as_mut() else {
            return true;
        };
        let Some(retired_rx) = self.retired_rx.as_mut() else {
            return true;
        };
        let Some(retired_flag) = self.retired_flag.as_ref() else {
            return true;
        };
        *closed_rx.borrow_and_update()
            || *retired_rx.borrow_and_update()
            || retired_flag.load(Ordering::Acquire)
    }

    /// 接纳裁决：与 `close` / `retire` 共用 registry gate 的互斥锁，确定候选与
    /// 关闭或代次退役的真实先后。总线已释放同样拒绝接纳。
    fn admitted(&self) -> bool {
        let Some(retired_flag) = self.retired_flag.as_ref() else {
            return false;
        };
        let Some(inner) = self.bus.upgrade() else {
            return false;
        };
        let state = inner.registry.lock().unwrap_or_else(unlock_poisoned);
        !state.closed && !retired_flag.load(Ordering::Acquire)
    }

    fn admit<R, E: PartialEq>(&self, candidate: Result<R, E>, closed: E) -> Result<R, E> {
        // An already-closed source needs no gate; a rejected value drops after
        // admitted() has released the guard.
        if candidate.as_ref().err() == Some(&closed) || self.admitted() {
            candidate
        } else {
            Err(closed)
        }
    }
}

impl<T, P: Policy> std::fmt::Debug for Subscription<T, P>
where
    T: Send + Sync + 'static,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("policy", &std::any::type_name::<P>())
            .field("closed", &self.receiver.is_none())
            .finish_non_exhaustive()
    }
}

impl<T, P: Policy> Drop for Subscription<T, P>
where
    T: Send + Sync + 'static,
{
    fn drop(&mut self) {
        // 先在 registry 锁外销毁接收端（Tokio 自行清理未读槽位），随后按
        // 登记代次回收。
        self.receiver.take();
        if let Some(reclaim) = self.reclaim.take() {
            reclaim();
        }
    }
}

impl<T: Send + Sync + 'static> Subscription<T, Latest> {
    /// 等待下一个值。
    ///
    /// 首次调用返回当前缓冲值（活动通道的新观察可获得当前值）；没有值时
    /// 等待第一次发布。之后每次调用等待新的发布，中间值可合并。等待是取消
    /// 安全的：取消不消费未交付值。关闭或代次退役先于接纳发生时作废候选并返回
    /// [`RecvError::Closed`]。
    pub async fn recv(&mut self) -> Result<Arc<T>, RecvError> {
        loop {
            if self.closed_signalled() {
                return Err(RecvError::Closed);
            }
            if self.first_frame {
                self.first_frame = false;
            } else {
                // 字段级分割借用：接收端、关闭信号与退役信号是 self 的不同字段。
                let receiver = self.receiver.as_mut().expect("live subscription receiver");
                let closed_rx = self.closed_rx.as_mut().expect("live closed signal");
                let retired_rx = self.retired_rx.as_mut().expect("live retired signal");
                tokio::select! {
                    biased;
                    _ = closed_rx.changed() => return Err(RecvError::Closed),
                    _ = retired_rx.changed() => return Err(RecvError::Closed),
                    changed = receiver.changed() => {
                        changed.map_err(|_| RecvError::Closed)?;
                    }
                }
            }
            // 不跨 await 持有 watch borrow：先克隆出值，再释放 borrow。
            let current = self.receiver().borrow_and_update().clone();
            if let Some(value) = current {
                // 接纳 gate：与 close / retire 在同一 registry 锁上裁决先后。
                if !self.admitted() {
                    // 候选作废：在锁外随返回路径析构。
                    return Err(RecvError::Closed);
                }
                return Ok(value);
            }
            // 当前无值：回到等待。
        }
    }

    /// 不等待地领取当前值。
    ///
    /// 首次调用返回当前缓冲值；没有值或没有新发布时返回
    /// [`TryRecvError::Empty`]。关闭或代次退役后的缓冲帧作废；
    /// `has_changed == false` 与关闭/退役同时发生的窗口同样由接纳 gate 裁决。
    pub fn try_recv(&mut self) -> Result<Arc<T>, TryRecvError> {
        if self.closed_signalled() {
            return Err(TryRecvError::Closed);
        }
        if !self.first_frame {
            match self.receiver().has_changed() {
                Ok(true) => {}
                Ok(false) => {
                    return self.admit(Err(TryRecvError::Empty), TryRecvError::Closed);
                }
                Err(_) => {
                    // 发送端已退役：显式关闭、按键退役或自然释放。
                    return Err(TryRecvError::Closed);
                }
            }
        }
        self.first_frame = false;
        let current = self.receiver().borrow_and_update().clone();
        self.admit(current.ok_or(TryRecvError::Empty), TryRecvError::Closed)
    }
}

impl<T: Send + Sync + 'static> Subscription<T, Broadcast> {
    /// 等待下一帧，按同一通道发送顺序交付。
    ///
    /// 落后于有界缓冲时返回 [`RecvError::Lagged`]，随后从最老的未覆盖帧
    /// 继续。等待是取消安全的：取消不消费未交付帧。关闭或代次退役先于接纳发生时
    /// 作废候选（即使 Tokio 缓冲里还有帧）并返回 [`RecvError::Closed`]；
    /// 已先完成接纳的帧不受随后关闭或退役影响。
    pub async fn recv(&mut self) -> Result<Arc<T>, RecvError> {
        if self.closed_signalled() {
            return Err(RecvError::Closed);
        }
        let receiver = self.receiver.as_mut().expect("live subscription receiver");
        let closed_rx = self.closed_rx.as_mut().expect("live closed signal");
        let retired_rx = self.retired_rx.as_mut().expect("live retired signal");
        let candidate = tokio::select! {
            biased;
            _ = closed_rx.changed() => return Err(RecvError::Closed),
            _ = retired_rx.changed() => return Err(RecvError::Closed),
            result = receiver.recv() => result,
        };
        use broadcast::error::RecvError as TokioError;
        self.admit(candidate, TokioError::Closed)
            .map_err(|error| match error {
                TokioError::Lagged(missed) => RecvError::Lagged { missed },
                TokioError::Closed => RecvError::Closed,
            })
    }

    /// 不等待地领取下一帧；空缓冲、关闭/退役与滞后分别报错。
    ///
    /// 关闭或代次退役优先于滞后报告：落后分支同样经接纳 gate 裁决，关闭/退役
    /// 先发生则未交付缓冲作废并返回 [`TryRecvError::Closed`]。
    pub fn try_recv(&mut self) -> Result<Arc<T>, TryRecvError> {
        if self.closed_signalled() {
            return Err(TryRecvError::Closed);
        }
        use broadcast::error::TryRecvError as TokioError;
        let candidate = self.receiver().try_recv();
        self.admit(candidate, TokioError::Closed)
            .map_err(|error| match error {
                TokioError::Empty => TryRecvError::Empty,
                TokioError::Lagged(missed) => TryRecvError::Lagged { missed },
                TokioError::Closed => TryRecvError::Closed,
            })
    }
}

impl Subscription<(), Signal> {
    /// 等待下一次唤醒；唤醒可合并，不计数、不存消息。
    ///
    /// 关闭、按键退役或最后一个总线强引用释放后返回 [`RecvError::Closed`]。
    /// 等待是取消安全的。
    pub async fn changed(&mut self) -> Result<(), RecvError> {
        if self.closed_signalled() {
            return Err(RecvError::Closed);
        }
        let receiver = self.receiver.as_mut().expect("live subscription receiver");
        let closed_rx = self.closed_rx.as_mut().expect("live closed signal");
        let retired_rx = self.retired_rx.as_mut().expect("live retired signal");
        tokio::select! {
            biased;
            _ = closed_rx.changed() => Err(RecvError::Closed),
            _ = retired_rx.changed() => Err(RecvError::Closed),
            changed = receiver.changed() => match changed {
                Ok(()) => {
                    if !self.admitted() {
                        return Err(RecvError::Closed);
                    }
                    Ok(())
                }
                Err(_) => Err(RecvError::Closed),
            },
        }
    }

    /// 在读取领域状态之前消费当前唤醒，使读取期间发生的变化仍保留为未读。
    ///
    /// 供“先登记、再标记、后读 owner”的拉取观察使用。
    pub fn mark_current(&mut self) {
        if let Some(receiver) = self.receiver.as_mut() {
            receiver.borrow_and_update();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::Bus;
    use std::time::Duration;

    crate::channel_family!(SUB_LATEST: u32 => u64, Latest);
    crate::channel_family!(SUB_BROADCAST: u32 => u64, Broadcast(4));
    crate::channel_family!(SUB_BROADCAST_TWO: u32 => u64, Broadcast(2));
    crate::channel_family!(SUB_SIGNAL: u32 => (), Signal);

    #[tokio::test]
    async fn latest_first_recv_returns_the_current_buffered_value() {
        let bus = Bus::new();
        // 活动通道上有当前值：新观察的首次 recv 直接获得该值，
        // 而不是等待新的发布。
        let holder = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        bus.publish(SUB_LATEST.at(1), 10).unwrap();
        let mut receiver = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        assert_eq!(*receiver.recv().await.unwrap(), 10);
        drop(holder);
    }

    #[tokio::test]
    async fn latest_first_recv_waits_when_no_value_and_merges_intermediate_values() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        // 确定性握手：等待任务先 poll 到 pending（等待已注册），再继续发布。
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
        let receiving = tokio::spawn(async move {
            let mut waiting = Box::pin(receiver.recv());
            assert!(futures::poll!(&mut waiting).is_pending());
            ready_tx.send(()).expect("test driver is alive");
            waiting.await
        });
        ready_rx.await.expect("receiver must enter the wait first");
        bus.publish(SUB_LATEST.at(1), 1).unwrap();
        bus.publish(SUB_LATEST.at(1), 2).unwrap();
        bus.publish(SUB_LATEST.at(1), 3).unwrap();
        assert_eq!(*receiving.await.unwrap().unwrap(), 3);
    }

    #[tokio::test]
    async fn latest_cancelled_wait_keeps_the_value_unconsumed() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        let mut receiving = Box::pin(receiver.recv());
        assert!(futures::poll!(&mut receiving).is_pending());
        bus.publish(SUB_LATEST.at(1), 1).unwrap();
        drop(receiving);
        // 通知已到达但值未被消费：再次 recv 直接取得。
        assert_eq!(*receiver.recv().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn latest_try_recv_reports_empty_then_delivers() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
        bus.publish(SUB_LATEST.at(1), 5).unwrap();
        assert_eq!(*receiver.try_recv().unwrap(), 5);
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
    }

    #[tokio::test]
    async fn broadcast_delivers_in_order_and_reports_precise_lag() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_BROADCAST.at(1)).unwrap();
        let mut trying = bus.subscribe(SUB_BROADCAST.at(1)).unwrap();
        assert_eq!(trying.try_recv(), Err(TryRecvError::Empty));
        for sequence in 1..=(4u64 + 1) {
            bus.publish(SUB_BROADCAST.at(1), sequence).unwrap();
        }
        assert!(matches!(
            receiver.recv().await,
            Err(RecvError::Lagged { missed: 1 })
        ));
        assert!(matches!(
            trying.try_recv(),
            Err(TryRecvError::Lagged { missed: 1 })
        ));
        for sequence in 2..=(4u64 + 1) {
            assert_eq!(*receiver.recv().await.unwrap(), sequence);
            assert_eq!(*trying.try_recv().unwrap(), sequence);
        }
    }

    #[tokio::test]
    async fn broadcast_lag_is_rejected_after_close_gate_before_wake() {
        let bus = Bus::new();
        let mut receiving = bus.subscribe(SUB_BROADCAST_TWO.at(1)).unwrap();
        let mut trying = bus.subscribe(SUB_BROADCAST_TWO.at(1)).unwrap();
        for sequence in 1..=3 {
            bus.publish(SUB_BROADCAST_TWO.at(1), sequence).unwrap();
        }

        // Close the gate without waking the watch or retiring the lagged ring.
        let inner = receiving.bus.upgrade().unwrap();
        inner.registry.lock().unwrap().closed = true;
        assert_eq!(receiving.recv().await, Err(RecvError::Closed));
        assert_eq!(trying.try_recv(), Err(TryRecvError::Closed));
    }

    #[tokio::test]
    async fn broadcast_cancelled_wait_keeps_the_frame_unconsumed() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_BROADCAST.at(1)).unwrap();
        let mut receiving = Box::pin(receiver.recv());
        assert!(futures::poll!(&mut receiving).is_pending());
        bus.publish(SUB_BROADCAST.at(1), 1).unwrap();
        drop(receiving);
        assert_eq!(*receiver.recv().await.unwrap(), 1);
    }

    #[tokio::test]
    async fn signal_mark_current_holds_updates_that_happen_during_the_read() {
        let bus = Bus::new();
        let mut signal = bus.subscribe(SUB_SIGNAL.at(1)).unwrap();
        bus.notify(SUB_SIGNAL.at(1)).unwrap();
        signal.mark_current();
        // “读取期间”发生的变化：标记已消费当前唤醒，新变化保留为未读。
        let read = tokio::time::timeout(Duration::from_secs(5), signal.changed());
        let mut changing = Box::pin(read);
        assert!(futures::poll!(&mut changing).is_pending());
        bus.notify(SUB_SIGNAL.at(1)).unwrap();
        assert!(matches!(changing.await, Ok(Ok(()))));
    }
}
