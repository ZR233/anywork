//! Drive the projection from committed Thread and storage progress.

use super::directory;
use super::live_owner::{DisplayInputs, HandoffMode, LiveOwner, PendingHandoff};
use super::registry::ObservationServices;
use super::slot::ObservationSlot;
use crate::studio::runtime::statistics::{ThreadStatisticsFrame, ThreadStatisticsObservation};
use crate::studio::storage::thread_writer::HistoryChannel;
use crate::{ThreadRuntimeLiveUsage, ThreadRuntimeUsageState};
use any_agent::thread::{
    AgentHost, AttemptStatus, ExecutionPhase, HistoryExport, ThreadLifecycle, ThreadSnapshot,
    ToolCleanupFailure,
};
use anyhow::{Context, Result};
use pl_studio_statistics::AgentStatisticsSnapshot;
use std::sync::Arc;
use tokio::sync::{Notify, watch};

/// Agent 快照的前台状态 → 线程实时用量。差分只在唯一统计服务里做一次；这里只确认前台
/// attempt 仍是 Core 当前运行的 attempt，再原样映射区间速率、上下文与观测序号。
fn live_usage(
    snapshot: &ThreadSnapshot,
    statistics: &AgentStatisticsSnapshot,
) -> Option<ThreadRuntimeLiveUsage> {
    let active = statistics.active.as_ref()?;
    let attempt = snapshot.attempts.last()?;
    if attempt.attempt_id != active.run_id
        || attempt.status != AttemptStatus::Running
        || snapshot
            .execution
            .as_ref()
            .is_some_and(|execution| execution.phase == ExecutionPhase::Stopping)
    {
        return None;
    }
    Some(ThreadRuntimeLiveUsage {
        turn_id: attempt.turn_id.clone(),
        attempt_id: active.run_id.clone(),
        completion_tokens: active.live_rate.as_ref().map(|rate| rate.interval_tokens),
        response_millis: active.live_rate.as_ref().map(|rate| rate.interval_millis),
        latest_context_tokens: active.context_used_tokens,
        state: ThreadRuntimeUsageState::Live,
        observation_sequence: active.source_sequence,
    })
}

#[derive(Clone, Default)]
pub(in crate::studio::runtime) struct Progress {
    pub(super) initialized: bool,
    pub(super) applied: u64,
    /// Newest commit this projection owner had handed over when it applied `applied`.
    ///
    /// The durable barrier of a settled observation waits for exactly this ticket. It is not the
    /// absolute commit watermark: a Thread re-activated in this process starts from a fresh reliable
    /// channel whose commits are already durable, so waiting for the checkpoint's sequence would wait
    /// for a watermark that can never move.
    pub(super) handoff: u64,
    pub(super) error: Option<Arc<anyhow::Error>>,
    pub(super) finished: bool,
}

pub(super) struct WorkerState {
    #[cfg(test)]
    pub(super) projection_passes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(super) display_passes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(super) fail_terminal_display: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub(super) terminal_display_failures: std::sync::atomic::AtomicUsize,
    /// Frozen at observer installation, before any asynchronous history preparation can finish late.
    pub(super) native_directory: Option<crate::studio::directory_state::NativeAgentObservation>,
    pub(super) deletion: tokio_util::sync::CancellationToken,
    pub(super) join_failure: std::sync::Mutex<Option<Arc<anyhow::Error>>>,
    pub(super) terminal_transfer: Arc<
        std::sync::Mutex<Option<Arc<crate::thread_assembler::review_dispatch::TerminalDelivery>>>,
    >,
    pub(super) progress: watch::Sender<Progress>,
    pub(super) retry: Notify,
    pub(super) display_request: watch::Sender<u64>,
    pub(super) display_failure: watch::Sender<Option<(u64, Arc<anyhow::Error>)>>,
    /// The Thread's reliable admission channel, shared with its history writer.
    ///
    /// An explicit synchronization asks the writer that took the projection's handoff how far
    /// it is durable. Live processing never waits for that barrier. The handle is captured
    /// here, at observation time, so the barrier observes the very incarnation the writer admits
    /// into instead of a channel that a cleanly detached predecessor already released.
    pub(super) channel: Arc<HistoryChannel>,
    /// Explicit reconciliation is observation only, even when it catches a newly committed Turn.
    pub(super) reconciliation_through: Arc<std::sync::atomic::AtomicU64>,
    pub(super) observed_before_execution: bool,
    pub(super) bus: std::sync::Mutex<Option<crate::timeline::MetaEventBus>>,
}
fn product_revision(
    snapshot: &ThreadSnapshot,
) -> (
    u64,
    ThreadLifecycle,
    Option<any_agent::thread::ActiveExecution>,
) {
    (
        snapshot.commit_sequence,
        snapshot.lifecycle,
        snapshot.execution.clone(),
    )
}

