//! Bounded admission, backpressure and producer cancellation for one run.
use super::types::{
    ArtifactReport, CaptureError, CoverageReason, CoverageReasonCode, CoverageStatus,
    ExecutionLifecycleExportV4, MAX_QUEUED_BATCHES, MAX_QUEUED_METADATA_BYTES, SettlementReport,
    TraceSummaryV4,
};
use anyhow::Result;
use pl_studio_protocol::history::HistoryCut;
use pl_studio_protocol::run_capture::{RunHistoryWindow, RunLedgerSource, RunSettlement};
use std::collections::{BTreeMap, VecDeque};
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// Commands queued onto the single background writer task.
pub enum ExportCommand {
    AgentRegistered {
        agent_id: String,
        thread_id: String,
        parent_agent_id: Option<String>,
        parent_thread_id: Option<String>,
        role: Option<String>,
        workspace_id: String,
        spawn_tool_call_id: Option<String>,
        initial_effect_seq: u64,
        initial_history_cut: HistoryCut,
        initial_history_seq: u64,
    },
    SkillsDiscovered {
        thread_id: String,
        report: pl_tool::skill::SkillDiscoveryReport,
    },
    LiveHandoff(Box<LiveHandoff>),
    Finalize {
        settlement: RunSettlement,
        calls: Arc<dyn RunLedgerSource>,
        reply: tokio::sync::oneshot::Sender<FinalizeWriterOutcome>,
    },
}

pub(crate) struct LiveHandoff {
    pub(super) thread_id: String,
    pub(super) effect_seq: u64,
    pub(super) lifecycle: Vec<ExecutionLifecycleExportV4>,
    pub(super) fingerprint: [u8; 32],
    pub(super) history: Arc<dyn RunHistoryWindow>,
    pub(super) current_owner_id: String,
    pub(super) current_revision: u64,
}

pub struct FinalizeWriterOutcome {
    pub trace_complete: bool,
    pub usage_complete: bool,
    pub cost_complete: bool,
    pub trace: TraceSummaryV4,
    pub usage: Option<super::types::UsageExportV4>,
    pub settlement: SettlementReport,
    pub artifacts: ArtifactReport,
}

pub(super) const EVENTS_REL_PATH: &str = "events.jsonl";

impl FinalizeWriterOutcome {
    pub(super) fn unsealed(
        settlement: SettlementReport,
        mut artifacts: ArtifactReport,
        progress: BatchProgress,
        failure: Option<CaptureError>,
        reason: String,
    ) -> Self {
        if settlement.status != CoverageStatus::NotApplicable {
            artifacts.status = CoverageStatus::Partial;
            artifacts.coverage_reasons.push(CoverageReason {
                code: CoverageReasonCode::TraceSeal,
                thread_id: None,
            });
        }
        if failure.is_some() || artifacts.status != CoverageStatus::NotApplicable {
            progress.report_unwritten(&mut artifacts);
        }
        if let Some(error) = failure {
            artifacts.capture_error = Some(error);
            progress.describe_unwritten(&mut artifacts);
        }
        Self {
            trace_complete: false,
            usage_complete: false,
            cost_complete: false,
            trace: TraceSummaryV4 {
                events_path: EVENTS_REL_PATH.to_owned(),
                events_sha256: None,
                event_count: 0,
                last_event_seq: None,
                sealed: false,
                reason: Some(reason),
            },
            usage: None,
            settlement,
            artifacts,
        }
    }
}

struct QueuedItem {
    cmd: ExportCommand,
    metadata_bytes: usize,
}

#[derive(Default)]
struct QueueState {
    queue: VecDeque<QueuedItem>,
    // The only lifecycle identity ledger. Insert under the same lock as the command,
    // never for a producer that is still waiting for capacity.
    admitted_effects: BTreeMap<String, BTreeMap<u64, [u8; 32]>>,
    queued_batches: usize,
    queued_bytes: usize,
    seal_reason: Option<CaptureError>,
    fatal_error: Option<CaptureError>,
    finalize_enqueued: bool,
    progress: BatchProgress,
    writer_stop_requested: bool,
    writer_exited: bool,
}

impl QueueState {
    fn check_replay(
        &self,
        thread_id: &str,
        sequence: u64,
        fingerprint: [u8; 32],
    ) -> Result<bool, CaptureError> {
        let Some(previous) = self
            .admitted_effects
            .get(thread_id)
            .and_then(|effects| effects.get(&sequence))
        else {
            return Ok(false);
        };
        if *previous == fingerprint {
            return Ok(true);
        }
        Err(CaptureError::new(
            "effectRedeliveryConflict",
            format!(
                "conflicting lifecycle redelivery for thread {thread_id} at effect_seq {sequence}"
            ),
        ))
    }
}

