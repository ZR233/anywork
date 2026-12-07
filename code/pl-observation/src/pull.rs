//! 单在途的拉取观察门控。

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

use pl_lifecycle::CancellationToken;
use tokio::sync::{Mutex, MutexGuard};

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
    /// 只读的第二生命周期来源（runtime 读者关闭）；本门控从不取消它。
    runtime_cancellation: Option<CancellationToken>,
    /// Explicit close and a naturally delivered terminal frame share this seal.
    sealed: AtomicBool,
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
            runtime_cancellation: None,
            sealed: AtomicBool::new(false),
            gate: Mutex::new(GateState {
                signal: Some(signal),
                needs_read: true,
                last,
            }),
        }
    }

    /// 追加一个**只读**的生命周期来源（runtime 读者关闭）。
    ///
    /// 本门控从不取消它：它与调用方令牌任一取消都会终止本观察的等待与后续读取，
    /// 但关闭本观察不会反向取消 runtime 令牌或业务 Owner。已准入的读取仍由其
    /// 本身返回或收束，`close`/`release` 继续 join 并 drop 接收端。
    pub fn with_runtime_cancellation(mut self, runtime: CancellationToken) -> Self {
        self.runtime_cancellation = Some(runtime);
        self
    }

    /// 本观察是否已封闭，或调用方 / runtime 已取消。
    fn closed(&self) -> bool {
        is_closed(&self.cancellation, self.runtime_cancellation.as_ref())
            || self.sealed.load(Ordering::Acquire)
    }

    fn try_enter<E>(&self, busy: E) -> Result<Option<MutexGuard<'_, GateState<S, M>>>, E> {
        if self.closed() {
            return Ok(None);
        }
        match self.gate.try_lock() {
            Ok(gate) => Ok(Some(gate)),
            // Closure may have raced the first check while another reader holds the lease.
            Err(_) if self.closed() => Ok(None),
            Err(_) => Err(busy),
        }
    }

    /// 请求关闭：撤销准入并唤醒等待中的读取。
    pub fn request_close(&self) {
        // Share the delivery order with terminal commit, then wake idle reads.
        self.sealed.store(true, Ordering::Release);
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
    /// `step` 在门控锁内执行；已接纳的读取返回 `Err` 时原样传播，开放时
    /// 下一个调用者重读。取消阻止新读取和迟到的成功交付。
    pub async fn next<T, E>(
        &self,
        busy: E,
        mut step: impl FnMut(&mut M) -> Result<PullStep<T>, E> + Send,
    ) -> Result<Option<T>, E>
    where
        T: Send,
        E: Send,
    {
        let Some(mut gate) = self.try_enter(busy)? else {
            return Ok(None);
        };
        loop {
            if !ready(
                &mut gate,
                &self.cancellation,
                self.runtime_cancellation.as_ref(),
            )
            .await
                || self.closed()
            {
                return Ok(None);
            }
            gate.needs_read = true;
            let value = step(&mut gate.last)?;
            // Cancellation suppresses successful results, not admitted errors.
            if self.closed() {
                return Ok(None);
            }
            gate.needs_read = false;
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
        read: impl FnMut(&M) -> F + Send,
        mut adopt: impl FnMut(&mut M, V) -> PullStep<T> + Send,
    ) -> Result<Option<T>, E>
    where
        T: Send,
        V: Send,
        E: Send,
        F: Future<Output = Result<V, E>> + Send,
    {
        self.next_async_with_terminal(busy, read, |last, value| Ok(adopt(last, value)), |_| false)
            .await
    }

    /// Like [`Self::next_async`], with a classifier for naturally terminal
    /// delivered frames and a fallible `adopt`. Both run under the existing
    /// read lease. An error returned by an admitted `read` or `adopt` is
    /// propagated unchanged even if close raced it; no frame is classified.
    ///
    /// A terminal frame's successful seal is its logical delivery point:
    /// later reads end, and a later explicit close cannot withdraw that frame.
    /// If explicit close seals first, the frame is suppressed. Caller and
    /// runtime cancellation tokens are sampled before attempting this seal;
    /// their cancellation does not share the seal's atomic order.
    /// This orders delivery, not the physical return from `poll`. `release`
    /// still joins the read lease and drops the registration; it does not
    /// depend on dropping an already-ready caller future.
    pub async fn next_async_with_terminal<T, V, E, F>(
        &self,
        busy: E,
        mut read: impl FnMut(&M) -> F + Send,
        mut adopt: impl FnMut(&mut M, V) -> Result<PullStep<T>, E> + Send,
        mut terminal: impl FnMut(&T) -> bool + Send,
    ) -> Result<Option<T>, E>
    where
        T: Send,
        V: Send,
        E: Send,
        F: Future<Output = Result<V, E>> + Send,
    {
        let Some(mut gate) = self.try_enter(busy)? else {
            return Ok(None);
        };
        loop {
            if !ready(
                &mut gate,
                &self.cancellation,
                self.runtime_cancellation.as_ref(),
            )
            .await
                || self.closed()
            {
                return Ok(None);
            }
            gate.needs_read = true;
            let value = read(&gate.last).await?;
            // Only a successful read can reach adoption; avoid adoption if
            // closing has already won at this point.
            if self.closed() {
                return Ok(None);
            }
            let step = adopt(&mut gate.last, value)?;
            gate.needs_read = false;
            match step {
                PullStep::Deliver(frame) if terminal(&frame) => {
                    if is_closed(&self.cancellation, self.runtime_cancellation.as_ref())
                        || self
                            .sealed
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_err()
                    {
                        return Ok(None);
                    }
                    // Do not check cancellation again: this frame won the seal.
                    return Ok(Some(frame));
                }
                // Nonterminal delivery keeps the post-adopt cancellation check.
                _ if self.closed() => return Ok(None),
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
    runtime: Option<&CancellationToken>,
) -> bool {
    if is_closed(cancellation, runtime) {
        return false;
    }
    if !gate.needs_read {
        let Some(signal) = gate.signal.as_mut() else {
            return false;
        };
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return false,
            _ = runtime_cancelled(runtime) => return false,
            changed = signal.changed() => if changed.is_err() { return false; },
        }
        if is_closed(cancellation, runtime) {
            return false;
        }
    }
    gate.needs_read = false;
    if let Some(signal) = gate.signal.as_mut() {
        // 消费在读取之前：读取期间的变化保留为未读。
        signal.mark_current();
    }
    true
}

fn is_closed(cancellation: &CancellationToken, runtime: Option<&CancellationToken>) -> bool {
    cancellation.is_cancelled() || runtime.is_some_and(CancellationToken::is_cancelled)
}

/// 只读的第二生命周期来源：runtime 读者关闭时唤醒等待中的读取。
async fn runtime_cancelled(runtime: Option<&CancellationToken>) {
    match runtime {
        Some(token) => token.cancelled().await,
        None => std::future::pending().await,
    }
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
        AdoptFailed,
    }

    fn busy() -> TestError {
        TestError::Busy
    }

    #[tokio::test]
    async fn explicit_close_can_win_at_the_terminal_delivery_boundary() {
        let (updates, receiver) = watch::channel(());
        let owner = CancellationToken::new();
        let observation = ObservationGate::open(receiver, (), owner.child_token());
        let result = observation
            .next_async_with_terminal(
                busy(),
                |_| async { Ok(1) },
                |_, value| Ok(PullStep::Deliver(value)),
                |_| {
                    observation.request_close();
                    true
                },
            )
            .await;
        assert_eq!(result, Ok(None));
        assert!(!owner.is_cancelled());
        observation.close().await;
        assert_eq!(updates.receiver_count(), 0);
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

    #[tokio::test]
    async fn admitted_read_error_survives_caller_cancellation() {
        let (_updates, receiver) = watch::channel(());
        let owner = CancellationToken::new();
        let observation = ObservationGate::open(receiver, (), owner.child_token());
        let result = observation
            .next::<u64, _>(busy(), |_| {
                owner.cancel();
                Err(TestError::QueryFailed)
            })
            .await;
        assert_eq!(result, Err(TestError::QueryFailed));
        observation.close().await;
    }

    #[tokio::test]
    async fn read_error_without_close_stays_visible() {
        let (_updates, receiver) = watch::channel(());
        let observation = ObservationGate::open(receiver, (), CancellationToken::new());
        let result = observation
            .next::<u64, _>(busy(), |_| Err(TestError::QueryFailed))
            .await;
        assert_eq!(result, Err(TestError::QueryFailed));
        observation.close().await;
    }

    #[tokio::test]
    async fn admitted_async_read_error_survives_explicit_close() {
        let (_updates, receiver) = watch::channel(());
        let owner = CancellationToken::new();
        let observation = ObservationGate::open(receiver, (), owner.child_token());
        let result = observation
            .next_async::<u64, u64, _, _>(
                busy(),
                |_| async {
                    observation.request_close();
                    Err(TestError::QueryFailed)
                },
                |_, value| PullStep::Deliver(value),
            )
            .await;
        assert_eq!(result, Err(TestError::QueryFailed));
        assert!(!owner.is_cancelled());
        observation.close().await;
    }

    #[tokio::test]
    async fn admitted_adopt_error_survives_explicit_close() {
        let (updates, receiver) = watch::channel(());
        let observation = ObservationGate::open(receiver, (), CancellationToken::new());
        let result = observation
            .next_async_with_terminal::<u64, u64, _, _>(
                busy(),
                |_| async { Ok(42) },
                |_, _| {
                    observation.request_close();
                    Err(TestError::AdoptFailed)
                },
                |_| panic!("an adoption error is not a frame"),
            )
            .await;
        assert_eq!(result, Err(TestError::AdoptFailed));
        observation.close().await;
        assert_eq!(updates.receiver_count(), 0);
    }

    #[tokio::test]
    async fn adopt_time_close_suppresses_the_frame() {
        let (_updates, receiver) = watch::channel(());
        let owner = CancellationToken::new();
        let observation = ObservationGate::open(receiver, (), owner.child_token());
        let result = observation
            .next_async(
                busy(),
                |_| async { Ok::<u64, TestError>(42u64) },
                |_, value| {
                    owner.cancel();
                    PullStep::Deliver(value)
                },
            )
            .await;
        assert_eq!(result, Ok(None));
        observation.close().await;
    }

    #[tokio::test]
    async fn async_read_delivers_when_not_closed() {
        let (_updates, receiver) = watch::channel(());
        let observation = ObservationGate::open(receiver, (), CancellationToken::new());
        let result = observation
            .next_async(
                busy(),
                |_| async { Ok::<u64, TestError>(42u64) },
                |_, value| PullStep::Deliver(value),
            )
            .await;
        assert_eq!(result, Ok(Some(42)));
        observation.close().await;
    }

    #[tokio::test]
    async fn runtime_shutdown_discards_an_in_flight_read_and_close_joins_before_release() {
        for result in [Ok(42), Err(TestError::QueryFailed)] {
            let check_join = result.is_ok();
            let (updates, receiver) = watch::channel(());
            let caller = CancellationToken::new();
            let runtime = CancellationToken::new();
            let observation = ObservationGate::open(receiver, (), caller.child_token())
                .with_runtime_cancellation(runtime.clone());
            let finish_read = Notify::new();
            let mut result = Some(result);
            let mut reading = std::pin::pin!(observation.next_async::<u64, u64, _, _>(
                busy(),
                |_| {
                    let result = result.take().expect("read must be called only once");
                    let finish_read = &finish_read;
                    async move {
                        finish_read.notified().await;
                        result
                    }
                },
                |_, _| panic!("a read completing after runtime shutdown must not be adopted"),
            ));
            assert!(futures::poll!(reading.as_mut()).is_pending());
            runtime.cancel();
            assert!(!caller.is_cancelled());
            assert_eq!(
                observation
                    .next::<u64, _>(busy(), |_| panic!("closed"))
                    .await,
                Ok(None),
            );

            let mut closing = std::pin::pin!(observation.close());
            // The success case exercises join while the read is still admitted. For the
            // error case do not poll close yet: only the runtime token can win the race.
            if check_join {
                assert!(futures::poll!(closing.as_mut()).is_pending());
            }
            assert_eq!(updates.receiver_count(), 1);
            finish_read.notify_one();
            let expected = if check_join {
                Ok(None)
            } else {
                Err(TestError::QueryFailed)
            };
            assert_eq!(reading.await, expected);
            closing.await;
            assert_eq!(updates.receiver_count(), 0);
            assert!(!caller.is_cancelled());
        }
    }

    #[tokio::test]
    async fn runtime_shutdown_during_adopt_suppresses_the_frame() {
        let (_updates, receiver) = watch::channel(());
        let caller = CancellationToken::new();
        let runtime = CancellationToken::new();
        let observation = ObservationGate::open(receiver, (), caller.child_token())
            .with_runtime_cancellation(runtime.clone());
        let result = observation
            .next_async(
                busy(),
                |_| async { Ok::<_, TestError>(42u64) },
                |_, value| {
                    runtime.cancel();
                    PullStep::Deliver(value)
                },
            )
            .await;
        assert_eq!(result, Ok(None));
        assert!(!caller.is_cancelled());
        observation.close().await;
    }
}
