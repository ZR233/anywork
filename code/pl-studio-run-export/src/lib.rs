//! Versioned run export coordinator for `anywk exec --output-dir`.
//!
//! Coordinates startup manifest (`run.json`), real-time streaming of completed records and raw
//! content blobs (`events.jsonl` + `contents/<sha256>.bin`), and atomic `result.json` / `runSealed` closure after persistence flush.

mod blob_sink;
mod fs_gate;
mod manifest;
mod queue;
mod reader;
mod types;
mod usage;
mod worker;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use any_agent::thread::{UsageSummary, current::RuntimeEpoch};
use anyhow::Result;
use pl_tool::skill::FrozenSkillCatalog;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub use manifest::{
    prepare_output_dir, sha256_hex, validate_output_dir_preflight, write_result_atomic,
    write_run_manifest,
};
use queue::{BoundedExportQueue, ExportCommand, FinalizeWriterOutcome};
pub use types::{
    ArtifactReport, BuildInfoV4, CaptureError, ChatItemHeaderExportV4, CompletionCursorV4,
    ConfigInputEntryV4, CoverageReason, CoverageReasonCode, CoverageStatus, EventBodyV4,
    EventSourceV4, EventV4, ExecutionErrorStage, ExecutionErrorV5, ExecutionLifecycleExportV4,
    ExecutionOutcome, ExportSchemaV4, ExportedBlobV4, ExportedContentV4,
    ExportedHistoryEventHeaderV4, ManifestConfiguration, MemberSettlement, MemberSettlementStatus,
    MissingObligation, ModelUsageExportV4, PersistenceReceiptStatus, RESULT_SCHEMA_VERSION,
    RequiredPersistence, ResultV5, RunExportOptions, RunExportReport, RunInvocationV4,
    RunManifestV4, SealedMemberCutV4, SettlementReport, SkillSearchManifestV4, ThreadUsageExportV4,
    TimingReportV4, TraceSummaryV4, UsageCoverage, UsageExportV4, UsageKnownTotalsV4,
    UsageMetricKey, UsageTotalsV4,
};
use worker::{
    MemberFinalCut, MemberSnapshot, SharedMemberState, project_evidence, spawn_writer_task,
    verified_calls_ticket,
};

use pl_studio_protocol::run_capture::{
    CaptureFuture, CutAdmission, LiveEffect, NewMemberRegistration, RetiredThreadCut, RunCapture,
    RunHistoryWindow, RunLedgerSource, RunSettlement,
};
pub use pl_studio_protocol::time::format_utc_rfc3339;
use pl_studio_protocol::{
    AgentId, CloseStatus, ReleaseState, ResourceCloseReport, ShutdownIssue, ShutdownIssueCode,
    ShutdownOperation, ShutdownResourceDomain, ShutdownResourceId,
};

/// Host handle enabling atomic run export across `StudioRuntime` lifecycle stages.
#[derive(Clone)]
pub struct RunExporter {
    inner: Arc<RunExportCoordinator>,
}

impl std::fmt::Debug for RunExporter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunExporter")
            .field("run_id", &self.inner.run_id)
            .field("output_dir", &self.inner.output_dir)
            .finish_non_exhaustive()
    }
}

