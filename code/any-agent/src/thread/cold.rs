//! Unidirectional persistence handoff and lock-free hard-fault signaling for Thread execution.
use super::*;
use futures::future::BoxFuture;
use std::{fmt, sync::Arc};

mod process_capture;
pub use process_capture::{ProcessCaptureHandoff, ProcessCaptureRepair, ProcessCaptureStream};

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
    results: Vec<ArchiveRetryResult>,
    reply: oneshot::Sender<OutputRetryReply>,
    finished: CancellationToken,
}

/// Storage-boundary error retains its typed source; it never rolls back a Thread commit.
#[derive(Debug, thiserror::Error)]
#[error("cold store failed: {source}")]
pub struct ColdStoreError {
    #[source]
    pub source: Box<dyn std::error::Error + Send + Sync>,
}

/// Typed reliable-output storage failure a producer reports through its own boundary.
#[derive(Debug, Clone, thiserror::Error)]
#[error("reliable output could not be stored: {source}")]
pub struct OutputStorageFault {
    /// Typed category of the failed storage fact, chosen by the producer that observed it.
    pub kind: StorageFaultKind,
    #[source]
    pub source: Arc<ColdStoreError>,
    /// Accepted bytes that still have to be stored, with the handle that re-saves them.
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
    pub fn with_obligation(mut self, obligation: Arc<dyn OutputRetryObligation>) -> Self {
        self.obligation = Some(obligation);
        self
    }
}

/// Durable resource supplement for an already-committed terminal tool delivery.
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
pub trait OutputRetryObligation: fmt::Debug + Send + Sync + 'static {
    /// Stable identity of *this* accepted output, shared by every report of the same obligation.
    fn identity(&self) -> String;
    /// Re-saves the accepted bytes and reports whether they are now durably stored.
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputObligationState {
    pub kind: StorageFaultKind,
    pub received_bytes: u64,
    pub location: String,
}

/// Typed hard storage fault categories a backend can signal to the Thread owner.
///
/// Only non-recoverable disk/storage write errors enter this enum; normal queuing or slow writes
/// never pause the Agent Loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StorageFaultKind {
    /// A history/calls/checkpoint write failed on disk.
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

/// Local in-memory output ceiling for a single model or tool invocation (16 MiB).
pub const MAX_OPERATION_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

/// Terminal task identity and its immutable original delivery, when available.
#[derive(Debug, Clone)]
pub struct DurableToolTask {
    pub task: super::task::TaskRecord,
    pub delivery: Option<ToolDelivery>,
}

impl ThreadEffectBatch {
    /// Acknowledges physical output handoff for terminal Process facts in this original batch.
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

/// Persistence progress is observable separately from authoritative runtime facts.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistenceState {
    pub attached: bool,
    pub admitted_sequence: u64,
    pub durable_sequence: u64,
    pub error: Option<String>,
    /// Typed hard storage fault reported by the backend or an archive producer.
    #[serde(skip)]
    pub fault: Option<StorageFaultKind>,
    /// Generation of the reported fault, used by manual recovery to name what it retries.
    #[serde(skip)]
    pub fault_generation: u64,
    /// Whether new model/tool admission is held at a storage safety point until an explicit resume.
    #[serde(skip)]
    pub resume_required: bool,
    /// Whether an explicit resume of the current fault would be accepted right now.
    #[serde(skip)]
    pub resume_ready: bool,
    /// Producer output that still has to be stored before this Thread can continue, if any.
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

