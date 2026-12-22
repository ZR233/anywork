//! 策略到内部通道实现的绑定、家族表与值消息合同。
//!
//! # 值消息合同（调用者义务，非类型系统能证明的性质）
//!
//! `K` 与 `T` 是消息值/不可变事实：不得直接或间接拥有 Bus、
//! Publisher/Subscription、receiver、观察、任务、执行/IO 等业务资源的强
//! 句柄，也不得携带执行任意用户回调的能力。`K` 的 `Hash`/`Eq`/`Clone`/
//! `Drop` 与 `T` 的 `Drop`（包括字段的最终析构）不得阻塞、不得重入 Bus/
//! 通道/生命周期，也不得反向获取可能与发送/接收路径冲突的业务锁；正常
//! 释放内存与无重入的自定义 `Drop`（例如计数）允许。`T` 不要求 `Clone`
//! 或 `Serialize`。需要传递会话/执行等资源身份时，发送 ID 或无所有权的
//! 值描述，由消费者按业务准入自行取得资源；仍在观察中的资源本身不是
//! 合法消息。
//!
//! 这项约束换来的是极简的交付路径：Broadcast 直接是
//! [`broadcast::Sender<Arc<T>>`](tokio::sync::broadcast::Sender)，Latest
//! 直接是 [`watch::Sender<Option<Arc<T>>>`](tokio::sync::watch::Sender)，
//! Signal 直接是 [`watch::Sender<()>`](tokio::sync::watch::Sender)，没有
//! 额外的 payload 容器、保活环、第二队列、后台 worker 或定时扫表。Tokio
//! 在自身内部锁内销毁槽位负载的时机无需总线干预。
//!
//! # 架构反例（合同违反，勿在新代码中重现）
//!
//! 让 `T` 间接持有同一通道的 `Subscription<T, Broadcast>` 并发布回该通道
//! 会形成强引用环：`Arc<T>`（Tokio 槽持有）→ `T` 持有的订阅 → receiver/
//! keepalive 类容器 → 同一 `Arc<T>`。显式 `close` 与最后强引用释放都
//! 无法归零该环，消息永不析构。通用总线不解决任意对象图的垃圾回收；
//! 需要在消息析构中执行资源生命周期操作时，使用所属 Owner 的显式
//! 资源/命令/可靠队列并单独评审该协议。
//!
//! # 锁与释放顺序
//!
//! - `L1`：`BusInner.registry`（std `Mutex`），保护 family 表、entry、
//!   全局 generation、关闭裁决与发送。subscribe/publish/retire/close 与
//!   接收端的接纳检查共用同一短时 `L1`，使关闭与接纳的先后可裁决。
//! - `L2`/`L3`：Tokio broadcast/watch 的内部锁，仅由 Tokio 自身按其文档
//!   顺序使用。
//!
//! 发送在 `L1` 内完成；被替换的旧值、发送失败退回的负载与被摘除的
//! entry/family 一律移出 `L1` 后释放（`deferred` 与调用方的锁外 `drop`），
//! 保持 registry 临界区短小。registry guard 内不同步调用业务函数、
//! 不 `await`。

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{broadcast, watch};

use crate::PublishOutcome;
use crate::family::{Broadcast, Latest, Signal};

pub(crate) mod private {
    /// 策略标记的封闭：外部 crate 不能引入新的策略。
    pub trait Sealed {}
    impl Sealed for crate::Latest {}
    impl Sealed for crate::Broadcast {}
    impl Sealed for crate::Signal {}
}

