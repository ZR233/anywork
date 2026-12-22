//! Owner-backed latest observations. Register the owner signal before opening; `next` reads on demand.

use std::future::Future;
use std::pin::Pin;

use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};
use tokio_util::sync::CancellationToken;

use crate::{StudioError, StudioErrorCode, StudioResult};

/// A canonical resource revision in this lifetime of the Studio owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationStamp {
    pub owner_epoch: String,
    pub revision: u64,
}

/// A complete latest-value frame. Revisions need not be consecutive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestObservationFrame<T> {
    pub stamp: ObservationStamp,
    pub value: T,
}

type ReadResult<T> = StudioResult<Option<T>>;
type ReadFuture<T> = Pin<Box<dyn Future<Output = ReadResult<T>> + Send>>;
type Read<T> = dyn Fn(Option<u64>) -> ReadFuture<T> + Send + Sync;

trait ErasedSignal: Send {
    fn wait(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SignalClosed>> + Send + '_>>;
    fn mark_current(&mut self);
}

impl<S: PullSignal> ErasedSignal for S {
    fn wait(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SignalClosed>> + Send + '_>> {
        Box::pin(self.changed())
    }

    fn mark_current(&mut self) {
        PullSignal::mark_current(self);
    }
}

struct Signal(Box<dyn ErasedSignal>);

impl PullSignal for Signal {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        self.0.wait().await
    }

    fn mark_current(&mut self) {
        self.0.mark_current();
    }
}

/// Wake on either owner watch, without a forwarding task.
pub(crate) struct EitherSignal<A, B>(pub A, pub B);

impl<A: PullSignal, B: PullSignal> PullSignal for EitherSignal<A, B> {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        tokio::select! {
            result = self.0.changed() => result,
            result = self.1.changed() => result,
        }
    }

    fn mark_current(&mut self) {
        self.0.mark_current();
        self.1.mark_current();
    }
}

/// Optional `pl_bus` signal subscription: ends immediately with [`SignalClosed`] if the shared
/// runtime bus is already closed instead of panicking on shutdown races.
pub(crate) enum OptionalBusSignal {
    Registered(pl_bus::Subscription<(), pl_bus::Signal>),
    Closed,
}

impl From<Option<pl_bus::Subscription<(), pl_bus::Signal>>> for OptionalBusSignal {
    fn from(registration: Option<pl_bus::Subscription<(), pl_bus::Signal>>) -> Self {
        match registration {
            Some(subscription) => Self::Registered(subscription),
            None => Self::Closed,
        }
    }
}

impl From<Result<pl_bus::Subscription<(), pl_bus::Signal>, pl_bus::BusClosed>>
    for OptionalBusSignal
{
    fn from(
        registration: Result<pl_bus::Subscription<(), pl_bus::Signal>, pl_bus::BusClosed>,
    ) -> Self {
        match registration {
            Ok(subscription) => Self::Registered(subscription),
            Err(_) => Self::Closed,
        }
    }
}

impl PullSignal for OptionalBusSignal {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        match self {
            Self::Registered(subscription) => {
                subscription.changed().await.map_err(|_| SignalClosed)
            }
            Self::Closed => Err(SignalClosed),
        }
    }

    fn mark_current(&mut self) {
        if let Self::Registered(subscription) = self {
            subscription.mark_current();
        }
    }
}

pub(super) fn busy() -> StudioError {
    StudioError::new(
        StudioErrorCode::Busy,
        "An observation read is already in flight",
        true,
    )
}

pub(crate) fn validate_scope(key: &str, field: &str) -> StudioResult<()> {
    if key.trim().is_empty() {
        return Err(StudioError::invalid_argument(format!(
            "{field} is required"
        )));
    }
    Ok(())
}

/// A demand-scoped, single-in-flight subscription to authoritative latest values.
///
/// The initial read returns the baseline; later reads coalesce owner invalidations.
/// `Ok(None)` means closed, not that the resource has no value. Closing joins
/// any admitted read and unregisters this reader, without stopping the owner.
pub struct LatestObservation<T> {
    gate: ObservationGate<Signal, LatestCut<T>>,
    read: Box<Read<T>>,
    stamp: Box<dyn Fn(&T) -> u64 + Send + Sync>,
    owner_epoch: String,
    material: Option<fn(&T, &T) -> bool>,
}

