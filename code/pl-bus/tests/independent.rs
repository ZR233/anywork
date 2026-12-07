//! 第三方风格的使用验证：自定义 `K`/`T` 不修改总线即可收发；覆盖值消息
//! 合同下的隔离、容量覆盖/滞后的析构计数、close 与释放的资源归零。
//!
//! 值消息合同（调用者义务）：`T` 不持有订阅/Bus/任务等资源强句柄，其
//! `Drop` 不阻塞、不重入总线；计数型 `Drop` 是合法的自定义析构。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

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
channel_family!(UNRELATED_WAKE: () => (), Signal);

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

    // 不相关的信号发布不唤醒其他家族的等待者。
    let mut unrelated = bus.subscribe(UNRELATED_WAKE.at(())).unwrap();
    bus.notify(UNRELATED_WAKE.at(())).unwrap();
    assert!(unrelated.changed().await.is_ok());
    assert_eq!(
        bus.notify(VIEW_INVALIDATED.at(())).unwrap(),
        PublishOutcome::NoSubscribers
    );
    bus.close();
}

#[tokio::test]
async fn overwrite_lag_and_consumption_settle_drop_counts() {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_receiver_is_woken_and_settles_after_close() {
    // 等待中的接收者由独立关闭信号唤醒，随后正常收束资源。
    let drops = Arc::new(AtomicUsize::new(0));
    let bus = Arc::new(Bus::new());
    let key = AgentKey("agent-1".into());
    let (subscribed_tx, subscribed_rx) = tokio::sync::oneshot::channel::<()>();
    let consumer = {
        let bus = Arc::clone(&bus);
        let key = key.clone();
        let subscribed_tx = std::sync::Mutex::new(Some(subscribed_tx));
        tokio::spawn(async move {
            let mut receiver = bus.subscribe(SAMPLE_EVENTS.at(key.clone())).unwrap();
            subscribed_tx
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .send(())
                .unwrap();
            let result = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
                .await
                .expect("close must wake the waiting receiver");
            drop(receiver);
            result
        })
    };
    tokio::time::timeout(Duration::from_secs(5), subscribed_rx)
        .await
        .expect("consumer must subscribe first")
        .unwrap();
    bus.close();
    let result = tokio::time::timeout(Duration::from_secs(5), consumer)
        .await
        .expect("consumer must settle")
        .unwrap();
    assert_eq!(result, Err(RecvError::Closed));
    assert_eq!(drops.load(Ordering::Relaxed), 0);
}

/// 合法消息只通过 ID/值描述引用业务身份：不持任何资源句柄。
#[derive(Debug)]
struct ExecutionRef {
    execution: Weak<AtomicUsize>,
}

channel_family!(ID_EVENTS: AgentKey => ExecutionRef, Broadcast(4));

#[tokio::test]
async fn messages_may_carry_non_owning_identity_descriptions() {
    // 合同允许的间接引用：ID/无所有权描述。Weak 不延长资源存活。
    let owner = Arc::new(AtomicUsize::new(0));
    let bus = Bus::new();
    let key = AgentKey("agent-1".into());
    let mut receiver = bus.subscribe(ID_EVENTS.at(key.clone())).unwrap();
    bus.publish(
        ID_EVENTS.at(key.clone()),
        ExecutionRef {
            execution: Arc::downgrade(&owner),
        },
    )
    .unwrap();
    let frame = receiver.recv().await.unwrap();
    assert!(frame.execution.upgrade().is_some());
    drop(frame);
    drop(owner);
    bus.close();
}