/// 交付策略与内部通道实现的绑定。
///
/// 该 trait 是封闭的内部机械：公共 API 只通过 [`crate::Latest`]、
/// [`crate::Broadcast`]、[`crate::Signal`] 三个标记引用它。
pub trait Policy: private::Sealed + 'static {
    /// 家族表中每个 entry 的通道发送端。
    #[doc(hidden)]
    type State<T>: Send + Sync
    where
        T: Send + Sync + 'static;

    /// 订阅持有的 Tokio 接收端。
    #[doc(hidden)]
    type Receiver<T>: Send
    where
        T: Send + Sync + 'static;

    /// 打开新通道；`capacity` 仅 Broadcast 使用。
    #[doc(hidden)]
    fn open<T>(capacity: usize) -> Self::State<T>
    where
        T: Send + Sync + 'static;

    /// 附着一个新接收者。
    #[doc(hidden)]
    fn attach<T>(state: &Self::State<T>) -> Self::Receiver<T>
    where
        T: Send + Sync + 'static;

    /// 在 registry 锁内发送；被替换或退回的值引用进入 `deferred`，由调用
    /// 方在释放 registry 锁之后释放。
    #[doc(hidden)]
    fn send<T>(
        state: &mut Self::State<T>,
        value: T,
        deferred: &mut Option<Arc<T>>,
    ) -> PublishOutcome
    where
        T: Send + Sync + 'static;

    /// 当前接收者数。
    #[doc(hidden)]
    fn receivers<T>(state: &Self::State<T>) -> usize
    where
        T: Send + Sync + 'static;
}

/// 携带消息值的策略：`publish` 只接受这些策略。
pub trait ValuePolicy: Policy {}

impl ValuePolicy for Latest {}
impl ValuePolicy for Broadcast {}

impl Policy for Latest {
    type State<T>
        = watch::Sender<Option<Arc<T>>>
    where
        T: Send + Sync + 'static;
    type Receiver<T>
        = watch::Receiver<Option<Arc<T>>>
    where
        T: Send + Sync + 'static;

    fn open<T>(_capacity: usize) -> watch::Sender<Option<Arc<T>>>
    where
        T: Send + Sync + 'static,
    {
        watch::channel(None).0
    }

    fn attach<T>(state: &watch::Sender<Option<Arc<T>>>) -> watch::Receiver<Option<Arc<T>>>
    where
        T: Send + Sync + 'static,
    {
        state.subscribe()
    }

    fn send<T>(
        state: &mut watch::Sender<Option<Arc<T>>>,
        value: T,
        deferred: &mut Option<Arc<T>>,
    ) -> PublishOutcome
    where
        T: Send + Sync + 'static,
    {
        *deferred = state.send_replace(Some(Arc::new(value)));
        PublishOutcome::Delivered {
            receivers: state.receiver_count(),
        }
    }

    fn receivers<T>(state: &watch::Sender<Option<Arc<T>>>) -> usize
    where
        T: Send + Sync + 'static,
    {
        state.receiver_count()
    }
}

impl Policy for Broadcast {
    type State<T>
        = broadcast::Sender<Arc<T>>
    where
        T: Send + Sync + 'static;
    type Receiver<T>
        = broadcast::Receiver<Arc<T>>
    where
        T: Send + Sync + 'static;

    fn open<T>(capacity: usize) -> broadcast::Sender<Arc<T>>
    where
        T: Send + Sync + 'static,
    {
        broadcast::channel(capacity).0
    }

    fn attach<T>(state: &broadcast::Sender<Arc<T>>) -> broadcast::Receiver<Arc<T>>
    where
        T: Send + Sync + 'static,
    {
        state.subscribe()
    }

    fn send<T>(
        state: &mut broadcast::Sender<Arc<T>>,
        value: T,
        deferred: &mut Option<Arc<T>>,
    ) -> PublishOutcome
    where
        T: Send + Sync + 'static,
    {
        let frame = Arc::new(value);
        match state.send(frame) {
            Ok(receivers) => PublishOutcome::Delivered { receivers },
            Err(send_error) => {
                // 发送瞬间接收者全部退出：退回的帧移出锁后释放。
                *deferred = Some(send_error.0);
                PublishOutcome::NoSubscribers
            }
        }
    }

