//! Ordered export of registered members and reconciliation of terminal cuts.
use any_agent::thread::current::RuntimeEpoch;
use anyhow::{Context, Result, ensure};
use pl_studio_protocol::time::format_utc_rfc3339;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::blob_sink::FsContentBlobSink;
use super::fs_gate::EventFile;
use super::queue::{
    BoundedExportQueue, EVENTS_REL_PATH, ExportCommand, FinalizeWriterOutcome, LiveHandoff,
};
use super::reader::export_history_originals_window;
use super::types::{
    ArtifactReport, BuildInfoV4, CaptureError, CompletionCursorV4, CoverageReason,
    CoverageReasonCode, CoverageStatus, EVENTS_SCHEMA_VERSION, EventBodyV4, EventSourceV4, EventV4,
    MemberSettlement, MemberSettlementStatus, MissingObligation, PersistenceReceiptStatus,
    RequiredPersistence, SealedMemberCutV4, SettlementReport, TraceSummaryV4,
};
use super::usage::{ThreadUsageInput, UsageAccumulator};
use pl_studio_protocol::history::HistoryCut;
use pl_studio_protocol::run_capture::{
    RunHistoryWindow, RunLedgerSource, RunMembership, RunSettlement,
};
use pl_studio_protocol::{AgentId, ShutdownResourceDomain, ShutdownResourceId};

impl ArtifactReport {
    pub(super) fn record(&mut self, code: CoverageReasonCode, thread_id: Option<&str>) {
        let reason = CoverageReason {
            code,
            thread_id: thread_id.map(str::to_owned),
        };
        if !self.coverage_reasons.contains(&reason) {
            self.coverage_reasons.push(reason);
        }
    }
}

/// Shared immutable member final cut passed cleanly when `ProjectionWorker` retires.
#[derive(Clone)]
pub struct MemberFinalCut {
    pub current_revision: Option<u64>,
    pub directory_ticket: u64,
    pub through_effect_seq: u64,
    pub(super) history: Arc<dyn RunHistoryWindow>,
    pub summary: any_agent::thread::UsageSummary,
    pub status: Option<String>,
    pub aborted: bool,
    pub error: Option<String>,
}

impl MemberFinalCut {
    pub(super) fn same_evidence(&self, other: &Self) -> bool {
        let history = self.history.position();
        let other_history = other.history.position();
        self.through_effect_seq == other.through_effect_seq
            && self.current_revision == other.current_revision
            && self.directory_ticket == other.directory_ticket
            && history.sequence == other_history.sequence
            && history.cut == other_history.cut
            && self.summary == other.summary
            && self.status == other.status
            && self.aborted == other.aborted
            && self.error == other.error
    }
}

/// Synchronized live & final cut registry shared between producers and finalize stage.
#[derive(Default)]
pub struct SharedMemberState {
    pub members: BTreeMap<String, MemberSnapshot>,
    pub(super) readers_released: bool,
}

#[derive(Clone)]
pub struct MemberSnapshot {
    pub runtime_epoch: Option<RuntimeEpoch>,
    pub agent_id: AgentId,
    pub parent_agent_id: Option<String>,
    pub parent_thread_id: Option<String>,
    pub spawn_tool_call_id: Option<String>,
    pub role: Option<String>,
    pub workspace_id: String,
    pub initial_effect_seq: u64,
    pub initial_history_seq: u64,
    pub latest_usage: any_agent::thread::UsageSummary,
    pub latest_effect_seq: u64,
    pub(super) latest_history: Arc<dyn RunHistoryWindow>,
    pub final_cut: Option<MemberFinalCut>,
    pub spawn_aborted: Option<String>,
}

