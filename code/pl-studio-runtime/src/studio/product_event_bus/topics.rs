//! 产品事件的 topic 通道注册与分发路由。
//!
//! 每个订阅者只登记自己声明的 topic；事件按 [`StudioProductTopic::of_kind`] 路由到
//! 对应通道，无关领域既不进入订阅者缓冲，也不占用该 topic 的容量。通道不持有业务
//! 当前投影。AgentDirectory 在队列中只持有版本租约，接收时物化原 canonical
//! envelope；其他事件仍直接传递已冻结值，公开 payload 与错误契约不变。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};

use pl_bus::{Bus, BusClosed, PublishOutcome, Signal, Subscription};
use tokio::sync::{broadcast, watch};

use crate::{StudioProductEventEnvelope, StudioProductEventKind, StudioProductTopic};

pl_bus::channel_family!(
    /// 一个 typed 产品 topic 的可合并变化唤醒：只传递唤醒，观察方随后读取 owner 事实。
    ///
    /// 键就是 typed topic 本身，带作用域的变体按作用域隔离；没有独立的 scope 概念。
    /// 消息固定为 `()`，通道不存业务值、不积压事件，也不持有当前投影。
    pub(crate) STUDIO_PRODUCT_TOPIC_SIGNAL: StudioProductTopic => (), Signal
);

/// Queue material, never a wire payload. Agent values are reconstructed only on delivery.
#[derive(Clone)]
pub(super) enum ProductPublication {
    Value(Arc<StudioProductEventEnvelope>),
    AgentDirectory {
        sequence: u64,
        created_at: i64,
        state: Arc<super::thread_directory::DeferredAgentDirectory>,
    },
}

impl std::fmt::Debug for ProductPublication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ProductPublication")
            .field(&self.topic())
            .finish()
    }
}

impl ProductPublication {
    fn topic(&self) -> StudioProductTopic {
        match self {
            Self::Value(event) => StudioProductTopic::of_kind(&event.kind),
            Self::AgentDirectory { .. } => StudioProductTopic::AgentDirectory,
        }
    }

    pub(super) fn materialize(self) -> StudioProductEventEnvelope {
        match self {
            Self::Value(event) => Arc::unwrap_or_clone(event),
            Self::AgentDirectory {
                sequence,
                created_at,
                state,
            } => StudioProductEventEnvelope {
                event_id: format!("studio-product-{sequence}"),
                sequence,
                created_at,
                kind: StudioProductEventKind::AgentDirectoryChanged(state.materialize()),
            },
        }
    }
}

pub use tokio::sync::broadcast::error::{
    RecvError as ProductTopicRecvError, TryRecvError as ProductTopicTryRecvError,
};

/// 单个 topic 通道的容量；与订阅者消费速率无关的进程内环形缓冲。
pub(super) const TOPIC_CHANNEL_CAPACITY: usize = 256;

/// 代次保护的 sender 表。旧凭证只能回收自己登记的那一代。
#[derive(Debug)]
pub(in crate::studio) struct TopicMap<S, K = StudioProductTopic> {
    entries: BTreeMap<K, TopicEntry<S>>,
    generation: u64,
}

pub(in crate::studio) struct TopicLease<K> {
    key: K,
    generation: u64,
}

impl<K> TopicLease<K> {
    #[cfg(test)]
    pub(in crate::studio::product_event_bus) fn generation(&self) -> u64 {
        self.generation
    }
}

pub(in crate::studio) trait TopicSender: Sized {
    type Receiver;
    fn open() -> Self;
    fn receiver_count(&self) -> usize;
    fn attach(&self) -> Self::Receiver;
}

impl<T: Clone> TopicSender for broadcast::Sender<T> {
    type Receiver = broadcast::Receiver<T>;

    fn open() -> Self {
        broadcast::channel(TOPIC_CHANNEL_CAPACITY).0
    }

    fn receiver_count(&self) -> usize {
        broadcast::Sender::receiver_count(self)
    }

    fn attach(&self) -> Self::Receiver {
        broadcast::Sender::subscribe(self)
    }
}

impl TopicSender for watch::Sender<()> {
    type Receiver = watch::Receiver<()>;

    fn open() -> Self {
        watch::channel(()).0
    }

    fn receiver_count(&self) -> usize {
        watch::Sender::receiver_count(self)
    }

