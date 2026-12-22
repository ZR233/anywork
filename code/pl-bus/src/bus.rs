//! 总线：惰性注册、代次回收与显式关闭。

use std::any::TypeId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::watch;

use crate::channel::{AnyFamily, FamilyLease, FamilyTable, Policy, Registration};
use crate::family::{ChannelKey, Signal};
use crate::subscription::{Reclaim, Subscription};
use crate::{BusClosed, PublishOutcome, ValuePolicy};

pub(crate) fn unlock_poisoned<T>(poisoned: PoisonError<T>) -> T {
    poisoned.into_inner()
}

/// Read-only point-in-time counts of active families, channel keys, and receivers on a [`Bus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusStats {
    pub closed: bool,
    pub families: usize,
    pub channels: usize,
    pub receivers: usize,
}

/// 进程内类型化通道总线，只传输值消息。
///
/// `Bus` 是廉价句柄：`clone` 只复制强引用，丢弃某个 clone 不会关闭其他
/// 句柄；显式 [`Bus::close`] 或最后一个强引用释放才结束全部订阅。线程之间
/// 共享总线通过 clone 注入，不存在全局实例。
///
/// `K`/`T` 是消息值/不可变事实：不得直接或间接持有 Bus、订阅、receiver、
/// 任务/执行/IO 等资源强句柄，也不携带任意用户回调；`K`/`T` 的 `Drop`
/// 不得阻塞或重入总线（调用者义务，见 [`crate::channel`] 模块文档）。
#[derive(Clone)]
pub struct Bus {
    inner: Arc<BusInner>,
}

impl std::fmt::Debug for Bus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let closed = self
            .inner
            .registry
            .lock()
            .unwrap_or_else(unlock_poisoned)
            .closed;
        f.debug_struct("Bus")
            .field("closed", &closed)
            .finish_non_exhaustive()
    }
}

impl Default for Bus {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) struct BusInner {
    /// 独立关闭信号：显式 close 与最后一个强引用释放都经它唤醒等待中的
    /// 接收者。订阅只持该信号的 receiver（独立的共享分配），不因此强持
    /// Bus，也不阻止 `BusInner` 自身释放；`BusInner` 释放时该 sender 一并
    /// 退役，等待者经 `changed()` 出错被唤醒。
    closed_signal: watch::Sender<bool>,
    pub(crate) registry: Mutex<RegistryState>,
}

pub(crate) struct RegistryState {
    /// 关闭裁决位：在 registry gate 内置位与读取，使 close 与接收接纳的
    /// 先后在同一互斥锁上线性化。
    pub(crate) closed: bool,
    /// TypeId → 擦除的家族表。擦除只存在于 registry 内部；类型与策略由
    /// 声明唯一确定，downcast 失败意味着声明一致性被破坏。
    families: HashMap<TypeId, AnyFamily>,
    /// Bus 范围单调递增的通道代次，不因空 family 回收而重置。
    next_generation: u64,
}

