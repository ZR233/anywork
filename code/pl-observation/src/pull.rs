//! 单在途的拉取观察门控。

use std::future::Future;

use pl_lifecycle::CancellationToken;
use tokio::sync::Mutex;

/// 观察所需的最小信号能力。
pub trait PullSignal: Send {
    /// 等待下一次变化；信号源关闭时返回 `Err`（等待不再恢复）。
    fn changed(&mut self) -> impl Future<Output = Result<(), crate::SignalClosed>> + Send;

    /// 在读取 owner 之前消费当前唤醒，使读取期间发生的变化仍保留为未读。
    fn mark_current(&mut self);
}

/// 一次读取的结果。
pub enum PullStep<T> {
    /// 交付一帧。
    Deliver(T),
    /// 当前没有可交付的新状态：继续等待下一次信号。
    WaitAgain,
}

/// 拉取观察的共享门控状态。
struct GateState<S, M> {
    /// 登记的信号源；释放时移除（关闭 join 已接纳读取后）。
    signal: Option<S>,
    /// 是否有待执行的读取；读取失败或取消后保持为真。
    needs_read: bool,
    /// 调用方提供的观察状态（上一次 stamp/版本租约等）。
    last: M,
}

/// 单在途的拉取观察。
///
/// `next`/`next_async` 持有门控互斥锁完成“等待信号 → 标记 → 读取 → 交付”
/// 的完整循环；并发调用返回调用方的 `busy` 错误。`E` 是调用方的错误类型
/// （例如产品边界的类型化错误），本库不定义业务错误。
pub struct ObservationGate<S, M> {
    cancellation: CancellationToken,
    gate: Mutex<GateState<S, M>>,
}

impl<S, M> ObservationGate<S, M> {
    /// 打开观察：登记信号源并标记首次读取待执行。
    ///
    /// `cancellation` 由调用方提供，通常是业务 owner 取消树的子令牌：
    /// 取消只终止本观察的等待（`next`/`next_async` 返回 `Ok(None)`、
    /// `release` 不再等待新的唤醒），不取消业务 owner 或信号源本身。
    /// 调用方自行决定令牌的父子关系与生命周期；本库不复制取消状态机。
    pub fn open(signal: S, last: M, cancellation: CancellationToken) -> Self {
        Self {
            cancellation,
            gate: Mutex::new(GateState {
                signal: Some(signal),
                needs_read: true,
                last,
            }),
        }
    }

    /// 请求关闭：撤销准入并唤醒等待中的读取。
    pub fn request_close(&self) {
        self.cancellation.cancel();
    }

    /// 等待已接纳的读取收束，然后移除信号登记并释放保留的帧。
    ///
    /// `forget` 释放调用方状态中保留的帧；不取消业务 owner。受管观察对
    /// 自己的订阅负责：join 已接纳读取之后 drop 信号源（含其 receiver），
    /// 不依赖总线在关闭时强行回收。
    pub async fn release(&self, forget: impl FnOnce(&mut M)) {
        self.request_close();
        let mut gate = self.gate.lock().await;
        gate.signal.take();
        forget(&mut gate.last);
    }

    /// 等待已接纳的读取收束并移除信号登记。
    pub async fn close(&self) {
        self.release(|_| {}).await;
    }
}

impl<S: PullSignal, M: Send> ObservationGate<S, M> {
    /// 同步读取的下一帧。
    ///
    /// `step` 在门控锁内执行；返回 `Err` 时 `needs_read` 保持为真，下一个
    /// 调用者重读。取消令牌已取消时返回 `Ok(None)`（观察终止）。
    pub async fn next<T, E>(
        &self,
        busy: E,
        mut step: impl FnMut(&mut M) -> Result<PullStep<T>, E> + Send,
    ) -> Result<Option<T>, E>
    where
        T: Send,
        E: Send,
    {
        if self.cancellation.is_cancelled() {
            return Ok(None);
        }
        let mut gate = self.gate.try_lock().map_err(|_| busy)?;
        loop {
            if !ready(&mut gate, &self.cancellation).await {
                return Ok(None);
            }
            gate.needs_read = true;
            let value = step(&mut gate.last)?;
            gate.needs_read = false;
            if self.cancellation.is_cancelled() {
                return Ok(None);
            }
            match value {
                PullStep::Deliver(frame) => return Ok(Some(frame)),
                PullStep::WaitAgain => continue,
            }
        }
    }

