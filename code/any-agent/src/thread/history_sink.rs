//! Independent immutable History handoff and the existing reliable-output resource boundary.
//! The sink never receives a checkpoint and cannot acknowledge a Current save.

use super::cold::{
    ColdStoreError, DurableToolTask, ProcessCaptureRepair, ProcessCaptureStream, StorageIdleStatus,
    StoragePressure,
};
use super::{HistoryExport, ThreadEffectBatch, UsageSummary};
use futures::future::BoxFuture;
use std::{fmt, sync::Arc};

/// Host-owned reliable archive admission. Resource operations are synchronous and share the
/// producer's original output budget; asynchronous IO belongs to the host's writer.
pub trait HistorySink: Send + Sync + fmt::Debug + 'static {
    fn fold_usage(&self, summary: &mut UsageSummary, effect: &ThreadEffectBatch);
    fn reserve_observed_item(
        &self,
        thread_id: &str,
        attempt_id: &str,
        item_id: &str,
    ) -> Result<(), ColdStoreError>;
    /// Grants a per-component ceiling enforced by Core for generated output,
    /// retained member identities and pending member effects independently.
    fn reserve_operation_output(
        &self,
        thread_id: &str,
        operation_id: &str,
        max_bytes: u64,
    ) -> Result<u64, ColdStoreError>;
    /// Charges cumulative bytes across components, including prior transfers.
    /// Apply shared capacity to the resident balance after those transfers.
    fn charge_operation_output(
        &self,
        thread_id: &str,
        operation_id: &str,
        accepted_bytes: u64,
    ) -> Result<(), ColdStoreError>;
    fn release_operation_output(&self, thread_id: &str, operation_id: &str);
    fn pressure(&self, thread_id: &str) -> StoragePressure;
    fn idle_status(&self, thread_id: &str) -> StorageIdleStatus;
    fn subscribe_pressure(&self, thread_id: &str) -> Option<tokio::sync::watch::Receiver<()>>;
    /// Shared budgets can recover while the local writer is completely idle.
    /// Sinks with only a local budget need no second subscription.
    fn subscribe_capacity(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        None
    }
    fn admit(&self, thread_id: &str, export: Arc<HistoryExport>) -> Result<(), ColdStoreError>;
    /// Reads a committed terminal tool original belonging to this Thread.
    /// `id` is either the task identity or the original call identity.
    fn read_saved_tool_task(
        &self,
        _thread_id: &str,
        _id: &str,
    ) -> impl Future<Output = Result<Option<DurableToolTask>, ColdStoreError>> + Send {
        std::future::ready(Ok(None))
    }

    /// Reads the accepted Inbox original by owner epoch and sequence.
    fn read_saved_inbox_message(
        &self,
        _thread_id: &str,
        _epoch: super::current::RuntimeEpoch,
        _sequence: u64,
    ) -> impl Future<Output = Result<Option<super::inbox::InboxRecord>, ColdStoreError>> + Send
    {
        std::future::ready(Ok(None))
    }

    /// Reads a committed descriptor supplement from the original terminal's History.
    /// Backends without supplemental capture support can still serve unmodified originals.
    fn read_saved_process_capture(
        &self,
        _thread_id: &str,
        _call_id: &str,
        _stream: ProcessCaptureStream,
    ) -> impl Future<Output = Result<Option<ProcessCaptureRepair>, ColdStoreError>> + Send {
        std::future::ready(Ok(None))
    }
}

#[derive(Debug, Clone)]
pub struct HistorySinkHandle(super::cold::StorageHandle);

impl HistorySinkHandle {
    pub fn new(sink: impl HistorySink) -> Self {
        Self(super::cold::StorageHandle(Arc::new(ErasedHistorySink(
            sink,
        ))))
    }

    pub(crate) fn into_storage(self) -> super::cold::StorageHandle {
        self.0
    }
}

#[derive(Debug)]
struct ErasedHistorySink<T>(T);

impl<T: HistorySink> super::cold::ErasedStorage for ErasedHistorySink<T> {
    fn fold_usage(&self, summary: &mut UsageSummary, effect: &ThreadEffectBatch) {
        self.0.fold_usage(summary, effect);
    }
    fn reserve_observed_item(
        &self,
        thread: &str,
        attempt: &str,
        item: &str,
    ) -> Result<(), ColdStoreError> {
        self.0.reserve_observed_item(thread, attempt, item)
    }
    fn reserve_operation_output(
        &self,
        thread: &str,
        operation: &str,
        max: u64,
    ) -> Result<u64, ColdStoreError> {
        self.0.reserve_operation_output(thread, operation, max)
    }
    fn charge_operation_output(
        &self,
        thread: &str,
        operation: &str,
        bytes: u64,
    ) -> Result<(), ColdStoreError> {
        self.0.charge_operation_output(thread, operation, bytes)
    }
    fn release_operation_output(&self, thread: &str, operation: &str) {
        self.0.release_operation_output(thread, operation);
    }
    fn pressure(&self, thread: &str) -> StoragePressure {
        self.0.pressure(thread)
    }
    fn idle_status(&self, thread: &str) -> StorageIdleStatus {
        self.0.idle_status(thread)
    }
    fn subscribe_pressure(&self, thread: &str) -> Option<tokio::sync::watch::Receiver<()>> {
        self.0.subscribe_pressure(thread)
    }
    fn subscribe_capacity(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.0.subscribe_capacity()
    }
    fn admit_history(
        &self,
        thread: &str,
        export: Arc<HistoryExport>,
    ) -> Result<(), ColdStoreError> {
        self.0.admit(thread, export)
    }
    fn read_saved_tool_task<'a>(
        &'a self,
        thread: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<DurableToolTask>, ColdStoreError>> {
        Box::pin(self.0.read_saved_tool_task(thread, id))
    }
    fn read_saved_inbox_message<'a>(
        &'a self,
        thread: &'a str,
        epoch: super::current::RuntimeEpoch,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<super::inbox::InboxRecord>, ColdStoreError>> {
        Box::pin(self.0.read_saved_inbox_message(thread, epoch, sequence))
    }
    fn read_saved_process_capture<'a>(
        &'a self,
        thread: &'a str,
        call: &'a str,
        stream: ProcessCaptureStream,
    ) -> BoxFuture<'a, Result<Option<ProcessCaptureRepair>, ColdStoreError>> {
        Box::pin(self.0.read_saved_process_capture(thread, call, stream))
    }
}