/// Disposition of ordered data batches. This does not prove durability; a
/// separate event-file flush/sync does that.
#[derive(Clone, Debug, Default)]
pub(super) struct BatchProgress {
    accepted_through: u64,
    settled_through: u64,
    failed: Vec<RangeInclusive<u64>>,
}

impl BatchProgress {
    fn outstanding(&self) -> Option<RangeInclusive<u64>> {
        (self.settled_through < self.accepted_through)
            .then(|| self.settled_through + 1..=self.accepted_through)
    }

    pub(super) fn report_unwritten(&self, artifact: &mut ArtifactReport) {
        if !self.failed.is_empty() || self.outstanding().is_some() {
            artifact.coverage_reasons.push(CoverageReason {
                code: CoverageReasonCode::AcceptedEvents,
                thread_id: None,
            });
        }
    }

    pub(super) fn describe_unwritten(&self, artifact: &mut ArtifactReport) {
        if let Some(error) = &mut artifact.capture_error {
            let ranges = self
                .failed
                .iter()
                .cloned()
                .chain(self.outstanding())
                .map(|range| format!("{}..={}", range.start(), range.end()))
                .collect::<Vec<_>>();
            if !ranges.is_empty() {
                error.message.push_str(&format!(
                    "; accepted batches not fully written: {}",
                    ranges.join(", ")
                ));
            }
        }
    }

    fn settle_one(&mut self, written: bool) {
        self.settled_through += 1;
        debug_assert!(self.settled_through <= self.accepted_through);
        if !written {
            let sequence = self.settled_through;
            match self.failed.last_mut() {
                Some(last) if last.end().checked_add(1) == Some(sequence) => {
                    *last = *last.start()..=sequence;
                }
                _ => self.failed.push(sequence..=sequence),
            }
        }
    }
}

pub struct BoundedExportQueue {
    state: Mutex<QueueState>,
    slot_notify: Notify,
    work_notify: Notify,
    run_cancel: CancellationToken,
}

