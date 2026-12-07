//! 独占订阅：接收、非等待接收、信号标记与代次回收。

use std::sync::PoisonError;
use std::sync::{Arc, Weak};

use tokio::sync::broadcast;
use tokio::sync::watch;

use crate::bus::BusInner;
use crate::channel::Policy;
use crate::family::{Broadcast, Latest, Signal};
use crate::{RecvError, TryRecvError};

pub(crate) type Reclaim = Box<dyn FnOnce() + Send + Sync + 'static>;

fn unlock_poisoned<T>(poisoned: PoisonError<T>) -> T {
    poisoned.into_inner()
}

/// 一个通道的独占订阅凭证。
///
/// `Subscription` 不可克隆：需要另一个消费者时再次订阅。订阅只持有 Tokio
/// 接收端、registry 的弱引用、代次回收凭证与独立关闭信号，不强持 Bus 或
/// sender。取消一次等待不注销登记、不消费未交付值；丢弃凭证先在 registry
/// 锁外销毁接收端，再按登记代次回收通道（回收不到别人的代次）。显式
/// 关闭或最后一个总线强引用释放后，接收端返回 [`RecvError::Closed`]，
/// 尚未接纳的候选（即使 Tokio 缓冲里还有帧）被作废。
pub struct Subscription<T, P: Policy>
where
    T: Send + Sync + 'static,
{
    receiver: Option<P::Receiver<T>>,
    /// 独立关闭信号：close 或 Bus 释放经它唤醒等待中的接收者。
    closed_rx: watch::Receiver<bool>,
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
    ) -> Self {
        Self {
            receiver: Some(receiver),
            closed_rx,
            reclaim: Some(reclaim),
            bus,
            first_frame: true,
        }
    }

    fn receiver(&mut self) -> &mut P::Receiver<T> {
        self.receiver.as_mut().expect("live subscription receiver")
    }

    /// 关闭信号已发出（快速路径）：close 已在 registry gate 内置位之后。
    fn closed_signalled(&mut self) -> bool {
        *self.closed_rx.borrow_and_update()
    }

    /// 接纳裁决：与 `close` 共用 registry gate 的互斥锁，确定候选与关闭的
    /// 真实先后。总线已释放同样拒绝接纳。
    fn admitted(&self) -> bool {
        let Some(inner) = self.bus.upgrade() else {
            return false;
        };
        let state = inner.registry.lock().unwrap_or_else(unlock_poisoned);
        !state.closed
    }
}

