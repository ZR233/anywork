//! 第三方风格的使用验证：自定义 `K`/`T` 不修改总线即可收发；覆盖值消息
//! 合同下的隔离、容量覆盖/滞后的析构计数、close 与释放的资源归零。
//!
//! 值消息合同（调用者义务）：`T` 不持有订阅/Bus/任务等资源强句柄，其
//! `Drop` 不阻塞、不重入总线；计数型 `Drop` 是合法的自定义析构。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pl_bus::{Bus, PublishOutcome, RecvError, TryRecvError, channel_family};

/// 模拟第三方键类型：只有 Eq/Hash/Clone，无业务约束。
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct AgentKey(String);

/// 模拟第三方消息类型：不可 Clone、不可序列化，通过 Arc 共享。
/// Drop 只做原子计数：值消息合同允许的合法自定义析构。
#[derive(Debug)]
struct TransientSample {
    tokens: u64,
    drops: Option<Arc<AtomicUsize>>,
}

impl PartialEq for TransientSample {
    fn eq(&self, other: &Self) -> bool {
        // 计数器是比较机械，不是消息值的一部分。
        self.tokens == other.tokens
    }
}

impl Drop for TransientSample {
    fn drop(&mut self) {
        if let Some(drops) = &self.drops {
            drops.fetch_add(1, Ordering::Relaxed);
        }
    }
}

channel_family!(LIVE_SAMPLE: AgentKey => TransientSample, Latest);
channel_family!(SAMPLE_EVENTS: AgentKey => TransientSample, Broadcast(2));
channel_family!(OTHER_EVENTS: AgentKey => TransientSample, Broadcast(2));
channel_family!(VIEW_INVALIDATED: () => (), Signal);

fn sample(tokens: u64, drops: &Arc<AtomicUsize>) -> TransientSample {
    TransientSample {
        tokens,
        drops: Some(Arc::clone(drops)),
    }
}

#[tokio::test]
async fn custom_types_round_trip_without_touching_the_bus() {
    let drops = Arc::new(AtomicUsize::new(0));
    let bus = Bus::new();
    let key = AgentKey("agent-1".into());
    let mut latest = bus.subscribe(LIVE_SAMPLE.at(key.clone())).unwrap();
    let mut events = bus.subscribe(SAMPLE_EVENTS.at(key.clone())).unwrap();

    assert_eq!(
        bus.publish(LIVE_SAMPLE.at(key.clone()), sample(1, &drops))
            .unwrap(),
        PublishOutcome::Delivered { receivers: 1 }
    );
    assert_eq!(
        bus.publish(SAMPLE_EVENTS.at(key.clone()), sample(2, &drops))
            .unwrap(),
        PublishOutcome::Delivered { receivers: 1 }
    );
    assert_eq!(latest.recv().await.unwrap().tokens, 1);
    assert_eq!(events.recv().await.unwrap().tokens, 2);

    let mut global_wake = bus.subscribe(VIEW_INVALIDATED.at(())).unwrap();
    assert_eq!(
        bus.notify(VIEW_INVALIDATED.at(())).unwrap(),
        PublishOutcome::Delivered { receivers: 1 }
    );
    assert!(global_wake.changed().await.is_ok());
    bus.close();
}

