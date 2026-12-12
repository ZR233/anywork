//! Writer startup, Core callbacks and ordered durable processing.

use super::*;
use crate::coordinator::{HistoryWriterRegistration, ThreadPersistenceCoordinator};
use crate::resource_store::FileResourceStore;
use any_agent::thread::history_sink::HistorySinkHandle;

type ProjectionWorker = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;
pub type AdmissionObserver = Arc<dyn Fn(&Arc<HistoryExport>) + Send + Sync>;

/// Runtime-owned policy for the dependent Native terminal obligation. This runs at the
/// original freeze boundary, and may return one row for the *same* History transaction.
/// It does not own a writer, commit data, or acknowledge the admitted export.
pub trait NativeHistoryProjection: Send + Sync {
    fn terminal_obligation<'a>(
        &'a self,
        original: &'a any_agent::thread::inbox::ThreadMessage,
        state: &'a any_agent::thread::ThreadSnapshot,
        finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
        resources: &'a FileResourceStore,
        recorded_at: i64,
        run_id: any_agent::thread::current::RuntimeEpoch,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<Option<crate::history::HistoryEvent>>> + Send + 'a>,
    >;
}

/// How long one writer incarnation may keep retrying a transient storage conflict before it must
/// report it.
///
/// A short `SQLITE_BUSY`/`SQLITE_LOCKED`/`SQLITE_IOERR` is a self-healing conflict: the accepted
/// effects stay queued in order and the same `step` writes them again, so surfacing the error would
/// turn a conflict that resolves on its own into a terminal persistence failure that blocks the
/// next model admission. Only a conflict that outlives this window — or a structural, constraint
/// or corruption error, which is never retried — is reported and keeps failing the drain.
const RETRYABLE_BUSY_WINDOW: Duration = Duration::from_secs(30);
pub(super) enum Step {
    /// Progress was made; the loop runs another unit immediately.
    Progressed,
    /// Nothing to do yet; every admitted effect already carries its own checkpoint, so the loop
    /// just waits for the next admission or retry notification.
    Idle,
    /// Coalesce until the oldest obligation's fixed deadline, or until notified.
    Coalescing(Instant),
}

struct Registration {
    coordinator: ThreadPersistenceCoordinator,
    owner: usize,
}

struct RegisteredProjection {
    registration: HistoryWriterRegistration,
    native: Arc<dyn NativeHistoryProjection>,
    retained: Arc<dyn std::fmt::Debug + Send + Sync>,
}

pub(super) struct Inner {
    pub(super) thread_id: String,
    registration: Option<Registration>,
    pub(super) history: HistoryStore,
    pub(super) resources: FileResourceStore,
    pub(super) retain_inbox_originals: bool,
    pub(super) native_projection: Option<Arc<dyn NativeHistoryProjection>>,
    // Keep Session's existing retained projection alive until ACK or deletion. Only this
    // lifetime token is cloned into admitted exports; the adapter itself is not queued.
    retained_projection: Option<Arc<dyn std::fmt::Debug + Send + Sync>>,
    pub(super) channel: Arc<HistoryChannel>,
    pub(super) changed: Arc<tokio::sync::Notify>,
    history_observer_stop: tokio::sync::watch::Sender<bool>,
    admission_observer: Option<AdmissionObserver>,
}

async fn retry_notified(inner: &Inner) {
    match &inner.registration {
        Some(registration) => registration.coordinator.retry_notified().await,
        None => std::future::pending().await,
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.history_observer_stop.send_replace(true);
    }
}

/// A committed effect prefix with its exact History event boundary. Convert it to a
/// reader-bound HistoryCut through RunHistoryLease::issue_receipt_window.
#[derive(Debug, Clone)]
pub struct HistoryWriteReceipt {
    pub(super) database_id: String,
    pub(super) effect_sequence: u64,
    pub(super) event_sequence: u64,
}

impl HistoryWriteReceipt {
    pub fn effect_sequence(&self) -> u64 {
        self.effect_sequence
    }

    pub fn event_sequence(&self) -> u64 {
        self.event_sequence
    }

    pub(crate) fn database_id(&self) -> &str {
        &self.database_id
    }
}

/// Cloneable sink attached to one core owner incarnation.
#[derive(Clone)]
pub struct ThreadStorageSink(Arc<Inner>, Option<Arc<str>>);

impl std::fmt::Debug for ThreadStorageSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ThreadStorageSink")
            .field("thread_id", &self.0.thread_id)
            .finish_non_exhaustive()
    }
}

pub(super) fn lock_progress(inner: &Inner) -> std::sync::MutexGuard<'_, Progress> {
    inner
        .channel
        .progress
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Accepted output bytes that can transfer to the operation's durable fact.
fn retained_output_draw(progress: &Progress, operation: &str, want: u64) -> u64 {
    progress
        .operation_output
        .get(operation)
        .map_or(0, |output| output.retained().min(want))
}

/// Transfers already charged output to its producing operation's fact without charging twice.
/// Unrelated facts must fit the remaining budget; they cannot spend another operation's output.
/// The plan is computed before admission mutates either counter.
fn output_transfer_plan(
    progress: &Progress,
    funding: Option<&str>,
    bytes: u64,
) -> (Vec<(String, u64)>, u64) {
    let mut plan = Vec::new();
    let mut covered = 0_u64;
    if let Some(operation) = funding {
        let take = retained_output_draw(progress, operation, bytes);
        if take > 0 {
            covered += take;
            plan.push((operation.to_owned(), take));
        }
    }
    (plan, covered)
}

/// Publishes the current queue state so `wait_for_drain` and the product snapshot never report a
/// Thread as finished while an admitted History export is still queued.
pub(super) fn report(inner: &Inner, progress: &Progress) {
    inner.channel.report(progress);
    let Some(registration) = &inner.registration else {
        return;
    };
    let pending = progress
        .effects
        .front()
        .zip(progress.effects.back())
        .map(|(first, last)| PendingSequenceRange {
            first: first.sequence,
            last: last.sequence,
        });
    debug_assert_eq!(
        pending.map_or(0, PendingSequenceRange::count),
        progress.effects.len() as u64
    );
    let pending_bytes = progress
        .effect_bytes
        .saturating_add(progress.queue_metadata_bytes);
    // Only admitted History exports contribute here. Current has its own writer and dirty bit.
    let pending_operations = progress.effects.len() as u64;
    let max_admitted = progress
        .effects
        .back()
        .map(|queued| queued.sequence)
        .unwrap_or(0);
    let metrics = ThreadPersistenceMetrics {
        fault_generation: progress.fault_generation,
        fault: progress.fault,
        history_admitted_sequence: max_admitted.max(progress.durable),
        history_durable_sequence: progress.durable,
        pending_operations,
        pending_bytes,
        in_flight_bytes: progress.in_flight_bytes,
        oldest_pending_at: progress
            .pending_saved_at
            .first_key_value()
            .map(|(at, _)| *at),
        pressure_paused: progress.pressure_paused,
    };
    registration.coordinator.report(
        &inner.thread_id,
        registration.owner,
        ThreadPersistenceReport {
            pending,
            error: progress.error.clone(),
            metrics,
        },
    );
}