impl BoundedExportQueue {
    pub fn new(run_cancel: CancellationToken) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(QueueState::default()),
            slot_notify: Notify::new(),
            work_notify: Notify::new(),
            run_cancel,
        })
    }

    pub(super) fn already_admitted(
        &self,
        thread_id: &str,
        sequence: u64,
        fingerprint: [u8; 32],
    ) -> bool {
        let replay = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .check_replay(thread_id, sequence, fingerprint);
        match replay {
            Ok(seen) => seen,
            Err(conflict) => {
                self.fail_source(conflict);
                true
            }
        }
    }

    /// Returns true only for a newly accepted command.
    pub async fn admit(
        &self,
        cmd: ExportCommand,
        metadata_bytes: usize,
    ) -> Result<bool, Box<CaptureError>> {
        loop {
            let notified = {
                let mut guard = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(fatal) = &guard.fatal_error {
                    return Err(Box::new(fatal.clone()));
                }
                if let Some(reason) = &guard.seal_reason {
                    return Err(Box::new(reason.clone()));
                }
                if let ExportCommand::LiveHandoff(live) = &cmd {
                    match guard.check_replay(&live.thread_id, live.effect_seq, live.fingerprint) {
                        Ok(true) => return Ok(false),
                        Ok(false) => {}
                        Err(conflict) => {
                            guard.fatal_error = Some(conflict.clone());
                            drop(guard);
                            self.notify_fault();
                            return Err(Box::new(conflict));
                        }
                    }
                }
                if metadata_bytes > MAX_QUEUED_METADATA_BYTES {
                    let err = CaptureError::new(
                        "exportBatchTooLarge",
                        format!(
                            "export metadata batch ({metadata_bytes} bytes) exceeds 16 MiB admission bound"
                        ),
                    );
                    guard.fatal_error = Some(err.clone());
                    drop(guard);
                    self.notify_fault();
                    return Err(Box::new(err));
                }
                if guard.queued_batches < MAX_QUEUED_BATCHES
                    && guard.queued_bytes.saturating_add(metadata_bytes)
                        <= MAX_QUEUED_METADATA_BYTES
                {
                    if let ExportCommand::LiveHandoff(live) = &cmd {
                        let effects = match guard.admitted_effects.get_mut(&live.thread_id) {
                            Some(effects) => effects,
                            None => guard
                                .admitted_effects
                                .entry(live.thread_id.clone())
                                .or_default(),
                        };
                        effects.insert(live.effect_seq, live.fingerprint);
                    }
                    guard.queued_batches += 1;
                    guard.queued_bytes += metadata_bytes;
                    guard.progress.accepted_through += 1;
                    guard.queue.push_back(QueuedItem {
                        cmd,
                        metadata_bytes,
                    });
                    drop(guard);
                    self.work_notify.notify_one();
                    return Ok(true);
                }
                self.slot_notify.notified()
            };
            notified.await;
        }
    }

    /// Seals data admission and queues the single control command behind every
    /// accepted batch, even when the producer deadline already sealed admission.
    pub fn enqueue_finalize(
        &self,
        settlement: RunSettlement,
        calls: Arc<dyn RunLedgerSource>,
    ) -> Result<tokio::sync::oneshot::Receiver<FinalizeWriterOutcome>, Box<CaptureError>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.writer_exited {
                return Err(Box::new(guard.fatal_error.clone().unwrap_or(
                    CaptureError::new(
                        "exportWriterStopped",
                        "exporter writer task exited before finalization",
                    ),
                )));
            }
            if guard.finalize_enqueued {
                return Err(Box::new(CaptureError::new(
                    "exportFinalizeAlreadyEnqueued",
                    "exporter finalization was already enqueued",
                )));
            }
            guard.seal_reason.get_or_insert_with(admission_closed);
            guard.finalize_enqueued = true;
            guard.queue.push_back(QueuedItem {
                cmd: ExportCommand::Finalize {
                    settlement,
                    calls,
                    reply: tx,
                },
                metadata_bytes: 0,
            });
        }
        self.slot_notify.notify_waiters();
        self.work_notify.notify_one();
        Ok(rx)
    }

    pub fn close_admission(&self, reason: CaptureError) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.seal_reason.get_or_insert(reason);
        drop(guard);
        self.slot_notify.notify_waiters();
    }

    pub fn fail_permanently(&self, err: CaptureError) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.fatal_error.is_none() {
            guard.fatal_error = Some(err);
        }
        drop(guard);
        self.notify_fault();
    }

    /// A producer-side validation only faults an open gate. Work not
    /// admitted at the seal cannot turn a normal close into a writer fault.
    pub fn fail_source(&self, err: CaptureError) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.seal_reason.is_none() && guard.fatal_error.is_none() {
            guard.fatal_error = Some(err);
            drop(guard);
            self.notify_fault();
        }
    }

    fn notify_fault(&self) {
        self.slot_notify.notify_waiters();
        self.run_cancel.cancel();
    }

    pub(super) fn settle_batch(&self, written: bool) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .settle_one(written);
    }

    pub(super) fn batch_progress(&self) -> BatchProgress {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .clone()
    }

    pub fn fatal_error(&self) -> Option<CaptureError> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fatal_error
            .clone()
    }

    pub(super) async fn pop(&self) -> Option<ExportCommand> {
        loop {
            let notified = {
                let mut guard = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(item) = guard.queue.pop_front() {
                    if !matches!(&item.cmd, ExportCommand::Finalize { .. }) {
                        guard.queued_batches -= 1;
                        guard.queued_bytes -= item.metadata_bytes;
                    }
                    drop(guard);
                    self.slot_notify.notify_waiters();
                    return Some(item.cmd);
                }
                if guard.writer_exited {
                    return None;
                }
                self.work_notify.notified()
            };
            notified.await;
        }
    }

    pub(super) fn request_writer_stop(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .writer_stop_requested = true;
    }

    pub(super) fn mark_writer_exited(&self, completed: bool) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.writer_exited = true;
        guard.seal_reason.get_or_insert_with(admission_closed);
        let unexpected = !completed && !guard.writer_stop_requested;
        if unexpected {
            guard.fatal_error.get_or_insert_with(|| {
                CaptureError::new(
                    "exportWriterStopped",
                    "export writer stopped before finalization",
                )
            });
        }
        let pending = std::mem::take(&mut guard.queue);
        let admitted = std::mem::take(&mut guard.admitted_effects);
        guard.queued_batches = 0;
        guard.queued_bytes = 0;
        drop(guard);
        drop(pending);
        drop(admitted);
        if unexpected {
            self.notify_fault();
        } else {
            self.slot_notify.notify_waiters();
        }
    }
}

fn admission_closed() -> CaptureError {
    CaptureError::new(
        "exportAdmissionClosed",
        "run exporter admission gate is closed",
    )
}