pub(super) fn project_evidence(
    run_id: &str,
    evidence: Option<&RunSettlement>,
    snapshots: &BTreeMap<String, MemberSnapshot>,
    calls_ticket: Option<u64>,
) -> (SettlementReport, ArtifactReport) {
    let mut gaps = BTreeMap::<_, Vec<_>>::new();
    if let Some(evidence) = evidence {
        for member in &evidence.unsettled_members {
            let missing = gaps.entry(member.thread_id.clone()).or_default();
            for &obligation in &member.obligations {
                if !missing.contains(&obligation) {
                    missing.push(obligation);
                }
            }
        }
    }
    if gaps.is_empty() && snapshots.is_empty() {
        return (
            SettlementReport::not_applicable(),
            ArtifactReport::not_applicable(),
        );
    }

    let mut artifacts = ArtifactReport {
        status: CoverageStatus::Partial,
        ..ArtifactReport::not_applicable()
    };
    let frozen = evidence.is_some_and(|evidence| evidence.membership == RunMembership::Frozen);
    if !frozen {
        artifacts.record(CoverageReasonCode::MemberRegistration, None);
    }
    let mut members = BTreeMap::new();
    for (thread_id, snap) in snapshots {
        let spawn_aborted = snap.spawn_aborted.is_some()
            && snap.final_cut.is_none()
            && snap.latest_effect_seq == snap.initial_effect_seq;
        let mut missing = gaps.remove(thread_id).unwrap_or_default();
        if !spawn_aborted
            && snap.final_cut.is_none()
            && !missing.contains(&MissingObligation::FinalCut)
        {
            missing.push(MissingObligation::FinalCut);
        }
        if !spawn_aborted {
            project_member_persistence(&mut artifacts, run_id, thread_id, snap, &mut missing);
        }
        let status = if !missing.is_empty() {
            MemberSettlementStatus::Missing
        } else if spawn_aborted {
            MemberSettlementStatus::SpawnAborted
        } else {
            MemberSettlementStatus::Settled
        };
        members.insert(thread_id.clone(), (status, missing));
    }
    for (thread_id, mut missing) in gaps {
        if !missing.contains(&MissingObligation::FinalCut) {
            missing.push(MissingObligation::FinalCut);
        }
        members.insert(thread_id, (MemberSettlementStatus::Missing, missing));
    }

    let members = members
        .into_iter()
        .map(|(thread_id, (status, missing_obligations))| {
            if status == MemberSettlementStatus::Missing {
                artifacts.record(CoverageReasonCode::MemberSettlement, Some(&thread_id));
            }
            if missing_obligations.iter().any(|obligation| {
                matches!(
                    obligation,
                    MissingObligation::Directory
                        | MissingObligation::Current
                        | MissingObligation::History
                        | MissingObligation::Calls
                )
            }) {
                artifacts.record(CoverageReasonCode::RequiredPersistence, Some(&thread_id));
            }
            MemberSettlement {
                thread_id,
                status,
                missing_obligations,
            }
        })
        .collect::<Vec<_>>();
    let complete = frozen
        && members
            .iter()
            .all(|member| member.status != MemberSettlementStatus::Missing);
    record_persistence(
        &mut artifacts,
        ShutdownResourceId {
            domain: ShutdownResourceDomain::Calls,
            owner_id: run_id.to_owned(),
            agent_id: None,
            epoch: None,
            resource_id: None,
        },
        calls_ticket,
    );
    (
        SettlementReport {
            status: if complete {
                CoverageStatus::Complete
            } else {
                CoverageStatus::Partial
            },
            members,
        },
        artifacts,
    )
}

fn project_member_persistence(
    artifacts: &mut ArtifactReport,
    run_id: &str,
    thread_id: &str,
    member: &MemberSnapshot,
    missing: &mut Vec<MissingObligation>,
) {
    let cut = member.final_cut.as_ref();
    let targets = [
        (
            ShutdownResourceDomain::Directory,
            MissingObligation::Directory,
            cut.map(|cut| cut.directory_ticket),
        ),
        (
            ShutdownResourceDomain::Current,
            MissingObligation::Current,
            cut.and_then(|cut| {
                cut.current_revision
                    .filter(|revision| *revision >= cut.through_effect_seq)
            }),
        ),
        (
            ShutdownResourceDomain::History,
            MissingObligation::History,
            cut.map(|cut| cut.history.position().sequence)
                .filter(|sequence| *sequence >= member.initial_history_seq),
        ),
    ];
    for (domain, obligation, mut target) in targets {
        if missing.contains(&obligation) {
            target = None;
        } else if target.is_none() {
            missing.push(obligation);
        }
        record_persistence(
            artifacts,
            ShutdownResourceId {
                domain,
                owner_id: run_id.to_owned(),
                agent_id: Some(member.agent_id.clone()),
                epoch: member.runtime_epoch,
                resource_id: Some(thread_id.to_owned()),
            },
            target,
        );
    }
}

