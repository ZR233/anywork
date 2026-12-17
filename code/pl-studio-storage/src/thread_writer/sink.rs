//! Writer startup, Core callbacks and ordered durable processing.

use super::*;
use crate::coordinator::{HistoryWriterRegistration, ThreadPersistenceCoordinator};
use crate::resource_store::FileResourceStore;
use any_agent::thread::history_sink::HistoryColdReader;
use std::pin::Pin;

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
    commits_tx: tokio::sync::mpsc::UnboundedSender<Arc<HistoryExport>>,
    commits_rx: Mutex<tokio::sync::mpsc::UnboundedReceiver<Arc<HistoryExport>>>,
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
        if let Err(error) = thread.attach_history(sink.persistence_link()).await {
            channel.stop_and_join_for_deletion().await?;
            return Err(error.into());
        }
        Ok(())
    }

    /// Creates the lock-free unidirectional persistence channel link for the Core Thread owner.
    pub fn persistence_link(&self) -> ThreadPersistenceLink {
        ThreadPersistenceLink::new(
            self.0.commits_tx.clone(),
            self.0.channel.subscribe_signal(),
            Some(Arc::new(self.clone())),
        )
    }

    /// Synchronously drains any already-sent commits from the unidirectional channel into the queue.
    pub fn drain_commits(&self) {
        drain_pending_commits(&self.0);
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
        let (commits_tx, commits_rx) = tokio::sync::mpsc::unbounded_channel();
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
            commits_tx,
            commits_rx: Mutex::new(commits_rx),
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
        let ingest = Arc::downgrade(&inner);
        let ingest_stop = channel.stopping.clone();
        workers.push(tokio::spawn(async move {
            loop {
                let active = tokio::select! {
                    biased;
                    active = std::future::poll_fn(|cx| {
                        let Some(inner) = ingest.upgrade() else {
                            return std::task::Poll::Ready(false);
                        };
                        let mut rx = inner
                            .commits_rx
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        match rx.poll_recv(cx) {
                            std::task::Poll::Ready(Some(export)) => {
                                admit_commit(&inner, export);
                                while let Ok(more) = rx.try_recv() {
                                    admit_commit(&inner, more);
                                }
                                std::task::Poll::Ready(true)
                            }
                            std::task::Poll::Ready(None) => std::task::Poll::Ready(false),
                            std::task::Poll::Pending => std::task::Poll::Pending,
                        }
                    }) => active,
                    () = ingest_stop.cancelled() => {
                        if let Some(inner) = ingest.upgrade()
                            && !lock_progress(&inner).deleting
                        {
                            drain_pending_commits(&inner);
                        }
                        break;
                    }
                };
                if !active {
                    break;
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
                    progress.error.is_some() && !progress.retry_requested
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
        self.drain_commits();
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
        if progress.error.is_some() && !progress.retry_requested {
            return Ok(Step::Idle);
        }
    }
    let selected = {
        let mut progress = lock_progress(inner);
        match batch::select(&mut progress, Instant::now()) {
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
    progress.in_flight = None;
    progress.in_flight_bytes = 0;
    // Advancing the queue head is progress even when the next head has the same stage.
    progress.stage = None;
    progress.last_progress_at = None;
    progress.refresh_head_stage(Instant::now());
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

fn drain_pending_commits(inner: &Inner) {
    let mut rx = inner
        .commits_rx
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    while let Ok(export) = rx.try_recv() {
        admit_commit(inner, export);
    }
}

fn admit_commit(inner: &Inner, write: Arc<HistoryExport>) {
    let thread_id = inner.thread_id.as_str();
    let _ = admit_export_inner(inner, thread_id, write, true);
}

fn admit_export_inner(
    inner: &Inner,
    thread_id: &str,
    write: Arc<HistoryExport>,
    allow_stopping_drain: bool,
) -> Result<(), ColdStoreError> {
    if !allow_stopping_drain && inner.channel.stopping.is_cancelled() {
        return Err(cold_error("history writer is stopped"));
    }
    if thread_id != inner.thread_id
        || write.effect.thread_id != thread_id
        || write.effect.sequence == 0
    {
        record_error(
            inner,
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
    let bytes = write.retained_bytes().unwrap_or(0);
    let mut progress = lock_progress(inner);
    if progress.stopped || progress.deleting {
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
            report(inner, &progress);
            drop(progress);
            inner.changed.notify_one();
            return Err(cold_error(&message));
        }
        let added = bytes.saturating_add(PENDING_AGE_METADATA_BYTES);
        inner
            .channel
            .process_bytes
            .fetch_add(added, Ordering::AcqRel);
        let admitted_at = Instant::now();
        progress.effects.push_back(QueuedEffect {
            _projection: inner.retained_projection.clone(),
            sequence,
            admitted_at,
            write: QueuedWrite::Admitted(Arc::clone(&write)),
            bytes,
            prepared_bytes: 0,
        });
        progress.refresh_head_stage(admitted_at);
        progress.effect_bytes += bytes;
        progress.admit_saved_at(write.effect.committed_at);
        if let Some(observer) = &inner.admission_observer {
            observer(&write);
        }
    }
    report(inner, &progress);
    drop(progress);
    inner.changed.notify_one();
    Ok(())
}

impl ThreadStorageSink {
    pub fn admit_export(
        &self,
        thread_id: &str,
        write: Arc<HistoryExport>,
    ) -> Result<(), ColdStoreError> {
        let mut rx = self
            .0
            .commits_rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while let Ok(export) = rx.try_recv() {
            admit_commit(&self.0, export);
        }
        admit_export_inner(&self.0, thread_id, write, false)
    }
}

pub(super) fn storage_error(message: &str) -> Arc<ColdStoreError> {
    Arc::new(ColdStoreError {
        source: Box::new(std::io::Error::other(message.to_owned())),
    })
}

pub(super) fn storage_fault_kind(fault: HistoryFault) -> any_agent::thread::cold::StorageFaultKind {
    use any_agent::thread::cold::StorageFaultKind;
    match fault {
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

impl HistoryColdReader for ThreadStorageSink {
    fn read_saved_inbox_message<'a>(
        &'a self,
        thread: &'a str,
        epoch: any_agent::thread::current::RuntimeEpoch,
        sequence: u64,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<Option<any_agent::thread::inbox::InboxRecord>, ColdStoreError>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            if thread != self.0.thread_id || !self.0.retain_inbox_originals {
                return Err(cold_error(
                    "Inbox original belongs to another Thread or history owner",
                ));
            }
            self.drain_commits();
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
                super::delivery::read_inbox(&reader, &self.0.resources, thread, epoch, sequence)
                    .await;
            reader.close().await;
            result.map_err(|error| ColdStoreError {
                source: error.into_boxed_dyn_error(),
            })
        })
    }

    fn read_saved_tool_task<'a>(
        &'a self,
        thread: &'a str,
        id: &'a str,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        Option<any_agent::thread::cold::DurableToolTask>,
                        ColdStoreError,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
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
            self.drain_commits();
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
        })
    }

    fn read_saved_process_capture<'a>(
        &'a self,
        thread: &'a str,
        call: &'a str,
        stream: any_agent::thread::cold::ProcessCaptureStream,
    ) -> Pin<
        Box<
            dyn Future<
                    Output = Result<
                        Option<any_agent::thread::cold::ProcessCaptureRepair>,
                        ColdStoreError,
                    >,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            if thread != self.0.thread_id {
                return Err(cold_error(
                    "process capture repair belongs to another Thread",
                ));
            }
            let reader = self.0.history.reader();
            let result =
                super::tool_task::read_capture_repair(&reader, &self.0.resources, call, stream)
                    .await;
            reader.close().await;
            result.map_err(|error| ColdStoreError {
                source: error.into_boxed_dyn_error(),
            })
        })
    }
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
