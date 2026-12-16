//! Nonblocking effect admission and storage-pressure accounting for Thread persistence.
use super::*;
use futures::future::BoxFuture;
use std::{collections::BTreeSet, fmt, sync::Arc};

/// Hard resident limits shared by Core and the persistence writer.
pub const MAX_HISTORY_THREAD_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_HISTORY_PROCESS_BYTES: u64 = 256 * 1024 * 1024;

mod process_capture;
pub use process_capture::{ProcessCaptureHandoff, ProcessCaptureRepair, ProcessCaptureStream};

// Charging a response is synchronous. Stop starting work before the writer ceiling,
// leaving the last quarter for in-flight responses, projection and terminal handoff.
// This is headroom, not a second charge or a guarantee for unbounded output.
fn pause_admission(thread: u64, process: u64, paused: bool) -> bool {
    thread >= MAX_HISTORY_THREAD_BYTES * 3 / 4
        || process >= MAX_HISTORY_PROCESS_BYTES * 3 / 4
        || (paused
            && (thread > MAX_HISTORY_THREAD_BYTES / 2 || process > MAX_HISTORY_PROCESS_BYTES / 2))
}

#[test]
fn history_pauses_before_output_refusal_and_waits_for_both_low_watermarks() {
    const MIB: u64 = 1024 * 1024;
    assert!(!pause_admission(47 * MIB, 191 * MIB, false));
    assert!(pause_admission(48 * MIB, 0, false));
    assert!(pause_admission(0, 192 * MIB, false));
    assert!(pause_admission(33 * MIB, 128 * MIB, true));
    assert!(pause_admission(32 * MIB, 129 * MIB, true));
    assert!(!pause_admission(32 * MIB, 128 * MIB, true));
}

/// Deletion changes the owner disposition; it is not a storage or driver failure.
pub(super) enum FlushHealth {
    Ready,
    DeletionSealed,
}

#[derive(Debug)]
pub(super) enum OutputRetryReply {
    Finished(Result<(), ThreadError>),
    /// Another original retry still owns the I/O. Re-enter after it settles, preserving serial
    /// retry semantics without retaining a list of reply waiters.
    Waiting(CancellationToken),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct PendingOutputRepair {
    reference: crate::context::ResourceReference,
    capture: Option<ProcessCaptureRepair>,
}

type ArchiveRetryResult = (String, u64, Result<OutputRetryOutcome, ColdStoreError>);

pub(super) struct OutputRetryCompletion {
    stage: OutputRetryStage,
    reply: oneshot::Sender<OutputRetryReply>,
    finished: CancellationToken,
}

enum OutputRetryStage {
    Archives(Vec<ArchiveRetryResult>),
    ColdDeliveries {
        archive_result: Result<(), ThreadError>,
        targets: Vec<(String, Result<bool, ThreadError>)>,
    },
}

/// Storage-boundary error retains its typed source; it never rolls back a Thread commit.
#[derive(Debug, thiserror::Error)]
#[error("cold store failed: {source}")]
pub struct ColdStoreError {
    #[source]
    pub source: Box<dyn std::error::Error + Send + Sync>,
}

/// Temporary refusal to take ownership of an effect because the existing queue is full.
///
/// The caller retains the exact write and retries it after storage progress. No write failed and no
/// explicit fault recovery is required. A durability barrier must still reject an unadmitted prefix.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StorageAdmissionBackpressure(pub String);

/// Typed reliable-output storage failure a producer reports through its own boundary.
///
/// A producer that streams output it may have to keep — a tool backend whose capture write failed, or
/// an archive that could not be made durable — reports this through its typed error instead of a
/// plain tool failure. Core latches exactly the [`StorageFaultKind`] the producer names, so it never
/// parses the diagnostic text to decide which storage fact failed and never mistakes a hard storage
/// fault for a recoverable tool error that merely continues.
///
/// A producer whose accepted bytes are *not yet* stored carries an [`OutputRetryObligation`] with the
/// fault. Unlike a pure reliable-budget truncation, that output is not a fact the reliable writer can
/// save on its own: the obligation has to be retried and its bytes really stored before the Thread can
/// continue, so a healthy history write can never stand in for the archive that failed.
#[derive(Debug, Clone, thiserror::Error)]
#[error("reliable output could not be stored: {source}")]
pub struct OutputStorageFault {
    /// Typed category of the failed storage fact, chosen by the producer that observed it.
    pub kind: StorageFaultKind,
    #[source]
    pub source: Arc<ColdStoreError>,
    /// Accepted bytes that still have to be stored, with the handle that re-saves them.
    ///
    /// `None` for a producer failure whose accepted bytes are already durable (a bounded-capture
    /// truncation): those bytes are retained and the Thread may continue once the fence is durable.
    /// `Some` for a failure that owes a real re-save — an archive or capture write that could not be
    /// made durable — so the Thread stays paused until that same obligation is retried successfully.
    pub obligation: Option<Arc<dyn OutputRetryObligation>>,
}

impl OutputStorageFault {
    /// Wraps a producer's typed storage category and its retained source.
    pub fn new(kind: StorageFaultKind, source: Arc<ColdStoreError>) -> Self {
        Self {
            kind,
            source,
            obligation: None,
        }
    }

    /// Attaches the retriable obligation for accepted output that is not yet stored.
    ///
    /// The owner keeps the obligation under the fault generation it latched and only releases the
    /// pause once a retry of the same obligation reported the bytes stored, so retrying can never be
    /// satisfied by an unrelated healthy save.
    pub fn with_obligation(mut self, obligation: Arc<dyn OutputRetryObligation>) -> Self {
        self.obligation = Some(obligation);
        self
    }
}

/// Durable resource supplement for an already-committed terminal tool delivery.
///
/// A retried archive supplies the reference missing from the original delivery. The live projection
/// and History associate it with that delivery's call identity. The delivery and its model-facing
/// receipt or completion event retain their original content.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputRepair {
    /// Stable tool-call identity of the committed result the reference belongs to.
    pub call_id: String,
    /// Durable reference to the complete output the retry stored.
    pub reference: crate::context::ResourceReference,
}

/// Result of re-running one producer's reliable-output obligation.
#[derive(Debug, Clone)]
pub enum OutputRetryOutcome {
    /// The accepted bytes are now durably stored under their stable identity.
    Stored,
    /// The accepted bytes are now durably stored, and the committed tool result still needs the
    /// reference the producer could not project on its first attempt.
    StoredWithRepair(OutputRepair),
    /// The retrying backend does not own this obligation, so it stays owed.
    Unsupported,
}

/// Boxed future an [`OutputRetryObligation`] returns, so the trait stays object safe.
pub type OutputRetryFuture<'a> = BoxFuture<'a, Result<OutputRetryOutcome, ColdStoreError>>;