    /// 异步读取的下一帧。
    ///
    /// `read` 在门控锁内 await；已接纳的读取自然收束（错误或取消都先让
    /// 读取完成）。返回 `Err` 时 `needs_read` 保持为真。
    pub async fn next_async<T, V, E, F>(
        &self,
        busy: E,
        mut read: impl FnMut(&M) -> F + Send,
        mut adopt: impl FnMut(&mut M, V) -> PullStep<T> + Send,
    ) -> Result<Option<T>, E>
    where
        T: Send,
        V: Send,
        E: Send,
        F: Future<Output = Result<V, E>> + Send,
    {
        if self.cancellation.is_cancelled() {
            return Ok(None);
        }
        let mut gate = self.gate.try_lock().map_err(|_| busy)?;
        loop {
            if !ready(&mut gate, &self.cancellation).await {
                return Ok(None);
            }
            gate.needs_read = true;
            let value = read(&gate.last).await?;
            if self.cancellation.is_cancelled() {
                return Ok(None);
            }
            gate.needs_read = false;
            match adopt(&mut gate.last, value) {
                PullStep::Deliver(frame) => return Ok(Some(frame)),
                PullStep::WaitAgain => continue,
            }
        }
    }
}

/// 等待并标记一次读取：取消优先；无待读时等信号；读前消费当前唤醒。
async fn ready<S: PullSignal, M>(
    gate: &mut GateState<S, M>,
    cancellation: &CancellationToken,
) -> bool {
    if cancellation.is_cancelled() {
        return false;
    }
    if !gate.needs_read {
        let Some(signal) = gate.signal.as_mut() else {
            return false;
        };
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return false,
            changed = signal.changed() => if changed.is_err() { return false; },
        }
    }
    gate.needs_read = false;
    if let Some(signal) = gate.signal.as_mut() {
        // 消费在读取之前：读取期间的变化保留为未读。
        signal.mark_current();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_bus::{Bus, channel_family};
    use tokio::sync::{Notify, watch};

    channel_family!(PULL_WAKE: () => (), Signal);

    #[derive(Debug, PartialEq)]
    enum TestError {
        Busy,
        QueryFailed,
    }

    fn busy() -> TestError {
        TestError::Busy
    }

    #[tokio::test]
    async fn synchronous_read_discards_a_value_when_the_owner_closes_during_projection() {
        let (updates, receiver) = watch::channel(1u64);
        let owner = CancellationToken::new();
        let observation = ObservationGate::open(receiver, (), owner.child_token());
        let frame = observation
            .next(busy(), |_| {
                owner.cancel();
                Ok(PullStep::Deliver(*updates.borrow()))
            })
            .await;
        assert_eq!(frame, Ok(None));
        observation.close().await;
    }

    #[tokio::test]
    async fn synchronous_read_retries_errors_and_keeps_a_commit_made_during_the_read() {
        let (updates, receiver) = watch::channel(1u64);
        let observation = ObservationGate::open(receiver, 0u64, CancellationToken::new());
        let error = observation
            .next::<u64, _>(busy(), |_| Err(TestError::QueryFailed))
            .await;
        assert_eq!(error, Err(TestError::QueryFailed));
        // 错误后无新通知：读取本身使下一次调用直接重读。
        let first = observation
            .next(busy(), |last| {
                assert_eq!(*last, 0);
                *last = *updates.borrow();
                updates.send_replace(2);
                Ok(PullStep::Deliver(*last))
            })
            .await;
        assert_eq!(first, Ok(Some(1)));
        let second = observation
            .next(busy(), |last| {
                assert_eq!(*last, 1);
                Ok(PullStep::Deliver(*updates.borrow()))
            })
            .await;
        assert_eq!(second, Ok(Some(2)));
    }

    #[tokio::test]
    async fn cancelled_read_keeps_the_consumed_signal_and_close_joins_an_admitted_read() {
        let (_updates, receiver) = watch::channel(());
        let observation = std::sync::Arc::new(ObservationGate::open(
            receiver,
            (),
            CancellationToken::new(),
        ));
        let reached = Notify::new();
        let observed = std::sync::Arc::clone(&observation);
        let mut cancelled = Box::pin(observed.next_async(
            busy(),
            |_| async {
                reached.notify_one();
                std::future::pending::<Result<i32, TestError>>().await
            },
            |_, value| PullStep::Deliver(value),
        ));
        tokio::select! {
            () = reached.notified() => {},
            result = &mut cancelled => panic!("initial read completed early: {result:?}"),
        }
        drop(cancelled);

        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let started = tokio::sync::Mutex::new(Some(started_tx));
        let leave = std::sync::Arc::new(Notify::new());
        let read = tokio::spawn({
            let leave = std::sync::Arc::clone(&leave);
            let observation = std::sync::Arc::clone(&observation);
            async move {
                observation
                    .next_async(
                        busy(),
                        |_| async {
                            started.lock().await.take().unwrap().send(()).unwrap();
                            leave.notified().await;
                            Ok(42)
                        },
                        |_, value| PullStep::Deliver(value),
                    )
                    .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), started_rx)
            .await
            .expect("admitted read must start")
            .unwrap();
        observation.request_close();
        let mut closing = Box::pin(observation.close());
        assert!(futures::poll!(&mut closing).is_pending());
        leave.notify_one();
        assert_eq!(read.await.unwrap(), Ok(None));
        closing.await;
    }

    #[tokio::test]
    async fn bus_signal_wakes_the_observation_and_holds_updates_pending() {
        let bus = Bus::new();
        let signal = bus.subscribe(PULL_WAKE.at(())).unwrap();
        let owner = CancellationToken::new();
        let observation = ObservationGate::open(signal, 0u64, owner.child_token());

        // 打开即标记首次读取待执行：基线读取不等信号。
        let baseline = observation
            .next(busy(), |last| Ok(PullStep::Deliver(*last + 1)))
            .await;
        assert_eq!(baseline, Ok(Some(1)));

        // 基线之后：没有新唤醒时等待。
        let mut waiting =
            Box::pin(observation.next(busy(), |last| Ok(PullStep::Deliver(*last + 10))));
        assert!(futures::poll!(&mut waiting).is_pending());
        bus.notify(PULL_WAKE.at(())).unwrap();
        // step 不修改 last：断言只随表达式推进，验证的是信号时序。
        assert_eq!(waiting.await, Ok(Some(10)));

        // 读取期间发生的新唤醒保留为未读：下一次 next 立即就绪。
        bus.notify(PULL_WAKE.at(())).unwrap();
        let during_read = observation
            .next(busy(), |last| {
                bus.notify(PULL_WAKE.at(())).unwrap();
                Ok(PullStep::Deliver(*last + 100))
            })
            .await;
        assert_eq!(during_read, Ok(Some(100)));
        let immediate = observation
            .next(busy(), |last| Ok(PullStep::Deliver(*last + 1000)))
            .await;
        assert_eq!(immediate, Ok(Some(1000)));
    }

    #[tokio::test]
    async fn concurrent_next_returns_busy_without_consuming_the_signal() {
        let bus = Bus::new();
        let signal = bus.subscribe(PULL_WAKE.at(())).unwrap();
        let observation = std::sync::Arc::new(ObservationGate::open(
            signal,
            0u64,
            CancellationToken::new(),
        ));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let entered = tokio::sync::Mutex::new(Some(entered_tx));
        let leave = std::sync::Arc::new(Notify::new());
        let gate = std::sync::Arc::clone(&observation);
        let reading = tokio::spawn({
            let leave = std::sync::Arc::clone(&leave);
            async move {
                gate.next_async(
                    busy(),
                    |_| async {
                        entered.lock().await.take().unwrap().send(()).unwrap();
                        leave.notified().await;
                        Ok(42u64)
                    },
                    |_, value| PullStep::Deliver(value),
                )
                .await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), entered_rx)
            .await
            .expect("first read must start")
            .unwrap();
        let busy_result = observation
            .next(busy(), |_| Ok(PullStep::Deliver(0u64)))
            .await;
        assert_eq!(busy_result, Err(TestError::Busy));
        observation.request_close();
        // 已接纳的读取先自然完成，随后观察到取消并返回终止。
        leave.notify_one();
        let reading = tokio::time::timeout(std::time::Duration::from_secs(5), reading)
            .await
            .expect("admitted read must finish")
            .unwrap();
        assert_eq!(reading, Ok(None));
        observation.close().await;
    }
}