impl<T, P: Policy> std::fmt::Debug for Subscription<T, P>
where
    T: Send + Sync + 'static,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("policy", &std::any::type_name::<P>())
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
    /// 安全的：取消不消费未交付值。关闭先于接纳发生时作废候选并返回
    /// [`RecvError::Closed`]。
    pub async fn recv(&mut self) -> Result<Arc<T>, RecvError> {
        loop {
            if self.closed_signalled() {
                return Err(RecvError::Closed);
            }
            if self.first_frame {
                self.first_frame = false;
            } else {
                // 字段级分割借用：接收端与关闭信号是 self 的不同字段。
                let receiver = self.receiver.as_mut().expect("live subscription receiver");
                let closed_rx = &mut self.closed_rx;
                tokio::select! {
                    biased;
                    _ = closed_rx.changed() => return Err(RecvError::Closed),
                    changed = receiver.changed() => {
                        changed.map_err(|_| RecvError::Closed)?;
                    }
                }
            }
            // 不跨 await 持有 watch borrow：先克隆出值，再释放 borrow。
            let current = self.receiver().borrow_and_update().clone();
            if let Some(value) = current {
                // 接纳 gate：与 close 在同一 registry 锁上裁决先后。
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
    /// [`TryRecvError::Empty`]。关闭后的缓冲帧作废；`has_changed == false`
    /// 与关闭同时发生的窗口同样由接纳 gate 裁决。
    pub fn try_recv(&mut self) -> Result<Arc<T>, TryRecvError> {
        if self.closed_signalled() {
            return Err(TryRecvError::Closed);
        }
        if !self.first_frame {
            match self.receiver().has_changed() {
                Ok(true) => {}
                Ok(false) => {
                    // 无新版本与关闭同时发生：gate 裁决，不直接报 Empty。
                    if !self.admitted() {
                        return Err(TryRecvError::Closed);
                    }
                    return Err(TryRecvError::Empty);
                }
                Err(_) => {
                    // 发送端已退役：显式关闭或自然释放。
                    return Err(TryRecvError::Closed);
                }
            }
        }
        self.first_frame = false;
        let current = self.receiver().borrow_and_update().clone();
        if let Some(value) = current {
            if !self.admitted() {
                return Err(TryRecvError::Closed);
            }
            return Ok(value);
        }
        // 没有当前值：关闭（显式或最后一个强引用释放）优先于 Empty 报告，
        // 包括首帧路径——通道尚未发布过任何值。
        if !self.admitted() {
            return Err(TryRecvError::Closed);
        }
        Err(TryRecvError::Empty)
    }
}

impl<T: Send + Sync + 'static> Subscription<T, Broadcast> {
    /// 等待下一帧，按同一通道发送顺序交付。
    ///
    /// 落后于有界缓冲时返回 [`RecvError::Lagged`]，随后从最老的未覆盖帧
    /// 继续。等待是取消安全的：取消不消费未交付帧。关闭先于接纳发生时
    /// 作废候选（即使 Tokio 缓冲里还有帧）并返回 [`RecvError::Closed`]；
    /// 已先完成接纳的帧不受随后关闭影响。
    pub async fn recv(&mut self) -> Result<Arc<T>, RecvError> {
        if self.closed_signalled() {
            return Err(RecvError::Closed);
        }
        let receiver = self.receiver.as_mut().expect("live subscription receiver");
        let closed_rx = &mut self.closed_rx;
        let candidate = tokio::select! {
            biased;
            _ = closed_rx.changed() => return Err(RecvError::Closed),
            frame = receiver.recv() => match frame {
                Ok(value) => value,
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    return Err(RecvError::Lagged { missed });
                }
                Err(broadcast::error::RecvError::Closed) => return Err(RecvError::Closed),
            },
        };
        // 接纳 gate：与 close 在同一 registry 锁上裁决先后；作废的候选随
        // 返回路径在锁外析构。
        if !self.admitted() {
            return Err(RecvError::Closed);
        }
        Ok(candidate)
    }

    /// 不等待地领取下一帧；空缓冲、关闭与滞后分别报错。
    ///
    /// 关闭（显式或最后一个总线强引用释放）优先于滞后报告：落后分支同样经
    /// 接纳 gate 裁决，关闭先发生则未交付缓冲作废并返回
    /// [`TryRecvError::Closed`]。
    pub fn try_recv(&mut self) -> Result<Arc<T>, TryRecvError> {
        if self.closed_signalled() {
            return Err(TryRecvError::Closed);
        }
        let candidate = match self.receiver().try_recv() {
            Ok(value) => value,
            Err(broadcast::error::TryRecvError::Empty) => {
                if !self.admitted() {
                    return Err(TryRecvError::Closed);
                }
                return Err(TryRecvError::Empty);
            }
            Err(broadcast::error::TryRecvError::Lagged(missed)) => {
                // 落后与关闭同时存在：关闭优先，仍由接纳 gate 裁决先后。
                if !self.admitted() {
                    return Err(TryRecvError::Closed);
                }
                return Err(TryRecvError::Lagged { missed });
            }
            Err(broadcast::error::TryRecvError::Closed) => return Err(TryRecvError::Closed),
        };
        if !self.admitted() {
            return Err(TryRecvError::Closed);
        }
        Ok(candidate)
    }
}