/// Typed, retriable obligation to store accepted reliable output that could not be made durable.
///
/// It names the exact accepted bytes under their stable identity — a capture fragment on disk, an
/// archive source — rather than a string or a tool rerun: retrying re-saves the same bytes, so a
/// repeated retry is idempotent and never loses or duplicates content. Core keeps the handle under
/// the fault generation it latched and releases the pause only once a retry of that same handle
/// reported [`OutputRetryOutcome::Stored`], so a healthy history write can never prove that the
/// failed archive was stored.
pub trait OutputRetryObligation: fmt::Debug + Send + Sync + 'static {
    /// Stable identity of *this* accepted output, shared by every report of the same obligation.
    ///
    /// The owner keys its outstanding obligations by this value, so a producer that reports the same
    /// failure twice — once through its live channel before the call returns and again on the return
    /// path — attaches one obligation, never a duplicate. It also lets the return path enrich a
    /// fault that was first reported without its bytes, instead of overwriting it.
    fn identity(&self) -> String;
    /// Re-saves the accepted bytes and reports whether they are now durably stored.
    ///
    /// # Errors
    /// Returns the retry's own typed storage failure; the obligation stays owed.
    fn retry(&self) -> OutputRetryFuture<'_>;
    /// Identifies a repaired capture without changing the author's generic resource supplement.
    fn process_capture_repair(&self, _repair: &OutputRepair) -> Option<ProcessCaptureRepair> {
        None
    }
    /// Bytes accepted and kept for this obligation.
    fn received_bytes(&self) -> u64;
    /// Stable, readable location of the retained capture, for display and retry.
    fn location(&self) -> String;
    /// The producer's typed category for this obligation.
    fn kind(&self) -> StorageFaultKind;
}

/// Serializable view of an owed reliable-output obligation, for the UI and the explicit retry.
///
/// It is a live diagnostic of what still has to be stored, never durable Thread state: the owner
/// holds the real retriable handle and this only mirrors its typed facts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputObligationState {
    /// Typed category the producer named for the unsaved output.
    pub kind: StorageFaultKind,
    /// Bytes already accepted and kept for this obligation.
    pub received_bytes: u64,
    /// Stable, readable location of the retained capture.
    pub location: String,
}

/// Typed storage report of one backend: retained bytes plus the durability receipt.
///
/// The receipt is what lets the owner release the live effect window without asking for an explicit
/// `flush`: a batch the backend already holds durably is answerable from history, so its resident
/// body is no longer needed. The byte counts are the retained memory that really exists at the
/// report, not just what is still unwritten: a backend also counts the product bodies its live
/// projection keeps after their batch became durable. A separately identified reconstructible subset
/// may be released at idle close without pretending those bytes disappeared from the memory budget.
/// Completed but unsaved work may exceed the byte limits.
#[derive(Debug, Clone, Default)]
pub struct StoragePressure {
    /// Retained bytes of this one Thread: the effects its writer queue still holds, the batches still
    /// waiting to be written, the bodies its live projection and report accumulator still keep and
    /// the ceilings still reserved for its in-flight model/tool output. This is what pauses new
    /// model/tool admission at a safe gap.
    ///
    /// It is the Thread's own scope, so it covers the product bodies the process-wide budget does not
    /// count twice (a prepared batch and the projection hold the same content the queued effect was
    /// already charged for).
    pub thread_bytes: u64,
    /// Retained bytes of the backend's whole process budget, across every Thread.
    ///
    /// The backend's bytes are exactly the effects its channels hold, each at the size it was
    /// admitted with, plus the in-flight output ceilings still reserved per operation. A fact
    /// produced under a reservation transfers those bytes at admission instead of adding a second
    /// charge for the same output, so one body is counted once in this number.
    pub store_bytes: u64,
    /// Highest effect sequence this backend confirmed durable for the Thread.
    ///
    /// `0` means the backend has nothing of this Thread known durable yet. The owner folds the
    /// receipt at a memory-safe boundary and never waits on the owner command queue for it.
    pub durable_sequence: u64,
    /// Typed category of the backend's current storage fault, if any.
    ///
    /// The category is a value the backend already has (its own typed fault), never a parse of the
    /// error text: the text stays a diagnostic and cannot move the storage latch by itself.
    pub fault: Option<StorageFaultKind>,
    /// Fault generation this report belongs to.
    ///
    /// Manual recovery has to name the generation it is recovering, so a report from an older fault
    /// can never be mistaken for a newer one. Backends without generations report `0`.
    pub fault_generation: u64,
    /// Newest fault generation this backend has itself **verified** as recovered, if any.
    ///
    /// `None` means this backend reports no verified recovery: it either never latched a generation
    /// or re-latched the current one. "No error is being reported right now" is deliberately not the
    /// same fact — the backend names the generation whose retry reached *its own* target, so a
    /// recovering caller can require that verdict to be the generation it is releasing instead of
    /// accepting an older generation's success as proof for a newer fault.
    pub recovered_generation: Option<u64>,
    pub error: Option<Arc<ColdStoreError>>,
}

/// One atomic storage report for deciding whether an idle owner can be released.
#[derive(Debug, Clone)]
pub struct StorageIdleStatus {
    pub pressure: StoragePressure,
    /// Subset of `pressure.thread_bytes` that is a settled, reconstructible resident projection.
    ///
    /// A backend may count these bytes only after their source facts are durable and no producer,
    /// pending handoff or delivery still owns them. They remain charged to the memory budget. The
    /// value must never exceed `pressure.thread_bytes`. `None` means a producer or other unsettled
    /// obligation prevents idle release even if it has not charged any bytes yet.
    pub reclaimable_thread_bytes: Option<u64>,
}

/// Typed storage fault categories a backend can report to its owner.
///
/// The owner pauses new model/tool admission at a storage safety point for every one of them. The
/// distinction that matters to the GUI is *which* fact failed, not the error text, so the category
/// travels as a value from the backend that produced it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageFaultKind {
    /// The reliable queue is full: a transient admission backpressure, not a failed write.
    QueueFull,
    /// A history/calls/checkpoint write failed.
    WriteFailed,
    /// The writer task is gone (stopped or panicked) and retained facts are no longer being written.
    WriterUnavailable,
    /// The writer made no durable progress inside its own deadline.
    NoProgress,
    /// The checkpoint publication failed.
    CheckpointFailed,
    /// A referenced blob/attachment could not be made durable alongside its fact.
    BlobFailed,
}

/// Ceiling one model/tool operation may reserve from the reliable retention budget.
///
/// The provider's own output limit is not a local budget: a call whose stream would have to retain
/// more than this process can keep is cancelled with the bytes it already accepted instead of
/// letting the resident accumulator grow without bound. The quota itself comes from the attached
/// backend when it has one, so a Thread under pressure is granted less than this ceiling.
pub const MAX_OPERATION_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

/// Terminal task identity and its immutable original delivery, when available.
#[derive(Debug, Clone)]
pub struct DurableToolTask {
    pub task: super::task::TaskRecord,
    pub delivery: Option<ToolDelivery>,
}

impl ThreadEffectBatch {
    /// Acknowledges physical output handoff for terminal Process facts in this original batch.
    ///
    /// Call after the original History writer confirms a durable write, outside its queue locks.
    /// Admission, projection and Current checkpoints are independent of this receipt.
    pub fn acknowledge_durable_process_outputs(&self) {
        for delivery in self
            .deliveries
            .iter()
            .filter(|delivery| delivery.output.has_process_output_handoff())
        {
            let Some(data) = delivery.output.data() else {
                continue;
            };
            if self.tasks.iter().any(|task| {
                task.kind == task::TaskKind::Process
                    && task.status.is_terminal()
                    && task.status == task::TaskStatus::from_outcome(&delivery.outcome)
                    && task.call_id == delivery.call_id
                    && task.tool_id == delivery.tool_id
                    && data["pid"].as_str() == Some(task.id.as_str())
                    && task
                        .process_domain
                        .as_deref()
                        .is_some_and(|domain| data["domain"].as_str() == Some(domain))
            }) {
                delivery.output.acknowledge_process_output();
            }
        }
    }
}

