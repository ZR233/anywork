use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

use pl_lifecycle::{Managed, ManagedResource, ScopeHandle};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::api::studio::subscription::error::{close_error, open_error};
use crate::api::studio::types::BridgeError;

/// Source capability required by [`ManagedPullObservation`].
pub(crate) trait PullObservationSource: Send + Sync + 'static {
    type Frame;
    fn next(&self) -> impl Future<Output = Result<Option<Self::Frame>, BridgeError>> + Send;
    /// Synchronously seal admission and wake every admitted `next`, without awaiting `close`.
    /// An admitted read must finish independently of `close`; only this observation is cancelled.
    fn request_close(&self);
    /// Release the original receiver after reads have joined. Preserve this source on failure
    /// so the same resource can be retried; success confirms actual receiver release.
    fn close(&self) -> impl Future<Output = Result<(), BridgeError>> + Send;
}

/// Shared single-flight pull gate and close lifecycle for FRB pull observations.
pub(crate) struct ManagedPullObservation<S> {
    source: S,
    shutdown: CancellationToken,
    closing: AtomicBool,
    next_gate: Mutex<()>,
    busy_message: &'static str,
}

impl<S: PullObservationSource> ManagedPullObservation<S> {
    pub(crate) fn new(source: S, shutdown: CancellationToken, busy_message: &'static str) -> Self {
        Self {
            source,
            shutdown,
            closing: AtomicBool::new(false),
            next_gate: Mutex::new(()),
            busy_message,
        }
    }

    fn stop_requested(&self) -> bool {
        if self.shutdown.is_cancelled() {
            self.request_close();
            return true;
        }
        self.closing.load(Ordering::Acquire)
    }

    pub(crate) async fn next(&self) -> Result<Option<S::Frame>, BridgeError> {
        if self.stop_requested() {
            return Ok(None);
        }
        let _next = match self.next_gate.try_lock() {
            Ok(lease) => lease,
            Err(_) if self.stop_requested() => return Ok(None),
            Err(_) => {
                return Err(BridgeError::from(pl_studio_runtime::StudioError::new(
                    pl_studio_runtime::StudioErrorCode::Busy,
                    self.busy_message,
                    true,
                )));
            }
        };
        if self.stop_requested() {
            return Ok(None);
        }
        let reading = self.source.next();
        tokio::pin!(reading);
        let result = tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => {
                // Wake the admitted source and let the same read finish before releasing the lease.
                self.request_close();
                reading.as_mut().await
            }
            result = reading.as_mut() => result,
        };
        // Still holding the lease, seal on a late scope shutdown and suppress
        // only successful results. An admitted source error remains visible.
        if self.stop_requested() && result.is_ok() {
            Ok(None)
        } else {
            result
        }
    }
}

impl<S: PullObservationSource> ManagedResource for ManagedPullObservation<S> {
    type Error = BridgeError;

    fn request_close(&self) {
        self.closing.store(true, Ordering::Release);
        self.source.request_close();
    }

    async fn close(&self) -> Result<(), BridgeError> {
        self.request_close();
        // Join the whole bridge read (including source polling/conversion) before releasing
        // its receiver. request_close must wake it without depending on source.close.
        // Holding this lease also keeps source.next and source.close from overlapping.
        let _next = self.next_gate.lock().await;
        // Return the original error only after joining; Managed retains this same source for retry.
        self.source.close().await
    }
}

/// 桥接侧唯一的拉取句柄：作用域登记、单飞准入与关闭重试只在这里实现一次。
///
/// FRB 只能导出具体类型，所以各观察仍保留自己的具名句柄，但它们只做委托；
/// 登记先于首帧、Busy 错误、关闭与重试语义不再随类型复制。
pub(crate) struct BridgePullObservation<S: PullObservationSource> {
    inner: Managed<ManagedPullObservation<S>>,
}