fn clear_recovered_fault(progress: &mut Progress) -> bool {
    if progress.retry_requested && progress.durable >= progress.fault_target {
        progress.error = None;
        progress.fault = None;
        progress.retry_requested = false;
        // The retry named this generation and the fixed target really landed, so an explicit
        // continue would be accepted now: that verified fact is what the UI is allowed to show.
        progress.fault_recovered = true;
        true
    } else {
        false
    }
}

impl ThreadStorageSink {
    pub async fn start_registered(
        history: HistoryStore,
        registration: HistoryWriterRegistration,
        resources: FileResourceStore,
        native_projection: Arc<dyn NativeHistoryProjection>,
        retained_projection: Arc<dyn std::fmt::Debug + Send + Sync>,
    ) -> Result<Self> {
        ensure!(
            registration.thread_id == history.thread_id(),
            "History registration belongs to another Thread"
        );
        let channel = registration.channel.clone();
        Self::start(
            history,
            channel,
            resources,
            Some(RegisteredProjection {
                registration,
                native: native_projection,
                retained: retained_projection,
            }),
            None,
            false,
            None,
        )
        .await
    }

    /// The isolated projection shares the same join gate as the reliable writer. A failed
    /// Core attachment discards the unowned obligation only after the real workers join.
    pub async fn attach_isolated(
        history: HistoryStore,
        channel: Arc<HistoryChannel>,
        resources: FileResourceStore,
        thread: &any_agent::thread::AgentHost,
        projection: ProjectionWorker,
        retain_inbox_originals: bool,
        admission_observer: Option<AdmissionObserver>,
    ) -> Result<()> {
        let sink = Self::start(
            history,
            channel.clone(),
            resources,
            None,
            Some(projection),
            retain_inbox_originals,
            admission_observer,
        )
        .await?;
        if let Err(error) = thread.attach_history(HistorySinkHandle::new(sink)).await {
            channel.stop_and_join_for_deletion().await?;
            return Err(error.into());
        }
        Ok(())
    }