/// The target is owner-issued evidence, not the identity of the resource. A
/// zero ticket/sequence is an explicit committed-empty prefix, not absence.
fn record_persistence(
    artifacts: &mut ArtifactReport,
    resource: ShutdownResourceId,
    target: Option<u64>,
) {
    let status = if target.is_some() {
        PersistenceReceiptStatus::Committed
    } else {
        artifacts.record(
            CoverageReasonCode::RequiredPersistence,
            resource.resource_id.as_deref(),
        );
        PersistenceReceiptStatus::Unconfirmed
    };
    artifacts
        .required_persistence
        .push(RequiredPersistence { resource, status });
}

pub(super) fn verified_calls_ticket(calls: &dyn RunLedgerSource) -> Option<u64> {
    calls
        .committed_ticket()
        .filter(|_| !calls.has_statistics_gap())
}

struct WriterMemberState {
    agent_id: String,
    parent_agent_id: Option<String>,
    role: Option<String>,
    workspace_id: String,
    initial_effect_seq: u64,
    exported_history_seq: u64,
    last_history_cut: HistoryCut,
    admitted_effects: BTreeMap<u64, String>,
    completions_by_seq: BTreeMap<u64, (String, String)>,
}

struct WriterExitGuard {
    queue: Arc<BoundedExportQueue>,
    completed: bool,
}

impl Drop for WriterExitGuard {
    fn drop(&mut self) {
        self.queue.mark_writer_exited(self.completed);
    }
}

/// Writes the startup row before handing the stream to its only background writer.
pub async fn spawn_writer_task(
    run_id: String,
    output_dir: PathBuf,
    queue: Arc<BoundedExportQueue>,
    shared_members: Arc<Mutex<SharedMemberState>>,
    build: BuildInfoV4,
    manifest_sha256: String,
) -> Result<tokio::task::JoinHandle<()>> {
    let (startup, ready) = tokio::sync::oneshot::channel();
    let (adopt, adopted) = tokio::sync::oneshot::channel();
    let mut worker = WriterWorker::new(run_id.clone(), output_dir, queue.clone(), shared_members);
    let exit = WriterExitGuard {
        queue,
        completed: false,
    };
    let handle = tokio::spawn(async move {
        // Capture the guard even if cancellation wins before the first poll.
        let mut exit = exit;
        let result: Result<()> = async {
            worker
                .write_event(
                    None,
                    EventSourceV4::default(),
                    EventBodyV4::RunStarted {
                        run_id,
                        build,
                        manifest_sha256,
                    },
                )
                .await?;
            worker.events.flush_start().await
        }
        .await;
        let written = result.is_ok();
        // If the host cancels startup, no coordinator owns the join handle.
        if startup.send(result).is_ok() && written && adopted.await.is_ok() {
            worker.run().await;
        }
        exit.completed = true;
    });
    match ready.await {
        Ok(Ok(())) if adopt.send(()).is_ok() => Ok(handle),
        Ok(Ok(())) => {
            let _ = handle.await;
            anyhow::bail!("export writer stopped before the host adopted its handle")
        }
        Ok(Err(error)) => {
            let _ = handle.await;
            Err(error)
        }
        Err(error) => {
            let _ = handle.await;
            Err(error).context("export writer stopped before emitting runStarted")
        }
    }
}

struct WriterWorker {
    run_id: String,
    events: EventFile,
    queue: Arc<BoundedExportQueue>,
    shared_members: Arc<Mutex<SharedMemberState>>,
    blob_sink: FsContentBlobSink,
    next_event_seq: u64,
    last_event_seq: Option<u64>,
    members: BTreeMap<String, WriterMemberState>,
    failed_members: BTreeSet<String>,
    sealed: bool,
    usage: UsageAccumulator,
}

impl WriterWorker {
    fn new(
        run_id: String,
        output_dir: PathBuf,
        queue: Arc<BoundedExportQueue>,
        shared_members: Arc<Mutex<SharedMemberState>>,
    ) -> Self {
        let events_path = output_dir.join(EVENTS_REL_PATH);
        let blob_sink = FsContentBlobSink::new(output_dir);
        Self {
            run_id,
            events: EventFile::new(events_path),
            queue,
            shared_members,
            blob_sink,
            next_event_seq: 1,
            last_event_seq: None,
            members: BTreeMap::new(),
            failed_members: BTreeSet::new(),
            sealed: false,
            usage: UsageAccumulator::default(),
        }
    }