#[derive(Default)]
struct CleanupSources {
    tools: Vec<ToolCleanupFailure>,
    model: Option<Arc<any_agent::model::ModelError>>,
}

impl CleanupSources {
    fn update(&mut self, snapshot: &ThreadSnapshot) -> bool {
        let tools = &snapshot.tool_cleanup.failures;
        let model = snapshot.runtime_bundle.model_cleanup_failure.as_ref();
        let same_model = match (&self.model, model) {
            (Some(previous), Some(current)) => Arc::ptr_eq(previous, current),
            (None, None) => true,
            _ => false,
        };
        if same_model
            && self.tools.len() == tools.len()
            && self.tools.iter().zip(tools).all(|(previous, current)| {
                previous.tool_id == current.tool_id && Arc::ptr_eq(&previous.error, &current.error)
            })
        {
            return false;
        }
        self.tools.clone_from(tools);
        self.model = model.cloned();
        true
    }
}

pub(super) async fn run(
    projector: ObservationServices,
    id: String,
    thread: AgentHost,
    state: Arc<WorkerState>,
    recovered_through: u64,
    slot: Arc<ObservationSlot>,
) {
    use futures::FutureExt;
    let mut updates = thread.subscribe();
    // 实时用量只来自唯一统计服务的 Agent 快照（它拥有每个 Native 执行的低层转发任务）；
    // 目录暂不认识该 thread 或服务已关闭时没有实时用量，不阻塞投影。
    let mut agent_statistics: Option<ThreadStatisticsObservation> = None;
    let mut statistics: Option<ThreadStatisticsFrame> = None;
    let mut statistics_closed = false;
    let mut handoff = state.channel.subscribe();
    let mut display_requests = state.display_request.subscribe();
    let mut current = updates
        .next_shared()
        .await
        .expect("a new Thread subscription has a baseline");
    let continuous = state.observed_before_execution;
    let mut worker = ProjectionWorker {
        services: projector,
        id,
        thread,
        state,
        recovered_through,
        slot,
        live: None,
        live_floor: recovered_through,
        continuous,
    };
    // Execution preparation and retirement can change without a history commit. The directory must
    // follow that identity as well as committed facts, but not pay for preview-only publications.
    // The live projection still follows every owner snapshot through the same single publisher.
    let mut projected = None;
    let mut cleanup_sources = CleanupSources::default();
    let cleanup_id = format!("tool-cleanup:{}", worker.id);
    let mut cleanup_initialized = false;
    loop {
        #[cfg(test)]
        worker
            .state
            .projection_passes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if cleanup_sources.update(&current) || !cleanup_initialized {
            worker.publish_cleanup(&cleanup_id, &cleanup_sources);
            cleanup_initialized = true;
        }
        let revision = product_revision(&current);
        let products = projected.as_ref() != Some(&revision);
        let history = handoff.borrow_and_update().clone();
        // The projection stays isolated behind `catch_unwind`, so a panicking projection is
        // still reported as an error instead of taking down the observation worker.
        // A closed physical owner hands its final Current to the independent JSON writer before
        // archive reconciliation. A failed History write cannot postpone that final save/join.
        let mut current_close = if current.lifecycle == ThreadLifecycle::Closed {
            if let Some(live) = worker.live.as_ref() {
                Some(
                    live.retained
                        .store
                        .close_current(
                            &worker.thread,
                            crate::thread_assembler::ClosePurpose::Preserve,
                        )
                        .await,
                )
            } else {
                None
            }
        } else {
            None
        };
        if agent_statistics.is_none() && !statistics_closed {
            match worker.services.statistics.observe_thread(&worker.id) {
                Ok(Some(subscription)) => agent_statistics = Some(subscription),
                Ok(None) => {}
                Err(crate::studio::runtime::statistics::StatisticsQueryError::Closed) => {
                    statistics_closed = true;
                }
                Err(error) => {
                    tracing::debug!(
                        %error,
                        thread = %worker.id,
                        "agent statistics subscription unavailable"
                    );
                }
            }
        }
        let rate = statistics
            .as_ref()
            .and_then(|statistics| live_usage(&current, &statistics.statistics));
        let display = DisplayInputs {
            history: &history,
            committed_usage: statistics.as_ref().and_then(|frame| frame.usage.as_ref()),
            incomplete_usage: statistics.as_ref().is_some_and(|frame| {
                frame.statistics.health.read_failed || frame.statistics.health.statistics_gap
            }),
            live_usage: rate.as_ref(),
        };
        let mut result = std::panic::AssertUnwindSafe(worker.project(&current, products, &display))
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Thread product projection panicked")));
        if current.lifecycle == ThreadLifecycle::Closed
            && current_close.is_none()
            && let Some(live) = worker.live.as_ref()
        {
            current_close = Some(
                live.retained
                    .store
                    .close_current(
                        &worker.thread,
                        crate::thread_assembler::ClosePurpose::Preserve,
                    )
                    .await,
            );
        }
        if let Some(Err(close)) = current_close {
            result = Err(match result {
                Ok(()) => close,
                Err(archive) => {
                    archive.context(format!("independent Current close also failed: {close:#}"))
                }
            });
        }
        match result {
            Ok(()) => {
                worker.continuous = true;
                if products {
                    projected = Some(revision);
                }
                let finished = current.lifecycle == ThreadLifecycle::Closed;
                worker.state.progress.send_replace(Progress {
                    initialized: true,
                    applied: current.commit_sequence,
                    handoff: worker.state.channel.handoff_ticket(),
                    error: None,
                    finished: false,
                });
                if finished {
                    // 固定目标 ticket：只等待本次观察已受理的产品写入，不等待整个系统空闲。
                    let target = worker.services.writer.admitted_ticket();
                    match worker.services.writer.flush_through(target).await {
                        Ok(()) => {
                            if let (Some(exporter), Some(live)) =
                                (&worker.services.run_export, &worker.live)
                                && exporter.is_member(&worker.id)
                            {
                                let status_value =
                                    crate::studio::thread_projection::status(&current);
                                let status = serde_json::to_value(status_value)
                                    .ok()
                                    .and_then(|value| value.as_str().map(str::to_owned));
                                let (aborted, error) = match &current.input_execution {
                                    any_agent::thread::input::InputExecution::Failed { error } => {
                                        (false, Some(error.to_string()))
                                    }
                                    any_agent::thread::input::InputExecution::Interrupting {
                                        ..
                                    } => (true, None),
                                    _ => (false, None),
                                };
                                let (history_cut, history_seq) =
                                    match live.history_reader.capture_position().await {
                                        Ok(position) => position,
                                        Err(error) => {
                                            worker.state.progress.send_modify(|progress| {
                                                progress.error = Some(Arc::new(error.into()));
                                                progress.finished = true;
                                            });
                                            return;
                                        }
                                    };
                                exporter.record_thread_final_cut(
                                    pl_studio_protocol::run_capture::RetiredThreadCut {
                                        thread_id: worker.id.clone(),
                                        through_effect_seq: current.commit_sequence,
                                        history: std::sync::Arc::new(live.history_reader.clone()),
                                        position:
                                            pl_studio_protocol::run_capture::CapturedHistory {
                                                cut: history_cut,
                                                sequence: history_seq,
                                            },
                                        summary: current.usage_summary.clone(),
                                        status,
                                        aborted,
                                        error,
                                    },
                                );
                            }
                            if let Some(live) = &worker.live
                                && let Err(error) = live
                                    .retained
                                    .store
                                    .close_current(
                                        &worker.thread,
                                        crate::thread_assembler::ClosePurpose::Preserve,
                                    )
                                    .await
                            {
                                worker.state.progress.send_modify(|progress| {
                                    progress.error = Some(Arc::new(error));
                                    progress.finished = true;
                                });
                                return;
                            }
                            worker
                                .state
                                .progress
                                .send_modify(|progress| progress.finished = true);
                            return;
                        }
                        Err(error) => {
                            worker.continuous = false;
                            worker.live_floor = worker.live_floor.max(current.commit_sequence);
                            worker
                                .state
                                .reconciliation_through
                                .fetch_max(worker.live_floor, std::sync::atomic::Ordering::AcqRel);
                            worker.state.progress.send_modify(|progress| {
                                progress.error = Some(Arc::new(anyhow::Error::new(error)));
                                progress.finished = false;
                            });
                        }
                    }
                }
            }
            Err(error) => {
                // Archive faults do not revoke the original Current publisher. Its latest RAM
                // preview and State keep following this physical owner without a history read.
                if let Some(live) = worker.live.as_mut() {
                    live.publish_display(&current, &display);
                    live.retained
                        .projection
                        .confirm_sources(history.committed_sequence);
                }
                worker.continuous = false;
                worker.live_floor = worker.live_floor.max(current.commit_sequence);
                worker
                    .state
                    .reconciliation_through
                    .fetch_max(current.commit_sequence, std::sync::atomic::Ordering::AcqRel);
                worker
                    .state
                    .progress
                    .send_modify(|progress| progress.error = Some(Arc::new(error)));
            }
        }
        if current.lifecycle == ThreadLifecycle::Closed {
            tokio::select! {
                () = worker.state.retry.notified() => {}
                _ = handoff.changed() => {}
            }
            current = worker.thread.snapshot_shared();
            continue;
        }
        loop {
            tokio::select! {
                () = worker.state.retry.notified() => {
                    current = worker.thread.snapshot_shared();
                    break;
                }
                _ = display_requests.changed() => {}
                // The writer can need this owner to take over a deferred admission even when
                // Core has not published a new frame.
                _ = handoff.changed() => {
                    current = worker.thread.snapshot_shared();
                    break;
                }
                () = async {
                    match worker.live.as_mut() {
                        Some(live) => live.model_changed().await,
                        None => std::future::pending::<()>().await,
                    }
                } => {}
                event = async { agent_statistics.as_mut()?.next().await }, if agent_statistics.is_some() => {
                    statistics = event;
                    if statistics.is_none() {
                        agent_statistics = None;
                        statistics_closed = true;
                    }
                }
                update = updates.next_shared() => {
                    if let Some(snapshot) = update {
                        current = snapshot;
                    } else {
                        // The final Closed snapshot can outlive the subscription. Process it on
                        // the reliable path so Current and History still finish on close.
                        let final_snapshot = worker.thread.snapshot_shared();
                        if final_snapshot.lifecycle == ThreadLifecycle::Closed {
                            current = final_snapshot;
                            break;
                        }
                        worker.continuous = false;
                        worker.live_floor = worker.live_floor.max(final_snapshot.commit_sequence);
                        worker.state.reconciliation_through.fetch_max(worker.live_floor, std::sync::atomic::Ordering::AcqRel);
                        worker.state.progress.send_modify(|progress| progress.error = Some(Arc::new(anyhow::anyhow!("Thread subscription ended before its final projection"))));
                        tokio::select! {
                            () = worker.state.retry.notified() => {}
                            _ = handoff.changed() => {}
                        }
                        current = worker.thread.snapshot_shared();
                    }
                    break;
                }
            }

            // Display-only inputs use the last accepted owner frame. Do not acknowledge a
            // pending change on the History channel, or replace a reliable pass with this one.
            if let Some(live) = worker.live.as_mut() {
                let history = handoff.borrow().clone();
                let live_usage = statistics
                    .as_ref()
                    .and_then(|statistics| live_usage(&current, &statistics.statistics));
                let display = DisplayInputs {
                    history: &history,
                    committed_usage: statistics.as_ref().and_then(|frame| frame.usage.as_ref()),
                    incomplete_usage: statistics.as_ref().is_some_and(|frame| {
                        frame.statistics.health.read_failed
                            || frame.statistics.health.statistics_gap
                    }),
                    live_usage: live_usage.as_ref(),
                };
                live.publish_display(&current, &display);
            }
        }
    }
}