    async fn start(
        history: HistoryStore,
        channel: Arc<HistoryChannel>,
        resources: FileResourceStore,
        registered: Option<RegisteredProjection>,
        projection: Option<ProjectionWorker>,
        retain_inbox_originals: bool,
        admission_observer: Option<AdmissionObserver>,
    ) -> Result<Self> {
        let (registration, native_projection, retained_projection) = match registered {
            Some(RegisteredProjection {
                registration,
                native,
                retained,
            }) => (Some(registration), Some(native), Some(retained)),
            None => (None, None, None),
        };
        let mut workers = channel.workers.lock().await;
        ensure!(
            !channel.stopping.is_cancelled(),
            "history writer is stopping"
        );
        // A preceding incarnation may still be finishing one write. Observe its committed
        // watermark and seed this incarnation while holding the channel's single-writer lease.
        let writer_lease = channel.step_lock.lock().await;
        let (history_observer_stop, mut stop_observer) = tokio::sync::watch::channel(false);
        let inner = Arc::new(Inner {
            thread_id: history.thread_id().to_owned(),
            registration: registration.as_ref().map(|registration| Registration {
                coordinator: registration.coordinator.clone(),
                owner: registration.owner,
            }),
            native_projection,
            retained_projection,
            history,
            resources,
            retain_inbox_originals,
            changed: channel.changed.clone(),
            channel: channel.clone(),
            history_observer_stop,
            admission_observer,
        });
        let mut history_updates = channel.subscribe();
        // Report the shared queue only after this incarnation has initialized its durable fence.
        // Registration alone cannot discharge a predecessor's obligations: this report proves
        // which retained facts are adopted and which have already become durable.
        {
            let progress = lock_progress(&inner);
            report(&inner, &progress);
        }
        drop(writer_lease);
        let observer = Arc::downgrade(&inner);
        let observer_stop = channel.stopping.clone();
        workers.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    result = history_updates.changed() => {
                        if result.is_err() {
                            break;
                        }
                        let Some(inner) = observer.upgrade() else {
                            break;
                        };
                        // Every incarnation must report shared history recovery for itself.
                        // This observer owns no calls watermark or accounting refresh work.
                        let progress = lock_progress(&inner);
                        report(&inner, &progress);
                    },
                    _ = stop_observer.changed() => break,
                    () = observer_stop.cancelled() => break,
                }
            }
        }));
        let worker = inner.clone();
        let watchdog = Arc::downgrade(&inner);
        let watchdog_stop = channel.stopping.clone();
        workers.push(tokio::spawn(async move {
            while let Some(inner) = watchdog.upgrade() {
                inner.channel.detect_stall();
                drop(inner);
                tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(10)) => {},
                        () = watchdog_stop.cancelled() => break,
                }
            }
        }));
        workers.push(tokio::spawn(async move {
            let inner = worker;
            let _registration = registration;
            // 连续可重试失败的起点；任何一次成功的推进都清零。只有持续超过窗口才升级上报。
            let mut retrying_since: Option<Instant> = None;
            loop {
                // A deletion stop is published under progress before cancellation. Finish any
                // current SQL step, then leave without retries or a final preservation write.
                if inner.channel.stopping.is_cancelled() && lock_progress(&inner).deleting {
                    return;
                }
                if inner.channel.stopping.is_cancelled() || Arc::strong_count(&inner) == 1 {
                    let progress = lock_progress(&inner);
                    if progress.effects.is_empty() && progress.error.is_none() {
                        report(&inner, &progress);
                        return;
                    }
                }
                let paused = {
                    let progress = lock_progress(&inner);
                    progress.error.is_some()
                        && !progress.retry_requested
                        && progress.fault != Some(HistoryFault::QueueFull)
                };
                if paused {
                    // 通道可以把一个本 incarnation 自己没失败过的 Thread 标成失败：投影无法完成的
                    // 事实永远不会被交接，writer 因此既不写也不报错。协调器聚合的错误正是进程级
                    // drain 等待的那个事实，所以这里把通道的故障转成协调器可见的错误；否则暂停的
                    // 队列会把停机变成无界等待，而不是带着真实原因的显式失败。
                    {
                        let progress = lock_progress(&inner);
                        report(&inner, &progress);
                    }
                    tokio::select! {
                        () = inner.changed.notified() => {},
                        () = inner.channel.stopping.cancelled() => {},
                    }
                    continue;
                }
                match step(&inner).await {
                    Ok(Step::Progressed) => {
                        retrying_since = None;
                        continue;
                    }
                    Ok(Step::Idle) => {
                        // Upstream preparation and delivery capacity are event-driven.
                        // The existing watchdog owns oldest-undurable stage detection.
                        tokio::select! {
                            () = inner.changed.notified() => {}
                            () = inner.channel.stopping.cancelled() => {}
                        }
                    }
                    Ok(Step::Coalescing(deadline)) => {
                        tokio::select! {
                            () = tokio::time::sleep_until(deadline) => {}
                            () = inner.changed.notified() => {}
                            () = inner.channel.stopping.cancelled() => {}
                        }
                    }
                    Err(error) => {
                        let message = error.to_string();
                        let now = Instant::now();
                        let since = *retrying_since.get_or_insert(now);
                        if !is_retryable_write(&message)
                            || now.saturating_duration_since(since) >= RETRYABLE_BUSY_WINDOW
                        {
                            let kind = HistoryFault::WriteFailed;
                            record_error(
                                &inner,
                                kind,
                                FaultTarget::Queued,
                                message,
                                &safe_error_reasons(&error),
                            );
                            retrying_since = None;
                        } else {
                            note_absorbed_conflict(&inner);
                            tokio::select! {
                                () = tokio::time::sleep(Duration::from_secs(1)) => {},
                                () = retry_notified(&inner) => {},
                                () = inner.channel.stopping.cancelled() => {},
                            }
                        }
                    }
                }
            }
        }));
        if let Some(projection) = projection {
            workers.push(tokio::spawn(projection));
        }
        drop(workers);
        Ok(Self(inner, None))
    }

    pub fn with_export_run(mut self, run_id: &str) -> Self {
        self.1 = Some(Arc::from(run_id));
        self
    }

    /// 该 writer 登记的 run export run id；统计绑定把它作为账本 `run_id` 交给原生回执入口。
    /// 统计 sink 本身由唯一统计服务按 Agent 身份构造，History 与统计生命周期在此解耦。
    pub fn export_run_id(&self) -> Option<Arc<str>> {
        self.1.clone()
    }

    /// Freeze the actual queue tail under the original admission lock. The writer ends
    /// a transaction at this boundary even if producers continue admitting a new suffix.
    pub fn freeze_write_target(&self) -> HistoryWriteTarget {
        self.0
            .channel
            .freeze_write_target(|| Some(self.0.history.durable_head()))
    }

    pub async fn flush_write_target(
        &self,
        target: &HistoryWriteTarget,
    ) -> Result<HistoryWriteReceipt> {
        let effect_sequence = self
            .0
            .channel
            .flush_admitted_prefix(self.thread_id(), target)
            .await?;
        let event_sequence = target
            .event_position()
            .context("committed History target has no event boundary")?;
        Ok(HistoryWriteReceipt {
            database_id: self.0.history.database_id().to_owned(),
            effect_sequence,
            event_sequence,
        })
    }

    pub fn channel(&self) -> &Arc<HistoryChannel> {
        &self.0.channel
    }

    pub fn thread_id(&self) -> &str {
        &self.0.thread_id
    }
}

/// Performs one unit of durable work.
pub(super) async fn step(inner: &Inner) -> Result<Step> {
    let _single_writer = inner.channel.step_lock.lock().await;
    {
        let mut progress = lock_progress(inner);
        // An explicit retry can arrive after an outstanding SQL call completed the fault's
        // fixed fence. Settle it even when no later effect can trigger a commit.
        if clear_recovered_fault(&mut progress) {
            report(inner, &progress);
        }
        // Another attached writer may have failed while this worker waited for step_lock.
        // The pre-lock loop check is not permission to retry that newly published generation.
        if progress.error.is_some()
            && !progress.retry_requested
            && progress.fault != Some(HistoryFault::QueueFull)
        {
            return Ok(Step::Idle);
        }
    }
    let selected = {
        let mut progress = lock_progress(inner);
        let resident_pressure = {
            let index = inner.channel.order_index.lock_state();
            index.resident_blocked
                || HistoryChannel::other_resident_bytes(&progress)
                    .saturating_add(inner.channel.order_index.retained_bytes())
                    .saturating_add(inner.channel.delivery_bytes.load(Ordering::Acquire))
                    >= MAX_HISTORY_THREAD_BYTES
        };
        match batch::select(
            &mut progress,
            Instant::now(),
            inner.channel.process_bytes.load(Ordering::Acquire),
            resident_pressure,
        ) {
            batch::Selection::Idle => return Ok(Step::Idle),
            batch::Selection::Wait(deadline) => return Ok(Step::Coalescing(deadline)),
            batch::Selection::Ready(selected) => selected,
        }
    };
    batch::persist(inner, &selected).await?;
    for candidate in &selected {
        candidate.effect.acknowledge_durable_process_outputs();
        for repair in candidate.effect.process_capture_repairs.iter() {
            repair.acknowledge_verified();
        }
    }
    acknowledge_batch(inner, &selected)?;
    Ok(Step::Progressed)
}