struct RunExportCoordinator {
    run_id: String,
    started_at: String,
    output_dir: PathBuf,
    manifest: RunManifestV4,
    manifest_sha256: String,
    queue: Arc<BoundedExportQueue>,
    shared_members: Arc<Mutex<SharedMemberState>>,
    state: Mutex<CoordinatorState>,
    run_cancel: CancellationToken,
    deadline_cancel: Mutex<Option<CancellationToken>>,
    writer_task: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for RunExportCoordinator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunExportCoordinator")
            .field("run_id", &self.run_id)
            .field("output_dir", &self.output_dir)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct CoordinatorState {
    enrolled_roots: BTreeSet<String>,
    primary_root_thread_id: Option<String>,
    admitted_effect_fingerprints: BTreeMap<String, BTreeMap<u64, String>>,
    finalization: Option<Finalization>,
}

#[derive(Clone)]
struct Finalization {
    settlement: Arc<RunSettlement>,
    calls_ticket: Option<u64>,
    started: Instant,
    completion: watch::Receiver<Option<RunExportReport>>,
}

impl RunExporter {
    /// Validates/prepares `--output-dir`, atomically writes `run.json` BEFORE runtime startup,
    /// starts the bounded writer task, and emits `runStarted` into `events.jsonl`.
    pub async fn start(options: RunExportOptions) -> Result<Self> {
        uuid::Uuid::parse_str(&options.run_id)?;
        prepare_output_dir(&options.output_dir)?;
        let (manifest, manifest_sha256) = write_run_manifest(&options)?;
        let run_cancel = CancellationToken::new();
        let queue = BoundedExportQueue::new(run_cancel.clone());
        let shared_members = Arc::new(Mutex::new(SharedMemberState::default()));
        let writer_task = spawn_writer_task(
            manifest.run_id.clone(),
            options.output_dir.clone(),
            queue.clone(),
            shared_members.clone(),
            manifest.build.clone(),
            manifest_sha256.clone(),
        )
        .await?;
        let coordinator = Arc::new(RunExportCoordinator {
            run_id: manifest.run_id.clone(),
            started_at: manifest.started_at.clone(),
            output_dir: options.output_dir,
            manifest: manifest.clone(),
            manifest_sha256: manifest_sha256.clone(),
            queue: queue.clone(),
            shared_members,
            state: Mutex::new(CoordinatorState::default()),
            run_cancel,
            deadline_cancel: Mutex::new(None),
            writer_task: Mutex::new(Some(writer_task)),
        });

        Ok(Self { inner: coordinator })
    }

    /// Session port; the host retains this handle to read the final report.
    pub fn capture_port(&self) -> Arc<dyn RunCapture> {
        Arc::new(self.clone())
    }

    /// Returns the written startup manifest (`run.json`).
    pub fn manifest(&self) -> &RunManifestV4 {
        &self.inner.manifest
    }

    /// SHA-256 of the serialized `run.json` bytes.
    pub fn manifest_sha256(&self) -> &str {
        &self.inner.manifest_sha256
    }

    /// Output directory validated and owned by this exporter.
    pub fn output_dir(&self) -> &std::path::Path {
        &self.inner.output_dir
    }

    /// Fires if an unrecoverable exporter error requires cancelling active model execution.
    pub fn cancellation(&self) -> CancellationToken {
        self.inner.run_cancel.clone()
    }

    /// Observe the Session-owned finalization, if started. Startup failures do
    /// not start a second writer operation or claim a digest from a live writer.
    pub async fn finish_report(&self) -> RunExportReport {
        let finalization = self.inner.finalization();
        if let Some(finalization) = &finalization
            && let Some(report) = finalization.completion.borrow().as_ref()
        {
            return report.clone();
        }
        self.inner.unfinalized_report(finalization.as_ref())
    }

    /// Atomically writes `result.json` into `<output-dir>/result.json`.
    pub fn write_result(&self, result: &ResultV5) -> Result<()> {
        write_result_atomic(&self.inner.output_dir, result)
    }
}

impl RunCapture for RunExporter {
    fn run_id(&self) -> &str {
        &self.inner.run_id
    }

    /// Marks `root_thread_id` as a run root created after exporter activation.
    fn enroll_root(&self, root_thread_id: &str) {
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.enrolled_roots.insert(root_thread_id.to_string());
        if guard.primary_root_thread_id.is_none() {
            guard.primary_root_thread_id = Some(root_thread_id.to_string());
        }
    }

    fn is_enrolled_root(&self, root_thread_id: &str) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .enrolled_roots
            .contains(root_thread_id)
    }

    fn is_member(&self, thread_id: &str) -> bool {
        self.inner
            .shared_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .members
            .contains_key(thread_id)
    }

    fn should_admit_effect(&self, thread_id: &str, effect_seq: u64) -> bool {
        self.inner
            .shared_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .members
            .get(thread_id)
            .is_some_and(|member| effect_seq > member.initial_effect_seq)
    }