impl Subscription<(), Signal> {
    /// 等待下一次唤醒；唤醒可合并，不计数、不存消息。
    ///
    /// 关闭（显式或最后一个总线强引用释放）后返回 [`RecvError::Closed`]。
    /// 等待是取消安全的。
    pub async fn changed(&mut self) -> Result<(), RecvError> {
        if self.closed_signalled() {
            return Err(RecvError::Closed);
        }
        let receiver = self.receiver.as_mut().expect("live subscription receiver");
        let closed_rx = &mut self.closed_rx;
        tokio::select! {
            biased;
            _ = closed_rx.changed() => Err(RecvError::Closed),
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
        self.receiver().borrow_and_update();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PublishOutcome;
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
    async fn latest_close_before_admission_invalidates_the_buffered_value() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        bus.publish(SUB_LATEST.at(1), 1).unwrap();
        bus.close();
        assert_eq!(receiver.recv().await, Err(RecvError::Closed));
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));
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

    #[test]
    fn latest_try_recv_reports_closed_after_explicit_close_without_value() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        bus.close();
        // 首帧路径：无当前值，但关闭先于接纳，作废报告为 Closed 而非 Empty。
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));
        // 后续路径：发送端已退役，has_changed 报错映射为 Closed。
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));
    }

    #[test]
    fn latest_try_recv_reports_closed_after_the_last_bus_handle_drops() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        drop(bus);
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));
    }

    #[tokio::test]
    async fn latest_try_recv_adjudicates_the_window_between_no_change_and_close() {
        // has_changed == false 与 close 同时发生的窗口：Empty 与 Closed 的
        // 裁决必须落在接纳 gate 上，而不是先到先得。
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_LATEST.at(1)).unwrap();
        // 首帧已消费（无值路径）；此后 has_changed 为 false。
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
        bus.close();
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));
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
    async fn broadcast_try_recv_after_close_reports_closed() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(SUB_BROADCAST.at(1)).unwrap();
        bus.publish(SUB_BROADCAST.at(1), 1).unwrap();
        bus.close();
        // 缓冲有帧，但关闭先于接纳：作废。
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));
    }

    #[test]
    fn broadcast_try_recv_prefers_closed_over_lag_after_the_last_bus_handle_drops() {
        let bus = Bus::new();
        let mut probe = bus.subscribe(SUB_BROADCAST_TWO.at(1)).unwrap();
        let mut receiver = bus.subscribe(SUB_BROADCAST_TWO.at(1)).unwrap();
        // 容量 2、三次发布：接收者落后一帧，缓冲里仍有两帧未交付。
        for sequence in 1..=3u64 {
            bus.publish(SUB_BROADCAST_TWO.at(1), sequence).unwrap();
        }
        // 探针消费自己的位置，确认通道确实处于落后状态。
        assert!(matches!(
            probe.try_recv(),
            Err(TryRecvError::Lagged { missed: 1 })
        ));
        drop(bus);
        // 最后一个强引用释放：未交付缓冲作废，关闭优先于 Lagged。
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));
    }

    #[tokio::test]
    async fn signal_changed_wakes_once_and_merges_notifications() {
        let bus = Bus::new();
        let mut signal = bus.subscribe(SUB_SIGNAL.at(1)).unwrap();
        assert_eq!(
            bus.notify(SUB_SIGNAL.at(1)).unwrap(),
            PublishOutcome::Delivered { receivers: 1 }
        );
        assert!(signal.changed().await.is_ok());
        signal.mark_current();
        // 连续两次唤醒合并：下一次 changed 等待新通知。
        bus.notify(SUB_SIGNAL.at(1)).unwrap();
        bus.notify(SUB_SIGNAL.at(1)).unwrap();
        let mut changing = Box::pin(signal.changed());
        assert!(futures::poll!(&mut changing).is_ready());
        drop(changing);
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

    #[tokio::test]
    async fn signal_changed_after_close_reports_closed() {
        let bus = Bus::new();
        let mut signal = bus.subscribe(SUB_SIGNAL.at(1)).unwrap();
        bus.close();
        assert_eq!(signal.changed().await, Err(RecvError::Closed));
    }
}