    pub(super) fn storage_admission_ready(&mut self) -> bool {
        self.admit_cold();
        self.sync_storage_signal();
        if self.cold_error.is_some() {
            self.state.persistence.resume_required = true;
        }
        let healthy = (self.cold.is_none() || self.pending_effects.is_empty())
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

    pub(super) fn storage_fault_error(&self) -> ThreadError {
        if let Some(error) = &self.cold_error {
            return ThreadError::Storage(error.clone());
        }
        let message = self
            .state
            .persistence
            .error
            .clone()
            .unwrap_or_else(|| "storage recovery resume is required".to_owned());
        ThreadError::Storage(Arc::new(ColdStoreError {
            source: Box::new(std::io::Error::other(message)),
        }))
    }

    /// Continues new model/tool admission after a hard storage fault was recovered.
    pub(super) fn resume_storage(&mut self, generation: u64) -> Result<(), ThreadError> {
        if !self.state.persistence.resume_required {
            return Ok(());
        }
        if generation != self.state.persistence.fault_generation {
            return Err(ThreadError::StaleStorageRecovery {
                requested: generation,
                recorded: self.state.persistence.fault_generation,
            });
        }
        self.admit_cold();
        self.sync_storage_signal();
        if let Some(error) = &self.cold_error {
            return Err(ThreadError::Storage(error.clone()));
        }
        if !self.all_history_admitted() {
            return Err(ThreadError::StorageRecoveryUnverified {
                generation: self.state.persistence.fault_generation,
            });
        }
        if !self.backend_verified_recovery() {
            return Err(ThreadError::StorageRecoveryUnverified {
                generation: self.state.persistence.fault_generation,
            });
        }
        if !self.output_obligations.is_empty() {
            return Err(ThreadError::StorageRecoveryUnverified {
                generation: self.state.persistence.fault_generation,
            });
        }
        if !self.pending_output_repairs.is_empty() {
            return Err(ThreadError::StorageRecoveryUnverified {
                generation: self.state.persistence.fault_generation,
            });
        }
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
        self.repair_deliveries.clear();
        self.pending_output_repairs.clear();
        self.state.persistence.output_obligations.clear();
        self.state.persistence.resume_required = false;
        self.state.persistence.resume_ready = false;
        self.state.persistence.execution_phase = StorageExecutionPhase::Running;
        if let Some(turn_id) = self
            .state
            .execution
            .as_ref()
            .and_then(|execution| execution.turn_id.clone())
        {
            self.enter_running_execution(&turn_id);
        }
        self.publish_snapshot();
        Ok(())
    }

    /// Retries the current fault's archives and verifies the terminal targets of pending repairs.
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
                results,
                reply,
                finished,
            })
        }));
    }

    pub(super) fn finish_output_retry(&mut self, completion: OutputRetryCompletion) {
        let OutputRetryCompletion {
            results,
            reply,
            finished,
        } = completion;
        let result = self.accept_retried_archives(results);
        self.admit_cold();
        self.sync_storage_signal();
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

    /// Creates a pure local in-memory output ceiling for one model invocation.
    pub(super) fn register_model_output(
        &mut self,
        operation_id: &str,
    ) -> Arc<crate::model::OutputBudget> {
        let budget = Arc::new(crate::model::OutputBudget::for_model(
            operation_id,
            MAX_OPERATION_OUTPUT_BYTES,
        ));
        self.operation_budgets
            .insert(operation_id.to_owned(), budget.clone());
        budget
    }

    pub(super) fn finish_operation_output(&mut self, operation_id: &str) {
        self.operation_budgets.remove(operation_id);
    }

    pub(super) fn settle_operation_output(&mut self, operation_id: &str) {
        self.finish_operation_output(operation_id);
    }

    /// Latches a typed hard storage fault a producer reported through its own boundary.
    pub(super) fn latch_storage_fault(
        &mut self,
        kind: StorageFaultKind,
        source: Arc<ColdStoreError>,
        obligation: Option<Arc<dyn OutputRetryObligation>>,
    ) {
        self.latch_local_storage_fault(kind, source);
        if let Some(obligation) = obligation {
            let identity = obligation.identity();
            if !self.satisfied_output_obligations.contains(&identity) {
                self.output_obligations
                    .entry(identity)
                    .or_insert((self.state.persistence.fault_generation, obligation));
                self.sync_output_obligation_state();
                self.publish_snapshot();
            }
        }
    }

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

    pub(super) fn flush_pending_output_repairs(&mut self) -> bool {
        if self.pending_output_repairs.is_empty() {
            return false;
        }
        let pending = std::mem::take(&mut self.pending_output_repairs);
        let mut repairs = self.state.delivery_repairs.to_vec();
        let mut captures = self.state.process_capture_repairs.to_vec();
        let before = (repairs.len(), captures.len());
        for (call_id, pending) in pending {
            if !self.repair_deliveries.contains(&call_id) && !self.has_committed_delivery(&call_id)
            {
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

    fn latch_local_storage_fault(&mut self, kind: StorageFaultKind, error: Arc<ColdStoreError>) {
        self.state.persistence.error = Some(error.to_string());
        self.cold_error = Some(error);
        if self.state.persistence.fault != Some(kind) {
            self.state.persistence.fault_generation =
                self.state.persistence.fault_generation.saturating_add(1);
        }
        self.state.persistence.fault = Some(kind);
        self.local_fault = Some(kind);
        self.state.persistence.resume_required = true;
        self.state.persistence.resume_ready = false;
        self.publish_snapshot();
    }

    /// Reads the latest lock-free signal from persistence and folds durable watermarks & faults.
    pub(super) fn sync_storage_signal(&mut self) {
        let signal = match &self.cold {
            Some(link) => link.current_signal(),
            None => history_sink::StorageSignal::default(),
        };
        self.apply_durable_receipt(signal.durable_sequence);
        let handed_over = self.all_history_admitted();
        match &signal.fault {
            Some(report) => {
                self.state.persistence.error = Some(report.error.to_string());
                self.cold_error = Some(report.error.clone());
                self.state.persistence.fault = Some(report.kind);
                self.state.persistence.fault_generation = report.generation;
                self.store_fault_generation = Some(report.generation);
                self.state.persistence.resume_required = true;
            }
            None if handed_over => {
                match self.local_fault {
                    Some(fault) => {
                        self.state.persistence.fault = Some(fault);
                    }
                    None => {
                        self.state.persistence.error = None;
                        self.state.persistence.fault = None;
                    }
                }
                self.cold_error = None;
            }
            None => {}
        }
        self.verified_recovery_generation = signal.recovered_generation;
        self.latch_recovery_fence();
        if self.cold_error.is_none() && !self.state.persistence.resume_required {
            self.state.persistence.execution_phase = StorageExecutionPhase::Running;
        }
        self.refresh_resume_ready(handed_over);
    }

    fn refresh_resume_ready(&mut self, handed_over: bool) {
        let ready = self.storage_recovery_ready(handed_over);
        if ready != self.state.persistence.resume_ready {
            self.state.persistence.resume_ready = ready;
            self.publish_snapshot();
        }
    }

    fn storage_recovery_ready(&self, handed_over: bool) -> bool {
        self.state.persistence.resume_required
            && self.backend_verified_recovery()
            && self.cold_error.is_none()
            && handed_over
            && self.output_obligations.is_empty()
            && self.pending_output_repairs.is_empty()
            && self.state.persistence.durable_sequence >= self.recovery_target()
    }

    fn backend_verified_recovery(&self) -> bool {
        let generation = self.state.persistence.fault_generation;
        match self.store_fault_generation {
            Some(reported) if reported == generation => {
                self.verified_recovery_generation == Some(generation)
            }
            _ => true,
        }
    }

    fn recovery_target(&self) -> u64 {
        match self.fault_fence {
            Some((latched, fence)) if latched == self.state.persistence.fault_generation => fence,
            _ => self.recovery_fence(),
        }
    }

    fn apply_durable_receipt(&mut self, durable_sequence: u64) {
        let receipt = durable_sequence.min(self.state.persistence.admitted_sequence);
        if receipt > self.state.persistence.durable_sequence {
            self.state.persistence.durable_sequence = receipt;
            self.effect_window.acknowledge_durable_through(receipt);
        }
    }

    fn latch_recovery_fence(&mut self) {
        let generation = self.state.persistence.fault_generation;
        let faulted = self.cold_error.is_some() || self.state.persistence.fault.is_some();
        if faulted {
            match self.fault_fence {
                Some((latched, _)) if latched == generation => {}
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

    fn recovery_fence(&self) -> u64 {
        let pending = self
            .pending_effects
            .front()
            .map(|pending| pending.effect.sequence)
            .unwrap_or(0);
        self.state.persistence.admitted_sequence.max(pending)
    }

    /// Unidirectionally sends queued commits into the lock-free persistence channel.
    ///
    /// Never blocks on persistence locks or backpressure. Fails only if the persistence receiver
    /// has permanently closed (`WriterUnavailable`).
    pub(super) fn admit_cold(&mut self) {
        if self.interrupt.is_deleting() {
            return;
        }
        let Some(link) = self.cold.clone() else {
            return;
        };
        self.state.persistence.attached = true;
        while let Some(pending) = self.pending_effects.front() {
            if self.interrupt.is_deleting() {
                return;
            }
            let sequence = pending.effect.sequence;
            if link.commits.send(pending.clone()).is_err() {
                let error = Arc::new(ColdStoreError {
                    source: Box::new(std::io::Error::other(
                        "persistence commit channel closed; writer unavailable",
                    )),
                });
                self.latch_local_storage_fault(StorageFaultKind::WriterUnavailable, error);
                return;
            }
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
        let signal = link.current_signal();
        self.apply_durable_receipt(signal.durable_sequence);
    }

    pub(super) fn check_flush_health(&mut self) -> Result<FlushHealth, ThreadError> {
        if self.interrupt.is_deleting() {
            return Ok(FlushHealth::DeletionSealed);
        }
        self.admit_cold();
        self.sync_storage_signal();
        if let Some(error) = &self.cold_error {
            self.publish_snapshot();
            return Err(ThreadError::Storage(error.clone()));
        }
        Ok(FlushHealth::Ready)
    }
}