impl<S: PullObservationSource> BridgePullObservation<S> {
    /// 先在 `scope` 登记创建工作再构造源；迟到的源仍归同一作用域，失败的关闭保留原资源。
    ///
    /// `create` 拿到本次登记的作用域 token：异步源在创建期间即可被同一作用域取消，
    /// 同步源可以忽略该 token 直接返回就绪的源。
    pub(crate) async fn open<F, Fut>(
        scope: &ScopeHandle<BridgeError>,
        label: &'static str,
        busy_message: &'static str,
        create: F,
    ) -> Result<Self, BridgeError>
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<S, BridgeError>> + Send + 'static,
    {
        let inner = scope
            .open(label, move |shutdown| async move {
                let source = create(shutdown.clone()).await?;
                Ok(ManagedPullObservation::new(source, shutdown, busy_message))
            })
            .await
            .map_err(open_error)?;
        Ok(Self { inner })
    }

    pub(crate) async fn next(&self) -> Result<Option<S::Frame>, BridgeError> {
        self.inner.get().next().await
    }

    pub(crate) fn source(&self) -> &S {
        &self.inner.get().source
    }

    pub(crate) fn request_close(&self) {
        self.inner.request_close();
    }

    /// 取消或超时保留同一个已登记 owner，供显式重试。
    pub(crate) async fn close(&self) -> Result<(), BridgeError> {
        self.inner.retry_close().await.map_err(close_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::types::BridgeErrorCode;
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::{Notify, watch};

    // A controllable source with a real receiver. Cancellation wakes next, but the drain
    // handshake keeps it admitted until the test permits it to finish.
    struct Source {
        receiver: Mutex<Option<watch::Receiver<u64>>>,
        cancellation: CancellationToken,
        drained: Notify,
        reading: AtomicBool,
        woke: AtomicBool,
        completed: AtomicBool,
        reads_started: AtomicUsize,
        read_error: Option<BridgeError>,
        close_calls: AtomicUsize,
        fail_first_close: bool,
        error: BridgeError,
    }

    struct ReadLease<'a>(&'a AtomicBool);

    impl Drop for ReadLease<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    impl PullObservationSource for Source {
        type Frame = u64;

        async fn next(&self) -> Result<Option<u64>, BridgeError> {
            self.reads_started.fetch_add(1, Ordering::AcqRel);
            let mut receiver = self.receiver.lock().await;
            let receiver = receiver
                .as_mut()
                .expect("original receiver still registered");
            self.reading.store(true, Ordering::Release);
            let _read = ReadLease(&self.reading);
            tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => {
                    self.woke.store(true, Ordering::Release);
                    self.drained.notified().await;
                    self.completed.store(true, Ordering::Release);
                    match &self.read_error {
                        Some(error) => Err(error.clone()),
                        None => Ok(None),
                    }
                }
                changed = receiver.changed() => {
                    changed.expect("test sender remains alive");
                    Ok(Some(*receiver.borrow_and_update()))
                }
            }
        }

        fn request_close(&self) {
            self.cancellation.cancel();
        }

        async fn close(&self) -> Result<(), BridgeError> {
            assert!(
                !self.reading.load(Ordering::Acquire),
                "close overlapped an admitted read"
            );
            let attempt = self.close_calls.fetch_add(1, Ordering::AcqRel);
            if self.fail_first_close && attempt == 0 {
                return Err(self.error.clone());
            }
            self.receiver.lock().await.take();
            Ok(())
        }
    }