/// Everything one Thread's observation worker carries across a projection: the product services, the
/// owner handle it reads committed effects from, its progress and retry channel, the feed it
/// broadcasts on and the live projection it folds into.
///
/// Keeping this as one domain value is what lets the worker project without threading nine
/// independent arguments through every call; the live projection above stays a pure function of one
/// effect.
struct ProjectionWorker {
    services: ObservationServices,
    id: String,
    thread: AgentHost,
    state: Arc<WorkerState>,
    /// Committed watermark the Thread already had when this projection was seeded. Terminal reports
    /// for Turns at or below it are repairs, not fresh continuations, so they do not wake a parent.
    recovered_through: u64,
    slot: Arc<ObservationSlot>,
    live: Option<LiveOwner>,
    /// Commits already visible at installation or across an observation failure cannot first-send.
    live_floor: u64,
    continuous: bool,
}

async fn transfer_terminal(services: &ObservationServices, state: &WorkerState) -> Result<()> {
    let pending = state
        .terminal_transfer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(pending) = pending else {
        return Ok(());
    };
    let channel = pending
        .channel
        .as_ref()
        .context("terminal transfer has no history channel")?;
    anyhow::ensure!(
        channel.handoff_ticket() >= pending.sequence
            || channel.delivery_retry_mark().0 >= pending.sequence,
        "terminal transfer precedes handoff"
    );
    services
        .require_session(&pending.thread.id)?
        .start_terminal_delivery(pending.clone())
        .await?;
    let mut slot = state
        .terminal_transfer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, &pending))
    {
        *slot = None;
    }
    Ok(())
}