    fn receivers<T>(state: &broadcast::Sender<Arc<T>>) -> usize
    where
        T: Send + Sync + 'static,
    {
        state.receiver_count()
    }
}

impl Policy for Signal {
    // Signal 的消息固定为 `()`：State/Receiver 与 T 无关，但保持统一签名。
    type State<T>
        = watch::Sender<()>
    where
        T: Send + Sync + 'static;
    type Receiver<T>
        = watch::Receiver<()>
    where
        T: Send + Sync + 'static;

    fn open<T>(_capacity: usize) -> watch::Sender<()>
    where
        T: Send + Sync + 'static,
    {
        watch::channel(()).0
    }

    fn attach<T>(state: &watch::Sender<()>) -> watch::Receiver<()>
    where
        T: Send + Sync + 'static,
    {
        state.subscribe()
    }

    fn send<T>(
        state: &mut watch::Sender<()>,
        _value: T,
        _deferred: &mut Option<Arc<T>>,
    ) -> PublishOutcome
    where
        T: Send + Sync + 'static,
    {
        // 唤醒与值相等性无关：通知可合并，且总是递增版本。
        state.send_replace(());
        PublishOutcome::Delivered {
            receivers: state.receiver_count(),
        }
    }

    fn receivers<T>(state: &watch::Sender<()>) -> usize
    where
        T: Send + Sync + 'static,
    {
        state.receiver_count()
    }
}

use std::sync::atomic::{AtomicBool, Ordering};

/// 回收凭证：登记 key 与代次。旧代次凭证只能回收自己创建的那一代。
pub(crate) struct FamilyLease<K> {
    pub(crate) key: K,
    pub(crate) generation: u64,
}

/// 一次登记的结果：接收端、代次退役状态与信号、回收凭证，以及被摘除的
/// 陈旧代次 entry（由调用方在 registry 锁外释放）。
pub(crate) struct Registration<K, T, P>
where
    T: Send + Sync + 'static,
    P: Policy,
{
    pub(crate) receiver: P::Receiver<T>,
    pub(crate) retired_flag: Arc<AtomicBool>,
    pub(crate) retired_rx: watch::Receiver<bool>,
    pub(crate) lease: FamilyLease<K>,
    pub(crate) retired: Option<FamilyEntry<T, P>>,
}

/// 一个家族的通道表：`K` 到代次保护的 entry。
pub(crate) struct FamilyTable<K, T, P>
where
    T: Send + Sync + 'static,
    P: Policy,
{
    entries: HashMap<K, FamilyEntry<T, P>>,
}