fn acknowledge_batch(inner: &Inner, selected: &[Arc<batch::Effect>]) -> Result<()> {
    let mut progress = lock_progress(inner);
    ensure!(
        progress.effects.len() >= selected.len()
            && progress
                .effects
                .iter()
                .zip(selected)
                .all(|(head, written)| {
                    head.sequence == written.sequence
                        && head
                            .prepared()
                            .is_some_and(|prepared| Arc::ptr_eq(prepared, written))
                }),
        "history queue prefix changed before acknowledgement"
    );
    let mut index = inner.channel.order_index.lock_state();
    let event_sequence = inner.history.durable_head();
    let mut released_bytes = 0_u64;
    for written in selected {
        let committed = progress.effects.pop_front().expect("checked queue prefix");
        let bytes = committed.bytes;
        let prepared_bytes = committed.prepared_bytes;
        progress.release_saved_at(written.effect.committed_at);
        progress.prepared_bytes = progress.prepared_bytes.saturating_sub(prepared_bytes);
        progress.effect_bytes -= bytes;
        released_bytes = released_bytes
            .saturating_add(bytes)
            .saturating_add(PENDING_AGE_METADATA_BYTES);
        progress.durable = committed.sequence;
        if let Some(position) = progress.write_cuts.remove(&committed.sequence) {
            // A freeze either sees this already-selected batch tail or bounds a later batch.
            debug_assert_eq!(
                selected.last().map(|effect| effect.sequence),
                Some(committed.sequence)
            );
            let _ = position.set(event_sequence);
        }
    }
    inner
        .channel
        .order_index
        .confirm_saved_locked(&mut index, progress.durable);
    progress.in_flight = None;
    progress.in_flight_bytes = 0;
    // Advancing the queue head is progress even when the next head has the same stage.
    progress.stage = None;
    progress.last_progress_at = None;
    progress.refresh_head_stage(Instant::now());
    inner.channel.commit_residents(&progress, &index);
    drop(index);
    clear_recovered_fault(&mut progress);
    report(inner, &progress);
    drop(progress);
    inner.channel.release_process_bytes(released_bytes);
    inner.changed.notify_one();
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum FaultTarget {
    Queued,
    NextWrite,
}

pub(super) fn record_error(
    inner: &Inner,
    kind: HistoryFault,
    target: FaultTarget,
    message: String,
    reasons: &[&str],
) {
    {
        let mut progress = lock_progress(inner);
        progress.fault_generation = progress.fault_generation.saturating_add(1);
        progress.fault_target = progress
            .effects
            .back()
            .map_or(progress.durable, |queued| queued.sequence);
        if matches!(target, FaultTarget::NextWrite) {
            // Rejecting a ticket did not save any new fact. Equal old watermarks cannot
            // verify repair; a later successful write must cross this failure boundary.
            progress.fault_target = progress
                .fault_target
                .max(progress.durable.saturating_add(1));
        }
        progress.retry_requested = false;
        progress.fault = Some(kind);
        progress.error = Some(message);
        progress.fault_recovered = false;
        // A failed publication is no longer being serialized; the retained checkpoint stays queued
        // for retry, and the metric must not keep reporting it as actively saving.
        progress.in_flight_bytes = 0;
        inner.channel.diagnose(
            &progress,
            Instant::now(),
            if kind == HistoryFault::BlobFailed {
                "blob_fence"
            } else {
                "history_writer"
            },
            kind,
            reasons,
        );
        report(inner, &progress);
    }
    inner.changed.notify_one();
}

pub(super) fn safe_error_reasons(error: &anyhow::Error) -> Vec<&'static str> {
    error
        .chain()
        .take(4)
        .map(|cause| {
            if let Some(io) = cause.downcast_ref::<std::io::Error>() {
                match io.kind() {
                    std::io::ErrorKind::NotFound => "io_not_found",
                    std::io::ErrorKind::PermissionDenied => "io_permission_denied",
                    std::io::ErrorKind::TimedOut => "io_timed_out",
                    std::io::ErrorKind::Interrupted => "io_interrupted",
                    _ => "io_error",
                }
            } else if cause.is::<sea_orm::DbErr>() {
                "database_error"
            } else if cause.is::<sea_orm::sqlx::Error>() {
                "sql_driver_error"
            } else {
                "redacted_error"
            }
        })
        .collect()
}

/// Keeps the observable metrics honest while one retryable conflict is absorbed.
///
/// The failed step is no longer writing, so the in-flight byte gauge must not keep claiming a write
/// in progress; the queued effects stay counted, so the process-wide drain still waits and this
/// incarnation never looks settled. No error is published, so `pressure()`/`cold_error` stay clear
/// and the next model admission is not failed by a conflict the writer is still resolving.
fn note_absorbed_conflict(inner: &Inner) {
    let mut progress = lock_progress(inner);
    progress.in_flight_bytes = 0;
    report(inner, &progress);
}

impl ThreadStorageSink {
    fn storage_status(&self, thread_id: &str, inspect_idle: bool) -> StorageIdleStatus {
        if thread_id != self.0.thread_id {
            return StorageIdleStatus {
                pressure: StoragePressure {
                    error: Some(storage_error("Thread persistence owner mismatch")),
                    ..Default::default()
                },
                reclaimable_thread_bytes: None,
            };
        }
        let progress = lock_progress(&self.0);
        // The Thread's budget covers every resident body this Thread presents, and one of them only
        // once: the effects still queued, the prepared product batches the reliable handoff still
        // retains (the writer's queue length alone would under-report a Thread whose projection is
        // already done but whose save is not), the bodies its live projection and report accumulator
        // keep after their batch became durable, and the accepted bytes retained by in-flight
        // model/tool output. Those accepted bytes are what a Thread about to publish its result
        // holds; leaving them out would report a Thread as idle while a call is buffering its answer.
        let reserved = progress
            .operation_output
            .values()
            .fold(0_u64, |total, output| {
                total.saturating_add(output.retained())
            });
        let delivery_bytes = self.0.channel.delivery_bytes.load(Ordering::Acquire);
        let (index_bytes, reclaimable) = if inspect_idle {
            let index = self.0.channel.order_index.lock_state();
            let index_bytes = self.0.channel.order_index.retained_bytes();
            // A durable projection is reconstructible, but an unfinished source, handoff,
            // delivery or output reservation remains an obligation of this incarnation.
            let reclaimable = if progress.effects.is_empty()
                && progress.in_flight.is_none()
                && progress.projection_pending.is_none()
                && progress.operation_output.is_empty()
                && delivery_bytes == 0
                && self.0.channel.delivery_admissions.load(Ordering::Acquire) == 0
                && index.is_idle()
            {
                Some(progress.projection_bytes.saturating_add(index_bytes))
            } else {
                None
            };
            (index_bytes, reclaimable)
        } else {
            // Ordinary pressure reads stay on the existing atomic accounting path.
            (self.0.channel.order_index.retained_bytes(), None)
        };
        let bytes = progress
            .effect_bytes
            .saturating_add(progress.queue_metadata_bytes)
            .saturating_add(progress.prepared_bytes)
            .saturating_add(progress.projection_bytes)
            .saturating_add(index_bytes)
            .saturating_add(delivery_bytes)
            .saturating_add(reserved);
        let pressure = StoragePressure {
            thread_bytes: bytes,
            store_bytes: self.0.channel.process_bytes.load(Ordering::Acquire),
            // Typed durability receipt: the owner releases the live effect window from this at a
            // storage safety point instead of waiting for an explicit `flush` command.
            durable_sequence: progress.durable,
            // Typed fault category: the history channel already classifies its own failure, so no
            // consumer has to read the error text to know what failed.
            fault: progress.fault.map(storage_fault_kind),
            fault_generation: progress.fault_generation,
            // The writer's own recovery receipt, named by generation: `fault_recovered` means the
            // retry of *this* generation reached the fixed durable target, so the owner can require
            // that exact verdict before releasing the fault it holds instead of accepting an older
            // generation's success.
            recovered_generation: progress
                .fault_recovered
                .then_some(progress.fault_generation),
            error: progress.error.as_deref().map(storage_error),
        };
        StorageIdleStatus {
            pressure,
            reclaimable_thread_bytes: reclaimable,
        }
    }
}