/// Waits until the history writer's durable watermark covers the handoff ticket `sequence`.
///
/// This deliberately does not use `Thread::flush`. That barrier targets *every commit the owner has
/// admitted*, including ones this projection has not handed over yet, and the writer refuses to save
/// a fact no projection holds — so an observer waiting on it would wait for its own next step, and
/// the request itself travels through the owner's command queue, which a running Turn only reaches at
/// its own safety points. Waiting for this projection's own handoff ticket asks for exactly the
/// commits it already prepared, in the order they were prepared, so it always completes, and a
/// channel that never saw a handoff (`0`) is trivially durable instead of waiting for a watermark a
/// re-activated Thread's fresh channel can no longer move.
///
/// The writer publishes its terminal diagnostic on the same channel, so a storage failure ends this
/// barrier with the real reason instead of hanging on a watermark that can no longer advance.
pub(super) async fn await_history_durable(
    channel: &HistoryChannel,
    id: &str,
    sequence: u64,
) -> Result<()> {
    channel.await_handoff_durable(id, sequence).await
}

/// The write this owner owes work on next: the retained handoff first, then the reliable queue.
///
/// The retained batch wins even when its queue entry has already left the unprojected set — the
/// owner still owes its report and handoff — and queue work is only picked up with no batch
/// retained, so a retry never depends on the queue still listing the commit.
fn next_projection_write(
    pending: &Option<PendingHandoff>,
    channel: &HistoryChannel,
) -> Option<Arc<HistoryExport>> {
    pending
        .as_ref()
        .map(|pending| Arc::clone(&pending.write))
        .or_else(|| channel.next_unprojected())
}