async fn verify_saved_delivery(
    store: &StorageHandle,
    thread_id: &str,
    call_id: &str,
) -> Result<bool, ThreadError> {
    let task_id = super::tool_execution::tool_output_operation(call_id);
    let saved = store
        .0
        .read_saved_tool_task(thread_id, &task_id)
        .await
        .map_err(|error| ThreadError::Storage(Arc::new(error)))?;
    let Some(DurableToolTask {
        task,
        delivery: Some(delivery),
    }) = saved
    else {
        return Ok(false);
    };
    if task.id != task_id
        || task.call_id != call_id
        || delivery.call_id != call_id
        || task.tool_id != delivery.tool_id
        || task.status != task::TaskStatus::from_outcome(&delivery.outcome)
        || task
            .invocation
            .as_ref()
            .is_some_and(|call| call.call_id != task.call_id || call.tool_id != task.tool_id)
        || match &delivery.target {
            ToolDeliveryTarget::Nested { parent_call_id } => {
                task.parent_call_id.as_ref() != Some(parent_call_id)
            }
            _ => task.parent_call_id.is_some() && task.kind != task::TaskKind::Process,
        }
    {
        return Err(ThreadError::InvalidIdentity);
    }
    Ok(true)
}

pub(crate) trait ErasedStorage: Send + Sync + fmt::Debug {
    fn fold_usage(&self, summary: &mut UsageSummary, effect: &ThreadEffectBatch);
    fn reserve_observed_item(
        &self,
        thread_id: &str,
        attempt_id: &str,
        item_id: &str,
    ) -> Result<(), ColdStoreError>;
    fn reserve_operation_output(
        &self,
        thread_id: &str,
        operation_id: &str,
        max_bytes: u64,
    ) -> Result<u64, ColdStoreError>;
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
    fn subscribe_capacity(&self) -> Option<tokio::sync::watch::Receiver<u64>>;
    fn admit_history(
        &self,
        thread_id: &str,
        export: Arc<super::HistoryExport>,
    ) -> Result<(), ColdStoreError>;
    fn read_saved_tool_task<'a>(
        &'a self,
        thread: &'a str,
        id: &'a str,
    ) -> BoxFuture<'a, Result<Option<DurableToolTask>, ColdStoreError>>;
    fn read_saved_inbox_message<'a>(
        &'a self,
        thread: &'a str,
        epoch: current::RuntimeEpoch,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<inbox::InboxRecord>, ColdStoreError>>;
    fn read_saved_process_capture<'a>(
        &'a self,
        thread: &'a str,
        call: &'a str,
        stream: ProcessCaptureStream,
    ) -> BoxFuture<'a, Result<Option<ProcessCaptureRepair>, ColdStoreError>>;
}

/// Shared store handle; Thread ownership and mutable model/tool instances remain private.
#[derive(Debug, Clone)]
pub(crate) struct StorageHandle(pub(crate) Arc<dyn ErasedStorage>);
impl StorageHandle {
    pub(crate) fn fold_usage(&self, summary: &mut UsageSummary, effect: &ThreadEffectBatch) {
        self.0.fold_usage(summary, effect);
    }

    pub(crate) fn reserve_observed_item(
        &self,
        thread_id: &str,
        attempt_id: &str,
        item_id: &str,
    ) -> Result<(), ColdStoreError> {
        self.0.reserve_observed_item(thread_id, attempt_id, item_id)
    }

    /// Reserves one operation's live-output quota from this backend's reliable budget.
    pub(crate) fn reserve_operation_output(
        &self,
        thread_id: &str,
        operation_id: &str,
        max_bytes: u64,
    ) -> Result<u64, ColdStoreError> {
        self.0
            .reserve_operation_output(thread_id, operation_id, max_bytes)
    }

    /// Charges what one operation accepted against its reserved quota.
    pub(crate) fn charge_operation_output(
        &self,
        thread_id: &str,
        operation_id: &str,
        accepted_bytes: u64,
    ) -> Result<(), ColdStoreError> {
        self.0
            .charge_operation_output(thread_id, operation_id, accepted_bytes)
    }

    /// Releases one operation's remaining quota once its call ended.
    pub(crate) fn release_operation_output(&self, thread_id: &str, operation_id: &str) {
        self.0.release_operation_output(thread_id, operation_id)
    }

    pub(crate) fn subscribe_pressure(
        &self,
        thread_id: &str,
    ) -> Option<tokio::sync::watch::Receiver<()>> {
        self.0.subscribe_pressure(thread_id)
    }

    pub(crate) fn pressure(&self, thread_id: &str) -> StoragePressure {
        self.0.pressure(thread_id)
    }

    pub(crate) fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
        self.0.idle_status(thread_id)
    }
}

/// Persistence progress is observable separately from authoritative runtime facts.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistenceState {
    pub attached: bool,
    pub pressure_paused: bool,
    pub pressure_warning: bool,
    pub pending_thread_bytes: u64,
    pub pending_store_bytes: u64,
    pub admitted_sequence: u64,
    pub durable_sequence: u64,
    pub error: Option<String>,
    /// Typed storage fault the backend reported, mirrored without parsing the error text.
    ///
    /// It is a live diagnostic of the current storage state, not durable Thread state, so it is
    /// never persisted and its absence is "no fault reported", not "healthy".
    #[serde(skip)]
    pub fault: Option<StorageFaultKind>,
    /// Generation of the reported fault, used by manual recovery to name what it retries.
    #[serde(skip)]
    pub fault_generation: u64,
    /// Whether new model/tool admission is held at a storage safety point until an explicit resume.
    ///
    /// A transient pressure pause clears on its own; a failed save does not, so a recovered Thread can
    /// never quietly start executing again without the recovery being confirmed. Live diagnostic, not
    /// durable Thread state, so it is never persisted.
    #[serde(skip)]
    pub resume_required: bool,
    /// Whether an explicit resume of the current fault would be accepted right now.
    ///
    /// Live diagnostic mirroring exactly what [`Owner::resume_storage`] verifies: the latch is still
    /// owed, the backend reports no hard failure (and, when the backend named the generation, has
    /// verified that **same** generation's recovery), every published fact was handed over, no byte
    /// threshold holds admission back, and the durability fence fixed at the fault really landed.
    /// The one owner computes it, so the entry offered to a caller always agrees with the command
    /// behind it; the resume still re-reads all of it, so this is a hint and never a substitute for
    /// the guard. Never persisted.
    #[serde(skip)]
    pub resume_ready: bool,
    /// Producer output that still has to be stored before this Thread can continue, if any.
    ///
    /// A pure reliable-budget truncation leaves this empty: the accepted bytes are retained and the
    /// reliable writer saves them with the fence. A failed capture write or archive leaves a typed,
    /// retriable obligation here, so the pause stays until *every* obligation of the generation is
    /// retried and its bytes really stored — a healthy history write is not proof the archive landed.
    /// A collection, keyed by stable identity, so two parallel operations that both failed keep
    /// their own obligation instead of one overwriting the other. Live diagnostic, never persisted.
    #[serde(skip)]
    pub output_obligations: Vec<OutputObligationState>,
    #[serde(default)]
    pub execution_phase: StorageExecutionPhase,
}