impl ThreadStorageSink {
    pub fn reserve_observed_item(
        &self,
        thread_id: &str,
        attempt_id: &str,
        item_id: &str,
    ) -> Result<(), ColdStoreError> {
        if thread_id != self.0.thread_id {
            return Err(ColdStoreError {
                source: Box::new(std::io::Error::other("Thread persistence owner mismatch")),
            });
        }
        // The kernel reserves a raw provider presentation identity synchronously, before a
        // coalescing preview can discard it. The Runtime's own execution-order index answers:
        // the live projection draws from the same index, so the preview frame and the terminal
        // commit of one identity always resolve the same ordinal without a second allocator.
        let result = self
            .0
            .channel
            .order_index
            .reserve_observed(attempt_id, item_id);
        if let Err(error) = &result {
            record_error(
                &self.0,
                if error.is::<ExecutionIndexBudgetFull>() {
                    HistoryFault::QueueFull
                } else {
                    HistoryFault::WriteFailed
                },
                FaultTarget::Queued,
                error.to_string(),
                &safe_error_reasons(error),
            );
        } else {
            let progress = lock_progress(&self.0);
            report(&self.0, &progress);
        }
        result.map(|_| ()).map_err(|source| ColdStoreError {
            source: source.into_boxed_dyn_error(),
        })
    }

    pub fn subscribe_pressure(&self, thread_id: &str) -> Option<tokio::sync::watch::Receiver<()>> {
        (thread_id == self.0.thread_id).then(|| self.0.channel.pressure_changed.subscribe())
    }

    pub fn reserve_operation_output(
        &self,
        thread_id: &str,
        operation_id: &str,
        max_bytes: u64,
    ) -> Result<u64, ColdStoreError> {
        if thread_id != self.0.thread_id {
            return Err(cold_error("Thread persistence owner mismatch"));
        }
        self.0
            .channel
            .reserve_operation_output(operation_id, max_bytes)
            .ok_or_else(|| {
                // No headroom is backpressure, not a failed save: the caller waits at a storage
                // safety point and retries, and the Thread resumes by itself once the budget frees
                // up. Latching a hard fault here would turn a transient wait into a pause that only
                // an explicit resume could release.
                cold_error(&format!(
                    "reliable budget exhausted reserving operation {operation_id}"
                ))
            })
    }

    pub fn charge_operation_output(
        &self,
        thread_id: &str,
        operation_id: &str,
        accepted_bytes: u64,
    ) -> Result<(), ColdStoreError> {
        if thread_id != self.0.thread_id {
            return Err(cold_error("Thread persistence owner mismatch"));
        }
        // The typed refusal a ceiling cannot hold must reach the caller unchanged: it is what makes
        // the producer cancel the call with the bytes it already has instead of buffering output
        // this process could not retain.
        self.0
            .channel
            .charge_operation_output(operation_id, accepted_bytes)
    }

    pub fn release_operation_output(&self, thread_id: &str, operation_id: &str) {
        if thread_id == self.0.thread_id {
            self.0.channel.release_operation_output(operation_id);
        }
    }

    pub fn pressure(&self, thread_id: &str) -> StoragePressure {
        self.storage_status(thread_id, false).pressure
    }