    async fn run(&mut self) {
        while let Some(cmd) = self.queue.pop().await {
            match cmd {
                ExportCommand::Finalize {
                    settlement,
                    calls,
                    reply,
                } => {
                    let outcome = self.handle_finalize(settlement, calls.as_ref()).await;
                    let _ = reply.send(outcome);
                    break;
                }
                other => {
                    if !self.events.can_append() {
                        // Only a broken event stream prevents processing other
                        // admitted batches. Keep an explicit unwritten disposition.
                        self.queue.settle_batch(false);
                        continue;
                    }
                    let member = match &other {
                        ExportCommand::AgentRegistered { thread_id, .. }
                        | ExportCommand::SkillsDiscovered { thread_id, .. } => {
                            Some(thread_id.clone())
                        }
                        ExportCommand::LiveHandoff(handoff) => Some(handoff.thread_id.clone()),
                        _ => None,
                    };
                    match self.process_command(other).await {
                        Ok(()) => self.queue.settle_batch(true),
                        Err(err) => {
                            self.queue.settle_batch(false);
                            if let Some(member) = member {
                                self.failed_members.insert(member);
                            }
                            let code = if self.events.can_append() {
                                "exportBatchFailed"
                            } else {
                                "exportWriteFailed"
                            };
                            let diag = CaptureError::new(code, format!("{err:#}"));
                            self.queue.fail_permanently(diag);
                        }
                    }
                }
            }
        }
    }

    async fn process_command(&mut self, cmd: ExportCommand) -> Result<()> {
        match cmd {
            ExportCommand::AgentRegistered {
                agent_id,
                thread_id,
                parent_agent_id,
                parent_thread_id,
                role,
                workspace_id,
                spawn_tool_call_id,
                initial_effect_seq,
                initial_history_cut,
                initial_history_seq,
            } => {
                if let Some(existing) = self.members.get(&thread_id) {
                    ensure!(
                        existing.agent_id == agent_id
                            && existing.parent_agent_id == parent_agent_id
                            && existing.role == role
                            && existing.workspace_id == workspace_id
                            && existing.initial_effect_seq == initial_effect_seq,
                        "conflicting member re-registration for thread {thread_id}"
                    );
                    return Ok(());
                }
                let member = WriterMemberState {
                    agent_id: agent_id.clone(),
                    parent_agent_id: parent_agent_id.clone(),
                    role: role.clone(),
                    workspace_id: workspace_id.clone(),
                    initial_effect_seq,
                    exported_history_seq: initial_history_seq,
                    last_history_cut: initial_history_cut.clone(),
                    admitted_effects: BTreeMap::new(),
                    completions_by_seq: BTreeMap::new(),
                };
                self.write_event(
                    Some(thread_id.clone()),
                    EventSourceV4 {
                        effect_seq: Some(initial_effect_seq),
                        tool_call_id: spawn_tool_call_id.clone(),
                        history_event_seq: Some(initial_history_seq),
                        ..Default::default()
                    },
                    EventBodyV4::AgentRegistered {
                        agent_id,
                        thread_id: thread_id.clone(),
                        parent_agent_id,
                        parent_thread_id,
                        role,
                        workspace_id,
                        spawn_tool_call_id,
                        initial_effect_seq,
                        initial_history_cursor: CompletionCursorV4 {
                            cut: initial_history_cut,
                            history_seq: initial_history_seq,
                        },
                    },
                )
                .await?;
                self.members.insert(thread_id, member);
            }
            ExportCommand::SkillsDiscovered { thread_id, report } => {
                ensure!(
                    self.members.contains_key(&thread_id),
                    "skill discovery arrived for unregistered thread {thread_id}"
                );
                self.write_event(
                    Some(thread_id.clone()),
                    EventSourceV4::default(),
                    EventBodyV4::SkillsDiscovered {
                        thread_id,
                        source_fingerprint: report.source_fingerprint,
                        sources: report.sources,
                        winners: report.winners,
                        warnings: report.warnings,
                        complete: report.complete,
                    },
                )
                .await?;
            }
            ExportCommand::LiveHandoff(handoff) => {
                self.handle_live_handoff(*handoff).await?;
            }
            ExportCommand::Finalize { .. } => {}
        }
        Ok(())
    }