struct LatestCut<T> {
    revision: Option<u64>,
    material: Option<Box<T>>,
}

impl<T: Clone + Send + 'static> LatestObservation<T> {
    pub async fn next(&self) -> StudioResult<Option<LatestObservationFrame<T>>> {
        self.gate
            .next_async_with_terminal(
                busy(),
                |last| (self.read)(last.revision),
                |last, value| {
                    let Some(value) = value else {
                        return Ok(PullStep::WaitAgain);
                    };
                    let revision = (self.stamp)(&value);
                    if let Some(previous) = last.revision {
                        if revision < previous {
                            return Err(StudioError::new(
                                StudioErrorCode::Protocol,
                                format!("Owner observation revision regressed from {previous} to {revision}"),
                                false,
                            ));
                        }
                        if revision == previous {
                            return Ok(PullStep::WaitAgain);
                        }
                    }
                    last.revision = Some(revision);
                    if let Some(same_material) = self.material {
                        if last
                            .material
                            .as_ref()
                            .is_some_and(|old| same_material(old, &value))
                        {
                            return Ok(PullStep::WaitAgain);
                        }
                        last.material = Some(Box::new(value.clone()));
                    }
                    Ok(PullStep::Deliver(LatestObservationFrame {
                        stamp: ObservationStamp {
                            owner_epoch: self.owner_epoch.clone(),
                            revision,
                        },
                        value,
                    }))
                },
                |_| false,
            )
            .await
    }

    pub fn request_close(&self) {
        self.gate.request_close();
    }

    pub async fn close(&self) -> StudioResult<()> {
        self.gate.release(|last| last.material = None).await;
        Ok(())
    }
}

impl<T> LatestObservation<T> {
    pub(crate) fn open<S, F>(
        signal: S,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
        read: impl Fn(Option<u64>) -> F + Send + Sync + 'static,
        stamp: impl Fn(&T) -> u64 + Send + Sync + 'static,
    ) -> Self
    where
        S: PullSignal + 'static,
        F: Future<Output = ReadResult<T>> + Send + 'static,
    {
        Self {
            gate: ObservationGate::open(
                Signal(Box::new(signal)),
                LatestCut {
                    revision: None,
                    material: None,
                },
                cancellation.child_token(),
            )
            .with_runtime_cancellation(runtime_cancellation),
            read: Box::new(move |last| Box::pin(read(last))),
            stamp: Box::new(stamp),
            material: None,
            owner_epoch: owner_epoch.into(),
        }
    }