    fn source(fail_first_close: bool, receiver: watch::Receiver<u64>) -> Source {
        Source {
            receiver: Mutex::new(Some(receiver)),
            cancellation: CancellationToken::new(),
            drained: Notify::new(),
            reading: AtomicBool::new(false),
            woke: AtomicBool::new(false),
            completed: AtomicBool::new(false),
            reads_started: AtomicUsize::new(0),
            read_error: None,
            close_calls: AtomicUsize::new(0),
            fail_first_close,
            error: BridgeError {
                code: BridgeErrorCode::Storage,
                message: "original receiver release failed".into(),
                retryable: true,
                correlation_id: "original-source-attempt".into(),
                details_json: Some(r#"{"receiver":"original"}"#.into()),
            },
        }
    }

    fn observation(
        fail_first_close: bool,
        shutdown: CancellationToken,
    ) -> (ManagedPullObservation<Source>, watch::Sender<u64>) {
        let (updates, receiver) = watch::channel(0);
        (
            ManagedPullObservation::new(
                source(fail_first_close, receiver),
                shutdown,
                "one read only",
            ),
            updates,
        )
    }

    // The scope-owned source must stay observable to the test after registration moved it.
    impl PullObservationSource for std::sync::Arc<Source> {
        type Frame = u64;

        async fn next(&self) -> Result<Option<u64>, BridgeError> {
            (**self).next().await
        }

        fn request_close(&self) {
            (**self).request_close();
        }

        async fn close(&self) -> Result<(), BridgeError> {
            (**self).close().await
        }
    }

    #[tokio::test]
    async fn bridge_handle_retries_a_failed_release_of_the_registered_source() {
        use pl_lifecycle::ScopeOwner;
        use std::sync::Arc;
        use std::time::Duration;

        let owner = ScopeOwner::new("bridge-pull", tokio::runtime::Handle::current());
        let (updates, receiver) = watch::channel(0);
        let registered = Arc::new(source(true, receiver));
        let created = registered.clone();
        let handle = BridgePullObservation::open(
            &owner.handle(),
            "directoryObservations",
            "one read only",
            move |_| async move { Ok(created) },
        )
        .await
        .unwrap();

        updates.send(4).unwrap();
        assert_eq!(handle.next().await.unwrap(), Some(4));

        // A failed release keeps the same registered source for an explicit retry.
        assert_eq!(handle.close().await, Err(registered.error.clone()));
        assert_eq!(updates.receiver_count(), 1);
        assert_eq!(handle.next().await.unwrap(), None);
        handle.close().await.unwrap();
        assert_eq!(registered.close_calls.load(Ordering::Acquire), 2);
        assert_eq!(updates.receiver_count(), 0);

        let report = owner
            .close(tokio::time::Instant::now() + Duration::from_secs(5))
            .await;
        assert!(report.is_clean(), "{report:?}");
    }

    #[tokio::test]
    async fn bridge_handle_scope_shutdown_reaches_the_registered_source() {
        use pl_lifecycle::ScopeOwner;
        use std::sync::Arc;
        use std::time::Duration;

        let owner = ScopeOwner::new("bridge-pull", tokio::runtime::Handle::current());
        let (updates, receiver) = watch::channel(0);
        let registered = Arc::new(source(false, receiver));
        let created = registered.clone();
        let handle = BridgePullObservation::open(
            &owner.handle(),
            "directoryObservations",
            "one read only",
            move |_| async move { Ok(created) },
        )
        .await
        .unwrap();

        let mut next = Box::pin(handle.next());
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert_eq!(registered.reads_started.load(Ordering::Acquire), 1);

        // The scope token registered with the source must wake an admitted read without joining it.
        owner.request_close();
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert!(registered.woke.load(Ordering::Acquire));
        assert!(registered.reading.load(Ordering::Acquire));
        registered.drained.notify_one();
        assert_eq!(next.await.unwrap(), None);

        handle.close().await.unwrap();
        assert_eq!(updates.receiver_count(), 0);
        let report = owner
            .close(tokio::time::Instant::now() + Duration::from_secs(5))
            .await;
        assert!(report.is_clean(), "{report:?}");
    }

    #[tokio::test]
    async fn shutdown_joins_the_original_failed_read_and_reports_release_failure_separately() {
        for scoped in [false, true] {
            let owner = CancellationToken::new();
            let shutdown = owner.child_token();
            let (mut observation, updates) = observation(true, shutdown.clone());
            let read_error = BridgeError {
                code: BridgeErrorCode::Unavailable,
                message: "admitted read failed after drain".into(),
                retryable: false,
                correlation_id: "drained-read".into(),
                details_json: Some(r#"{"operation":"read"}"#.into()),
            };
            observation.source.read_error = Some(read_error.clone());
            let mut next = Box::pin(observation.next());
            assert!(futures::poll!(next.as_mut()).is_pending());
            if scoped {
                shutdown.cancel();
                assert!(futures::poll!(next.as_mut()).is_pending());
                assert!(observation.source.woke.load(Ordering::Acquire));
            }
            let mut close = Box::pin(observation.close());
            assert!(futures::poll!(close.as_mut()).is_pending());
            assert!(futures::poll!(next.as_mut()).is_pending());
            assert_eq!(observation.source.close_calls.load(Ordering::Acquire), 0);
            assert_eq!(updates.receiver_count(), 1);

            observation.source.drained.notify_one();
            assert_eq!(next.await, Err(read_error));
            assert!(observation.source.completed.load(Ordering::Acquire));
            assert_eq!(observation.source.reads_started.load(Ordering::Acquire), 1);
            assert_eq!(close.await, Err(observation.source.error.clone()));
            assert_eq!(updates.receiver_count(), 1);
            assert_eq!(observation.next().await, Ok(None));
            observation.close().await.unwrap();
            assert_eq!(observation.source.close_calls.load(Ordering::Acquire), 2);
            assert_eq!(updates.receiver_count(), 0);
            assert!(!owner.is_cancelled());
        }
    }

    #[tokio::test]
    async fn close_joins_before_release_even_when_release_fails() {
        for fail_first_close in [false, true] {
            let owner = CancellationToken::new();
            let (observation, updates) = observation(fail_first_close, owner.child_token());
            let mut next = Box::pin(observation.next());
            assert!(futures::poll!(next.as_mut()).is_pending());
            assert_eq!(
                observation.next().await.unwrap_err().code,
                BridgeErrorCode::Busy
            );

            let mut close = Box::pin(observation.close());
            assert!(futures::poll!(close.as_mut()).is_pending());
            assert!(observation.source.cancellation.is_cancelled());
            // Being woken is not being joined: keep next alive in its drain handshake.
            assert!(futures::poll!(next.as_mut()).is_pending());
            assert!(futures::poll!(close.as_mut()).is_pending());
            assert_eq!(observation.source.close_calls.load(Ordering::Acquire), 0);
            assert_eq!(updates.receiver_count(), 1);
            assert_eq!(observation.next().await.unwrap(), None);

            observation.source.drained.notify_one();
            assert_eq!(next.await.unwrap(), None);
            let result = close.await;
            if fail_first_close {
                assert_eq!(result.unwrap_err(), observation.source.error);
                assert_eq!(
                    updates.receiver_count(),
                    1,
                    "failed release retains original receiver"
                );
                assert_eq!(observation.next().await.unwrap(), None);
                observation.close().await.unwrap();
            } else {
                result.unwrap();
            }
            assert_eq!(
                observation.source.close_calls.load(Ordering::Acquire),
                if fail_first_close { 2 } else { 1 },
            );
            assert_eq!(
                updates.receiver_count(),
                0,
                "success must actually drop receiver"
            );
            assert!(
                !owner.is_cancelled(),
                "closing observation must not cancel owner"
            );
            assert!(updates.send(9).is_err());
            assert_eq!(observation.next().await.unwrap(), None);
            assert_eq!(
                updates.receiver_count(),
                0,
                "explicit close must not reconnect"
            );
        }
    }

    #[tokio::test]
    async fn cancelling_next_preserves_source_and_later_close_releases_it() {
        let owner = CancellationToken::new();
        let (observation, updates) = observation(false, owner.child_token());
        let mut next = Box::pin(observation.next());
        assert!(futures::poll!(next.as_mut()).is_pending());
        drop(next);
        assert!(!observation.source.cancellation.is_cancelled());
        assert_eq!(updates.receiver_count(), 1);
        updates.send(4).unwrap();
        assert_eq!(observation.next().await.unwrap(), Some(4));
        observation.close().await.unwrap();
        assert_eq!(updates.receiver_count(), 0);
        assert!(!owner.is_cancelled());
        assert_eq!(observation.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn scoped_shutdown_wakes_next_without_waiting_for_receiver_release() {
        let shutdown = CancellationToken::new();
        let (observation, updates) = observation(false, shutdown.clone());
        let mut next = Box::pin(observation.next());
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert!(observation.source.reading.load(Ordering::Acquire));
        shutdown.cancel();
        assert!(futures::poll!(next.as_mut()).is_pending());
        assert!(observation.source.cancellation.is_cancelled());
        assert!(observation.source.woke.load(Ordering::Acquire));
        assert!(observation.source.reading.load(Ordering::Acquire));
        assert!(!observation.source.completed.load(Ordering::Acquire));
        assert_eq!(observation.next().await.unwrap(), None);
        let mut closing = std::pin::pin!(observation.close());
        assert!(futures::poll!(closing.as_mut()).is_pending());
        assert_eq!(observation.source.close_calls.load(Ordering::Acquire), 0);
        assert_eq!(updates.receiver_count(), 1, "wake is not release");

        observation.source.drained.notify_one();
        assert_eq!(next.await.unwrap(), None);
        assert!(observation.source.completed.load(Ordering::Acquire));
        assert!(!observation.source.reading.load(Ordering::Acquire));
        assert_eq!(
            updates.receiver_count(),
            1,
            "read completion is not release"
        );
        closing.await.unwrap();
        assert_eq!(updates.receiver_count(), 0);
        assert_eq!(observation.next().await.unwrap(), None);
    }

    struct DeliverySource {
        before_return: Box<dyn Fn() + Send + Sync>,
        result: Result<Option<u64>, BridgeError>,
        release_error: BridgeError,
    }

    impl PullObservationSource for DeliverySource {
        type Frame = u64;

        async fn next(&self) -> Result<Option<u64>, BridgeError> {
            // Model the source/bridge conversion window after the source's own close check.
            // The result is already chosen; close occurs inside this same source poll.
            let result = self.result.clone();
            (self.before_return)();
            result
        }

        fn request_close(&self) {}

        async fn close(&self) -> Result<(), BridgeError> {
            Err(self.release_error.clone())
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum CloseDuringDelivery {
        Observation,
        Scope,
        Neither,
    }

    #[tokio::test]
    async fn delivery_arbitration_suppresses_only_successful_results_after_close() {
        use std::sync::{Arc, Weak};

        let read_error = BridgeError {
            code: BridgeErrorCode::Storage,
            message: "original read error".into(),
            retryable: true,
            correlation_id: "read-conversion-window".into(),
            details_json: Some(r#"{"operation":"read"}"#.into()),
        };
        let release_error = BridgeError {
            code: BridgeErrorCode::Unavailable,
            message: "original release error".into(),
            retryable: false,
            correlation_id: "release-after-delivery".into(),
            details_json: Some(r#"{"operation":"release"}"#.into()),
        };
        for close in [
            CloseDuringDelivery::Observation,
            CloseDuringDelivery::Scope,
            CloseDuringDelivery::Neither,
        ] {
            for result in [Ok(Some(7)), Ok(None), Err(read_error.clone())] {
                let shutdown = CancellationToken::new();
                let observation =
                    Arc::new_cyclic(|weak: &Weak<ManagedPullObservation<DeliverySource>>| {
                        let weak = weak.clone();
                        let shutdown_at_return = shutdown.clone();
                        ManagedPullObservation::new(
                            DeliverySource {
                                before_return: Box::new(move || match close {
                                    CloseDuringDelivery::Observation => {
                                        weak.upgrade().unwrap().request_close();
                                    }
                                    CloseDuringDelivery::Scope => shutdown_at_return.cancel(),
                                    CloseDuringDelivery::Neither => {}
                                }),
                                result: result.clone(),
                                release_error: release_error.clone(),
                            },
                            shutdown.clone(),
                            "one delivery only",
                        )
                    });
                let actual = observation.next().await;
                match close {
                    CloseDuringDelivery::Neither => assert_eq!(actual, result),
                    _ => {
                        let expected = result.clone().map(|_| None);
                        assert_eq!(actual, expected, "{close:?}: {result:?}");
                        assert!(observation.closing.load(Ordering::Acquire));
                    }
                }
                // The read and release errors belong to their separate callers.
                assert_eq!(observation.close().await, Err(release_error.clone()));
                assert_eq!(observation.next().await, Ok(None));
            }
        }
    }
}