    pub fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
        self.storage_status(thread_id, true)
    }

    pub fn admit_export(
        &self,
        thread_id: &str,
        write: Arc<HistoryExport>,
    ) -> Result<(), ColdStoreError> {
        if self.0.channel.stopping.is_cancelled() {
            return Err(cold_error("history writer is stopped"));
        }
        if thread_id != self.0.thread_id
            || write.effect.thread_id != thread_id
            || write.effect.sequence == 0
        {
            // A contract failure is terminal for this sink and never a transient conflict: publish it
            // so `pressure().error` — the one report core mirrors into its own storage latch — agrees
            // with the error this call returns instead of letting the latch look recovered.
            record_error(
                &self.0,
                HistoryFault::WriteFailed,
                FaultTarget::NextWrite,
                "Thread persistence ticket mismatch".to_owned(),
                &["ticket_mismatch"],
            );
            return Err(ColdStoreError {
                source: Box::new(std::io::Error::other("Thread persistence ticket mismatch")),
            });
        }
        let sequence = write.effect.sequence;
        let bytes = write.retained_bytes().unwrap_or(u64::MAX);
        let mut progress = lock_progress(&self.0);
        if progress.stopped {
            return Err(cold_error("history writer is stopped"));
        }
        if sequence > progress.durable && progress.queue_offset(sequence).is_none() {
            let expected = progress.effects.back().map_or_else(
                || progress.durable.checked_add(1),
                |tail| tail.sequence.checked_add(1),
            );
            if expected != Some(sequence) {
                let message = format!(
                    "Thread {thread_id} persistence sequence {sequence} does not follow {}",
                    expected.map_or_else(
                        || "the exhausted sequence space".to_owned(),
                        |expected| { format!("write_seq {expected}") }
                    )
                );
                if progress.error.is_none() {
                    progress.fault_generation = progress.fault_generation.saturating_add(1);
                    progress.retry_requested = false;
                }
                progress.fault_target = progress.fault_target.max(sequence);
                progress.fault = Some(HistoryFault::WriteFailed);
                progress.error = Some(message.clone());
                progress.fault_recovered = false;
                report(&self.0, &progress);
                drop(progress);
                self.0.changed.notify_one();
                return Err(cold_error(&message));
            }
            let mut index = self.0.channel.order_index.lock_state();
            let queued_bytes = progress
                .effect_bytes
                .saturating_add(progress.queue_metadata_bytes)
                .saturating_add(self.0.channel.order_index.retained_bytes());
            // The fact takes over the bytes of its own operation's reservation instead of being
            // charged next to them; only bytes not already charged need new headroom.
            let (transfer, covered) = output_transfer_plan(
                &progress,
                write.output_claim.as_deref(),
                bytes.saturating_add(PENDING_AGE_METADATA_BYTES),
            );
            let added = bytes
                .saturating_add(PENDING_AGE_METADATA_BYTES)
                .saturating_sub(covered);
            // Preserve the admission checks' short-circuit order. In particular, never reserve
            // process bytes when an earlier limit refuses the ticket, or reserve twice for logging.
            let rejection_kind = if progress.effects.len() >= MAX_HISTORY_BATCHES {
                Some("slot")
            } else if queued_bytes
                .checked_add(bytes.saturating_add(PENDING_AGE_METADATA_BYTES))
                .is_none_or(|total| total > MAX_HISTORY_THREAD_BYTES)
            {
                Some("thread_bytes")
            } else if added > 0 && !self.0.channel.reserve(added) {
                Some("process_budget")
            } else {
                None
            };
            if let Some(rejection_kind) = rejection_kind {
                let message =
                    format!("history queue full for Thread {thread_id} at write_seq {sequence}");
                tracing::debug!(
                    target: "conversation_work",
                    operation = "history_admission",
                    rejection_kind,
                    thread_id,
                    write_seq = sequence,
                    queued_effects = progress.effects.len(),
                    // Same retained-byte scope as the Thread admission check, not the broader
                    // pressure gauge that also includes projection/prepared/output residents.
                    queued_thread_bytes = queued_bytes,
                    effect_bytes = bytes,
                    thread_bytes_increment = bytes.saturating_add(PENDING_AGE_METADATA_BYTES),
                    process_bytes_increment = added,
                    // Other Threads can change this atomic after reserve refused; this is an
                    // observation, not the failed compare/update's exact budget value.
                    process_bytes_observed = self.0.channel.process_bytes.load(Ordering::Acquire),
                    head = ?progress.effects.front().map(|effect| effect.sequence),
                    admitted = progress.effects.back().map_or(progress.durable, |effect| effect.sequence),
                    durable = progress.durable,
                    stage = ?progress.stage.map(HistoryStage::as_str),
                    fault_generation = progress.fault_generation,
                    "history admission refused"
                );
                drop(index);
                report(&self.0, &progress);
                self.0.changed.notify_one();
                return Err(ColdStoreError {
                    source: Box::new(any_agent::thread::cold::StorageAdmissionBackpressure(
                        message,
                    )),
                });
            }
            if let Err(error) = self.0.channel.order_index.reserve_boundaries_locked(
                &mut index,
                write.effect.sequence,
                added,
                || boundary_ids(&write.effect),
            ) {
                // Roll back only this admission's process claim; notifications follow the locks.
                self.0
                    .channel
                    .process_bytes
                    .fetch_sub(added, Ordering::AcqRel);
                let message = error.to_string();
                if error.is::<ExecutionIndexBudgetFull>() {
                    drop(index);
                    report(&self.0, &progress);
                    self.0.changed.notify_one();
                    return Err(ColdStoreError {
                        source: Box::new(any_agent::thread::cold::StorageAdmissionBackpressure(
                            message,
                        )),
                    });
                }
                if progress.error.is_none() {
                    progress.fault_generation = progress.fault_generation.saturating_add(1);
                    progress.retry_requested = false;
                }
                progress.fault_target = progress.fault_target.max(sequence);
                progress.fault = Some(HistoryFault::WriteFailed);
                progress.error = Some(message.clone());
                progress.fault_recovered = false;
                drop(index);
                report(&self.0, &progress);
                self.0.changed.notify_one();
                return Err(cold_error(&message));
            }
            for (operation, taken) in transfer {
                if let Some(output) = progress.operation_output.get_mut(&operation) {
                    output.transferred += taken;
                }
            }
            let admitted_at = Instant::now();
            progress.effects.push_back(QueuedEffect {
                _projection: self.0.retained_projection.clone(),
                sequence,
                admitted_at,
                write: QueuedWrite::Admitted(Arc::clone(&write)),
                bytes,
                prepared_bytes: 0,
            });
            progress.refresh_head_stage(admitted_at);
            progress.effect_bytes += bytes;
            progress.admit_saved_at(write.effect.committed_at);
            self.0.channel.commit_residents(&progress, &index);
            drop(index);
            // Notify before the writer can acknowledge this commit and the owner can release it.
            if let Some(observer) = &self.0.admission_observer {
                observer(&write);
            }
        }
        progress.pressure_paused = write.state.persistence.pressure_paused;
        report(&self.0, &progress);
        drop(progress);
        self.0.changed.notify_one();
        Ok(())
    }
}

fn storage_error(message: &str) -> Arc<ColdStoreError> {
    Arc::new(ColdStoreError {
        source: Box::new(std::io::Error::other(message.to_owned())),
    })
}

/// The protocol's typed history fault as the core storage fault the owner mirrors.
///
/// Both sides are already typed values: this is a rename, not a classification. Core therefore never
/// sees an error string that it would have to interpret to know what failed.
fn storage_fault_kind(fault: HistoryFault) -> any_agent::thread::cold::StorageFaultKind {
    use any_agent::thread::cold::StorageFaultKind;
    match fault {
        HistoryFault::QueueFull => StorageFaultKind::QueueFull,
        HistoryFault::WriteFailed => StorageFaultKind::WriteFailed,
        HistoryFault::WriterUnavailable => StorageFaultKind::WriterUnavailable,
        HistoryFault::NoProgress => StorageFaultKind::NoProgress,
        HistoryFault::CheckpointFailed => StorageFaultKind::CheckpointFailed,
        HistoryFault::BlobFailed => StorageFaultKind::BlobFailed,
    }
}

