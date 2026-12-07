//! Single-flight latest-state pull shared by directory and account observations.
//!
//! Registration happens before the first read. The signal is marked seen before the owner
//! read, so a mutation during that read stays pending. Closing waits for the in-flight read,
//! then drops the original registration.

use std::future::Future;

use anyhow::Result;
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;

use crate::StudioError;
use crate::studio::product_event_bus::{ProductTopicSignal, ThreadMetadataSignal};

pub(in crate::studio::runtime) trait PullSignal: Send {
    fn changed(&mut self) -> impl Future<Output = Result<(), watch::error::RecvError>> + Send;
    fn mark_current(&mut self);
}

impl PullSignal for ProductTopicSignal {
    fn changed(&mut self) -> impl Future<Output = Result<(), watch::error::RecvError>> + Send {
        ProductTopicSignal::changed(self)
    }

    fn mark_current(&mut self) {
        ProductTopicSignal::mark_current(self);
    }
}

impl PullSignal for ThreadMetadataSignal {
    fn changed(&mut self) -> impl Future<Output = Result<(), watch::error::RecvError>> + Send {
        self.receiver().changed()
    }

    fn mark_current(&mut self) {
        self.receiver().borrow_and_update();
    }
}

impl<T: Send + Sync> PullSignal for watch::Receiver<T> {
    fn changed(&mut self) -> impl Future<Output = Result<(), watch::error::RecvError>> + Send {
        watch::Receiver::changed(self)
    }

    fn mark_current(&mut self) {
        self.borrow_and_update();
    }
}

pub(in crate::studio::runtime) enum PullStep<T> {
    Deliver(T),
    WaitAgain,
}

pub(in crate::studio::runtime) struct PullObservation<S, M> {
    cancellation: CancellationToken,
    gate: Mutex<PullGate<S, M>>,
}

pub(in crate::studio::runtime) struct PullGate<S, M> {
    pub(in crate::studio::runtime) signal: Option<S>,
    needs_read: bool,
    pub(in crate::studio::runtime) last: M,
}

impl<S, M> PullObservation<S, M> {
    pub(in crate::studio::runtime) fn open(
        signal: S,
        last: M,
        cancellation: CancellationToken,
    ) -> Self {
        Self {
            cancellation,
            gate: Mutex::new(PullGate {
                signal: Some(signal),
                needs_read: true,
                last,
            }),
        }
    }

    pub(in crate::studio::runtime) fn request_close(&self) {
        self.cancellation.cancel();
    }

    /// Waits for the admitted read, then drops the registration. `forget` releases retained frames.
    pub(in crate::studio::runtime) async fn release(
        &self,
        forget: impl FnOnce(&mut M),
    ) -> Result<()> {
        self.request_close();
        let mut gate = self.gate.lock().await;
        gate.signal.take();
        forget(&mut gate.last);
        Ok(())
    }

    pub(in crate::studio::runtime) async fn close(&self) -> Result<()> {
        self.release(|_| {}).await
    }

    #[cfg(test)]
    pub(in crate::studio::runtime) fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    #[cfg(test)]
    pub(in crate::studio::runtime) async fn lock(
        &self,
    ) -> tokio::sync::MutexGuard<'_, PullGate<S, M>> {
        self.gate.lock().await
    }
}