    async fn handle_live_handoff(&mut self, handoff: LiveHandoff) -> Result<()> {
        let LiveHandoff {
            thread_id,
            effect_seq,
            lifecycle,
            history,
            current_owner_id,
            current_revision,
        } = handoff;
        let member = self
            .members
            .get_mut(&thread_id)
            .with_context(|| format!("live handoff arrived for unregistered thread {thread_id}"))?;
        let effect_fp =
            super::types::handoff_fingerprint(&lifecycle, &current_owner_id, current_revision);
        if let Some(prev_fp) = member.admitted_effects.get(&effect_seq) {
            ensure!(
                *prev_fp == effect_fp,
                "conflicting lifecycle redelivery for thread {thread_id} at effect_seq {effect_seq}"
            );
            return Ok(());
        }
        let previous = member
            .admitted_effects
            .last_key_value()
            .map_or(member.initial_effect_seq, |(sequence, _)| *sequence);
        ensure!(
            previous.checked_add(1) == Some(effect_seq),
            "lifecycle effect gap for thread {thread_id}: after {previous}, got {effect_seq}"
        );

        member.admitted_effects.insert(effect_seq, effect_fp);
        if !lifecycle.is_empty() {
            self.write_event(
                Some(thread_id.clone()),
                EventSourceV4 {
                    effect_seq: Some(effect_seq),
                    current_owner_id: Some(current_owner_id),
                    current_revision: Some(current_revision),
                    ..Default::default()
                },
                EventBodyV4::ExecutionLifecycle {
                    facts: lifecycle.to_vec(),
                },
            )
            .await?;
        }

        self.export_history_for_member(&thread_id, history.as_ref())
            .await?;
        Ok(())
    }

    async fn export_history_for_member(
        &mut self,
        thread_id: &str,
        cut: &dyn RunHistoryWindow,
    ) -> Result<()> {
        let mut pivot = self
            .members
            .get(thread_id)
            .with_context(|| format!("missing member {thread_id}"))?
            .exported_history_seq;
        if pivot >= cut.position().sequence {
            return Ok(());
        }
        // The writer exhausts a window before handling the next command; any
        // failed page is terminal. Keep the issuing reader for the entire scan.
        loop {
            let page = export_history_originals_window(cut, pivot, &mut self.blob_sink).await?;
            for record in page.records {
                let sequence = record
                    .source
                    .history_event_seq
                    .context("exported History original omitted its event sequence")?;
                let event_id = record
                    .source
                    .history_event_id
                    .clone()
                    .context("exported History original omitted its event identity")?;
                let member = self
                    .members
                    .get_mut(thread_id)
                    .with_context(|| format!("missing member {thread_id}"))?;
                if let Some((previous_id, previous_fp)) = member.completions_by_seq.get(&sequence) {
                    ensure!(
                        *previous_id == event_id
                            && *previous_fp == record.header_payload_fingerprint,
                        "conflicting History original at ({thread_id}, seq={sequence})"
                    );
                    continue;
                }
                self.write_event(
                    Some(thread_id.to_string()),
                    record.source,
                    EventBodyV4::Completion {
                        header: Box::new(record.header),
                        atom: Box::new(record.atom),
                        payload: record.payload,
                        contents_manifest: record.contents_manifest,
                    },
                )
                .await?;
                self.members
                    .get_mut(thread_id)
                    .expect("writer owns this member")
                    .completions_by_seq
                    .insert(sequence, (event_id, record.header_payload_fingerprint));
            }
            if !page.has_more {
                let member = self
                    .members
                    .get_mut(thread_id)
                    .with_context(|| format!("missing member {thread_id}"))?;
                member.exported_history_seq = cut.position().sequence;
                member.last_history_cut = cut.position().cut.clone();
                return Ok(());
            }
            ensure!(
                page.next_pivot > pivot,
                "History original page did not advance"
            );
            pivot = page.next_pivot;
            tokio::task::yield_now().await;
        }
    }