    /// Use owner-defined material equality in addition to revision suppression.
    pub(crate) fn deduplicate(mut self, same_material: fn(&T, &T) -> bool) -> Self {
        self.material = Some(same_material);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::ready;
    use std::sync::Arc;
    use tokio::sync::{Notify, watch};

    #[tokio::test]
    async fn registers_before_read_and_suppresses_repeated_revisions() -> StudioResult<()> {
        let owner = Arc::new(watch::Sender::new((0, "initial")));
        let reader = LatestObservation::open(
            owner.subscribe(),
            "owner-1",
            Default::default(),
            Default::default(),
            {
                let owner = owner.clone();
                move |_| ready(Ok(Some(*owner.borrow())))
            },
            |value| value.0,
        );
        owner.send_replace((1, "first write"));
        owner.send_replace((2, "latest write"));
        assert_eq!(
            reader.next().await?,
            Some(LatestObservationFrame {
                stamp: ObservationStamp {
                    owner_epoch: "owner-1".into(),
                    revision: 2,
                },
                value: (2, "latest write"),
            }),
        );

        owner.send_replace((2, "latest write"));
        let mut waiting = Box::pin(reader.next());
        assert!(futures::poll!(&mut waiting).is_pending());
        assert_eq!(reader.next().await.unwrap_err().code, StudioErrorCode::Busy);
        owner.send_replace((3, "update"));
        assert_eq!(waiting.await?.unwrap().value, (3, "update"));
        reader.close().await?;
        assert_eq!(owner.receiver_count(), 0);
        assert!(reader.next().await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn rejects_a_regression_without_replacing_the_accepted_cut() -> StudioResult<()> {
        let owner = Arc::new(watch::Sender::new(10));
        let open = |epoch| {
            let owner = owner.clone();
            LatestObservation::open(
                owner.subscribe(),
                epoch,
                Default::default(),
                Default::default(),
                move |last| {
                    let revision = *owner.borrow();
                    // Real producers can use the accepted revision to skip materialization.
                    ready(Ok((last != Some(revision)).then_some(revision)))
                },
                |value| *value,
            )
        };
        let reader = open("original");
        assert_eq!(reader.next().await?.unwrap().stamp.revision, 10);

        owner.send_replace(7);
        assert_eq!(
            reader.next().await.unwrap_err().code,
            StudioErrorCode::Protocol
        );

        // This is the original revision, not a new cut after the error.
        owner.send_replace(10);
        let mut next = Box::pin(reader.next());
        assert!(futures::poll!(&mut next).is_pending());
        owner.send_replace(15);
        assert_eq!(next.await?.unwrap().stamp.revision, 15);
        reader.close().await?;

        owner.send_replace(0);
        let replacement = open("replacement");
        assert_eq!(
            replacement.next().await?.unwrap().stamp,
            ObservationStamp {
                owner_epoch: "replacement".into(),
                revision: 0,
            }
        );
        replacement.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn close_joins_an_admitted_async_read_and_suppresses_its_value() -> StudioResult<()> {
        let sender = watch::Sender::new(());
        let release = Arc::new(Notify::new());
        let caller = CancellationToken::new();
        let runtime = CancellationToken::new();
        let reader = LatestObservation::open(
            sender.subscribe(),
            "owner",
            caller.clone(),
            runtime.clone(),
            {
                let release = release.clone();
                move |_| {
                    let release = release.clone();
                    async move {
                        release.notified().await;
                        Ok(Some(1))
                    }
                }
            },
            |value| *value,
        );

        let mut read = Box::pin(reader.next());
        assert!(futures::poll!(&mut read).is_pending());
        let mut close = Box::pin(reader.close());
        assert!(futures::poll!(&mut close).is_pending());
        assert!(reader.next().await?.is_none());
        assert_eq!(sender.receiver_count(), 1);
        release.notify_one();
        assert!(read.await?.is_none());
        close.await?;
        assert_eq!(sender.receiver_count(), 0);
        assert!(!caller.is_cancelled() && !runtime.is_cancelled());
        Ok(())
    }

    #[tokio::test]
    async fn preserves_a_wake_during_read_and_ends_on_runtime_cancellation() -> StudioResult<()> {
        let owner = Arc::new(watch::Sender::new(1));
        let release = Arc::new(Notify::new());
        let caller = CancellationToken::new();
        let runtime = CancellationToken::new();
        let reader = LatestObservation::open(
            owner.subscribe(),
            "owner",
            caller.clone(),
            runtime.clone(),
            {
                let (owner, release) = (owner.clone(), release.clone());
                move |last| {
                    let value = *owner.borrow();
                    let release = release.clone();
                    async move {
                        if last.is_none() {
                            release.notified().await;
                        }
                        Ok(Some(value))
                    }
                }
            },
            |value| *value,
        );
        let mut baseline = Box::pin(reader.next());
        assert!(futures::poll!(&mut baseline).is_pending());
        owner.send_replace(2);
        release.notify_one();
        assert_eq!(baseline.await?.unwrap().value, 1);
        let mut update = Box::pin(reader.next());
        let std::task::Poll::Ready(frame) = futures::poll!(&mut update) else {
            panic!("a commit during the baseline was lost");
        };
        assert_eq!(frame?.unwrap().value, 2);
        let mut waiting = Box::pin(reader.next());
        assert!(futures::poll!(&mut waiting).is_pending());
        runtime.cancel();
        assert!(waiting.await?.is_none());
        assert!(!caller.is_cancelled());
        reader.close().await?;
        assert_eq!(owner.receiver_count(), 0);
        Ok(())
    }
}