impl<S: PullSignal, M: Send> PullObservation<S, M> {
    pub(in crate::studio::runtime) async fn next<T>(
        &self,
        busy: StudioError,
        mut step: impl FnMut(&mut M) -> Result<PullStep<T>>,
    ) -> Result<Option<T>> {
        if self.cancellation.is_cancelled() {
            return Ok(None);
        }
        let mut gate = self.gate.try_lock().map_err(|_| busy)?;
        loop {
            if !gate.ready(&self.cancellation).await {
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

    /// The awaited read owns the single-flight gate. An error or a dropped future leaves the
    /// next caller responsible for rereading the consumed notification.
    pub(in crate::studio::runtime) async fn next_async<T, V, F>(
        &self,
        busy: StudioError,
        mut read: impl FnMut(&M) -> F,
        mut adopt: impl FnMut(&mut M, V) -> PullStep<T>,
    ) -> Result<Option<T>>
    where
        F: Future<Output = Result<V>>,
    {
        if self.cancellation.is_cancelled() {
            return Ok(None);
        }
        let mut gate = self.gate.try_lock().map_err(|_| busy)?;
        loop {
            if !gate.ready(&self.cancellation).await {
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

impl<S: PullSignal, M> PullGate<S, M> {
    pub(in crate::studio::runtime) async fn ready(
        &mut self,
        cancellation: &CancellationToken,
    ) -> bool {
        if cancellation.is_cancelled() {
            return false;
        }
        if !self.needs_read {
            let Some(signal) = self.signal.as_mut() else {
                return false;
            };
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return false,
                changed = signal.changed() => if changed.is_err() { return false; },
            }
        }
        self.needs_read = false;
        if let Some(signal) = self.signal.as_mut() {
            // Consume before the owner read so a mutation during that read stays pending.
            signal.mark_current();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::{Notify, oneshot};

    fn busy() -> StudioError {
        StudioError::new(
            crate::StudioErrorCode::Busy,
            "read is already in progress",
            true,
        )
    }

    #[tokio::test]
    async fn synchronous_read_discards_a_value_when_the_owner_closes_during_projection()
    -> Result<()> {
        let (updates, receiver) = watch::channel(1);
        let owner = CancellationToken::new();
        let observation = PullObservation::open(receiver, (), owner.child_token());
        let frame = observation
            .next(busy(), |_| {
                owner.cancel();
                Ok(PullStep::Deliver(*updates.borrow()))
            })
            .await?;
        assert_eq!(frame, None);
        observation.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn synchronous_read_retries_errors_and_keeps_a_commit_made_during_the_read() -> Result<()>
    {
        let (updates, receiver) = watch::channel(1);
        let observation = PullObservation::open(receiver, 0, CancellationToken::new());
        let error = observation
            .next::<u64>(busy(), |_| anyhow::bail!("query failed"))
            .await;
        assert_eq!(error.unwrap_err().to_string(), "query failed");
        // No new notification was sent after the error; the read itself makes one pending.
        let first = observation
            .next(busy(), |last| {
                assert_eq!(*last, 0);
                *last = *updates.borrow();
                updates.send_replace(2);
                Ok(PullStep::Deliver(*last))
            })
            .await?;
        assert_eq!(first, Some(1));
        assert_eq!(
            observation
                .next(busy(), |last| {
                    assert_eq!(*last, 1);
                    Ok(PullStep::Deliver(*updates.borrow()))
                })
                .await?,
            Some(2)
        );
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_read_keeps_the_consumed_signal_and_close_joins_an_admitted_read()
    -> Result<()> {
        let (_updates, receiver) = watch::channel(());
        let observation = Arc::new(PullObservation::open(
            receiver,
            (),
            CancellationToken::new(),
        ));
        let reached = Notify::new();
        let observed = observation.clone();
        let mut cancelled = Box::pin(observed.next_async(
            busy(),
            |_| async {
                reached.notify_one();
                std::future::pending::<Result<i32>>().await
            },
            |_, value| PullStep::Deliver(value),
        ));
        tokio::select! {
            () = reached.notified() => {},
            result = &mut cancelled => panic!("initial read completed early: {result:?}"),
        }
        drop(cancelled);

        let (started_tx, started_rx) = oneshot::channel();
        let started = Mutex::new(Some(started_tx));
        let leave = Arc::new(Notify::new());
        let read = tokio::spawn({
            let leave = leave.clone();
            let observation = observation.clone();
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
        // There was no new notification after dropping the first read.
        tokio::time::timeout(std::time::Duration::from_secs(5), started_rx).await??;
        observation.request_close();
        let mut closing = Box::pin(observation.close());
        assert!(futures::poll!(&mut closing).is_pending());
        leave.notify_one();
        assert_eq!(read.await??, None);
        closing.await?;
        Ok(())
    }
}