    /// `verified_through_effect` bounds the reconciliation of this member's
    /// committed run ledger. It is not the effect where an inference ran. Rows
    /// with no verified member/ledger boundary keep their effect sequence null.
    async fn export_ledger_member(
        &mut self,
        calls: &dyn RunLedgerSource,
        thread_id: &str,
        summary: &mut any_agent::thread::UsageSummary,
        registered: bool,
        verified_through_effect: Option<u64>,
        trace_failure: &mut Option<CaptureError>,
    ) -> Result<bool> {
        let mut after = None;
        loop {
            let entries = calls
                .read_page(thread_id, &self.run_id, after.as_ref(), summary)
                .await?;
            if entries.is_empty() {
                return Ok(after.is_some());
            }
            for entry in entries {
                let record = entry.billing;
                ensure!(
                    record.inference_id == entry.position.inference_id,
                    "call ledger position disagrees with the inference identity"
                );
                if let Some(previous) = &after {
                    ensure!(
                        (previous.recorded_at, previous.inference_id.as_str())
                            < (
                                entry.position.recorded_at,
                                entry.position.inference_id.as_str()
                            ),
                        "call ledger page did not advance its cursor"
                    );
                }
                self.usage.record(&record);
                after = Some(entry.position);
                if registered
                    && self.events.can_append()
                    && let Err(error) = self
                        .write_event(
                            Some(thread_id.to_owned()),
                            EventSourceV4 {
                                effect_seq: verified_through_effect,
                                turn_id: entry.turn_id,
                                ..Default::default()
                            },
                            EventBodyV4::InferenceFinished {
                                status: entry.status.to_owned(),
                                auxiliary: matches!(
                                    record.purpose.as_deref(),
                                    Some("title" | "review" | "compaction")
                                ),
                                billing: Box::new(record),
                            },
                        )
                        .await
                {
                    trace_failure.get_or_insert_with(|| {
                        CaptureError::new("exportWriteFailed", error.to_string())
                    });
                }
            }
        }
    }