/// Resolves the association from the resident directory, reading storage on a cache miss.
async fn product_association(services: &ObservationServices, id: &str) -> Result<crate::Thread> {
    if let Some(thread) = services.events.thread_snapshot(id)? {
        return Ok(thread);
    }
    let association = services
        .store
        .read_thread(id)
        .await?
        .context("observed Thread has no product association")?;
    Ok(crate::Thread::from(association))
}

// The worker carries the projection owner, its feed and the product watermark across one projection;
// splitting them into a context struct would only hide the same state behind one more indirection.
impl ProjectionWorker {
    fn publish_cleanup(&self, issue_id: &str, sources: &CleanupSources) {
        let issue = (!sources.tools.is_empty() || sources.model.is_some()).then(|| {
            crate::studio::StudioRecoveryIssue {
                id: issue_id.to_owned(),
                scope: crate::studio::StudioRecoveryIssueScope::Thread,
                category: crate::studio::StudioRecoveryIssueCategory::ToolCatalog,
                impact: crate::studio::StudioRecoveryImpact::Advisory,
                action: crate::studio::StudioRecoveryIssueAction::Retry,
                workspace_id: None,
                thread_id: Some(self.id.clone()),
                worktree: None,
                message: sources
                    .tools
                    .iter()
                    .map(|failure| format!("{}: {}", failure.tool_id, failure.error))
                    .chain(
                        sources
                            .model
                            .iter()
                            .map(|error| format!("Model session: {error}")),
                    )
                    .collect::<Vec<_>>()
                    .join("; "),
            }
        });
        self.services
            .recovery
            .update_if_current(issue_id, issue, || {
                self.services
                    .session_of(&self.id)
                    .and_then(|session| session.observed_thread(&self.id))
                    .is_some_and(|thread| thread.same_instance(&self.thread))
            });
    }