/// A storage pause is not a failed or cancelled Turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageExecutionPhase {
    #[default]
    Running,
    PausingForStorage,
    PausedForStorage,
}

impl Owner {
    fn all_history_admitted(&self) -> bool {
        self.pending_effects.front().is_none_or(|pending| {
            pending.effect.sequence <= self.state.persistence.admitted_sequence
        })
    }

    /// Wait at an execution safety point without failing the active Turn or starving control.
    pub(super) fn pause_for_output_capacity(&mut self) {
        self.output_backpressure = true;
        self.state.persistence.pressure_paused = true;
        self.state.persistence.execution_phase = StorageExecutionPhase::PausedForStorage;
        self.note_execution_phase(ExecutionPhase::AwaitingStorage);
        self.publish_snapshot();
    }

    pub(super) fn output_capacity_admitted(&mut self) {
        if self.clear_output_capacity_pause()
            && let Some(turn_id) = self
                .state
                .execution
                .as_ref()
                .and_then(|execution| execution.turn_id.clone())
        {
            self.enter_running_execution(&turn_id);
        }
    }

    pub(super) fn clear_output_capacity_pause(&mut self) -> bool {
        self.output_backpressure = false;
        self.refresh_storage_pressure();
        let healthy = !self.state.persistence.pressure_paused
            && self.cold_error.is_none()
            && !self.state.persistence.resume_required;
        if healthy {
            self.state.persistence.execution_phase = StorageExecutionPhase::Running;
        }
        healthy
    }

    pub(super) fn storage_admission_ready(&mut self) -> bool {
        self.admit_cold();
        self.refresh_storage_pressure();
        if self.cold_error.is_some() {
            self.state.persistence.resume_required = true;
        }
        let healthy = !self.threshold_paused
            && (self.cold.is_none() || self.pending_effects.is_empty())
            && self.cold_error.is_none()
            && !self.state.persistence.resume_required;
        self.state.persistence.execution_phase = if healthy {
            StorageExecutionPhase::Running
        } else {
            StorageExecutionPhase::PausedForStorage
        };
        if !healthy {
            self.note_execution_phase(ExecutionPhase::AwaitingStorage);
        }
        healthy
    }

    /// Continues new model/tool admission after a hard storage fault was recovered.
    ///
    /// The caller names the fault generation it recovered. The owner re-reads the backend's typed
    /// report and only releases the latch when that generation is the current one, the store no
    /// longer reports a fault, the backend that named the generation has verified that generation's
    /// own recovery, every published effect really was admitted and the fence fixed at the fault is
    /// genuinely durable. A stale generation, a still-faulted store, an unverified recovery, an
    /// unhanded-over batch or an unfinished durability fence is refused with its own typed reason,
    /// so releasing the pause is a fact about the recovery — never a button that only looks like
    /// one, and never an unbounded wait for a write that has not happened yet.
    pub(super) fn resume_storage(&mut self, generation: u64) -> Result<(), ThreadError> {
        if !self.state.persistence.resume_required {
            // Pressure-only pauses resume by themselves; an explicit resume is a no-op then.
            return Ok(());
        }
        if generation != self.state.persistence.fault_generation {
            return Err(ThreadError::StaleStorageRecovery {
                requested: generation,
                recorded: self.state.persistence.fault_generation,
            });
        }
        self.admit_cold();
        self.refresh_storage_pressure();
        if let Some(error) = &self.cold_error {
            return Err(ThreadError::Storage(error.clone()));
        }
        // The byte threshold is what makes a release premature; an in-flight operation that could
        // not reserve its output is transient backpressure the next reservation clears, so it does
        // not by itself block an explicit continue.
        if self.threshold_paused || !self.all_history_admitted() {
            return Err(ThreadError::StoragePressure);
        }
        // Durability is the whole point of the explicit resume: a batch the backend only accepted,
        // or an error it simply stopped reporting, is not a recovered save. An unfinished fence is
        // refused rather than awaited so the caller can retry the write and ask again.
        if !self.backend_verified_recovery() {
            // The generation the backend named is not recovered until the backend verifies that same
            // generation: a retry that landed for an older one, or a queue that merely stopped
            // reporting an error, is not this generation's recovery.
            return Err(ThreadError::StorageRecoveryUnverified {
                generation: self.state.persistence.fault_generation,
            });
        }
        // Accepted output that could not be stored is a real obligation, not pressure: the pause
        // stays until *every* outstanding obligation has been retried and its bytes really stored. A
        // healthy history write is not proof, so this is verified independently of the durability
        // fence, and independently of any single operation's progress.
        if !self.output_obligations.is_empty() {
            return Err(ThreadError::StorageRecoveryUnverified {
                generation: self.state.persistence.fault_generation,
            });
        }
        // The pause stays until the resource supplement has a committed terminal delivery.
        if !self.pending_output_repairs.is_empty() {
            return Err(ThreadError::StorageRecoveryUnverified {
                generation: self.state.persistence.fault_generation,
            });
        }
        // Fail closed: no target was captured for this generation, so this owner cannot prove
        // the recovery. The newest published facts are the conservative target.
        let required = self.recovery_target();
        if self.state.persistence.durable_sequence < required {
            return Err(ThreadError::StorageRecoveryPending {
                durable: self.state.persistence.durable_sequence,
                required,
            });
        }
        self.fault_fence = None;
        self.store_fault_generation = None;
        self.verified_recovery_generation = None;
        self.local_fault = None;
        self.output_obligations.clear();
        self.satisfied_output_obligations.clear();
        self.pending_output_repairs.clear();
        self.state.persistence.output_obligations.clear();
        self.state.persistence.resume_required = false;
        // Nothing is owed any more, so the readiness flag that asked for this resume goes with it.
        self.state.persistence.resume_ready = false;
        self.state.persistence.execution_phase = StorageExecutionPhase::Running;
        self.publish_snapshot();
        Ok(())
    }

    /// Retries the current fault's archives and verifies the terminal targets of pending repairs.
    ///
    /// This is the explicit retry behind the pause: it re-saves the exact bytes the producer kept —
    /// a capture fragment on disk, an archive source — under their stable identity. A retry of a
    /// failed terminal lookup keeps the stored reference and repeats only the lookup. The fault
    /// generation, backend verdict and durability fence are still verified by [`Self::resume_storage`].
    ///
    /// # Errors
    /// Returns the archive or History lookup failure. [`ThreadError::StorageRecoveryUnverified`]
    /// means the backend cannot retry the archive or has no committed delivery for the repair.
    pub(super) fn start_output_retry(&mut self, reply: oneshot::Sender<OutputRetryReply>) {
        if let Some(active) = &self.output_retry_active {
            let _ = reply.send(OutputRetryReply::Waiting(active.clone()));
            return;
        }
        let owed: Vec<_> = self
            .output_obligations
            .iter()
            .map(|(id, (generation, obligation))| (id.clone(), *generation, obligation.clone()))
            .collect();
        let finished = CancellationToken::new();
        self.output_retry_active = Some(finished.clone());
        self.maintenance.push(Box::pin(async move {
            let mut results = Vec::new();
            for (id, generation, obligation) in owed {
                let result = obligation.retry().await;
                let failed = result.is_err();
                results.push((id, generation, result));
                if failed {
                    break;
                }
            }
            super::execution::MaintenanceCompletion::OutputRetry(OutputRetryCompletion {
                stage: OutputRetryStage::Archives(results),
                reply,
                finished,
            })
        }));
    }