impl Bus {
    /// 创建一个空总线。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(BusInner {
                closed_signal: watch::channel(false).0,
                registry: Mutex::new(RegistryState {
                    closed: false,
                    families: HashMap::new(),
                    next_generation: 0,
                }),
            }),
        }
    }

    /// 登记一个订阅。
    ///
    /// 家族表与通道在首次订阅时惰性创建；查找、代次裁决与接收者附着在
    /// 同一个 registry 临界区内完成。已无接收者的陈旧代次被摘除并在锁外
    /// 释放，新订阅获得新代次通道（Latest 不会复用陈旧值）。`Subscription`
    /// 不可克隆：需要另一个消费者时再次订阅。取消一次 `recv` 等待不注销
    /// 登记，也不消费未交付值；丢弃 `Subscription` 先在锁外销毁接收端，
    /// 再按登记代次回收通道。
    pub fn subscribe<K, T, P>(
        &self,
        key: ChannelKey<K, T, P>,
    ) -> Result<Subscription<T, P>, BusClosed>
    where
        K: Clone + Eq + std::hash::Hash + Send + Sync + 'static,
        T: Send + Sync + 'static,
        P: Policy,
    {
        let identity = key.identity();
        let capacity = key.capacity();
        let mut state = self.inner.registry.lock().unwrap_or_else(unlock_poisoned);
        if state.closed {
            return Err(BusClosed);
        }
        // 分割借用：families 与 next_generation 是同一 state 的不同字段。
        let RegistryState {
            families,
            next_generation,
            ..
        } = &mut *state;
        let table = families
            .entry(identity)
            .or_insert_with(|| Box::new(FamilyTable::<K, T, P>::new()))
            .as_any_mut()
            .downcast_mut::<FamilyTable<K, T, P>>()
            .expect("channel family identity maps to a single declaration");
        let Registration {
            receiver,
            retired_flag,
            retired_rx,
            lease,
            retired,
        } = table.register(key.into_key(), capacity, next_generation);
        drop(state);
        // 陈旧代次在锁外释放：其中可能含有 Latest 的陈旧值或退役 sender。
        if let Some(entry) = &retired {
            entry.signal_retired();
        }
        drop(retired);

        let FamilyLease {
            key: lease_key,
            generation,
        } = lease;
        let weak = Arc::downgrade(&self.inner);
        let reclaim: Reclaim = Box::new(move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let mut state = inner.registry.lock().unwrap_or_else(unlock_poisoned);
            if state.closed {
                // 显式关闭已接管整表退役。
                return;
            }
            let mut retired_entry = None;
            let mut retired_family = None;
            if let Some(any) = state.families.get_mut(&identity)
                && let Some(table) = any.as_any_mut().downcast_mut::<FamilyTable<K, T, P>>()
            {
                retired_entry = table.retire(&lease_key, generation);
                if retired_entry.is_some() && table.is_empty() {
                    retired_family = state.families.remove(&identity);
                }
            }
            drop(state);
            // 锁外释放被摘除的 entry 与空表；值按合同是简单析构。
            drop(retired_entry);
            drop(retired_family);
        });

        // 独立关闭信号的接收端：close 或 Bus 释放经它唤醒等待。
        let closed_rx = self.inner.closed_signal.subscribe();
        Ok(Subscription::new(
            receiver,
            reclaim,
            Arc::downgrade(&self.inner),
            closed_rx,
            retired_flag,
            retired_rx,
        ))
    }

    /// 向通道发布一个值（仅 Latest/Broadcast）。
    ///
    /// 成功只表示当前代次的通道接纳了值。通道没有接收者或家族不存在时
    /// 返回 [`PublishOutcome::NoSubscribers`]：不创建家族或 entry，也不为
    /// 消息构造 `Arc`。发送与准入在 registry 锁内完成；被替换的旧值与
    /// 发送失败退回的负载在锁释放之后统一析构。
    ///
    /// `Delivered { receivers }` 的 `receivers` 是接纳瞬间的接收者数，属于
    /// 近似结果：最后一个接收者刚 drop、其代次回收尚未取得 registry gate 的
    /// 窗口内，Latest 可能返回 `Delivered { receivers: 0 }`——值仍被该代次
    /// 通道接纳，但当时已无人可读。Broadcast 不会出现 `receivers: 0`：接收者
    /// 已消失时 Tokio `broadcast::Sender::send` 返回 `SendError`（`rx_cnt == 0`
    /// 时不返回 `Ok`），本库映射为 [`PublishOutcome::NoSubscribers`]。
    pub fn publish<K, T, P>(
        &self,
        key: ChannelKey<K, T, P>,
        value: T,
    ) -> Result<PublishOutcome, BusClosed>
    where
        K: Eq + std::hash::Hash + Send + Sync + 'static,
        T: Send + Sync + 'static,
        P: Policy + ValuePolicy,
    {
        self.publish_inner(key, value)
    }

    /// 发送一个可合并的唤醒（仅 Signal）。
    ///
    /// 与 [`Bus::publish`] 同等语义：无接收者时不创建通道，返回
    /// [`PublishOutcome::NoSubscribers`]；有接收者时唤醒全部等待者并返回
    /// [`PublishOutcome::Delivered`]。
    ///
    /// 同样存在最后一个接收者刚 drop、代次回收尚未取得 registry gate 的窗口：
    /// 此时返回 `Delivered { receivers: 0 }`，表示唤醒已被该代次通道接纳。
    pub fn notify<K>(&self, key: ChannelKey<K, (), Signal>) -> Result<PublishOutcome, BusClosed>
    where
        K: Eq + std::hash::Hash + Send + Sync + 'static,
    {
        self.publish_inner::<K, (), Signal>(key, ())
    }

    fn publish_inner<K, T, P>(
        &self,
        key: ChannelKey<K, T, P>,
        value: T,
    ) -> Result<PublishOutcome, BusClosed>
    where
        K: Eq + std::hash::Hash + Send + Sync + 'static,
        T: Send + Sync + 'static,
        P: Policy,
    {
        // deferred 声明在锁之前：函数返回时按声明逆序释放，registry 锁先于
        // 任何值析构释放。
        let mut deferred = None;
        let identity = key.identity();
        let mut state = self.inner.registry.lock().unwrap_or_else(unlock_poisoned);
        if state.closed {
            return Err(BusClosed);
        }
        let outcome = {
            // 无订阅者发布不创建 family、entry 或 Arc。
            let Some(any) = state.families.get_mut(&identity) else {
                return Ok(PublishOutcome::NoSubscribers);
            };
            let Some(table) = any.as_any_mut().downcast_mut::<FamilyTable<K, T, P>>() else {
                panic!("channel family identity maps to a single declaration");
            };
            let Some(entry) = table.entry_for(key.key()) else {
                return Ok(PublishOutcome::NoSubscribers);
            };
            if entry.receivers() == 0 {
                // 通道处于回收窗口或已无人订阅：不发送、不保留值。
                return Ok(PublishOutcome::NoSubscribers);
            }
            entry.send(value, &mut deferred)
        };
        drop(state);
        drop(deferred);
        Ok(outcome)
    }

    /// 通道当前是否有接收者。
    ///
    /// 仅为优化提示，不构成任何正确性前置；已关闭的总线一律报告 `false`。
    pub fn has_subscribers<K, T, P>(&self, key: &ChannelKey<K, T, P>) -> bool
    where
        K: Eq + std::hash::Hash + Send + Sync + 'static,
        T: Send + Sync + 'static,
        P: Policy,
    {
        let state = self.inner.registry.lock().unwrap_or_else(unlock_poisoned);
        if state.closed {
            return false;
        }
        state
            .families
            .get(&key.identity())
            .and_then(|any| any.as_any().downcast_ref::<FamilyTable<K, T, P>>())
            .is_some_and(|table| table.has_receivers(key.key()))
    }

    /// 同步退役指定通道的当前代次（不影响同一总线上其他键或家族）；幂等。
    ///
    /// 在 registry 锁内置位该代次退役标志并摘除 entry（空家族一并移除），
    /// 随后在锁外发出唤醒信号并释放发送端。该代次尚未接纳的候选帧（即使
    /// Tokio 缓冲中仍有数据）作废，等待与读取均返回 `Closed`；已交付的 `Arc`
    /// 不受影响。之后重新 `subscribe` 会创建全新代次，旧代次订阅析构不会
    /// 回收新代次。对不存在的键或已关闭的总线调用为空操作，返回 `false`。
    pub fn retire<K, T, P>(&self, key: ChannelKey<K, T, P>) -> bool
    where
        K: Eq + std::hash::Hash + Send + Sync + 'static,
        T: Send + Sync + 'static,
        P: Policy,
    {
        let identity = key.identity();
        let (retired_entry, retired_family) = {
            let mut state = self.inner.registry.lock().unwrap_or_else(unlock_poisoned);
            if state.closed {
                return false;
            }
            let Some(any) = state.families.get_mut(&identity) else {
                return false;
            };
            let table = any
                .as_any_mut()
                .downcast_mut::<FamilyTable<K, T, P>>()
                .expect("channel family identity maps to a single declaration");
            let entry = table.retire_now(key.key());
            let family = if entry.is_some() && table.is_empty() {
                state.families.remove(&identity)
            } else {
                None
            };
            (entry, family)
        };
        let Some(entry) = retired_entry else {
            return false;
        };
        // 在锁外唤醒所有等待中的旧代次订阅，再释放发送端与空家族表。
        entry.signal_retired();
        drop(entry);
        drop(retired_family);
        true
    }

    /// 同步封闭所有新准入并唤醒等待中的订阅者；幂等。
    ///
    /// 关闭先在 registry gate 内置位并摘除全部通道表，再在锁外发出独立
    /// 关闭信号唤醒等待者，最后释放退役的表。已先完成接纳的读取保留其
    /// 帧；尚未接纳的候选（即使 Tokio 缓冲里还有帧）被作废，`recv`/
    /// `try_recv`/`changed` 返回 [`Closed`](crate::RecvError::Closed)。
    /// 关闭只作逻辑失效：不强行回收调用者仍持有的 receiver 或已交付的
    /// `Arc`；受管观察（如 pl-observation 的门控）自行 join 并 drop 自己
    /// 的 receiver。最后一个总线强引用自然释放产生同样的订阅终止。
    pub fn close(&self) {
        let families = {
            let mut state = self.inner.registry.lock().unwrap_or_else(unlock_poisoned);
            state.closed = true;
            std::mem::take(&mut state.families)
        };
        // 独立关闭信号：唤醒等待中的接收者；重复 close 幂等。
        self.inner.closed_signal.send_replace(true);
        // 锁外释放退役的 sender 与表：等待者已被信号或发送端退役唤醒。
        drop(families);
    }

    /// Returns point-in-time family, channel key, and approximate receiver counts without
    /// adding any per-publish overhead.
    pub fn stats(&self) -> BusStats {
        let state = self.inner.registry.lock().unwrap_or_else(unlock_poisoned);
        let mut channels = 0usize;
        let mut receivers = 0usize;
        for family in state.families.values() {
            channels = channels.saturating_add(family.channel_count());
            receivers = receivers.saturating_add(family.receiver_count());
        }
        BusStats {
            closed: state.closed,
            families: state.families.len(),
            channels,
            receivers,
        }
    }

    #[cfg(test)]
    pub(crate) fn registry_family_count(&self) -> usize {
        let state = self.inner.registry.lock().unwrap_or_else(unlock_poisoned);
        state.families.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PublishOutcome, RecvError, TryRecvError};
    use std::time::Duration;

    crate::channel_family!(TEST_LATEST: u32 => u64, Latest);
    crate::channel_family!(TEST_BROADCAST: u32 => u64, Broadcast(4));
    crate::channel_family!(TEST_SIGNAL: u32 => (), Signal);

    #[test]
    fn publishing_without_receivers_keeps_the_registry_empty() {
        let bus = Bus::new();
        for key in 0..2u32 {
            assert_eq!(
                bus.publish(TEST_LATEST.at(key), key as u64),
                Ok(PublishOutcome::NoSubscribers)
            );
            assert_eq!(
                bus.publish(TEST_BROADCAST.at(key), key as u64),
                Ok(PublishOutcome::NoSubscribers)
            );
            assert_eq!(
                bus.notify(TEST_SIGNAL.at(key)),
                Ok(PublishOutcome::NoSubscribers)
            );
        }
        assert_eq!(bus.registry_family_count(), 0);
    }

    #[test]
    fn dynamic_keys_return_to_original_cardinality() {
        let bus = Bus::new();
        let stable = bus.subscribe(TEST_LATEST.at(0)).unwrap();
        let stable_signal = bus.subscribe(TEST_SIGNAL.at(0)).unwrap();
        assert_eq!(bus.registry_family_count(), 2);
        let mut receivers = Vec::new();
        for key in 1..64u32 {
            receivers.push(bus.subscribe(TEST_BROADCAST.at(key)).unwrap());
        }
        assert_eq!(bus.registry_family_count(), 3);
        drop(receivers);
        assert_eq!(bus.registry_family_count(), 2);
        drop(stable);
        drop(stable_signal);
        assert_eq!(bus.registry_family_count(), 0);
    }

    #[tokio::test]
    async fn only_the_last_receiver_reclaims_its_entry() {
        let bus = Bus::new();
        let key = TEST_BROADCAST.at(7);
        let first = bus.subscribe(key.clone()).unwrap();
        let mut second = bus.subscribe(key.clone()).unwrap();
        let first_signal = bus.subscribe(TEST_SIGNAL.at(7)).unwrap();
        let mut second_signal = bus.subscribe(TEST_SIGNAL.at(7)).unwrap();
        drop(first);
        drop(first_signal);
        assert_eq!(
            bus.publish(TEST_BROADCAST.at(7), 1).unwrap(),
            PublishOutcome::Delivered { receivers: 1 }
        );
        bus.notify(TEST_SIGNAL.at(7)).unwrap();
        assert_eq!(*second.recv().await.unwrap(), 1);
        assert!(second_signal.changed().await.is_ok());
        drop(second);
        drop(second_signal);
        assert_eq!(bus.registry_family_count(), 0);
    }

    #[test]
    fn stale_lease_cannot_retire_the_reopened_channel() {
        let mut table: FamilyTable<u32, u64, crate::Latest> = FamilyTable::new();
        let mut generation = 0;
        let old = table.register(1, 0, &mut generation);
        drop(old.receiver); // Open the window before Subscription runs reclaim.
        let fresh = table.register(1, 0, &mut generation);
        assert!(fresh.retired.is_some());
        drop(fresh.receiver);
        assert!(table.retire(&old.lease.key, old.lease.generation).is_none());
        assert!(
            table
                .retire(&fresh.lease.key, fresh.lease.generation)
                .is_some()
        );
    }

    #[tokio::test]
    async fn reopen_after_full_retirement_builds_a_fresh_latest_channel() {
        // 端到端：正常 Drop 回收后再订阅获得全新 Latest 通道，无陈旧值。
        let bus = Bus::new();
        let first = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        bus.publish(TEST_LATEST.at(1), 1).unwrap();
        drop(first);
        // first 的 Drop 已按代次回收 entry；重新订阅建立新代次通道。
        let mut receiver = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        // 新通道没有陈旧值：首次 recv 等待新的发布。
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
        bus.publish(TEST_LATEST.at(1), 9).unwrap();
        assert_eq!(*receiver.recv().await.unwrap(), 9);
    }

    #[tokio::test]
    async fn close_rejects_new_admissions_and_is_idempotent() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        bus.close();
        bus.close();
        assert!(matches!(
            bus.subscribe(TEST_LATEST.at(1)),
            Err(crate::BusClosed)
        ));
        assert!(matches!(
            bus.publish(TEST_LATEST.at(1), 9),
            Err(crate::BusClosed)
        ));
        assert!(matches!(
            bus.notify(TEST_SIGNAL.at(1)),
            Err(crate::BusClosed)
        ));
        assert!(!bus.has_subscribers(&TEST_LATEST.at(1)));
        assert_eq!(receiver.recv().await, Err(RecvError::Closed));
    }

    #[tokio::test]
    async fn close_invalidates_undelivered_buffered_frames() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        let mut latest = bus.subscribe(TEST_LATEST.at(2)).unwrap();
        bus.publish(TEST_BROADCAST.at(1), 1).unwrap();
        bus.publish(TEST_BROADCAST.at(1), 2).unwrap();
        bus.publish(TEST_LATEST.at(2), 5).unwrap();
        bus.close();
        // 缓冲有帧，但关闭先于接纳：作废。
        assert_eq!(receiver.recv().await, Err(RecvError::Closed));
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));

        // Latest 缓冲有值，但关闭先于接纳：同样作废。
        assert_eq!(latest.recv().await, Err(RecvError::Closed));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn close_wakes_waiting_receivers_of_every_policy() {
        let bus = Bus::new();
        let mut latest = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        let mut broadcast = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        let mut signal = bus.subscribe(TEST_SIGNAL.at(1)).unwrap();
        // 确定性握手：三个等待都先注册为 pending，close 才发生。
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
        let waiting = tokio::spawn(async move {
            let mut a = Box::pin(latest.recv());
            let mut b = Box::pin(broadcast.recv());
            let mut c = Box::pin(signal.changed());
            assert!(futures::poll!(&mut a).is_pending());
            assert!(futures::poll!(&mut b).is_pending());
            assert!(futures::poll!(&mut c).is_pending());
            ready_tx.send(()).expect("test driver is alive");
            (a.await, b.await, c.await)
        });
        ready_rx.await.expect("all three waits must be registered");
        bus.close();
        let results = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("close must wake waiting receivers")
            .unwrap();
        assert_eq!(results.0, Err(RecvError::Closed));
        assert_eq!(results.1, Err(RecvError::Closed));
        assert_eq!(results.2, Err(RecvError::Closed));
    }

    #[tokio::test]
    async fn dropping_the_last_bus_handle_ends_subscriptions() {
        let bus = Bus::new();
        let mut receiver = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        bus.publish(TEST_BROADCAST.at(1), 5).unwrap();
        drop(bus);
        assert_eq!(receiver.recv().await, Err(RecvError::Closed));
    }

    #[tokio::test]
    async fn bus_clones_do_not_close_each_other() {
        let bus = Bus::new();
        let clone = bus.clone();
        let mut receiver = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        drop(clone);
        bus.publish(TEST_LATEST.at(1), 11).unwrap();
        assert_eq!(*receiver.recv().await.unwrap(), 11);
        bus.close();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retire_terminates_waiting_and_buffered_subscribers_without_affecting_other_keys() {
        let bus = Bus::new();
        let mut a_bc_wait = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        let mut a_bc_buf = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        let mut a_latest_wait = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        let mut a_latest_buf = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        let mut a_sig_wait = bus.subscribe(TEST_SIGNAL.at(1)).unwrap();
        let mut a_sig_pending = bus.subscribe(TEST_SIGNAL.at(1)).unwrap();

        let mut b_bc = bus.subscribe(TEST_BROADCAST.at(2)).unwrap();
        let mut b_latest = bus.subscribe(TEST_LATEST.at(2)).unwrap();
        let mut b_sig = bus.subscribe(TEST_SIGNAL.at(2)).unwrap();

        // Populate buffered frames on key 1 before retiring key 1.
        bus.publish(TEST_BROADCAST.at(1), 100).unwrap();
        bus.publish(TEST_LATEST.at(1), 200).unwrap();
        bus.notify(TEST_SIGNAL.at(1)).unwrap();
        // Advance waiters past any buffered item so they genuinely block pending.
        assert_eq!(*a_bc_wait.recv().await.unwrap(), 100);
        assert_eq!(*a_latest_wait.recv().await.unwrap(), 200);
        assert!(a_sig_wait.changed().await.is_ok());

        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
        let waiters = tokio::spawn(async move {
            let mut f1 = Box::pin(a_bc_wait.recv());
            let mut f2 = Box::pin(a_latest_wait.recv());
            let mut f3 = Box::pin(a_sig_wait.changed());
            assert!(futures::poll!(&mut f1).is_pending());
            assert!(futures::poll!(&mut f2).is_pending());
            assert!(futures::poll!(&mut f3).is_pending());
            ready_tx.send(()).unwrap();
            (f1.await, f2.await, f3.await)
        });
        ready_rx.await.unwrap();

        assert!(bus.retire(TEST_BROADCAST.at(1)));
        assert!(bus.retire(TEST_LATEST.at(1)));
        assert!(bus.retire(TEST_SIGNAL.at(1)));
        // Idempotent and no-op for absent keys.
        assert!(!bus.retire(TEST_BROADCAST.at(1)));
        assert!(!bus.retire(TEST_BROADCAST.at(99)));

        // Waiting subscribers wake immediately with Closed.
        let (r1, r2, r3) = tokio::time::timeout(Duration::from_secs(5), waiters)
            .await
            .expect("retire must wake all waiting subscribers")
            .unwrap();
        assert_eq!(r1, Err(RecvError::Closed));
        assert_eq!(r2, Err(RecvError::Closed));
        assert_eq!(r3, Err(RecvError::Closed));

        // Buffered unaccepted frames on key 1 are immediately invalidated.
        assert_eq!(a_bc_buf.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(a_latest_buf.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(a_sig_pending.changed().await, Err(RecvError::Closed));

        // Key 2 on the same shared Bus continues unaffected.
        bus.publish(TEST_BROADCAST.at(2), 7).unwrap();
        bus.publish(TEST_LATEST.at(2), 8).unwrap();
        bus.notify(TEST_SIGNAL.at(2)).unwrap();
        assert_eq!(*b_bc.recv().await.unwrap(), 7);
        assert_eq!(*b_latest.recv().await.unwrap(), 8);
        assert!(b_sig.changed().await.is_ok());

        drop((a_bc_buf, a_latest_buf, a_sig_pending));
        drop((b_bc, b_latest, b_sig));
        assert_eq!(bus.registry_family_count(), 0);
    }

    #[tokio::test]
    async fn retire_recreate_and_old_drop_have_zero_aba_across_all_policies() {
        let bus = Bus::new();
        let old_bc = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        let old_latest = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        let old_sig = bus.subscribe(TEST_SIGNAL.at(1)).unwrap();
        bus.publish(TEST_BROADCAST.at(1), 1).unwrap();
        bus.publish(TEST_LATEST.at(1), 1).unwrap();
        bus.notify(TEST_SIGNAL.at(1)).unwrap();

        assert!(bus.retire(TEST_BROADCAST.at(1)));
        assert!(bus.retire(TEST_LATEST.at(1)));
        assert!(bus.retire(TEST_SIGNAL.at(1)));
        assert_eq!(bus.registry_family_count(), 0);

        let mut new_bc = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        let mut new_latest = bus.subscribe(TEST_LATEST.at(1)).unwrap();
        let mut new_sig = bus.subscribe(TEST_SIGNAL.at(1)).unwrap();
        assert_eq!(new_bc.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(new_latest.try_recv(), Err(TryRecvError::Empty));

        // Dropping old retired subscriptions must NOT reclaim the new generation.
        drop((old_bc, old_latest, old_sig));
        assert_eq!(bus.registry_family_count(), 3);
        bus.publish(TEST_BROADCAST.at(1), 2).unwrap();
        bus.publish(TEST_LATEST.at(1), 2).unwrap();
        bus.notify(TEST_SIGNAL.at(1)).unwrap();
        assert_eq!(*new_bc.recv().await.unwrap(), 2);
        assert_eq!(*new_latest.recv().await.unwrap(), 2);
        assert!(new_sig.changed().await.is_ok());

        drop((new_bc, new_latest, new_sig));
        assert_eq!(bus.registry_family_count(), 0);
    }

    #[tokio::test]
    async fn closed_subscription_returns_closed_without_allocating_a_bus() {
        let mut bc = Subscription::<u64, crate::Broadcast>::closed();
        let mut latest = Subscription::<u64, crate::Latest>::closed();
        let mut sig = Subscription::<(), crate::Signal>::closed();
        assert_eq!(bc.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(bc.recv().await, Err(RecvError::Closed));
        assert_eq!(latest.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(latest.recv().await, Err(RecvError::Closed));
        sig.mark_current();
        assert_eq!(sig.changed().await, Err(RecvError::Closed));
    }

    #[test]
    fn bus_stats_tracks_families_channels_receivers_and_reclamation() {
        let bus = Bus::new();
        assert_eq!(
            bus.stats(),
            BusStats {
                closed: false,
                families: 0,
                channels: 0,
                receivers: 0,
            }
        );
        let a = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        let b = bus.subscribe(TEST_BROADCAST.at(1)).unwrap();
        let c = bus.subscribe(TEST_SIGNAL.at(2)).unwrap();
        assert_eq!(
            bus.stats(),
            BusStats {
                closed: false,
                families: 2,
                channels: 2,
                receivers: 3,
            }
        );
        drop(a);
        assert_eq!(bus.stats().receivers, 2);
        assert!(bus.retire(TEST_BROADCAST.at(1)));
        assert_eq!(
            bus.stats(),
            BusStats {
                closed: false,
                families: 1,
                channels: 1,
                receivers: 1,
            }
        );
        drop((b, c));
        assert_eq!(
            bus.stats(),
            BusStats {
                closed: false,
                families: 0,
                channels: 0,
                receivers: 0,
            }
        );
        bus.close();
        assert!(bus.stats().closed);
    }
}