    fn attach(&self) -> Self::Receiver {
        watch::Sender::subscribe(self)
    }
}

impl<S, K> Default for TopicMap<S, K> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            generation: 0,
        }
    }
}

impl<S, K> TopicMap<S, K>
where
    K: Clone + Ord,
    S: TopicSender,
{
    pub(in crate::studio) fn subscribe(&mut self, key: K) -> (S::Receiver, TopicLease<K>) {
        if !self.entries.contains_key(&key) {
            let generation = self.next_generation();
            self.entries.insert(
                key.clone(),
                TopicEntry {
                    generation,
                    sender: S::open(),
                },
            );
        }
        let entry = self.entries.get(&key).expect("registered topic");
        let receiver = entry.sender.attach();
        let generation = entry.generation;
        (receiver, TopicLease { key, generation })
    }

    pub(in crate::studio) fn reclaim(&mut self, lease: &TopicLease<K>) {
        if self.entries.get(&lease.key).is_some_and(|entry| {
            entry.generation == lease.generation && entry.sender.receiver_count() == 0
        }) {
            self.entries.remove(&lease.key);
        }
    }

    #[cfg(test)]
    pub(in crate::studio) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(in crate::studio::product_event_bus) fn contains(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    pub(in crate::studio::product_event_bus) fn sender(&self, key: &K) -> Option<&S> {
        self.entries.get(key).map(|entry| &entry.sender)
    }

    fn remove(&mut self, key: &K) {
        self.entries.remove(key);
    }

    fn next_generation(&mut self) -> u64 {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("topic registration generation exhausted");
        self.generation
    }
}

impl<K: Ord> TopicMap<watch::Sender<()>, K> {
    /// 没有接收者时回收空通道；否则只发布最新唤醒，不积压业务值。
    pub(in crate::studio) fn wake<Q>(&mut self, key: &Q)
    where
        K: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let idle = self
            .entries
            .get(key)
            .is_some_and(|entry| entry.sender.receiver_count() == 0);
        if idle {
            self.entries.remove(key);
            return;
        }
        if let Some(entry) = self.entries.get(key) {
            entry.sender.send_replace(());
        }
    }
}

/// 一个独占的产品主题接收凭证。
///
/// 丢弃凭证先释放接收者，再回收同一登记代次中已无需求的通知通道。待投递的 Agent
/// 帧只保留 RAM 目录事实及反向补丁，不保留产品总线、Store、writer 或执行资源。
/// 取消一次 [`Self::recv`] 等待不会释放凭证，也不会消费尚未交付的事件。
/// 通道没有 durable replay；重新订阅后须读取当前领域基线。
pub struct ProductTopicReceiver {
    receiver: Option<broadcast::Receiver<ProductPublication>>,
    registration: TopicLease<StudioProductTopic>,
    registry: Weak<Mutex<TopicChannels>>,
}

impl ProductTopicReceiver {
    /// 等待下一条事件；保留 Tokio 原始的关闭与滞后错误及其类型身份。
    pub async fn recv(&mut self) -> Result<StudioProductEventEnvelope, ProductTopicRecvError> {
        self.receiver
            .as_mut()
            .expect("live product topic registration")
            .recv()
            .await
            .map(ProductPublication::materialize)
    }

    /// 不等待地领取下一条事件；空缓冲、关闭和滞后分别返回原始 Tokio 错误。
    pub fn try_recv(&mut self) -> Result<StudioProductEventEnvelope, ProductTopicTryRecvError> {
        self.receiver
            .as_mut()
            .expect("live product topic registration")
            .try_recv()
            .map(ProductPublication::materialize)
    }

    #[cfg(test)]
    pub(super) fn try_recv_publication(
        &mut self,
    ) -> Result<ProductPublication, ProductTopicTryRecvError> {
        self.receiver
            .as_mut()
            .expect("live product topic registration")
            .try_recv()
    }
}

impl Drop for ProductTopicReceiver {
    fn drop(&mut self) {
        drop(self.receiver.take());
        reclaim_registration(&self.registry, |channels| {
            channels.channels.reclaim(&self.registration);
        });
    }
}

fn reclaim_registration(
    registry: &Weak<Mutex<TopicChannels>>,
    cleanup: impl FnOnce(&mut TopicChannels),
) {
    let Some(registry) = registry.upgrade() else {
        return;
    };
    let mut registry = registry
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cleanup(&mut registry);
}