impl<K, T, P: Policy> FamilyTable<K, T, P>
where
    K: Eq + std::hash::Hash,
    T: Send + Sync + 'static,
{
    pub(crate) fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub(crate) fn entry_for(&mut self, key: &K) -> Option<&mut FamilyEntry<T, P>> {
        self.entries.get_mut(key)
    }

    pub(crate) fn has_receivers(&self, key: &K) -> bool {
        self.entries
            .get(key)
            .is_some_and(|entry| entry.receivers() > 0)
    }

    /// 代次匹配且已无接收者时摘除 entry；调用方在 registry 锁外释放返回值。
    ///
    /// 旧代次凭证（generation 不匹配）或仍有接收者的通道都不会被摘除：
    /// 这是回收路径的 ABA 防护。
    pub(crate) fn retire(&mut self, key: &K, generation: u64) -> Option<FamilyEntry<T, P>> {
        let retired = self
            .entries
            .get(key)
            .is_some_and(|entry| entry.generation() == generation && entry.receivers() == 0);
        if retired {
            self.entries.remove(key)
        } else {
            None
        }
    }

    /// 显式退役当前代次（无论是否仍有接收者）：在 registry 锁内置位退役标志
    /// 并摘除 entry，由调用方在锁外发出唤醒信号并释放发送端。
    pub(crate) fn retire_now(&mut self, key: &K) -> Option<FamilyEntry<T, P>> {
        let entry = self.entries.remove(key)?;
        entry.mark_retired();
        Some(entry)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl<K, T, P: Policy> FamilyTable<K, T, P>
where
    K: Clone + Eq + std::hash::Hash,
    T: Send + Sync + 'static,
{
    /// 登记一个订阅。
    ///
    /// 通道存在且仍有接收者时附着到当前代次；已无接收者的陈旧代次先摘除
    /// （返回给调用方在锁外释放——Latest 的陈旧值因此不会被新观察复用），
    /// 再以 Bus 范围单调递增的新代次建立通道。generation 计数由调用方
    /// （registry state）持有，不因空 family 回收而重置。
    pub(crate) fn register(
        &mut self,
        key: K,
        capacity: usize,
        next_generation: &mut u64,
    ) -> Registration<K, T, P> {
        if let Some(entry) = self.entries.get(&key)
            && entry.receivers() > 0
        {
            let receiver = P::attach(&entry.state);
            let generation = entry.generation();
            return Registration {
                receiver,
                retired_flag: Arc::clone(&entry.retired_flag),
                retired_rx: entry.retired_tx.subscribe(),
                lease: FamilyLease { key, generation },
                retired: None,
            };
        }
        let retired = self.entries.remove(&key);
        if let Some(entry) = &retired {
            entry.mark_retired();
        }
        *next_generation = next_generation
            .checked_add(1)
            .expect("channel generation counter exhausted");
        let generation = *next_generation;
        let state = P::open::<T>(capacity);
        let receiver = P::attach(&state);
        let retired_flag = Arc::new(AtomicBool::new(false));
        let (retired_tx, retired_rx) = watch::channel(false);
        self.entries.insert(
            key.clone(),
            FamilyEntry {
                generation,
                state,
                retired_flag: Arc::clone(&retired_flag),
                retired_tx,
            },
        );
        Registration {
            receiver,
            retired_flag,
            retired_rx,
            lease: FamilyLease { key, generation },
            retired,
        }
    }
}

/// 单个通道 entry：代次、策略发送端与代次退役信号。
pub(crate) struct FamilyEntry<T, P>
where
    T: Send + Sync + 'static,
    P: Policy,
{
    generation: u64,
    state: P::State<T>,
    retired_flag: Arc<AtomicBool>,
    retired_tx: watch::Sender<bool>,
}

impl<T, P: Policy> FamilyEntry<T, P>
where
    T: Send + Sync + 'static,
{
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn receivers(&self) -> usize {
        P::receivers(&self.state)
    }

    pub(crate) fn send(&mut self, value: T, deferred: &mut Option<Arc<T>>) -> PublishOutcome {
        P::send(&mut self.state, value, deferred)
    }

    /// 在 registry 锁内置位，令并发接纳检查立即看到该代次已退役。
    pub(crate) fn mark_retired(&self) {
        self.retired_flag.store(true, Ordering::Release);
    }

    /// 在 registry 锁外发出唤醒信号，终止所有等待中的旧代次订阅。
    pub(crate) fn signal_retired(&self) {
        self.retired_flag.store(true, Ordering::Release);
        self.retired_tx.send_replace(true);
    }
}

/// Read-only registry introspection without per-publish atomics or exposing concrete types.
pub(crate) trait ErasedFamily: Any + Send + Sync {
    fn channel_count(&self) -> usize;
    fn receiver_count(&self) -> usize;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<K, T, P: Policy> ErasedFamily for FamilyTable<K, T, P>
where
    K: Eq + std::hash::Hash + Send + Sync + 'static,
    T: Send + Sync + 'static,
{
    fn channel_count(&self) -> usize {
        self.entries.len()
    }

    fn receiver_count(&self) -> usize {
        self.entries.values().map(FamilyEntry::receivers).sum()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// registry 中家族表的擦除形态：擦除只存在于 registry 内部。
pub(crate) type AnyFamily = Box<dyn ErasedFamily>;