    async fn handle_finalize(
        &mut self,
        evidence: RunSettlement,
        calls: &dyn RunLedgerSource,
    ) -> FinalizeWriterOutcome {
        let mut capture_failure = self.queue.fatal_error();
        let progress = self.queue.batch_progress();
        let snapshots = {
            let guard = self
                .shared_members
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.members.clone()
        };
        let calls_ticket = verified_calls_ticket(calls);
        let (settlement, mut artifacts) =
            project_evidence(&self.run_id, Some(&evidence), &snapshots, calls_ticket);

        let mut usage_by_thread = BTreeMap::new();
        let mut sealed_member_cuts = Vec::with_capacity(snapshots.len());
        let mut ledger_error = None;
        let mut ledger_members_complete = settlement.status == CoverageStatus::Complete;
        let applicable = settlement.status != CoverageStatus::NotApplicable;
        let reported_members: BTreeMap<_, _> = settlement
            .members
            .iter()
            .map(|member| (member.thread_id.as_str(), member))
            .collect();

        if applicable {
            progress.report_unwritten(&mut artifacts);
            let root_count = snapshots
                .values()
                .filter(|member| member.parent_thread_id.is_none())
                .count();
            if self.members.is_empty()
                || root_count != 1
                || reported_members.len() != settlement.members.len()
            {
                artifacts.record(CoverageReasonCode::MemberRegistration, None);
                ledger_members_complete = false;
            }
            for thread_id in reported_members.keys() {
                if !snapshots.contains_key(*thread_id) {
                    artifacts.record(CoverageReasonCode::MemberRegistration, Some(thread_id));
                    ledger_members_complete = false;
                }
            }

            for (thread_id, snap) in &snapshots {
                let registered = self.members.contains_key(thread_id);
                let status = reported_members
                    .get(thread_id.as_str())
                    .map(|member| member.status);
                if !registered || status.is_none() {
                    artifacts.record(CoverageReasonCode::MemberRegistration, Some(thread_id));
                    ledger_members_complete = false;
                }

                let final_cut = snap.final_cut.as_ref();
                let spawn_aborted = status == Some(MemberSettlementStatus::SpawnAborted)
                    && snap.spawn_aborted.is_some()
                    && final_cut.is_none()
                    && snap.latest_effect_seq == snap.initial_effect_seq;
                let terminal = spawn_aborted
                    || (status == Some(MemberSettlementStatus::Settled) && final_cut.is_some());
                if !terminal {
                    artifacts.record(CoverageReasonCode::MemberSettlement, Some(thread_id));
                    ledger_members_complete = false;
                }

                let source = final_cut.map_or(&snap.latest_usage, |cut| &cut.summary);
                let through =
                    final_cut.map_or(snap.latest_effect_seq, |cut| cut.through_effect_seq);
                let mut summary = any_agent::thread::UsageSummary {
                    applied_sequence: through,
                    binding: source.binding.clone(),
                    context: source.context.clone(),
                    throughput: source.throughput.clone(),
                    ..Default::default()
                };

                let mut history_complete = false;
                let mut effects_complete = false;
                if let Some(member) = self.members.get(thread_id) {
                    let exported_history_seq = member.exported_history_seq;
                    let last_effect = member
                        .admitted_effects
                        .last_key_value()
                        .map_or(member.initial_effect_seq, |(sequence, _)| *sequence);
                    effects_complete = last_effect == through;
                    if terminal && !effects_complete {
                        artifacts.record(CoverageReasonCode::AcceptedEvents, Some(thread_id));
                    }

                    let history = final_cut
                        .map(|cut| &cut.history)
                        .or_else(|| spawn_aborted.then_some(&snap.latest_history));
                    if let Some(history) = history
                        && self.events.can_append()
                    {
                        let expected = history.position().sequence;
                        let checked: Result<()> = async {
                            ensure!(exported_history_seq <= expected,
                                "history {thread_id} final cut {expected} precedes its exported cursor");
                            let head = history.head().await?;
                            ensure!(head >= expected,
                                "history {thread_id} head {head} is behind final cut {expected}");
                            self.export_history_for_member(thread_id, history.as_ref()).await
                        }.await;
                        match checked {
                            Ok(()) => history_complete = true,
                            Err(error) => {
                                capture_failure.get_or_insert_with(|| {
                                    CaptureError::new(
                                        "historyBackfillFailed",
                                        format!("backfill {thread_id}: {error:#}"),
                                    )
                                });
                            }
                        }
                    }
                }
                if !history_complete {
                    artifacts.record(CoverageReasonCode::History, Some(thread_id));
                }

                // Reading the receipts is independent of History and the output file.
                // An unregistered member cannot emit events but its known receipts
                // still contribute to a partial usage report.
                let verified_through_effect = (status == Some(MemberSettlementStatus::Settled)
                    && final_cut.is_some()
                    && calls_ticket.is_some()
                    && effects_complete
                    && through > snap.initial_effect_seq)
                    .then_some(through);
                let receipt_result = self
                    .export_ledger_member(
                        calls,
                        thread_id,
                        &mut summary,
                        registered,
                        verified_through_effect,
                        &mut capture_failure,
                    )
                    .await;
                let calls_complete = match receipt_result {
                    Ok(had_receipts) => {
                        if had_receipts && verified_through_effect.is_none() {
                            artifacts
                                .record(CoverageReasonCode::InferenceReceipts, Some(thread_id));
                            false
                        } else {
                            true
                        }
                    }
                    Err(error) => {
                        let message = format!("read call ledger for {thread_id}: {error:#}");
                        ledger_error.get_or_insert_with(|| message.clone());
                        capture_failure.get_or_insert_with(|| {
                            CaptureError::new("callLedgerReadFailed", message)
                        });
                        artifacts.record(CoverageReasonCode::InferenceReceipts, Some(thread_id));
                        false
                    }
                };

                if terminal
                    && history_complete
                    && effects_complete
                    && calls_complete
                    && self.events.can_append()
                    && !self.failed_members.contains(thread_id)
                {
                    let member = &self.members[thread_id];
                    let completion_cursor = CompletionCursorV4 {
                        cut: member.last_history_cut.clone(),
                        history_seq: member.exported_history_seq,
                    };
                    let (status, aborted, error) = if spawn_aborted {
                        (Some("aborted".to_owned()), true, snap.spawn_aborted.clone())
                    } else {
                        let cut = final_cut.expect("settled member has a final cut");
                        (cut.status.clone(), cut.aborted, cut.error.clone())
                    };
                    match self
                        .write_event(
                            Some(thread_id.clone()),
                            EventSourceV4 {
                                effect_seq: Some(through),
                                history_event_seq: Some(completion_cursor.history_seq),
                                ..Default::default()
                            },
                            EventBodyV4::ThreadSealed {
                                thread_id: thread_id.clone(),
                                through_effect_seq: through,
                                history_cut: completion_cursor.clone(),
                                summary: Box::new(summary.clone()),
                                status,
                                aborted,
                                error,
                            },
                        )
                        .await
                    {
                        Ok(()) => sealed_member_cuts.push(SealedMemberCutV4 {
                            thread_id: thread_id.clone(),
                            agent_id: snap.agent_id.to_string(),
                            parent_agent_id: snap.parent_agent_id.clone(),
                            role: snap.role.clone(),
                            through_effect_seq: through,
                            history_cut: completion_cursor,
                            aborted,
                            sealed: true,
                        }),
                        Err(error) => {
                            capture_failure.get_or_insert_with(|| {
                                CaptureError::new("exportWriteFailed", error.to_string())
                            });
                        }
                    }
                }

                usage_by_thread.insert(thread_id, summary);
            }

            if calls_ticket.is_none() {
                ledger_error
                    .get_or_insert_with(|| "call ledger has no verified run target".to_owned());
                artifacts.record(CoverageReasonCode::InferenceReceipts, None);
            }
        }

        let inputs: Vec<_> = usage_by_thread
            .iter()
            .map(|(thread_id, summary)| ThreadUsageInput {
                thread_id,
                through_effect_seq: summary.applied_sequence,
                summary,
            })
            .collect();
        let built_usage = self
            .usage
            .finish(ledger_members_complete, ledger_error, &inputs);

        if applicable
            && settlement.status == CoverageStatus::Complete
            && artifacts.coverage_reasons.is_empty()
            && capture_failure.is_none()
            && sealed_member_cuts.len() == self.members.len()
            && built_usage.reconciled
        {
            match self
                .write_event(
                    None,
                    EventSourceV4::default(),
                    EventBodyV4::RunSealed {
                        members: sealed_member_cuts,
                        reconciled: true,
                        reconcile_error: built_usage.reconcile_error.clone(),
                        trace_complete: true,
                        usage_complete: built_usage.usage_complete,
                        cost_complete: built_usage.cost_complete,
                    },
                )
                .await
            {
                Ok(()) => self.sealed = true,
                Err(error) => {
                    capture_failure =
                        Some(CaptureError::new("exportWriteFailed", error.to_string()));
                }
            }
        }

        let events_sha256 = match self.events.finish().await {
            Ok(digest) => digest,
            Err(error) => {
                capture_failure.get_or_insert_with(|| {
                    CaptureError::new("exportFileUnconfirmed", format!("{error:#}"))
                });
                None
            }
        };
        let last_stable_event_seq = events_sha256.as_ref().and(self.last_event_seq);
        let trace_complete = self.sealed && events_sha256.is_some();
        if applicable {
            artifacts.status = if trace_complete {
                CoverageStatus::Complete
            } else {
                CoverageStatus::Partial
            };
            if !trace_complete {
                artifacts.record(CoverageReasonCode::TraceSeal, None);
            }
        }
        artifacts.capture_error = capture_failure;
        progress.describe_unwritten(&mut artifacts);
        let reason = if trace_complete || !applicable {
            None
        } else {
            Some(artifacts.capture_error.as_ref().map_or_else(
                || "run export coverage or settlement was incomplete".to_owned(),
                |error| error.message.clone(),
            ))
        };

        FinalizeWriterOutcome {
            trace_complete,
            usage_complete: applicable && built_usage.usage_complete,
            cost_complete: applicable && built_usage.cost_complete,
            trace: TraceSummaryV4 {
                events_path: EVENTS_REL_PATH.to_string(),
                events_sha256,
                event_count: last_stable_event_seq.unwrap_or(0),
                last_event_seq: last_stable_event_seq,
                sealed: trace_complete,
                reason,
            },
            usage: (!inputs.is_empty()).then_some(built_usage.export),
            settlement,
            artifacts,
        }
    }

    async fn write_event(
        &mut self,
        thread_id: Option<String>,
        source: EventSourceV4,
        body: EventBodyV4,
    ) -> Result<()> {
        let event_seq = self.next_event_seq;
        let next_event_seq = event_seq.checked_add(1).context("event_seq overflow")?;
        let event = EventV4 {
            schema_version: EVENTS_SCHEMA_VERSION,
            run_id: self.run_id.clone(),
            event_seq,
            body,
            emitted_at: format_utc_rfc3339(SystemTime::now()),
            thread_id,
            source,
        };
        let mut line = serde_json::to_vec(&event).context("serialize EventV4 line")?;
        line.push(b'\n');
        self.events.append(&line).await?;
        self.next_event_seq = next_event_seq;
        self.last_event_seq = Some(event_seq);
        Ok(())
    }
}