#[derive(Debug)]
struct TopicEntry<S> {
    generation: u64,
    sender: S,
}

/// topic → 通道的惰性注册表。
///
/// `emit` 只向已存在的通道发送；没有任何订阅者的 topic 不保留事件（无 durable
/// replay），新订阅者通过首帧基线取得当前事实。
#[derive(Debug, Default)]
pub(super) struct TopicChannels {
    channels: TopicMap<broadcast::Sender<ProductPublication>>,
    /// topic 唤醒走进程内类型化总线：按需登记、按代次回收，不存业务值。
    signal_bus: Bus,
}

impl TopicChannels {
    /// Only value subscriptions require a frozen event payload; signals read the owner later.
    pub(super) fn has_value_receivers(&self, topic: &StudioProductTopic) -> bool {
        self.channels
            .sender(topic)
            .is_some_and(|sender| sender.receiver_count() > 0)
    }

    /// Wake-only latest-state observation: no business payload and no event backlog.
    ///
    /// 登记与 typed 分发共用同一把 `topics` 锁：提交切面里「登记、revision 与唤醒一起
    /// 提交」的顺序不变，观察方登记后读取 owner 基线即可，不会漏掉唤醒。
    pub(super) fn subscribe_signal(
        registry: &Arc<Mutex<Self>>,
        topic: &StudioProductTopic,
    ) -> Result<Subscription<(), Signal>, BusClosed> {
        let channels = registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        channels
            .signal_bus
            .subscribe(STUDIO_PRODUCT_TOPIC_SIGNAL.at(topic.clone()))
    }

    /// 订阅一个 topic；通道不存在时以固定容量创建。
    pub(super) fn subscribe(
        registry: &Arc<Mutex<Self>>,
        topic: &StudioProductTopic,
    ) -> ProductTopicReceiver {
        let mut channels = registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (receiver, registration) = channels.channels.subscribe(topic.clone());
        ProductTopicReceiver {
            receiver: Some(receiver),
            registration,
            registry: Arc::downgrade(registry),
        }
    }

    /// 把 envelope 只投递到它所属的 topic 通道。
    ///
    /// 通道没有订阅者或已关闭时丢弃；`sequence` 是全局序列，消费端按领域 revision
    /// 判断新旧，因此同一通道内序列不连续不是 lag。
    pub(super) fn dispatch(&mut self, envelope: &StudioProductEventEnvelope) {
        self.dispatch_to(StudioProductTopic::of_kind(&envelope.kind), || {
            ProductPublication::Value(Arc::new(envelope.clone()))
        });
    }

    pub(super) fn dispatch_publication(&mut self, publication: &ProductPublication) {
        self.dispatch_to(publication.topic(), || publication.clone());
    }

    fn dispatch_to(
        &mut self,
        topic: StudioProductTopic,
        publication: impl FnOnce() -> ProductPublication,
    ) {
        self.notify(&topic);
        if let Some(sender) = self.channels.sender(&topic)
            && sender.send(publication()).is_err()
        {
            self.channels.remove(&topic);
        }
    }

    /// A query dependency can change without a Thread row delta.
    pub(super) fn notify(&mut self, topic: &StudioProductTopic) {
        // 唤醒只是通知：owner 事实已提交，无订阅者或总线关闭都不回滚提交，
        // 也不为没有观察者的 topic 创建通道。
        let outcome = self
            .signal_bus
            .notify(STUDIO_PRODUCT_TOPIC_SIGNAL.at(topic.clone()));
        if *topic == StudioProductTopic::ThreadDirectory {
            tracing::trace!(target: "studio_directory_profile",
                observers = match outcome {
                    Ok(PublishOutcome::Delivered { receivers }) => receivers,
                    Ok(PublishOutcome::NoSubscribers) | Err(BusClosed) => 0,
                },
                "directory invalidation published");
        }
    }
}

#[cfg(test)]
impl super::ProductEventBus {
    /// 只统计带载荷的 typed 通道；topic 唤醒登记由 pl-bus 持有并按代次回收。
    pub(crate) fn topic_value_channel_count(&self) -> usize {
        let channels = self.topics.lock().unwrap();
        channels.channels.len()
    }