    fn unenroll_or_abort_root(&self, root_thread_id: &str, reason: &str) {
        if self.is_member(root_thread_id) {
            self.mark_spawn_aborted(root_thread_id, reason);
            return;
        }
        let mut guard = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.enrolled_roots.remove(root_thread_id);
        if guard.primary_root_thread_id.as_deref() == Some(root_thread_id) {
            guard.primary_root_thread_id = None;
        }
    }

    /// Registers a root or child thread member before its first effect or completion item.
    fn register_member(&self, reg: NewMemberRegistration) -> CaptureFuture<'_, ()> {
        Box::pin(async move {
            if !self.is_enrolled_root(&reg.root_thread_id) {
                return;
            }
            let agent_id = match AgentId::new(&reg.agent_id) {
                Ok(agent_id) => agent_id,
                Err(error) => {
                    self.inner.queue.fail_source(CaptureError::new(
                        "memberAgentIdentityInvalid",
                        format!(
                            "invalid agent identity for thread {}: {error}",
                            reg.thread_id
                        ),
                    ));
                    return;
                }
            };
            let Some(history) =
                self.inner
                    .history_for_thread(&reg.thread_id, "initial", reg.history)
            else {
                return;
            };
            let initial_history_seq = history.position().sequence;
            let initial_history_cut = history.position().cut.clone();

            {
                let mut guard = self
                    .inner
                    .shared_members
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.readers_released {
                    return;
                }
                if let Some(existing) = guard.members.get(&reg.thread_id) {
                    let matches = existing.agent_id == agent_id
                        && existing.parent_agent_id == reg.parent_agent_id
                        && existing.role == reg.role
                        && existing.workspace_id == reg.workspace_id
                        && existing.initial_effect_seq == reg.initial_effect_seq
                        && existing.parent_thread_id == reg.parent_thread_id
                        && existing.spawn_tool_call_id == reg.spawn_tool_call_id
                        && existing.initial_history_seq <= initial_history_seq;
                    if !matches {
                        self.inner.queue.fail_source(CaptureError::new(
                            "memberIdentityConflict",
                            format!(
                                "conflicting member registration for thread {}",
                                reg.thread_id
                            ),
                        ));
                    }
                    return;
                }
                guard.members.insert(
                    reg.thread_id.clone(),
                    MemberSnapshot {
                        runtime_epoch: None,
                        agent_id,
                        parent_agent_id: reg.parent_agent_id.clone(),
                        parent_thread_id: reg.parent_thread_id.clone(),
                        spawn_tool_call_id: reg.spawn_tool_call_id.clone(),
                        role: reg.role.clone(),
                        workspace_id: reg.workspace_id.clone(),
                        initial_effect_seq: reg.initial_effect_seq,
                        initial_history_seq,
                        latest_usage: UsageSummary {
                            applied_sequence: reg.initial_effect_seq,
                            ..UsageSummary::default()
                        },
                        latest_effect_seq: reg.initial_effect_seq,
                        latest_history: history,
                        final_cut: None,
                        spawn_aborted: None,
                    },
                );
            }

            let cmd = ExportCommand::AgentRegistered {
                agent_id: reg.agent_id,
                thread_id: reg.thread_id,
                parent_agent_id: reg.parent_agent_id,
                parent_thread_id: reg.parent_thread_id,
                role: reg.role,
                workspace_id: reg.workspace_id,
                spawn_tool_call_id: reg.spawn_tool_call_id,
                initial_effect_seq: reg.initial_effect_seq,
                initial_history_cut: initial_history_cut.clone(),
                initial_history_seq,
            };
            let metadata_bytes = match &cmd {
                ExportCommand::AgentRegistered {
                    agent_id,
                    thread_id,
                    parent_agent_id,
                    parent_thread_id,
                    role,
                    workspace_id,
                    spawn_tool_call_id,
                    initial_history_cut,
                    ..
                } => [
                    Some(agent_id),
                    Some(thread_id),
                    parent_agent_id.as_ref(),
                    parent_thread_id.as_ref(),
                    role.as_ref(),
                    Some(workspace_id),
                    spawn_tool_call_id.as_ref(),
                    Some(&initial_history_cut.token),
                ]
                .into_iter()
                .flatten()
                .fold(std::mem::size_of::<ExportCommand>(), |bytes, text| {
                    bytes.saturating_add(text.len())
                }),
                _ => unreachable!(),
            };
            let _ = self.inner.queue.admit(cmd, metadata_bytes).await;
        })
    }

    fn bind_member_epoch(&self, thread_id: &str, epoch: RuntimeEpoch) {
        let mut registry = self
            .inner
            .shared_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(member) = registry.members.get_mut(thread_id) else {
            return;
        };
        match member.runtime_epoch {
            None => member.runtime_epoch = Some(epoch),
            Some(bound) if bound == epoch => {}
            Some(_) => {
                drop(registry);
                self.inner.queue.fail_source(CaptureError::new(
                    "memberEpochConflict",
                    format!("conflicting execution epoch for registered thread {thread_id}"),
                ));
            }
        }
    }

    /// Emits `skillsDiscovered` provenance for an enrolled run member from a frozen catalog.
    fn record_skills_discovered<'a>(
        &'a self,
        root_thread_id: &'a str,
        thread_id: &'a str,
        catalog: &'a FrozenSkillCatalog,
    ) -> CaptureFuture<'a, ()> {
        Box::pin(async move {
            if !self.is_enrolled_root(root_thread_id) {
                return;
            }
            let report = match catalog.discovery_report() {
                Ok(report) => report,
                Err(error) => {
                    self.inner.queue.fail_source(CaptureError::new(
                        "skillsDiscoveryReportFailed",
                        format!("failed to extract frozen skill discovery provenance: {error}"),
                    ));
                    return;
                }
            };
            let estimated = match serde_json::to_vec(&report) {
                Ok(bytes) => bytes
                    .len()
                    .saturating_mul(2)
                    .saturating_add(thread_id.len())
                    .saturating_add(std::mem::size_of::<ExportCommand>()),
                Err(error) => {
                    self.inner.queue.fail_source(CaptureError::new(
                        "skillsDiscoveryReportFailed",
                        error.to_string(),
                    ));
                    return;
                }
            };
            let _ = self
                .inner
                .queue
                .admit(
                    ExportCommand::SkillsDiscovered {
                        thread_id: thread_id.to_string(),
                        report,
                    },
                    estimated,
                )
                .await;
        })
    }

    /// Marks an unpublished child spawn that rolled back before execution started so finalization
    /// does not falsely require an execution observation cut.
    fn mark_spawn_aborted(&self, thread_id: &str, reason: &str) {
        let mut guard = self
            .inner
            .shared_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(member) = guard.members.get_mut(thread_id)
            && member.final_cut.is_none()
        {
            member.spawn_aborted = Some(reason.to_string());
        }
    }

    /// Admits lifecycle facts and the committed History cut for one effect.
    fn admit_live_handoff<'a>(&'a self, effect: LiveEffect<'a>) -> CaptureFuture<'a, ()> {
        Box::pin(async move {
            let LiveEffect {
                thread_id,
                sequence: effect_seq,
                lifecycle,
                usage: latest_usage,
                current_owner_id,
                current_revision,
                history,
            } = effect;
            {
                let guard = self
                    .inner
                    .shared_members
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(member) = guard.members.get(thread_id) else {
                    return;
                };
                if effect_seq <= member.initial_effect_seq {
                    return;
                }
            }
            let lifecycle: Arc<[ExecutionLifecycleExportV4]> = match lifecycle {
                Ok(facts) => facts.into_iter().map(Into::into).collect(),
                Err(error) => {
                    self.inner.queue.fail_source(CaptureError::new(
                    "lifecycleExportFailed",
                    format!(
                        "failed to decode History lifecycle export for thread {thread_id}: {error}"
                    ),
                ));
                    return;
                }
            };
            let lifecycle_bytes = match serde_json::to_vec(&lifecycle) {
                Ok(bytes) => bytes.len(),
                Err(error) => {
                    self.inner.queue.fail_source(CaptureError::new(
                    "lifecycleExportFailed",
                    format!(
                        "failed to encode History lifecycle export for thread {thread_id}: {error}"
                    ),
                ));
                    return;
                }
            };
            let effect_fp =
                types::handoff_fingerprint(&lifecycle, current_owner_id, current_revision);
            {
                let mut guard = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let effects = guard
                    .admitted_effect_fingerprints
                    .entry(thread_id.to_string())
                    .or_default();
                if let Some(existing) = effects.get(&effect_seq) {
                    if *existing == effect_fp {
                        return;
                    }
                    drop(guard);
                    self.inner.queue.fail_source(CaptureError::new("effectRedeliveryConflict", format!(
                        "conflicting lifecycle redelivery for thread {thread_id} at effect_seq {effect_seq}"
                    )));
                    return;
                }
            }

            let Some(history) = self.inner.history_for_thread(thread_id, "live", history) else {
                return;
            };
            let current_owner_id = current_owner_id.to_owned();
            {
                let mut guard = self
                    .inner
                    .shared_members
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(member) = guard.members.get_mut(thread_id)
                    && effect_seq > member.latest_effect_seq
                {
                    member.latest_effect_seq = effect_seq;
                    member.latest_usage = latest_usage.clone();
                }
            }

            let metadata_bytes = std::mem::size_of::<ExportCommand>()
                .saturating_add(thread_id.len())
                .saturating_add(history.position().cut.token.len())
                .saturating_add(current_owner_id.len())
                .saturating_add(lifecycle_bytes);
            let cmd = ExportCommand::LiveHandoff(Box::new(queue::LiveHandoff {
                thread_id: thread_id.to_string(),
                effect_seq,
                lifecycle,
                history: history.clone(),
                current_owner_id,
                current_revision,
            }));
            if self.inner.queue.admit(cmd, metadata_bytes).await.is_ok() {
                // Admission may wait and be cancelled. Only accepted batches suppress a later
                // retained-handoff retry; the writer independently validates all redeliveries.
                self.inner
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .admitted_effect_fingerprints
                    .entry(thread_id.to_string())
                    .or_default()
                    .insert(effect_seq, effect_fp);
                if let Some(member) = self
                    .inner
                    .shared_members
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .members
                    .get_mut(thread_id)
                    && history.position().sequence >= member.latest_history.position().sequence
                {
                    member.latest_history = history;
                }
            }
        })
    }

    /// Captures the immutable final source cut and own `UsageSummary` right before
    /// `ProjectionWorker` exits after `ThreadLifecycle::Closed` + writer durability flush.
    fn record_thread_final_cut(&self, cut: RetiredThreadCut) -> CutAdmission {
        if cut.run_id != self.inner.run_id {
            self.inner.queue.fail_source(CaptureError::new(
                "retiredCutRunMismatch",
                format!(
                    "retired cut for thread {} belongs to a different run",
                    cut.thread_id
                ),
            ));
            return CutAdmission::Rejected;
        }
        let Some(history) = self
            .inner
            .history_for_thread(&cut.thread_id, "final", Ok(cut.history))
        else {
            return CutAdmission::Rejected;
        };
        let mut guard = self
            .inner
            .shared_members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(member) = guard.members.get_mut(&cut.thread_id) else {
            return CutAdmission::Rejected;
        };
        if member.runtime_epoch != Some(cut.runtime_epoch) {
            drop(guard);
            self.inner.queue.fail_source(CaptureError::new(
                "retiredCutEpochMismatch",
                format!(
                    "retired cut for thread {} does not match its bound epoch",
                    cut.thread_id
                ),
            ));
            return CutAdmission::Rejected;
        }
        if cut.through_effect_seq < member.initial_effect_seq
            || history.position().sequence < member.initial_history_seq
        {
            drop(guard);
            self.inner.queue.fail_source(CaptureError::new(
                "retiredCutRegressed",
                format!(
                    "retired cut for thread {} precedes its initial effect or History sequence",
                    cut.thread_id
                ),
            ));
            return CutAdmission::Rejected;
        }
        let final_cut = MemberFinalCut {
            current_revision: cut.current_revision,
            directory_ticket: cut.directory_ticket,
            through_effect_seq: cut.through_effect_seq,
            history,
            summary: cut.summary,
            status: cut.status,
            aborted: cut.aborted,
            error: cut.error,
        };
        if let Some(existing) = &member.final_cut {
            if existing.same_evidence(&final_cut) {
                return CutAdmission::Accepted;
            }
            drop(guard);
            self.inner.queue.fail_source(CaptureError::new(
                "retiredCutConflict",
                format!("conflicting retired cut for thread {}", cut.thread_id),
            ));
            return CutAdmission::Rejected;
        }
        member.final_cut = Some(final_cut);
        CutAdmission::Accepted
    }

    /// Arms a shared shutdown deadline watcher so a stalled exporter queue unblocks any parked
    /// `LiveOwner` instead of deadlocking `thread_observations.finish()`.
    fn arm_shutdown_deadline(&self, deadline: Option<Instant>) {
        let Some(deadline) = deadline.map(tokio::time::Instant::from_std) else {
            return;
        };
        let cancel = CancellationToken::new();
        {
            let mut slot = self
                .inner
                .deadline_cancel
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(prev) = slot.replace(cancel.clone()) {
                prev.cancel();
            }
        }
        let queue = self.inner.queue.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = cancel.cancelled() => {}
                () = tokio::time::sleep_until(deadline) => {
                    queue.close_admission(CaptureError::new("exportShutdownDeadline", "shared shutdown deadline expired while exporter queue had pending backpressure"));
                }
            }
        });
    }

    fn finalize_run(
        &self,
        settlement: RunSettlement,
        ledger: Arc<dyn RunLedgerSource>,
        deadline: Option<Instant>,
    ) -> CaptureFuture<'_, ResourceCloseReport> {
        let started = Instant::now();
        if settlement.run_id != self.inner.run_id {
            return Box::pin(async move {
                self.inner.close_report(
                    CloseStatus::Failed,
                    ReleaseState::Retained,
                    Some(shutdown_issue(
                        ShutdownIssueCode::Unclassified,
                        "exportSettlementMismatch",
                        "settlement belongs to a different run",
                    )),
                    started,
                    deadline,
                )
            });
        }
        let finalization = self.inner.start_finalization(settlement, ledger);
        Box::pin(async move {
            self.inner
                .observe_finalization(finalization, deadline)
                .await
        })
    }
}