/// One typed cold-store failure without the shared-error wrapper.
pub(super) fn cold_error(message: &str) -> ColdStoreError {
    ColdStoreError {
        source: Box::new(std::io::Error::other(message.to_owned())),
    }
}

impl any_agent::thread::history_sink::HistorySink for ThreadStorageSink {
    fn fold_usage(
        &self,
        summary: &mut UsageSummary,
        effect: &any_agent::thread::ThreadEffectBatch,
    ) {
        use any_agent::thread::AttemptOutcome;
        use any_agent::usage::{UsageOutcome, UsageSource};

        if let Some(attempt) = &effect.attempt {
            summary.binding.clone_from(&attempt.usage_binding);
            if let AttemptOutcome::Committed(output) = &attempt.outcome {
                summary.observe_committed_usage(
                    &output.usage,
                    UsageSource {
                        thread_id: effect.thread_id.clone(),
                        call_id: attempt.attempt_id.clone(),
                        turn_id: Some(attempt.turn_id.clone()),
                        effect_sequence: effect.sequence,
                        observed_at: effect.committed_at,
                        purpose: Some("turn".into()),
                        outcome: UsageOutcome::Succeeded,
                    },
                    None,
                );
            }
        }
        summary.applied_sequence = effect.sequence;
    }
    fn reserve_observed_item(
        &self,
        thread: &str,
        attempt: &str,
        item: &str,
    ) -> Result<(), ColdStoreError> {
        ThreadStorageSink::reserve_observed_item(self, thread, attempt, item)
    }
    fn reserve_operation_output(
        &self,
        thread: &str,
        operation: &str,
        max: u64,
    ) -> Result<u64, ColdStoreError> {
        ThreadStorageSink::reserve_operation_output(self, thread, operation, max)
    }
    fn charge_operation_output(
        &self,
        thread: &str,
        operation: &str,
        bytes: u64,
    ) -> Result<(), ColdStoreError> {
        ThreadStorageSink::charge_operation_output(self, thread, operation, bytes)
    }
    fn release_operation_output(&self, thread: &str, operation: &str) {
        ThreadStorageSink::release_operation_output(self, thread, operation)
    }
    fn pressure(&self, thread: &str) -> StoragePressure {
        ThreadStorageSink::pressure(self, thread)
    }
    fn idle_status(&self, thread: &str) -> StorageIdleStatus {
        ThreadStorageSink::idle_status(self, thread)
    }
    fn subscribe_pressure(&self, thread: &str) -> Option<tokio::sync::watch::Receiver<()>> {
        ThreadStorageSink::subscribe_pressure(self, thread)
    }
    fn subscribe_capacity(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.0
            .channel
            .capacity_changed
            .as_ref()
            .map(tokio::sync::watch::Sender::subscribe)
    }
    fn admit(&self, thread: &str, export: Arc<HistoryExport>) -> Result<(), ColdStoreError> {
        self.admit_export(thread, export)
    }
    async fn read_saved_inbox_message(
        &self,
        thread: &str,
        epoch: any_agent::thread::current::RuntimeEpoch,
        sequence: u64,
    ) -> Result<Option<any_agent::thread::inbox::InboxRecord>, ColdStoreError> {
        if thread != self.0.thread_id || !self.0.retain_inbox_originals {
            return Err(cold_error(
                "Inbox original belongs to another Thread or history owner",
            ));
        }
        let cut = self.0.channel.admitted_sequence();
        self.0
            .channel
            .await_admitted_durable(thread, cut)
            .await
            .map_err(|error| ColdStoreError {
                source: error.into_boxed_dyn_error(),
            })?;
        let reader = self.0.history.reader();
        let result =
            super::delivery::read_inbox(&reader, &self.0.resources, thread, epoch, sequence).await;
        reader.close().await;
        result.map_err(|error| ColdStoreError {
            source: error.into_boxed_dyn_error(),
        })
    }
    async fn read_saved_tool_task(
        &self,
        thread: &str,
        id: &str,
    ) -> Result<Option<any_agent::thread::cold::DurableToolTask>, ColdStoreError> {
        if thread != self.0.thread_id {
            return Err(cold_error("tool task belongs to another Thread"));
        }
        async fn read(
            inner: &Inner,
            id: &str,
        ) -> Result<Option<any_agent::thread::cold::DurableToolTask>> {
            let reader = inner.history.reader();
            let result = super::tool_task::read(&reader, &inner.resources, id).await;
            reader.close().await;
            Ok(result?)
        }
        // Admission transfers ownership from Core before the projection prepares the export.
        // A first miss can race with that fixed prefix reaching SQLite.
        let (cut, committed) = {
            let history = self.0.channel.subscribe();
            let status = history.borrow();
            (status.admitted_sequence, status.committed_sequence)
        };
        let found = read(&self.0, id).await.map_err(|error| ColdStoreError {
            source: error.into_boxed_dyn_error(),
        })?;
        if found.is_some() || cut <= committed {
            return Ok(found);
        }
        self.0
            .channel
            .await_admitted_durable(thread, cut)
            .await
            .map_err(|error| ColdStoreError {
                source: error.into_boxed_dyn_error(),
            })?;
        read(&self.0, id).await.map_err(|error| ColdStoreError {
            source: error.into_boxed_dyn_error(),
        })
    }
    async fn read_saved_process_capture(
        &self,
        thread: &str,
        call: &str,
        stream: any_agent::thread::cold::ProcessCaptureStream,
    ) -> Result<Option<any_agent::thread::cold::ProcessCaptureRepair>, ColdStoreError> {
        if thread != self.0.thread_id {
            return Err(cold_error(
                "process capture repair belongs to another Thread",
            ));
        }
        // This query is deliberately a committed read. An admitted but failed repair remains absent.
        let reader = self.0.history.reader();
        let result =
            super::tool_task::read_capture_repair(&reader, &self.0.resources, call, stream).await;
        reader.close().await;
        result.map_err(|error| ColdStoreError {
            source: error.into_boxed_dyn_error(),
        })
    }
}