    /// 产品边界上可观察的 topic 唤醒登记：该 topic 当前是否有唤醒接收者。
    ///
    /// 取代旧的 `signals` 映射长度；pl-bus 不对外暴露注册表条目数，但「该 topic 是否
    /// 仍有登记的唤醒接收者」是旧断言真正保护的产品事实。
    pub(crate) fn topic_signal_registered(&self, topic: &StudioProductTopic) -> bool {
        let channels = self.topics.lock().unwrap();
        channels
            .signal_bus
            .has_subscribers(&STUDIO_PRODUCT_TOPIC_SIGNAL.at(topic.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StudioProductEventKind;
    use futures::FutureExt;

    fn registry() -> Arc<Mutex<TopicChannels>> {
        Arc::default()
    }

    fn counts(registry: &Mutex<TopicChannels>) -> usize {
        let registry = registry.lock().unwrap();
        registry.channels.len()
    }

    fn signal(
        registry: &Arc<Mutex<TopicChannels>>,
        topic: &StudioProductTopic,
    ) -> Subscription<(), Signal> {
        TopicChannels::subscribe_signal(registry, topic).expect("signal bus is open")
    }

    /// 该 topic 当前是否仍有登记的唤醒接收者（旧 `signals` 映射长度在产品边界的等价观察）。
    fn signal_registered(registry: &Mutex<TopicChannels>, topic: &StudioProductTopic) -> bool {
        registry
            .lock()
            .unwrap()
            .signal_bus
            .has_subscribers(&STUDIO_PRODUCT_TOPIC_SIGNAL.at(topic.clone()))
    }

    fn signal_registered_count(
        registry: &Mutex<TopicChannels>,
        topics: &[StudioProductTopic],
    ) -> usize {
        topics
            .iter()
            .filter(|topic| signal_registered(registry, topic))
            .count()
    }

    /// 正向唤醒：真正等待就绪，超时仅作失败兜底。
    ///
    /// 不能用 `now_or_never()` 断言正向：tokio 的 `watch::changed` 被
    /// `tokio::task::coop::cooperative` 包裹，任务预算耗尽时 `poll_proceed`
    /// 直接返回 Pending 而不轮询内层 future，单次 poll 会把已送达的唤醒
    /// 误报为未就绪。
    async fn assert_wakes(signal: &mut Subscription<(), Signal>) {
        tokio::time::timeout(std::time::Duration::from_secs(5), signal.changed())
            .await
            .expect("the notification must reach this subscription")
            .expect("the signal source stays open");
    }

    /// 负向「无唤醒」：在有界窗口内观察不到唤醒。
    ///
    /// **限制**：只能证明「窗口内无唤醒」，不能证明「永不唤醒」。pl-bus 的
    /// Signal 订阅没有非破坏性的未读探测，因此不存在确定性的「无事件」断言；
    /// 这里用真实 await 让任务获得执行并补充协作预算，超时只表示窗口内确实
    /// 没有唤醒到达，而不是把超时当成功。
    async fn assert_no_wake_within(
        signal: &mut Subscription<(), Signal>,
        window: std::time::Duration,
    ) {
        assert!(
            tokio::time::timeout(window, signal.changed())
                .await
                .is_err(),
            "no notification may reach this subscription within the observed window"
        );
    }

    /// 旧凭证的延迟回收与同 key 的新登记交错时，旧凭证不得摘除新代次。
    ///
    /// pl-bus 的 `Subscription` 在同一个 `Drop` 内先释放接收端、再按登记代次回收，
    /// 产品边界无法把这两步拆开，因此用真实线程交错覆盖该窗口。
    ///
    /// 唤醒断言必须 `await` 而不是单次轮询：`tokio::sync::watch::Receiver::changed`
    /// 被 `tokio::task::coop::cooperative` 包裹，任务预算（每 task poll 128）耗尽时
    /// `poll_proceed` 直接返回 Pending，内层 `changed_impl` 不会被轮询；`now_or_never`
    /// 只轮询一次且不补充预算，会把「已送达的唤醒」误报成未就绪。生产路径
    /// `pl_observation::ObservationGate` 走真实 `.await`，不受影响。
    async fn concurrent_release_never_reclaims_a_new_generation() {
        let topic = StudioProductTopic::ThreadDirectory;
        for _ in 0..256 {
            let registry = registry();
            let old = signal(&registry, &topic);
            let barrier = std::sync::Barrier::new(2);
            let mut replacement = std::thread::scope(|scope| {
                let registry = &registry;
                let barrier = &barrier;
                let dropper = scope.spawn(move || {
                    barrier.wait();
                    drop(old);
                });
                barrier.wait();
                let replacement = signal(registry, &topic);
                dropper.join().expect("old credential release finished");
                replacement
            });
            assert!(
                signal_registered(&registry, &topic),
                "a delayed release of the old credential must not reclaim the new generation"
            );
            registry.lock().unwrap().notify(&topic);
            // 超时只是失败兜底：唤醒已经送达，不应靠延长等待或定时扫表通过。
            tokio::time::timeout(std::time::Duration::from_secs(5), replacement.changed())
                .await
                .expect("the wake must reach the new generation")
                .expect("the signal source stays open");
        }
    }

    fn envelope(sequence: u64) -> StudioProductEventEnvelope {
        StudioProductEventEnvelope {
            event_id: format!("topic-test-{sequence}"),
            sequence,
            created_at: 1,
            kind: StudioProductEventKind::ThreadDirectoryChanged(
                crate::StudioThreadDirectoryDelta {
                    revision: sequence,
                    updated_at: 1,
                    upserted: vec![],
                    removed: vec![],
                },
            ),
        }
    }

    #[test]
    fn dynamic_thread_and_workspace_topics_return_to_original_cardinality() {
        let registry = registry();
        let stable_receiver =
            TopicChannels::subscribe(&registry, &StudioProductTopic::ThreadDirectory);
        let stable_signal = signal(&registry, &StudioProductTopic::ThreadDirectory);
        let baseline = counts(&registry);
        let mut receivers = Vec::new();
        let mut signals = Vec::new();
        let mut scoped = Vec::new();
        for index in 0..128 {
            for topic in [
                StudioProductTopic::ThreadLsp {
                    thread_id: format!("thread-{index}"),
                },
                StudioProductTopic::Skills {
                    workspace_id: format!("workspace-{index}"),
                },
            ] {
                receivers.push(TopicChannels::subscribe(&registry, &topic));
                signals.push(signal(&registry, &topic));
                scoped.push(topic);
            }
        }
        assert_eq!(counts(&registry), baseline + 256);
        assert_eq!(signal_registered_count(&registry, &scoped), 256);
        assert!(signal_registered(
            &registry,
            &StudioProductTopic::ThreadDirectory
        ));
        assert_eq!(
            Arc::strong_count(&registry),
            1,
            "credentials only borrow the registry weakly"
        );
        drop(receivers);
        drop(signals);
        assert_eq!(counts(&registry), baseline);
        assert_eq!(signal_registered_count(&registry, &scoped), 0);
        drop(stable_receiver);
        drop(stable_signal);
        assert_eq!(counts(&registry), 0);
        assert!(!signal_registered(
            &registry,
            &StudioProductTopic::ThreadDirectory
        ));
    }

    #[tokio::test]
    async fn only_last_receiver_reclaims_its_channel_kind() {
        let registry = registry();
        let topic = StudioProductTopic::ThreadDirectory;
        let first = TopicChannels::subscribe(&registry, &topic);
        let mut second = TopicChannels::subscribe(&registry, &topic);
        let first_signal = signal(&registry, &topic);
        let mut second_signal = signal(&registry, &topic);
        drop(first);
        drop(first_signal);
        assert_eq!(counts(&registry), 1);
        assert!(signal_registered(&registry, &topic));
        let first_event = envelope(1);
        registry.lock().unwrap().dispatch(&first_event);
        assert_eq!(second.try_recv().unwrap(), first_event);
        assert_wakes(&mut second_signal).await;

        drop(second);
        assert_eq!(counts(&registry), 0);
        assert!(signal_registered(&registry, &topic));
        registry.lock().unwrap().dispatch(&envelope(2));
        assert_wakes(&mut second_signal).await;
        drop(second_signal);
        assert_eq!(counts(&registry), 0);
        assert!(!signal_registered(&registry, &topic));
    }

    #[tokio::test]
    async fn dispatch_and_notify_neither_create_nor_keep_receiverless_entries() {
        let registry = registry();
        let topic = StudioProductTopic::ThreadDirectory;
        {
            let mut channels = registry.lock().unwrap();
            channels.dispatch(&envelope(1));
            channels.notify(&topic);
            assert_eq!(
                channels.channels.generation, 0,
                "publishing does not allocate registrations"
            );
        }
        assert_eq!(counts(&registry), 0);
        assert!(!signal_registered(&registry, &topic));
        // 无订阅期间既不建通道也不缓存唤醒：后来的登记读不到陈旧唤醒。
        let mut late = signal(&registry, &topic);
        assert_no_wake_within(&mut late, std::time::Duration::from_millis(50)).await;
        drop(late);
        assert!(!signal_registered(&registry, &topic));

        let mut receiver = TopicChannels::subscribe(&registry, &topic);
        let signal = signal(&registry, &topic);
        assert!(signal_registered(&registry, &topic));
        // Pause the Drop after its receiver-release step, before the registry lock.
        drop(receiver.receiver.take());
        assert_eq!(counts(&registry), 1);
        registry.lock().unwrap().dispatch(&envelope(2));
        assert_eq!(counts(&registry), 0);
        drop(receiver);
        drop(signal);
        assert_eq!(counts(&registry), 0);
        assert!(!signal_registered(&registry, &topic));
    }

    #[tokio::test]
    async fn resubscribe_before_old_drop_preserves_both_new_receivers() {
        let registry = registry();
        let topic = StudioProductTopic::ThreadDirectory;
        let old = TopicChannels::subscribe(&registry, &topic);
        let old_signal = signal(&registry, &topic);
        let mut replacement = TopicChannels::subscribe(&registry, &topic);
        let mut replacement_signal = signal(&registry, &topic);
        assert_eq!(
            replacement.registration.generation,
            old.registration.generation
        );
        assert!(signal_registered(&registry, &topic));
        drop(old);
        drop(old_signal);
        assert_eq!(counts(&registry), 1);
        assert!(
            signal_registered(&registry, &topic),
            "an older credential released after a newer registration must not silence it"
        );
        registry.lock().unwrap().dispatch(&envelope(1));
        assert_eq!(replacement.try_recv().unwrap(), envelope(1));
        assert_wakes(&mut replacement_signal).await;
        drop(replacement);
        drop(replacement_signal);
        assert_eq!(counts(&registry), 0);
        assert!(!signal_registered(&registry, &topic));
    }

    #[test]
    fn delayed_broadcast_drop_cannot_reclaim_a_new_generation_in_aba_order() {
        let registry = registry();
        let topic = StudioProductTopic::ThreadDirectory;
        let mut old = TopicChannels::subscribe(&registry, &topic);
        let old_generation = old.registration.generation;
        // Reproduce the reachable window between receiver Drop and registration cleanup.
        drop(old.receiver.take());
        registry.lock().unwrap().dispatch(&envelope(1));
        let unrelated = TopicChannels::subscribe(&registry, &StudioProductTopic::ProjectDirectory);
        let mut replacement = TopicChannels::subscribe(&registry, &topic);
        assert!(unrelated.registration.generation > old_generation);
        assert!(replacement.registration.generation > unrelated.registration.generation);
        registry.lock().unwrap().dispatch(&envelope(2));
        assert_eq!(replacement.try_recv().unwrap(), envelope(2));
        // The new receiver can itself be dropping. Count == 0 alone must not let the old Drop
        // remove its entry: only the matching generation owns that cleanup.
        drop(replacement.receiver.take());
        drop(old);
        assert_eq!(counts(&registry), 2);
        drop(replacement);
        drop(unrelated);
        assert_eq!(counts(&registry), 0);
    }

    #[tokio::test]
    async fn delayed_signal_drop_cannot_reclaim_a_new_generation_in_aba_order() {
        let registry = registry();
        let topic = StudioProductTopic::ThreadDirectory;
        let old = signal(&registry, &topic);
        drop(old);
        assert!(!signal_registered(&registry, &topic));
        // 旧代次释放后重开：跨 key 的新登记与同 key 的新登记互不影响，
        // 且重开得到全新通道，不会继承旧代次的唤醒。
        let unrelated = signal(&registry, &StudioProductTopic::ProjectDirectory);
        let mut replacement = signal(&registry, &topic);
        assert!(signal_registered(&registry, &topic));
        assert!(signal_registered(
            &registry,
            &StudioProductTopic::ProjectDirectory
        ));
        registry.lock().unwrap().notify(&topic);
        assert_wakes(&mut replacement).await;
        drop(replacement);
        drop(unrelated);
        assert!(!signal_registered(&registry, &topic));
        assert!(!signal_registered(
            &registry,
            &StudioProductTopic::ProjectDirectory
        ));
        concurrent_release_never_reclaims_a_new_generation().await;
    }

    #[tokio::test]
    async fn a_topic_signal_wakes_only_its_own_topic() {
        let registry = registry();
        let mut directory = signal(&registry, &StudioProductTopic::ThreadDirectory);
        let mut project = signal(&registry, &StudioProductTopic::ProjectDirectory);
        registry
            .lock()
            .unwrap()
            .notify(&StudioProductTopic::ThreadDirectory);
        assert_wakes(&mut directory).await;
        // 负向：其它 topic 的订阅不得被这次通知唤醒（有界窗口观察）。
        assert_no_wake_within(&mut project, std::time::Duration::from_millis(50)).await;
        // 未订阅的 topic 不产生唤醒，也不为观察者保留通道。
        registry
            .lock()
            .unwrap()
            .notify(&StudioProductTopic::AgentDirectory);
        assert_no_wake_within(&mut directory, std::time::Duration::from_millis(50)).await;
        assert_no_wake_within(&mut project, std::time::Duration::from_millis(50)).await;
    }

    /// 带作用域 topic 的唤醒隔离：通知一个 thread 作用域 key 不得唤醒另一个。
    ///
    /// 正向用真实 await 等待就绪；负向用有界窗口观察，避免单次 poll 被 tokio
    /// 协作预算影响而把「已送达」误报为「未就绪」，也避免把预算耗尽误报为
    /// 「无事件」从而假通过。
    #[tokio::test]
    async fn scoped_topic_signals_stay_isolated_per_key() {
        let registry = registry();
        let thread_lsp = StudioProductTopic::ThreadLsp {
            thread_id: "thread-a".into(),
        };
        let other_thread_lsp = StudioProductTopic::ThreadLsp {
            thread_id: "thread-b".into(),
        };
        let skills = StudioProductTopic::Skills {
            workspace_id: "workspace-a".into(),
        };
        let mut a = signal(&registry, &thread_lsp);
        let mut b = signal(&registry, &other_thread_lsp);
        let mut skills_signal = signal(&registry, &skills);

        registry.lock().unwrap().notify(&thread_lsp);
        assert_wakes(&mut a).await;
        assert_no_wake_within(&mut b, std::time::Duration::from_millis(50)).await;
        assert_no_wake_within(&mut skills_signal, std::time::Duration::from_millis(50)).await;

        registry.lock().unwrap().notify(&other_thread_lsp);
        assert_wakes(&mut b).await;
        // 已消费过的那次唤醒不得被重复交付。
        assert_no_wake_within(&mut a, std::time::Duration::from_millis(50)).await;

        // 独立 key 的登记互不影响：全部释放后没有任何登记残留。
        drop(a);
        drop(b);
        drop(skills_signal);
        assert!(!signal_registered(&registry, &thread_lsp));
        assert!(!signal_registered(&registry, &other_thread_lsp));
        assert!(!signal_registered(&registry, &skills));
    }

    #[tokio::test]
    async fn topic_signals_end_with_the_owner_registry() {
        let registry = registry();
        let mut directory = signal(&registry, &StudioProductTopic::ThreadDirectory);
        registry
            .lock()
            .unwrap()
            .notify(&StudioProductTopic::ThreadDirectory);
        assert_wakes(&mut directory).await;
        let weak = Arc::downgrade(&registry);
        drop(registry);
        assert!(
            weak.upgrade().is_none(),
            "signal credentials must not retain the owner registry"
        );
        assert_eq!(directory.changed().await, Err(pl_bus::RecvError::Closed));
    }

    #[tokio::test]
    async fn cancelled_waits_preserve_live_credentials_and_unread_notifications() {
        let registry = registry();
        let topic = StudioProductTopic::ThreadDirectory;
        let mut receiver = TopicChannels::subscribe(&registry, &topic);
        let mut signal = signal(&registry, &topic);
        let mut receiving = Box::pin(receiver.recv());
        let mut changing = Box::pin(signal.changed());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), receiving.as_mut())
                .await
                .is_err(),
            "no event may arrive before the first publish"
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), changing.as_mut())
                .await
                .is_err(),
            "no notification may arrive before the first publish"
        );
        // Cancellation happens after notification but before either wait is polled again.
        registry.lock().unwrap().dispatch(&envelope(1));
        drop(receiving);
        drop(changing);
        assert_eq!(counts(&registry), 1);
        assert!(
            signal_registered(&registry, &topic),
            "a cancelled wait keeps its registration"
        );
        assert_eq!(
            receiver.recv().now_or_never().unwrap().unwrap(),
            envelope(1)
        );
        assert_wakes(&mut signal).await;

        signal.mark_current();
        registry.lock().unwrap().notify(&topic);
        assert_wakes(&mut signal).await;
    }

    #[tokio::test]
    async fn receiver_preserves_original_empty_lagged_and_closed_errors() {
        let registry = registry();
        let topic = StudioProductTopic::ThreadDirectory;
        let mut receiving = TopicChannels::subscribe(&registry, &topic);
        let mut trying = TopicChannels::subscribe(&registry, &topic);
        let mut signal = signal(&registry, &topic);
        assert_eq!(trying.try_recv(), Err(ProductTopicTryRecvError::Empty));
        for sequence in 1..=(TOPIC_CHANNEL_CAPACITY as u64 + 1) {
            registry.lock().unwrap().dispatch(&envelope(sequence));
        }
        assert_eq!(
            receiving.recv().await,
            Err(ProductTopicRecvError::Lagged(1))
        );
        assert_eq!(trying.try_recv(), Err(ProductTopicTryRecvError::Lagged(1)));
        for sequence in 2..=(TOPIC_CHANNEL_CAPACITY as u64 + 1) {
            assert_eq!(receiving.recv().await.unwrap(), envelope(sequence));
            assert_eq!(trying.try_recv().unwrap(), envelope(sequence));
        }
        signal.mark_current();
        let weak = Arc::downgrade(&registry);
        drop(registry);
        assert!(
            weak.upgrade().is_none(),
            "credentials must not retain the bus registry"
        );
        assert_eq!(receiving.recv().await, Err(ProductTopicRecvError::Closed));
        assert_eq!(trying.try_recv(), Err(ProductTopicTryRecvError::Closed));
        assert_eq!(signal.changed().await, Err(pl_bus::RecvError::Closed));
    }

    #[tokio::test]
    async fn reclaiming_notifications_preserves_product_snapshot_revision_and_sequence()
    -> anyhow::Result<()> {
        use crate::studio::{StudioStore, storage::write_behind::ThreadWriteBehindWriter};

        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer = ThreadWriteBehindWriter::new(store.clone());
        let events = super::super::ProductEventBus::new(store.clone(), writer.clone());
        events.initialize_directories().await?;
        let project = crate::WorkspaceRecord {
            id: "registered-project".into(),
            kind: crate::WorkspaceKind::Project,
            name: "registered project".into(),
            path: temp.path().to_string_lossy().into_owned(),
            ssh_alias: None,
            updated_at: 1,
        };
        events.apply_project_delta(&[project], &[]).await?;
        let before = events.read_project_directory().await?;
        assert!(before.state.revision() > 0);
        assert_eq!(before.state.value().unwrap().projects.len(), 1);
        let receiver = events.subscribe_topic(&StudioProductTopic::ProjectDirectory);
        let signal = events.subscribe_topic_signal(&StudioProductTopic::ProjectDirectory)?;
        assert!(events.topic_signal_registered(&StudioProductTopic::ProjectDirectory));
        let published = events.emit(StudioProductEventKind::ProjectDirectoryChanged(
            before.clone(),
        ));
        drop(receiver);
        drop(signal);
        assert_eq!(events.topic_value_channel_count(), 0);
        assert!(!events.topic_signal_registered(&StudioProductTopic::ProjectDirectory));
        assert_eq!(events.read_project_directory().await?, before);
        assert_eq!(events.current_sequence(), published.sequence);
        let mut resubscribed = events.subscribe_topic(&StudioProductTopic::ProjectDirectory);
        assert_eq!(
            resubscribed.try_recv(),
            Err(ProductTopicTryRecvError::Empty)
        );
        assert_eq!(events.read_project_directory().await?, before);
        drop(resubscribed);
        writer.shutdown().await?;
        store.close().await?;
        Ok(())
    }
}