impl RunExportCoordinator {
    fn history_for_thread(
        &self,
        thread_id: &str,
        phase: &str,
        window: Result<Arc<dyn RunHistoryWindow>>,
    ) -> Option<Arc<dyn RunHistoryWindow>> {
        match window.and_then(|window| {
            anyhow::ensure!(
                window.thread_id() == thread_id,
                "History window belongs to a different thread"
            );
            Ok(window)
        }) {
            Ok(window) => Some(window),
            Err(error) => {
                self.queue.fail_source(CaptureError::new(
                    "historyCaptureFailed",
                    format!(
                        "failed to capture {phase} History position for thread {thread_id}: {error}"
                    ),
                ));
                None
            }
        }
    }

    fn finalization(&self) -> Option<Finalization> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .finalization
            .clone()
    }

    fn start_finalization(
        self: &Arc<Self>,
        settlement: RunSettlement,
        ledger: Arc<dyn RunLedgerSource>,
    ) -> Finalization {
        let calls_ticket = verified_calls_ticket(ledger.as_ref());
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(finalization) = &state.finalization {
            return finalization.clone();
        }
        let (publish, completion) = watch::channel(None);
        let started = Instant::now();
        let command = self.queue.enqueue_finalize(settlement.clone(), ledger);
        let finalization = Finalization {
            settlement: Arc::new(settlement),
            calls_ticket,
            started,
            completion,
        };
        state.finalization = Some(finalization.clone());
        let coordinator = self.clone();
        let evidence = finalization.settlement.clone();
        tokio::spawn(async move {
            let outcome = coordinator
                .join_writer(command, &evidence, calls_ticket)
                .await;
            let report = coordinator.build_report(outcome, Some(elapsed_ms(started)));
            // Only the owned task publishes release, after the writer and its read leases end.
            publish.send_replace(Some(report));
        });
        finalization
    }

    async fn observe_finalization(
        &self,
        finalization: Finalization,
        deadline: Option<Instant>,
    ) -> ResourceCloseReport {
        let wait = wait_for_report(finalization.completion);
        let observed = if let Some(limit) = deadline {
            tokio::select! {
                biased;
                report = wait => Some(report),
                () = tokio::time::sleep_until(limit.into()) => None,
            }
        } else {
            Some(wait.await)
        };
        let (status, release, issue) = match observed {
            Some(Some(report)) => {
                let issue = report.artifacts.capture_error.map(|error| {
                    let kind = match error.code.as_str() {
                        "exportWriteFailed" | "exportFileUnconfirmed" => ShutdownIssueCode::Io,
                        "historyCaptureFailed" | "historyBackfillFailed" => {
                            ShutdownIssueCode::Storage
                        }
                        "callLedgerReadFailed" => ShutdownIssueCode::Database,
                        "exportWriterStopped" => ShutdownIssueCode::TaskPanicked,
                        _ => ShutdownIssueCode::Unclassified,
                    };
                    shutdown_issue(
                        kind,
                        &error.code,
                        "run export finalization encountered a capture fault",
                    )
                });
                let status = if issue.is_some() {
                    CloseStatus::Failed
                } else {
                    CloseStatus::Closed
                };
                (status, ReleaseState::Released, issue)
            }
            Some(None) => (
                CloseStatus::Failed,
                ReleaseState::Unknown,
                Some(shutdown_issue(
                    ShutdownIssueCode::TaskPanicked,
                    "exportCompletionLost",
                    "owned export finalization ended without a release receipt",
                )),
            ),
            None => (
                CloseStatus::TimedOut,
                ReleaseState::Retained,
                Some(shutdown_issue(
                    ShutdownIssueCode::DeadlineExceeded,
                    "exportDeadlineExceeded",
                    "export finalization is still running and retains its read leases",
                )),
            ),
        };
        self.close_report(status, release, issue, finalization.started, deadline)
    }

    fn close_report(
        &self,
        status: CloseStatus,
        release: ReleaseState,
        issue: Option<ShutdownIssue>,
        started: Instant,
        deadline: Option<Instant>,
    ) -> ResourceCloseReport {
        ResourceCloseReport {
            resource: ShutdownResourceId {
                domain: ShutdownResourceDomain::RunExport,
                owner_id: self.run_id.clone(),
                agent_id: None,
                epoch: None,
                resource_id: None,
            },
            operation: ShutdownOperation::Finalize,
            status,
            release,
            blocked_by: Vec::new(),
            issues: issue.into_iter().collect(),
            elapsed_ms: elapsed_ms(started),
            remaining_ms: deadline.map(|deadline| {
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64
            }),
        }
    }

    async fn join_writer(
        &self,
        command: Result<tokio::sync::oneshot::Receiver<FinalizeWriterOutcome>, Box<CaptureError>>,
        evidence: &RunSettlement,
        calls_ticket: Option<u64>,
    ) -> FinalizeWriterOutcome {
        let handle = self
            .writer_task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .expect("the unique finalizer owns the writer task");
        let joined = handle.await;
        // The worker no longer owns source windows or the ledger. Take the
        // shared registry's windows and release them outside its lock.
        let members = {
            let mut state = self
                .shared_members
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.readers_released = true;
            std::mem::take(&mut state.members)
        };
        if let Some(cancel) = self
            .deadline_cancel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            cancel.cancel();
        }

        let failure = match joined {
            Ok(()) => match command {
                Ok(reply) => match reply.await {
                    Ok(outcome) => return outcome,
                    Err(error) => CaptureError::new("exportWriterStopped", error.to_string()),
                },
                Err(error) => *error,
            },
            Err(error) => self
                .queue
                .fatal_error()
                .unwrap_or_else(|| CaptureError::new("exportWriterStopped", error.to_string())),
        };
        let (settlement, artifacts) =
            project_evidence(&self.run_id, Some(evidence), &members, calls_ticket);
        FinalizeWriterOutcome::unsealed(
            settlement,
            artifacts,
            self.queue.batch_progress(),
            Some(failure.clone()),
            failure.message,
        )
    }

    fn unfinalized_report(&self, finalization: Option<&Finalization>) -> RunExportReport {
        let (settlement, artifacts) = {
            let state = self
                .shared_members
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            project_evidence(
                &self.run_id,
                finalization.map(|finalization| finalization.settlement.as_ref()),
                &state.members,
                finalization.and_then(|finalization| finalization.calls_ticket),
            )
        };
        // Completion may have arrived while the fallback was being assembled.
        if let Some(finalization) = finalization
            && let Some(report) = finalization.completion.borrow().as_ref()
        {
            return report.clone();
        }
        let failure = self.queue.fatal_error();
        let reason = failure
            .as_ref()
            .map(|error| error.message.clone())
            .unwrap_or_else(|| {
                if finalization.is_some() {
                    "owned export finalization has not published completion".to_owned()
                } else {
                    "no Session-owned export finalization was started".to_owned()
                }
            });
        let outcome = FinalizeWriterOutcome::unsealed(
            settlement,
            artifacts,
            self.queue.batch_progress(),
            failure,
            reason,
        );
        self.build_report(outcome, None)
    }

    fn build_report(
        &self,
        mut outcome: FinalizeWriterOutcome,
        export_finalize_ms: Option<u64>,
    ) -> RunExportReport {
        let root_thread_id = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .primary_root_thread_id
            .clone();
        if let Some(root) = &root_thread_id
            && outcome.settlement.status == CoverageStatus::NotApplicable
        {
            outcome.settlement.status = CoverageStatus::Partial;
            outcome.settlement.members.push(MemberSettlement {
                thread_id: root.clone(),
                status: MemberSettlementStatus::Missing,
                missing_obligations: vec![MissingObligation::FinalCut],
            });
            outcome.artifacts.status = CoverageStatus::Partial;
            outcome
                .artifacts
                .record(CoverageReasonCode::MemberRegistration, Some(root));
            outcome
                .artifacts
                .record(CoverageReasonCode::MemberSettlement, Some(root));
        }
        RunExportReport {
            run_id: self.run_id.clone(),
            started_at: self.started_at.clone(),
            manifest_sha256: self.manifest_sha256.clone(),
            root_thread_id,
            trace_complete: outcome.trace_complete,
            usage_complete: outcome.usage_complete,
            cost_complete: outcome.cost_complete,
            trace: outcome.trace,
            usage: outcome.usage,
            export_finalize_ms,
            settlement: outcome.settlement,
            artifacts: outcome.artifacts,
        }
    }
}

impl Drop for RunExportCoordinator {
    fn drop(&mut self) {
        if let Some(cancel) = self
            .deadline_cancel
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            cancel.cancel();
        }
        if let Some(handle) = self
            .writer_task
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            // Startup might not have produced a Session to own finalization.
            self.queue.request_writer_stop();
            handle.abort();
        }
    }
}

async fn wait_for_report(
    mut completion: watch::Receiver<Option<RunExportReport>>,
) -> Option<RunExportReport> {
    completion.wait_for(Option::is_some).await.ok()?.clone()
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

fn shutdown_issue(code: ShutdownIssueCode, source_code: &str, message: &str) -> ShutdownIssue {
    ShutdownIssue {
        code,
        source_code: Some(source_code.to_owned()),
        correlation_id: None,
        retryable: code == ShutdownIssueCode::DeadlineExceeded,
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests;