    /// Takes over every admitted fact this projection owner has not folded yet, projects the current
    /// streaming overlay and, when `products` is set, the product directory and billing facts they
    /// imply.
    ///
    /// The reliable admission queue is the one source of committed work: a fact enters it when core
    /// commits it and leaves it only once this owner folded it *and* the durable store saved it, so
    /// the projection never races the owner's command queue or the disk. Facts the owner had already
    /// folded into the snapshot this projection was seeded from are taken over without being replayed
    /// as live frames.
    ///
    /// # Errors
    /// Returns a projection, storage association or directory failure. The worker reports it through
    /// its progress channel and retries the same watermark instead of skipping a commit.
    async fn project(
        &mut self,
        snapshot: &ThreadSnapshot,
        products: bool,
        display: &DisplayInputs<'_>,
    ) -> Result<()> {
        let Self {
            services,
            id,
            thread,
            state,
            recovered_through,
            slot,
            live,
            live_floor,
            continuous,
            ..
        } = self;
        let recovered_through = *recovered_through;
        transfer_terminal(services, state).await?;
        if !*continuous {
            *live_floor = (*live_floor).max(snapshot.commit_sequence);
        }
        if live.is_none() {
            let product = product_association(services, id).await?;
            *live = Some(
                LiveOwner::open(services, thread, product, Arc::clone(slot), state.clone()).await?,
            );
        }
        let live = live
            .as_mut()
            .expect("live projection owner was just installed");
        live.publish_display(snapshot, display);
        live.first_send &= *continuous;
        // The projection owner is the single producer of realtime content: it folds every admitted
        // fact exactly once, publishes it into the shared session and broadcasts the typed change,
        // whether or not a GUI is open.
        //
        // The association the owner was installed with is what identifies a parent or a billing
        // root; it never changes for a Thread, so a commit does not re-read the directory DTO for it.
        let mut newest_commit_at = 0_i64;
        loop {
            // One projection includes table scans and encoding, not one cheap iterator item.
            // Yield between complete handoffs instead of spending only one cooperative credit
            // per effect; writer progress must not depend on exhausting a whole batch of them.
            tokio::task::yield_now().await;
            // The retained handoff is completed before any new queue work: its write is the very
            // Arc the queue admitted, so even a queue entry that already disappeared cannot make
            // this owner forget or re-project the commit it still owes.
            let retained_mode = live.retained.pending.as_ref().map(|pending| pending.mode);
            let mut next = next_projection_write(&live.retained.pending, &live.channel);
            if next.is_none() {
                let after = live.channel.subscribe().borrow().admitted_sequence;
                if let Some(export) = thread
                    .history_export_page(after, std::num::NonZeroUsize::new(1).unwrap())?
                    .into_iter()
                    .next()
                {
                    let sequence = export.effect.sequence;
                    live.binding.storage.admit_export(id, export.clone())?;
                    // The reliable native queue now owns the original export even if its disk
                    // writer fails. Current saving has no dependency on this acknowledgement.
                    thread.release_history_through(sequence)?;
                    next = next_projection_write(&live.retained.pending, &live.channel);
                }
            }
            let Some(write) = next else {
                break;
            };
            // Core admits effects before publishing its snapshot. Do not cross that publication
            // boundary: after a zero-demand decision, a later receiver registers before capturing a
            // snapshot that must already cover this effect. Otherwise admission could race receiver
            // registration and leave a skipped commit out of both baseline and feed. The existing
            // snapshot watch wakes us when this watermark advances; the reliable queue retains work.
            // A retained batch is retried along its original mode instead of being parked again.
            // finish_pending also checks terminal coverage against this same handle's current cut;
            // neither its frozen transfer nor another observation generation can supply that cut.
            if retained_mode.is_none() && write.effect.sequence > snapshot.commit_sequence {
                break;
            }
            let sequence = write.effect.sequence;
            if let Some(mode) = retained_mode {
                // Same batch, same mode: no re-seed, no re-fold, no re-projection and no
                // re-decided delivery — only the report preparation and the handoff are retried.
                live.finish_pending(services, snapshot).await?;
                if mode == HandoffMode::Live {
                    newest_commit_at = newest_commit_at.max(write.effect.committed_at);
                }
                transfer_terminal(services, state).await?;
                continue;
            }
            if sequence <= recovered_through {
                // A fact the owner committed before this projection existed: it is already part of
                // the snapshot the projection was seeded from, so it is folded for durability only.
                live.advance(services, &write, snapshot, HandoffMode::Behind)
                    .await?;
                transfer_terminal(services, state).await?;
                continue;
            }
            live.advance(services, &write, snapshot, HandoffMode::Live)
                .await?;
            newest_commit_at = newest_commit_at.max(write.effect.committed_at);
            transfer_terminal(services, state).await?;
        }
        live.retained
            .projection
            .confirm_sources(display.history.committed_sequence);
        if live.terminal_display_is_dirty() {
            live.publish_display(snapshot, display);
        }
        if !products {
            return Ok(());
        }
        // The directory DTO is re-read for a product refresh, because a concurrent title, mode or
        // archive operation owns those fields and a preview-only pass must not pay for the lookup.
        let mut product = product_association(services, id).await?;
        product.status = crate::studio::thread_projection::status(snapshot);
        product.updated_at = product.updated_at.max(newest_commit_at);
        // The directory summary is derived from the same reliable owner as the terminal report: the
        // in-memory projection; unobserved old Turns do not trigger a History read.
        let summary = match snapshot
            .turns
            .last()
            .filter(|turn| turn.state != any_agent::thread::TurnState::Running)
        {
            Some(turn) => live
                .retained
                .projection
                .turn_result(&turn.turn_id)
                .and_then(|result| result.final_text()),
            None => None,
        };
        directory::publish(
            services,
            product,
            live.native_directory.as_ref(),
            snapshot,
            summary,
        )
        .await?;
        Ok(())
    }
}