#[tokio::test]
async fn two_buses_are_isolated() {
    let drops = Arc::new(AtomicUsize::new(0));
    let first = Bus::new();
    let second = Bus::new();
    let key = AgentKey("agent-1".into());
    let mut first_receiver = first.subscribe(SAMPLE_EVENTS.at(key.clone())).unwrap();
    let mut second_receiver = second.subscribe(SAMPLE_EVENTS.at(key.clone())).unwrap();

    first
        .publish(SAMPLE_EVENTS.at(key.clone()), sample(1, &drops))
        .unwrap();
    assert_eq!(first_receiver.recv().await.unwrap().tokens, 1);
    assert_eq!(second_receiver.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(
        second
            .publish(SAMPLE_EVENTS.at(key), sample(2, &drops))
            .unwrap(),
        PublishOutcome::Delivered { receivers: 1 }
    );
    second.close();
    assert_eq!(second_receiver.recv().await, Err(RecvError::Closed));
    first.close();
}

#[tokio::test]
async fn same_t_families_and_same_family_keys_are_isolated() {
    let drops = Arc::new(AtomicUsize::new(0));
    let bus = Bus::new();
    let key = AgentKey("agent-1".into());
    let other = AgentKey("agent-2".into());
    let mut sample_receiver = bus.subscribe(SAMPLE_EVENTS.at(key.clone())).unwrap();
    let mut other_family = bus.subscribe(OTHER_EVENTS.at(key.clone())).unwrap();
    let mut other_key = bus.subscribe(SAMPLE_EVENTS.at(other.clone())).unwrap();

    bus.publish(SAMPLE_EVENTS.at(key.clone()), sample(1, &drops))
        .unwrap();
    assert_eq!(sample_receiver.recv().await.unwrap().tokens, 1);
    assert_eq!(other_family.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(other_key.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn declared_broadcast_capacity_controls_lag_and_messages_are_released() {
    // 值消息合同下的容量行为：覆盖槽位与滞后的帧由 Tokio 自行析构，
    // 计数是验证资源释放的可观察信号。
    let drops = Arc::new(AtomicUsize::new(0));
    let bus = Bus::new();
    let key = AgentKey("agent-1".into());
    let mut receiver = bus.subscribe(SAMPLE_EVENTS.at(key.clone())).unwrap();

    // 容量 2：发 4 帧，前两帧被覆盖；接收端先 Lagged(2) 再消费剩余两帧。
    for tokens in 1..=4u64 {
        bus.publish(SAMPLE_EVENTS.at(key.clone()), sample(tokens, &drops))
            .unwrap();
    }
    assert!(matches!(
        receiver.recv().await,
        Err(RecvError::Lagged { missed: 2 })
    ));
    for tokens in 3..=4u64 {
        assert_eq!(receiver.recv().await.unwrap().tokens, tokens);
    }
    // 被覆盖的两帧与消费的两帧全部析构。
    assert_eq!(drops.load(Ordering::Relaxed), 4);
    bus.close();
}

#[tokio::test]
async fn close_then_release_drops_pending_frames_after_admission_is_refused() {
    // 关闭只逻辑作废未接纳缓冲；调用者 drop 自己的订阅后，Tokio 排空
    // 槽位，帧随之析构——物理归零在无订阅与无外部数据引用之后。
    let drops = Arc::new(AtomicUsize::new(0));
    let bus = Bus::new();
    let key = AgentKey("agent-1".into());
    let mut receiver = bus.subscribe(SAMPLE_EVENTS.at(key.clone())).unwrap();
    bus.publish(SAMPLE_EVENTS.at(key.clone()), sample(1, &drops))
        .unwrap();
    bus.publish(SAMPLE_EVENTS.at(key.clone()), sample(2, &drops))
        .unwrap();
    bus.close();
    // 关闭先于接纳：缓冲中的帧不交付。
    assert_eq!(receiver.recv().await, Err(RecvError::Closed));
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Closed));
    // 受管方自行 join 并 drop 接收端之后资源归零。
    drop(receiver);
    assert_eq!(drops.load(Ordering::Relaxed), 2);
}

#[test]
fn reused_marker_cannot_alias_a_different_family_binding() {
    use pl_bus::{Broadcast, ChannelFamily};

    struct Marker;
    let one = ChannelFamily::<(), u64, Broadcast>::from_marker::<Marker, 1>();
    let two = ChannelFamily::<(), u64, Broadcast>::from_marker::<Marker, 2>();
    let other = ChannelFamily::<(), bool, Broadcast>::from_marker::<Marker, 1>();
    let bus = Bus::new();
    let mut first = bus.subscribe(one.at(())).unwrap();
    let mut second = bus.subscribe(two.at(())).unwrap();
    let mut third = bus.subscribe(other.at(())).unwrap();

    bus.publish(one.at(()), 42).unwrap();
    assert_eq!(*first.try_recv().unwrap(), 42);
    assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(third.try_recv(), Err(TryRecvError::Empty));
}