/// Derive the producer-only boundary names in their original admission order.
pub(super) fn boundary_ids(effect: &any_agent::thread::ThreadEffectBatch) -> Vec<String> {
    let mut ids = effect
        .inputs
        .iter()
        .filter_map(|change| match change {
            any_agent::thread::input::InputChange::Accepted(record) => {
                Some(record.input.id.clone())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    if let Some(turn) = &effect.turn
        && turn.state == any_agent::thread::TurnState::Running
    {
        ids.push(super::order::turn_id(&turn.turn_id));
    }
    let fresh_background = if matches!(
        effect.context,
        Some(any_agent::thread::journal::ContextChange::Append { .. })
    ) {
        super::order::background_receipts(effect)
            .filter(|(_, receipt)| receipt.is_some())
            .map(|(task, _)| super::order::tool_background_started_id(&task.call_id))
            .collect::<std::collections::BTreeSet<_>>()
    } else {
        Default::default()
    };
    ids.extend(fresh_background);
    ids
}

#[cfg(test)]
mod write_target_tests {
    use super::*;
    use crate::{
        coordinator::ThreadPersistenceCoordinator,
        current_file::LegacyCurrentCodec,
        history::{HistoryLimits, RunHistoryLease},
    };
    use any_agent::thread::{AgentHost, ThreadEffectBatch, current::RuntimeEpoch};

    fn prepared_facts(export: &HistoryExport) -> PreparedHistoryFacts {
        PreparedHistoryFacts {
            sequence: export.effect.sequence,
            committed_at: export.effect.committed_at,
            run_id: RuntimeEpoch::new(), // distinct persisted run event in each effect
            history_events: Arc::default(),
            history_turns: Arc::default(),
            history_turn_details: BTreeMap::new().into(),
            history_sources: Arc::default(),
            retained_resources: Vec::new().into(),
            terminal_turn_id: None,
            parent_report: None,
            parent_finish: None,
            terminal_retention: None,
            review_delivery: Arc::default(),
        }
    }

    #[test]
    fn only_the_native_terminal_obligation_holds_the_original_cut() -> Result<()> {
        for version in [1, 3] {
            let export = Arc::new(HistoryExport::new(Arc::default(), Default::default(), None));
            let mut facts = prepared_facts(&export);
            facts.parent_report = Some(Arc::new(any_agent::thread::inbox::ThreadMessage {
                id: "report".into(),
                source_id: "child".into(),
                kind: any_agent::context::AgentMessageKind::Report,
                payload: any_agent::context::OpaquePayload::new(
                    "pl.studio.turn-report",
                    version,
                    "{}",
                )?,
                context: vec![],
            }));
            let original = Arc::downgrade(&export);
            let handoff = batch::Effect::new(&export, Arc::new(facts), 0);
            drop(export);
            assert_eq!(original.upgrade().is_some(), version == 3);
            drop(handoff);
            assert!(original.upgrade().is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn history_write_target_keeps_its_committed_event_cut_after_tail_commits() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let thread = "history-target";
        let history = HistoryStore::open(
            directory.path().join("history.sqlite"),
            thread,
            HistoryLimits::default(),
        )
        .await?;
        let resources = FileResourceStore::new(directory.path().join("resources"));
        let lease = RunHistoryLease::new(&history, resources.clone());
        let coordinator = ThreadPersistenceCoordinator::new(
            |path| Ok(path.to_string_lossy().into_owned()),
            LegacyCurrentCodec {
                schema_version: |_| anyhow::bail!("unexpected legacy Current"),
                recognizes: |_| false,
                decode: |_, _, _| anyhow::bail!("unexpected legacy Current"),
            },
        );
        let registration = coordinator.register_history_writer(thread)?;
        let channel = registration.channel.clone();
        let sink = ThreadStorageSink::start(
            history.clone(),
            channel.clone(),
            resources,
            None,
            None,
            false,
            None,
        )
        .await?;
        let core = AgentHost::start_current(thread.into(), None)?;

        let enqueue = |sequence| -> Result<_> {
            let effect = Arc::new(ThreadEffectBatch {
                thread_id: thread.into(),
                sequence,
                committed_at: 1_700_000_000,
                ..Default::default()
            });
            let export = Arc::new(HistoryExport::new(effect, core.snapshot(), None));
            sink.admit_export(thread, export.clone())?;
            let prepared = Arc::new(prepared_facts(&export));
            Ok((export, prepared))
        };

        // Freeze before either effect is prepared so the writer cannot race past the cut.
        let (first, first_facts) = enqueue(1)?;
        let prefix = sink.freeze_write_target();
        let (second, second_facts) = enqueue(2)?;
        let tail = sink.freeze_write_target();
        // Hold the writer, so successful projection must release the cut before any SQL ACK.
        let writer = channel.step_lock.lock().await;
        let detached = Arc::new((*first).clone());
        assert!(
            channel
                .accept_prepared(&detached, first_facts.clone())
                .is_err()
        );
        channel.accept_prepared(&first, first_facts.clone())?;
        channel.accept_prepared(&first, first_facts.clone())?;
        assert!(
            channel
                .accept_prepared(&detached, first_facts.clone())
                .is_err()
        );
        assert!(
            channel
                .accept_prepared(&first, Arc::new((*first_facts).clone()))
                .is_err()
        );
        let cut = Arc::downgrade(&first);
        drop(first);
        assert!(
            cut.upgrade().is_none(),
            "prepared queue retained an ordinary snapshot"
        );
        assert!(Arc::ptr_eq(&channel.next_unprojected().unwrap(), &second));
        channel.accept_prepared(&second, second_facts)?;
        assert!(channel.next_unprojected().is_none());
        drop(writer);

        let reported =
            tokio::time::timeout(Duration::from_secs(5), coordinator.flush_admitted_history())
                .await?;
        assert_eq!(
            *reported[thread]
                .as_ref()
                .expect("registered History prefix committed"),
            2
        );
        let final_saved =
            tokio::time::timeout(Duration::from_secs(5), sink.flush_write_target(&tail)).await??;
        assert_eq!(final_saved.effect_sequence(), 2);
        assert_eq!(final_saved.event_sequence(), 2);
        let saved = sink.flush_write_target(&prefix).await?;
        assert_eq!(saved.effect_sequence(), 1);
        let window = lease.issue_receipt_window(&saved)?;
        assert_eq!(
            window.position().sequence,
            1,
            "a late receipt cannot expand to the later commit"
        );
        assert_eq!(window.head().await?, 2, "the tail really committed");
        assert_eq!(sink.flush_write_target(&prefix).await?.event_sequence(), 1);
        drop(window);
        drop(lease);

        channel.stop_and_join().await?;
        core.close().await?;
        history.close().await?;
        Ok(())
    }
}
