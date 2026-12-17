//! Unidirectional channel boundary between the Agent Loop and persistence.
//!
//! Committed facts flow strictly one way (`commits`), while durable watermarks and hard
//! persistence faults flow back through a lock-free `watch` signal (`signal`). No synchronous
//! locks, budget reservations, or backpressure callbacks ever enter the Agent Loop.

use super::HistoryExport;
use super::cold::{
    ColdStoreError, DurableToolTask, ProcessCaptureRepair, ProcessCaptureStream, StorageFaultKind,
};
use futures::future::BoxFuture;
use std::{fmt, sync::Arc};
use tokio::sync::{mpsc, watch};

/// Active hard persistence fault broadcast from the backend writer to the Thread owner.
///
/// Only non-recoverable disk/storage failures (write failure, blob archive failure, checkpoint
/// failure, unavailable writer, or prolonged no-progress stall) produce this report. Normal
/// queuing, coalescing, or transient busy conflicts are absorbed by the backend and never enter
/// this signal.
#[derive(Debug, Clone)]
pub struct StorageFaultReport {
    pub kind: StorageFaultKind,
    pub generation: u64,
    pub error: Arc<ColdStoreError>,
}

impl PartialEq for StorageFaultReport {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.generation == other.generation
            && (Arc::ptr_eq(&self.error, &other.error)
                || self.error.to_string() == other.error.to_string())
    }
}

impl Eq for StorageFaultReport {}

/// Lock-free, one-way signal broadcast by persistence to the Thread owner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageSignal {
    /// Highest effect sequence durably saved on disk for this Thread.
    pub durable_sequence: u64,
    /// Whether the backend has drained all queued facts and managed deliveries so an idle
    /// Thread owner can be released without losing work.
    pub idle_reclaimable: bool,
    /// Active hard persistence fault, if any.
    pub fault: Option<StorageFaultReport>,
    /// Newest fault generation the backend has verified as recovered.
    pub recovered_generation: Option<u64>,
}

/// Optional read-only cold lookup port for records already evicted from the live memory window.
///
/// Never invoked on the Agent Loop's commit or streaming hot path.
pub trait HistoryColdReader: Send + Sync + fmt::Debug + 'static {
    /// Reads a committed terminal tool original belonging to this Thread.
    /// `id` is either the task identity or the original call identity.
    fn read_saved_tool_task<'a>(
        &'a self,
        _thread_id: &'a str,
        _id: &'a str,
    ) -> BoxFuture<'a, Result<Option<DurableToolTask>, ColdStoreError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    /// Reads the accepted Inbox original by owner epoch and sequence.
    fn read_saved_inbox_message<'a>(
        &'a self,
        _thread_id: &'a str,
        _epoch: super::current::RuntimeEpoch,
        _sequence: u64,
    ) -> BoxFuture<'a, Result<Option<super::inbox::InboxRecord>, ColdStoreError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    /// Reads a committed descriptor supplement from the original terminal's History.
    fn read_saved_process_capture<'a>(
        &'a self,
        _thread_id: &'a str,
        _call_id: &'a str,
        _stream: ProcessCaptureStream,
    ) -> BoxFuture<'a, Result<Option<ProcessCaptureRepair>, ColdStoreError>> {
        Box::pin(std::future::ready(Ok(None)))
    }
}

/// Unidirectional persistence channel link attached to a Thread owner.
#[derive(Debug, Clone)]
pub struct ThreadPersistenceLink {
    /// Outbound one-way commit stream: lock-free, nonblocking, never rejects for backpressure.
    pub commits: mpsc::UnboundedSender<Arc<HistoryExport>>,
    /// Inbound lock-free status and hard-fault signal from the persistence backend.
    pub signal: watch::Receiver<StorageSignal>,
    /// Optional read-only cold lookup port for evicted historical records.
    pub cold_reader: Option<Arc<dyn HistoryColdReader>>,
}

impl ThreadPersistenceLink {
    pub fn new(
        commits: mpsc::UnboundedSender<Arc<HistoryExport>>,
        signal: watch::Receiver<StorageSignal>,
        cold_reader: Option<Arc<dyn HistoryColdReader>>,
    ) -> Self {
        Self {
            commits,
            signal,
            cold_reader,
        }
    }

    /// Creates a connected channel pair suitable for standalone hosts and tests.
    pub fn channel() -> (
        Self,
        mpsc::UnboundedReceiver<Arc<HistoryExport>>,
        watch::Sender<StorageSignal>,
    ) {
        let (commits, rx) = mpsc::unbounded_channel();
        let (signal_tx, signal) = watch::channel(StorageSignal::default());
        (
            Self {
                commits,
                signal,
                cold_reader: None,
            },
            rx,
            signal_tx,
        )
    }

    pub fn with_cold_reader<R: HistoryColdReader + 'static>(mut self, reader: Arc<R>) -> Self {
        self.cold_reader = Some(reader);
        self
    }

    pub(crate) fn current_signal(&self) -> StorageSignal {
        self.signal.borrow().clone()
    }

    pub(crate) fn subscribe_signal(&self) -> watch::Receiver<StorageSignal> {
        self.signal.clone()
    }
}