    pub(super) fn finish_output_retry(&mut self, completion: OutputRetryCompletion) {
        let OutputRetryCompletion {
            stage,
            reply,
            finished,
        } = completion;
        let result = match stage {
            OutputRetryStage::Archives(results) => {
                let archive_result = self.accept_retried_archives(results);
                // In-flight authors will flush their queued repairs in the terminal commit.
                // Everything else still pending needs proof from History, outside the Owner.
                let targets: Vec<_> = self
                    .pending_output_repairs
                    .keys()
                    .filter(|id| {
                        !self
                            .executing_authorities
                            .contains_key(&super::tool_execution::tool_output_operation(id))
                    })
                    .cloned()
                    .collect();
                if let Some(store) = self.cold.clone().filter(|_| !targets.is_empty())
                    && !self.interrupt.is_deleting()
                {
                    self.publish_snapshot();
                    let thread_id = self.id.clone();
                    self.maintenance.push(Box::pin(async move {
                        let mut verified = Vec::with_capacity(targets.len());
                        for call_id in targets {
                            let result = verify_saved_delivery(&store, &thread_id, &call_id).await;
                            verified.push((call_id, result));
                        }
                        super::execution::MaintenanceCompletion::OutputRetry(
                            OutputRetryCompletion {
                                stage: OutputRetryStage::ColdDeliveries {
                                    archive_result,
                                    targets: verified,
                                },
                                reply,
                                finished,
                            },
                        )
                    }));
                    return;
                }
                archive_result
            }
            OutputRetryStage::ColdDeliveries {
                archive_result,
                targets,
            } => {
                let repair_result = self.apply_cold_output_repairs(targets);
                archive_result.and(repair_result)
            }
        };
        self.admit_cold();
        self.refresh_storage_pressure();
        self.publish_snapshot();
        self.output_retry_active = None;
        let _ = reply.send(OutputRetryReply::Finished(result));
        finished.cancel();
    }

    fn accept_retried_archives(
        &mut self,
        results: Vec<ArchiveRetryResult>,
    ) -> Result<(), ThreadError> {
        let mut unsupported = false;
        let mut failure = None;
        let mut repairs = Vec::new();
        for (identity, generation, result) in results {
            // An old completion can discharge only the obligation it actually retried.
            let Some((_, obligation)) = self
                .output_obligations
                .get(&identity)
                .filter(|(current, _)| *current == generation)
            else {
                continue;
            };
            match result {
                Ok(OutputRetryOutcome::Stored) => {
                    self.output_obligations.remove(&identity);
                    self.satisfied_output_obligations.insert(identity);
                }
                Ok(OutputRetryOutcome::StoredWithRepair(repair)) => {
                    let capture = obligation.process_capture_repair(&repair);
                    self.output_obligations.remove(&identity);
                    self.satisfied_output_obligations.insert(identity);
                    repairs.push((
                        repair.call_id,
                        PendingOutputRepair {
                            reference: repair.reference,
                            capture,
                        },
                    ));
                }
                Ok(OutputRetryOutcome::Unsupported) => unsupported = true,
                Err(error) => {
                    let error = Arc::new(error);
                    self.state.persistence.error = Some(error.to_string());
                    self.cold_error = Some(error.clone());
                    self.state.persistence.resume_required = true;
                    self.state.persistence.resume_ready = false;
                    failure = Some(ThreadError::Storage(error));
                }
            }
        }
        self.sync_output_obligation_state();
        self.apply_output_repairs(repairs)?;
        if let Some(error) = failure {
            return Err(error);
        }
        if unsupported {
            return Err(ThreadError::StorageRecoveryUnverified {
                generation: self.state.persistence.fault_generation,
            });
        }
        Ok(())
    }

    fn apply_cold_output_repairs(
        &mut self,
        targets: Vec<(String, Result<bool, ThreadError>)>,
    ) -> Result<(), ThreadError> {
        if self.interrupt.is_deleting() {
            return Ok(());
        }
        let mut verified = BTreeSet::new();
        let mut failure = None;
        for (call_id, result) in targets {
            if !self.pending_output_repairs.contains_key(&call_id)
                || self.has_committed_delivery(&call_id)
            {
                continue;
            }
            match result {
                Ok(true) => {
                    verified.insert(call_id);
                }
                Ok(false) => {
                    failure.get_or_insert(ThreadError::StorageRecoveryUnverified {
                        generation: self.state.persistence.fault_generation,
                    });
                }
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        if self.stage_output_repairs(&verified) {
            self.publish()?;
        }
        failure.map_or(Ok(()), Err)
    }

    /// Reserves the reliable output quota of one operation at a storage safety point.
    ///
    /// A model/tool call is never started with a streamed result this process could not keep: when
    /// the reliable budget cannot fund the quota, admission waits here — the mailbox stays reachable
    /// through the wait, so an interrupt or close control still arrives — and resumes by itself once
    /// the budget frees up. Nothing was lost yet, so this is backpressure, not a hard fault.
    ///
    pub(super) fn try_reserve_operation_output(
        &mut self,
        operation_id: &str,
    ) -> Result<Arc<crate::model::OutputBudget>, ThreadError> {
        let budget = Arc::new(
            crate::model::OutputBudget::for_model(
                self.cold.clone(),
                &self.id,
                operation_id,
                MAX_OPERATION_OUTPUT_BYTES,
            )
            .map_err(|_| ThreadError::StoragePressure)?,
        );
        self.operation_budgets
            .insert(operation_id.to_owned(), budget.clone());
        Ok(budget)
    }

    pub(super) fn reserve_operation_budget(
        &self,
        operation_id: &str,
    ) -> Result<crate::model::OutputBudget, ColdStoreError> {
        crate::model::OutputBudget::reserve(
            self.cold.clone(),
            &self.id,
            operation_id,
            MAX_OPERATION_OUTPUT_BYTES,
            Some(crate::model::OutputRefusalNotice::new(
                self.output_refusals.clone(),
            )),
        )
    }

    /// Ends one operation's live quota after its call returned and its fact left this owner.
    ///
    /// A refusal is a real truncation: the accepted bytes stay with the operation's partial result,
    /// and the typed fault is latched so no new model/tool work starts until an explicit resume
    /// names this generation. What comes back is whatever the operation's facts did not take over:
    /// a call that produced nothing gives its whole ceiling back, and a call whose result was already
    /// handed over gives back the unused remainder, because the handed-over fact carries those bytes
    /// now. Neither `granted - accepted` (which would leave the accepted bytes charged forever next to
    /// the batch that also charges them) nor the whole original grant (which would drop the fact's
    /// own charge) is the right amount.
    pub(super) fn finish_operation_output(&mut self, operation_id: &str) {
        if let Some(budget) = self.operation_budgets.remove(operation_id) {
            if let Some((accepted, limit)) = budget.refusal() {
                self.latch_output_budget_fault(operation_id, accepted, limit);
            }
            budget.release();
        }
    }

    /// Ends one operation's live quota only once its produced fact was handed to the reliable queue.
    ///
    /// The reservation is a transient ceiling charged to the same budget the ordinary admission
    /// charges; the fact that takes those bytes over is what makes the charge permanent until
    /// durability. Handing the remaining ceiling back *before* the produced fact is enrolled would
    /// make the Thread look drained while the fact is still resident — an uncommitted tool
    /// completion, or a published batch the store has not taken over yet — and would let a new
    /// operation take budget those retained bytes need. So the refusal is latched now (the truncation
    /// is a fact the moment it happens) but the remainder is only released when the hand-over really
    /// completed; otherwise the release is deferred to [`Owner::admit_cold`], which is the boundary
    /// where it does.
    pub(super) fn settle_operation_output(&mut self, operation_id: &str) {
        let refusal = self
            .operation_budgets
            .get(operation_id)
            .and_then(|budget| budget.refusal());
        if let Some((accepted, limit)) = refusal {
            self.latch_output_budget_fault(operation_id, accepted, limit);
        }
        if self.output_handover_complete() {
            self.finish_operation_output(operation_id);
        } else {
            self.deferred_output_releases
                .insert(operation_id.to_owned());
        }
    }

    /// Whether every fact this owner produced is already handed to the reliable queue.
    ///
    /// Without an attached store there is no reliable queue to hand anything to, so nothing is
    /// retained behind a reservation there. With one, the hand-over is complete exactly when the
    /// queue is empty and no synchronous rejection is still standing.
    fn output_handover_complete(&self) -> bool {
        self.cold.is_none() || (self.cold_error.is_none() && self.pending_effects.is_empty())
    }

    /// Latches the typed fault for an operation whose accepted output exceeded the reliable budget.
    ///
    /// Visible to the sibling modules that own the two producers of a refusal — the mailbox wait that
    /// observes the model's notice and the tool-progress handler that refuses an oversized preview —
    /// and to nothing outside this Thread's own machinery.
    pub(super) fn latch_output_budget_fault(
        &mut self,
        operation_id: &str,
        accepted: u64,
        limit: u64,
    ) {
        let error = ColdStoreError {
            source: Box::new(std::io::Error::other(format!(
                "operation {operation_id} exceeded the reliable output budget: accepted {accepted} bytes of {limit}"
            ))),
        };
        self.latch_local_storage_fault(StorageFaultKind::QueueFull, Arc::new(error));
    }

    /// Latches a typed storage fault a producer reported through its own boundary.
    ///
    /// The producer names the exact category — a capture write that failed, an archive that could not
    /// be made durable — so the owner pauses admission on the same fault generation/recovery gate a
    /// backend report uses without reading the diagnostic text back out of the error. When the
    /// producer still owes a re-save, its [`OutputRetryObligation`] is kept under this generation, so
    /// the pause is only released once that same obligation is retried and its bytes really stored —
    /// a healthy history write never stands in for the failed archive.
    pub(super) fn latch_storage_fault(
        &mut self,
        kind: StorageFaultKind,
        source: Arc<ColdStoreError>,
        obligation: Option<Arc<dyn OutputRetryObligation>>,
    ) {
        self.latch_local_storage_fault(kind, source);
        if let Some(obligation) = obligation {
            // Keyed by stable identity, so a producer that reports the same failure again attaches
            // nothing new instead of pushing a duplicate, and two parallel operations keep their own
            // obligation instead of one overwriting the other. A refresh of the backend store fault
            // never removes an entry: the map is only emptied when each identity is retried to
            // `Stored` or the explicit resume releases the whole generation.
            let identity = obligation.identity();
            // A return path that reports the same failure *after* the retry already stored its bytes
            // must not re-arm an obligation the Thread discharged: the reference would be re-owed
            // forever even though it is already durable.
            if !self.satisfied_output_obligations.contains(&identity) {
                self.output_obligations
                    .entry(identity)
                    .or_insert((self.state.persistence.fault_generation, obligation));
                self.sync_output_obligation_state();
                // The obligation is a new fact that keeps the readiness predicate closed, so republish
                // it the moment it is known instead of only at the next safety point.
                self.publish_snapshot();
            }
        }
    }

    /// Mirrors the live outstanding obligations into the serializable diagnostic, in stable order.
    ///
    /// The owner is the only writer, so the published collection always agrees with the handles it
    /// will retry. It is a live view for the retry surface, never durable Thread state.
    fn sync_output_obligation_state(&mut self) {
        let states: Vec<OutputObligationState> = self
            .output_obligations
            .values()
            .map(|(_, obligation)| OutputObligationState {
                kind: obligation.kind(),
                received_bytes: obligation.received_bytes(),
                location: obligation.location(),
            })
            .collect();
        self.state.persistence.output_obligations = states;
    }

    /// Queues each stored reference until the original terminal delivery has committed.
    fn apply_output_repairs(
        &mut self,
        repairs: Vec<(String, PendingOutputRepair)>,
    ) -> Result<(), ThreadError> {
        for (call_id, repair) in repairs {
            let pending = self.pending_output_repairs.entry(call_id).or_default();
            if !pending.contains(&repair) {
                pending.push(repair);
            }
        }
        if self.flush_pending_output_repairs() {
            self.publish()?;
        }
        Ok(())
    }

    /// Stages supplements for committed terminal deliveries in a separate effect.
    ///
    /// A Program's paired result is its admission receipt. A Process notice may still be pending,
    /// already consumed, or suppressed by a Lua observation. The repair uses the original delivery
    /// for both task kinds.
    pub(super) fn flush_pending_output_repairs(&mut self) -> bool {
        self.stage_output_repairs(&BTreeSet::new())
    }

    fn stage_output_repairs(&mut self, verified_cold: &BTreeSet<String>) -> bool {
        if self.pending_output_repairs.is_empty() {
            return false;
        }
        let pending = std::mem::take(&mut self.pending_output_repairs);
        let mut repairs = self.state.delivery_repairs.to_vec();
        let mut captures = self.state.process_capture_repairs.to_vec();
        let before = (repairs.len(), captures.len());
        for (call_id, pending) in pending {
            if !verified_cold.contains(&call_id) && !self.has_committed_delivery(&call_id) {
                self.pending_output_repairs.insert(call_id, pending);
                continue;
            }
            for PendingOutputRepair { reference, capture } in pending {
                if !repairs
                    .iter()
                    .any(|existing| existing.call_id == call_id && existing.reference == reference)
                {
                    repairs.push(OutputRepair {
                        call_id: call_id.clone(),
                        reference,
                    });
                }
                if let Some(capture) = capture
                    && !captures.contains(&capture)
                {
                    captures.push(capture);
                }
            }
        }
        if (repairs.len(), captures.len()) == before {
            return false;
        }
        self.state.delivery_repairs = repairs.into();
        self.state.process_capture_repairs = captures.into();
        true
    }

    fn has_committed_delivery(&self, call_id: &str) -> bool {
        let matches_call = |delivery: &ToolDelivery| delivery.call_id == call_id;
        // The completed-task cache covers terminal deliveries already handed over to History.
        self.published.deliveries.iter().any(matches_call)
            || self
                .completed_tasks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&super::tool_execution::tool_output_operation(call_id))
                .and_then(|fact| fact.delivery)
                .as_ref()
                .is_some_and(matches_call)
            || recent_effect_fact(&self.effect_window, |effect| {
                effect.deliveries.iter().any(matches_call).then_some(())
            })
            .is_some()
    }

    /// Records a fault this owner latched from its own work rather than from a backend report.
    ///
    /// Such a fault owes an explicit resume and has no backend retry outstanding, so its recovery is
    /// proven by the durability fence instead of a backend verdict.
    fn latch_local_storage_fault(&mut self, kind: StorageFaultKind, error: Arc<ColdStoreError>) {
        self.state.persistence.error = Some(error.to_string());
        self.cold_error = Some(error);
        if self.state.persistence.fault != Some(kind) {
            self.state.persistence.fault_generation =
                self.state.persistence.fault_generation.saturating_add(1);
        }
        self.state.persistence.fault = Some(kind);
        self.local_fault = Some(kind);
        // The truncation owes an explicit resume from the moment it happens, not only from the next
        // time the owner visits a storage safety point: a healthy backend report in between must not
        // let the Thread quietly start more work.
        self.state.persistence.resume_required = true;
        // The fault was just latched, so no recovery can be proven yet.
        self.state.persistence.resume_ready = false;
        self.publish_snapshot();
    }

    pub(super) fn storage_pressure_paused(&self) -> bool {
        self.threshold_paused
            || self.output_backpressure
            || (self.cold.is_some() && !self.pending_effects.is_empty())
    }

    pub(super) fn refresh_storage_pressure(&mut self) {
        let pressure = match &self.cold {
            Some(store) => store.0.pressure(&self.id),
            // Without an attached store every published batch stays unadmitted below, so the same
            // byte budget still gates admission. The accepted facts are never dropped to make room
            // for new work; the Thread reports pressure and pauses further admission instead of
            // letting a transient window grow without bound.
            None => StoragePressure::default(),
        };
        self.apply_durable_receipt(&pressure);
        // A synchronous `admit` rejection is a fact about *these* effects: they were published but
        // the store did not take them, so a healthy pressure report from a background writer must
        // not erase it. Otherwise the Thread would keep executing model work whose facts are not
        // handed over — and a rejected attempt could be silently corrected instead of failing closed.
        // Only when every published effect really was handed over does a healthy report release a
        // latch that only reflected a transient background conflict.
        let handed_over = self.all_history_admitted();
        match &pressure.error {
            Some(error) => {
                self.state.persistence.error = Some(error.to_string());
                self.cold_error = Some(error.clone());
            }
            None if handed_over => {
                // A fault this owner latched itself (an operation whose accepted output exceeded the
                // reliable budget) keeps its diagnostic text until an explicit resume releases it: a
                // healthy backend report must not erase the reason the Thread stopped. Only the hard
                // `cold_error` latch is cleared here, because it is what the resume path inspects.
                if self.local_fault.is_none() {
                    self.state.persistence.error = None;
                }
                self.cold_error = None;
            }
            None => {}
        }
        // The typed fault rides the same report as the text and obeys the same hand-over rule: a
        // synchronous rejection is a fact about *these* effects, so a healthy report from a
        // background writer must not clear it while a published batch is still not admitted. The
        // category is copied as a value; nothing here reads the error text to decide what it is.
        match pressure.fault {
            Some(fault) => {
                self.state.persistence.fault = Some(fault);
                self.state.persistence.fault_generation = pressure.fault_generation;
                // This generation's recovery proof belongs to the backend that named it: only its
                // own verdict for *this* generation may release the latch, so an older verified
                // generation can never stand in for a newer fault.
                self.store_fault_generation = Some(pressure.fault_generation);
            }
            None if handed_over => {
                // A fault this owner latched itself (an operation whose accepted output exceeded the
                // reliable budget) is a fact about this Thread's own work: the backend reporting no
                // fault of its own must not clear it before an explicit resume releases it.
                match self.local_fault {
                    Some(fault) => self.state.persistence.fault = Some(fault),
                    None => {
                        self.state.persistence.fault = None;
                        self.state.persistence.fault_generation = pressure.fault_generation;
                    }
                }
            }
            None => {}
        }
        // The backend's own recovery receipt, folded as the typed value it is: the comparison that
        // matters happens in the one readiness predicate below, never in a subscriber.
        self.verified_recovery_generation = pressure.recovered_generation;
        self.latch_recovery_fence();
        let unadmitted = self.pending_effects.iter().fold(0_u64, |total, pending| {
            total.saturating_add(pending.retained_bytes().unwrap_or(u64::MAX))
        });
        let thread = pressure.thread_bytes.saturating_add(unadmitted);
        let total = pressure.store_bytes.saturating_add(unadmitted);
        let state = &mut self.state.persistence;
        state.pending_thread_bytes = thread;
        state.pending_store_bytes = total;
        self.threshold_paused = pause_admission(thread, total, self.threshold_paused);
        // Backpressure over an operation the reliable budget cannot fund yet pauses new admission
        // without pretending the Thread's resident bytes crossed a threshold of their own.
        state.pressure_warning =
            thread >= MAX_HISTORY_THREAD_BYTES / 2 || total >= MAX_HISTORY_PROCESS_BYTES / 2;
        self.state.persistence.pressure_paused = self.storage_pressure_paused();
        self.refresh_resume_ready(handed_over);
    }

    /// Republishes whether an explicit continue of the current fault is provably safe right now.
    ///
    /// It is the same predicate [`Self::resume_storage`] applies, so a caller that only sees the
    /// authoritative snapshot learns the moment the continue really would be accepted instead of
    /// having to guess from "no error" or "queue empty". A change is published immediately: a
    /// recovered save can become resumable while the Thread is parked at the safety point, with no
    /// other fact moving.
    fn refresh_resume_ready(&mut self, handed_over: bool) {
        let ready = self.storage_recovery_ready(handed_over);
        if ready != self.state.persistence.resume_ready {
            self.state.persistence.resume_ready = ready;
            self.publish_snapshot();
        }
    }

    /// Whether an explicit continue would be accepted right now, from this owner's own typed facts.
    ///
    /// This is the one readiness predicate: [`Self::resume_storage`] applies it before releasing the
    /// latch and [`Self::refresh_resume_ready`] publishes exactly the same answer, so the entry a
    /// caller is offered can never disagree with the command behind it. It requires the latch itself,
    /// no hard error from the backend, every published fact handed over, no byte threshold holding
    /// admission back, the durability fence fixed for *this* generation to be durable, and — when the
    /// backend named the generation — that backend's own verdict for that same generation.
    fn storage_recovery_ready(&self, handed_over: bool) -> bool {
        self.state.persistence.resume_required
            && self.backend_verified_recovery()
            && self.cold_error.is_none()
            && handed_over
            && self.output_obligations.is_empty()
            && self.pending_output_repairs.is_empty()
            && !self.threshold_paused
            && self.state.persistence.durable_sequence >= self.recovery_target()
    }

    /// Whether the backend that named the current fault generation has verified its recovery.
    ///
    /// A generation the backend reported needs the backend's own verdict for that generation. A
    /// generation this owner latched by itself — its own reliable-output truncation, or a backend
    /// error that names no generation — has no backend retry outstanding, so the fixed durability
    /// fence is its proof and this is trivially true.
    fn backend_verified_recovery(&self) -> bool {
        let generation = self.state.persistence.fault_generation;
        match self.store_fault_generation {
            Some(reported) if reported == generation => {
                self.verified_recovery_generation == Some(generation)
            }
            _ => true,
        }
    }

    /// Durability watermark the current generation's recovery must reach.
    ///
    /// The fence captured when the fault was first observed is used while that generation is owed; a
    /// generation with no captured target falls back to the newest published facts, which is the
    /// conservative target rather than an unbounded wait.
    fn recovery_target(&self) -> u64 {
        match self.fault_fence {
            Some((latched, fence)) if latched == self.state.persistence.fault_generation => fence,
            _ => self.recovery_fence(),
        }
    }

    /// Folds one durable receipt into the saved watermark and releases the covered live batches.
    ///
    /// The store reports the newest effect it already holds durably, so replacing the explicit
    /// `flush` round trip with this receipt is what keeps a normally saving Thread from retaining
    /// every un-released batch: the window is bounded by the facts that are still unsaved instead of
    /// growing for the whole session. The release happens here, at a storage safety point the owner
    /// already visits while servicing its mailbox, so it neither blocks on the owner command queue
    /// nor serializes an effect under a lock.
    fn apply_durable_receipt(&mut self, pressure: &StoragePressure) {
        // The store can only be durable through effects this owner already handed over.
        let receipt = pressure
            .durable_sequence
            .min(self.state.persistence.admitted_sequence);
        if receipt > self.state.persistence.durable_sequence {
            self.state.persistence.durable_sequence = receipt;
            self.effect_window.acknowledge_durable_through(receipt);
        }
    }

    /// Fixes the durability target a latched storage fault must be recovered to.
    ///
    /// A hard fault owes an explicit resume, and that resume has to verify a *durable* fact — not a
    /// batch the store merely accepted and not the mere absence of a reported error: a save that
    /// failed and then stopped reporting an error would otherwise look recovered while nothing was
    /// written. The target is captured once per fault generation from the facts this owner really
    /// published: every handed-over commit plus the oldest batch the store has not taken over. It
    /// never moves while that generation is owed, so the caller's "the fence is durable now" is
    /// verified against the same fence the caller was shown.
    ///
    /// A fault that heals before any resume is owed leaves nothing behind, so a later, unrelated
    /// fault gets its own target instead of inheriting a stale one.
    fn latch_recovery_fence(&mut self) {
        let generation = self.state.persistence.fault_generation;
        let faulted = self.cold_error.is_some() || self.state.persistence.fault.is_some();
        if faulted {
            match self.fault_fence {
                // The same generation is still owed its original target.
                Some((latched, _)) if latched == generation => {}
                // A new fault generation fixes a new target; an inherited fence would let a resume
                // released for the older, lower target stand in for the newer one.
                _ => {
                    let fence = self.recovery_fence();
                    self.fault_fence = Some((generation, fence));
                }
            }
            return;
        }
        if !self.state.persistence.resume_required {
            self.fault_fence = None;
        }
    }

    /// Durability watermark the currently reported storage facts must reach: every commit already
    /// handed over, plus the oldest batch the store has not taken over yet.
    ///
    /// An accepted-but-not-durable batch and a batch the store rejected both sit above this
    /// watermark, so "durable at least this" is exactly "the recovery really landed on disk".
    fn recovery_fence(&self) -> u64 {
        let pending = self
            .pending_effects
            .front()
            .map(|pending| pending.effect.sequence)
            .unwrap_or(0);
        self.state.persistence.admitted_sequence.max(pending)
    }

    pub(super) fn admit_cold(&mut self) {
        if self.interrupt.is_deleting() {
            return;
        }
        let Some(store) = self.cold.clone() else {
            return;
        };
        self.state.persistence.attached = true;
        while let Some(pending) = self.pending_effects.front() {
            // Pressure notifications and mailbox paths share this admission boundary. A
            // deletion seal may arrive between batches; never re-offer the remaining content.
            if self.interrupt.is_deleting() {
                return;
            }
            let sequence = pending.effect.sequence;
            let accepted = store.0.admit_history(&self.id, pending.clone());
            match accepted {
                Ok(()) => {
                    if let Some(budget) = pending
                        .output_claim
                        .as_ref()
                        .and_then(|id| self.operation_budgets.get(id))
                        && let Some(bytes) = pending.encoded_effect_bytes()
                    {
                        budget.handoff_member(bytes);
                    }
                    self.state.persistence.admitted_sequence = sequence;
                    self.pending_effects.pop_front();
                }
                Err(error) => {
                    if !error.source.is::<StorageAdmissionBackpressure>() {
                        self.state.persistence.error = Some(error.to_string());
                        self.cold_error = Some(Arc::new(error));
                    }
                    return;
                }
            }
        }
        self.state.persistence.error = None;
        self.cold_error = None;
        // The queue really drained, so every operation whose release was held back until its fact
        // was handed over can give its transient ceiling back now. This is the same boundary the
        // facts completed at, so the accepted bytes are re-charged by the admitted batch instead of
        // staying on the reservation or leaving a gap in between.
        if !self.deferred_output_releases.is_empty() {
            for operation_id in std::mem::take(&mut self.deferred_output_releases) {
                self.finish_operation_output(&operation_id);
            }
        }
        // Every commit is a memory-safe boundary: fold the receipt the store reports for the batch
        // it just took, so a running Turn releases what it already saved instead of holding the
        // whole session's effects until the next explicit `flush`.
        let pressure = store.0.pressure(&self.id);
        self.apply_durable_receipt(&pressure);
        self.release_retired_task_metadata();
    }

    pub(super) fn check_flush_health(&mut self) -> Result<FlushHealth, ThreadError> {
        if self.interrupt.is_deleting() {
            return Ok(FlushHealth::DeletionSealed);
        }
        self.admit_cold();
        if let Some(error) = &self.cold_error {
            self.publish_snapshot();
            return Err(ThreadError::Storage(error.clone()));
        }
        self.refresh_storage_pressure();
        if let Some(error) = &self.cold_error {
            self.publish_snapshot();
            return Err(ThreadError::Storage(error.clone()));
        }
        if self.cold.is_some() && !self.pending_effects.is_empty() {
            self.publish_snapshot();
            return Err(ThreadError::Storage(Arc::new(ColdStoreError {
                source: Box::new(StorageAdmissionBackpressure(
                    "published effects are still awaiting storage admission".to_owned(),
                )),
            })));
        }
        Ok(FlushHealth::Ready)
    }
}
