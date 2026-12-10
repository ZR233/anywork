//! Writer startup, Core callbacks and ordered durable processing.

use super::*;
use crate::agent_host::session::ConnectorCompletion;

/// How long one writer incarnation may keep retrying a transient storage conflict before it must
/// report it.
///
/// A short `SQLITE_BUSY`/`SQLITE_LOCKED`/`SQLITE_IOERR` is a self-healing conflict: the accepted
/// effects stay queued in order and the same `step` writes them again, so surfacing the error would
/// turn a conflict that resolves on its own into a terminal persistence failure that blocks the
/// next model admission. Only a conflict that outlives this window — or a structural, constraint
/// or corruption error, which is never retried — is reported and keeps failing the drain.
const RETRYABLE_BUSY_WINDOW: Duration = Duration::from_secs(30);
/// Identity source for live per-Thread writer incarnations.
///
/// The coordinator keys its per-Thread watermarks by this value so a stopped writer can release
/// only its own state, and a replacement incarnation is never mistaken for the writer it replaced.
static NEXT_WRITER_INCARNATION: AtomicUsize = AtomicUsize::new(1);

pub(super) enum Step {
    /// Progress was made; the loop runs another unit immediately.
    Progressed,
    /// Nothing to do yet; every admitted effect already carries its own checkpoint, so the loop
    /// just waits for the next admission or retry notification.
    Idle,
    /// Coalesce until the oldest obligation's fixed deadline, or until notified.
    Coalescing(Instant),
}

pub(super) struct DesktopHistory {
    pub(super) store: StudioStore,
    /// Source thread association used for Native terminal delivery and projection replay.
    pub(super) thread: crate::Thread,
    pub(super) conversation: Arc<crate::studio::conversation_store::ConversationStore>,
    owner: usize,
}

pub(super) struct Inner {
    pub(super) thread_id: String,
    pub(super) desktop: Option<DesktopHistory>,
    pub(super) history: HistoryStore,
    pub(super) resources: pl_studio_storage::resource_store::FileResourceStore,
    pub(super) retain_inbox_originals: bool,
    pub(super) channel: Arc<HistoryChannel>,
    pub(super) changed: Arc<tokio::sync::Notify>,
    history_observer_stop: tokio::sync::watch::Sender<bool>,
    connector_completion: Option<Arc<ConnectorCompletion>>,
}

pub(super) struct IsolatedHistory {
    pub(super) resources: pl_studio_storage::resource_store::FileResourceStore,
    pub(super) epoch: any_agent::thread::current::RuntimeEpoch,
    pub(super) files: Option<tokio::sync::mpsc::UnboundedSender<super::FileDisplayFact>>,
    pub(super) completion: Option<Arc<ConnectorCompletion>>,
    pub(super) retain_inbox_originals: bool,
}

impl Inner {
    pub(super) fn desktop(&self) -> &DesktopHistory {
        self.desktop.as_ref().expect("desktop history sink")
    }
}

async fn retry_notified(inner: &Inner) {
    match &inner.desktop {
        Some(desktop) => desktop.store.thread_persistence().retry_notified().await,
        None => std::future::pending().await,
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.history_observer_stop.send_replace(true);
    }
}

/// Cloneable sink attached to one core owner incarnation.
#[derive(Clone)]
pub(crate) struct ThreadStorageSink(pub(super) Arc<Inner>, Option<Arc<str>>);

/// One actual writer incarnation, retained through attachment and all close joins.
#[derive(Debug)]
pub(crate) struct ThreadStorageBinding {
    pub(crate) conversation: Arc<crate::studio::conversation_store::ConversationStore>,
    pub(crate) incarnation: usize,
    pub(crate) storage: ThreadStorageSink,
    pub(crate) channel: Arc<HistoryChannel>,
}

impl ThreadStorageBinding {
    pub(crate) fn new(
        storage: ThreadStorageSink,
        channel: Arc<HistoryChannel>,
        conversation: Arc<crate::studio::conversation_store::ConversationStore>,
    ) -> Self {
        Self {
            storage,
            channel,
            conversation,
            incarnation: NEXT_WRITER_INCARNATION.fetch_add(1, Ordering::Relaxed),
        }
    }
}

impl Drop for ThreadStorageBinding {
    fn drop(&mut self) {
        self.conversation.detach_execution(self);
    }
}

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

/// Encoded size of one effect, or `u64::MAX` when it cannot be encoded.
fn encoded_bytes(effect: &any_agent::thread::ThreadEffectBatch) -> u64 {
    effect
        .encode()
        .map_or(u64::MAX, |payload| payload.content().len() as u64)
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
    let Some(desktop) = &inner.desktop else {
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
    desktop.store.thread_persistence().report(
        &inner.thread_id,
        desktop.owner,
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
    pub(crate) async fn new(store: StudioStore, thread: crate::Thread) -> Result<Self> {
        let catalog = store.catalog();
        let registered = catalog
            .agent_by_thread(&thread.id)
            .context("Thread is not registered in the Studio catalog")?;
        let session_workspace = catalog
            .get_session(&registered.session_id)
            .map(|session| session.workspace_id)
            .context("session is not registered in the Studio catalog")?;
        anyhow::ensure!(
            session_workspace == thread.workspace_id
                && store.workspaces().get(&thread.workspace_id).is_some(),
            "Thread {} Project identity is not registered in workspaces",
            thread.id
        );
        // Complete any one-shot format upgrade before reserving a new writer
        // incarnation. Maintenance must never retire this initializer's channel.
        let history = store.history(&thread.id).await?;
        let owner = NEXT_WRITER_INCARNATION.fetch_add(1, Ordering::Relaxed);
        let registration = store.thread_persistence().claim(&thread.id, owner)?;
        let channel = registration.channel.clone();
        let conversation = store.conversation_store(&thread.id).await?;
        let desktop = DesktopHistory {
            store,
            thread,
            conversation,
            owner,
        };
        Self::start(history, channel, Some((desktop, registration)), None).await
    }

    /// ACP retains its provider transcript independently. This writer only receives Core facts.
    pub(in crate::studio) async fn attach_external(
        history: HistoryStore,
        resources: pl_studio_storage::resource_store::FileResourceStore,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<Arc<HistoryChannel>> {
        let channel = Arc::new(HistoryChannel::new(Arc::new(AtomicU64::new(0))));
        let sink = Self::start(
            history,
            channel.clone(),
            None,
            Some(IsolatedHistory {
                resources,
                epoch: thread.runtime_epoch(),
                files: None,
                completion: None,
                retain_inbox_originals: true,
            }),
        )
        .await?;
        if let Err(error) = thread
            .attach_history(any_agent::thread::history_sink::HistorySinkHandle::new(
                sink,
            ))
            .await
        {
            channel.stop_and_join_for_deletion().await?;
            return Err(error.into());
        }
        Ok(channel)
    }

    pub(crate) async fn attach_isolated(
        history: HistoryStore,
        resources: pl_studio_storage::resource_store::FileResourceStore,
        thread: &any_agent::thread::AgentHost,
        budget: Arc<AtomicU64>,
        files: tokio::sync::mpsc::UnboundedSender<super::FileDisplayFact>,
        completion: Arc<ConnectorCompletion>,
    ) -> Result<Arc<HistoryChannel>> {
        let channel = Arc::new(HistoryChannel::new(budget));
        let sink = Self::start(
            history,
            channel.clone(),
            None,
            Some(IsolatedHistory {
                resources,
                epoch: thread.runtime_epoch(),
                files: Some(files),
                completion: Some(completion),
                retain_inbox_originals: false,
            }),
        )
        .await?;
        if let Err(error) = thread
            .attach_history(any_agent::thread::history_sink::HistorySinkHandle::new(
                sink,
            ))
            .await
        {
            channel.stop_and_join_for_deletion().await?;
            return Err(error.into());
        }
        Ok(channel)
    }

    pub(super) async fn start(
        history: HistoryStore,
        channel: Arc<HistoryChannel>,
        desktop: Option<(
            DesktopHistory,
            super::super::coordinator::HistoryWriterRegistration,
        )>,
        standalone: Option<IsolatedHistory>,
    ) -> Result<Self> {
        ensure!(
            desktop.is_some() != standalone.is_some(),
            "history must have exactly one projection owner"
        );
        if let Some((desktop, _)) = &desktop {
            desktop.conversation.validate_history(&history)?;
        }
        let resources = match (&desktop, &standalone) {
            (Some((desktop, _)), None) => desktop.store.session_resources(history.thread_id())?,
            (None, Some(setup)) => setup.resources.clone(),
            _ => unreachable!("checked history owner"),
        };
        let projection = standalone
            .as_ref()
            .map(|setup| super::projection::bind(&history, &channel, setup.epoch))
            .transpose()?;
        let retain_inbox_originals = standalone
            .as_ref()
            .is_some_and(|setup| setup.retain_inbox_originals);
        let (files, connector_completion) =
            standalone.map_or((None, None), |setup| (setup.files, setup.completion));
        let (desktop, registration) = desktop.unzip();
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
            desktop,
            history,
            resources,
            retain_inbox_originals,
            changed: channel.changed.clone(),
            channel: channel.clone(),
            history_observer_stop,
            connector_completion,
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
                        && progress.fault != Some(crate::HistoryFault::QueueFull)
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
                            let kind = crate::HistoryFault::WriteFailed;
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
            workers.push(tokio::spawn(super::projection::run(
                inner.thread_id.clone(),
                channel.clone(),
                projection,
                files,
            )));
        }
        drop(workers);
        Ok(Self(inner, None))
    }

    pub(in crate::studio) fn with_export_run(mut self, run_id: &str) -> Self {
        self.1 = Some(Arc::from(run_id));
        self
    }

    /// 该 writer 登记的 run export run id；统计绑定把它作为账本 `run_id` 交给原生回执入口。
    /// 统计 sink 本身由唯一统计服务按 Agent 身份构造，History 与统计生命周期在此解耦。
    pub(crate) fn export_run_id(&self) -> Option<Arc<str>> {
        self.1.clone()
    }

    pub(crate) fn binding(&self) -> ThreadStorageBinding {
        ThreadStorageBinding::new(
            self.clone(),
            self.0.channel.clone(),
            self.0.desktop().conversation.clone(),
        )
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
            && progress.fault != Some(crate::HistoryFault::QueueFull)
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
        candidate.write.effect.acknowledge_durable_process_outputs();
        for repair in candidate.write.effect.process_capture_repairs.iter() {
            repair.acknowledge_verified();
        }
    }
    acknowledge_batch(inner, &selected)?;
    Ok(Step::Progressed)
}

fn acknowledge_batch(inner: &Inner, selected: &[batch::Effect]) -> Result<()> {
    let mut progress = lock_progress(inner);
    ensure!(
        progress.effects.len() >= selected.len()
            && progress
                .effects
                .iter()
                .zip(selected)
                .all(|(head, written)| {
                    head.sequence == written.sequence && Arc::ptr_eq(&head.write, &written.write)
                }),
        "history queue prefix changed before acknowledgement"
    );
    let mut index = inner.channel.order_index.lock_state();
    let mut released_bytes = 0_u64;
    for _ in selected {
        let committed = progress.effects.pop_front().expect("checked queue prefix");
        let bytes = committed.bytes;
        let prepared_bytes = committed.prepared_bytes;
        progress.release_saved_at(committed.write.effect.committed_at);
        progress.prepared_bytes = progress.prepared_bytes.saturating_sub(prepared_bytes);
        progress.effect_bytes -= bytes;
        released_bytes = released_bytes
            .saturating_add(bytes)
            .saturating_add(PENDING_AGE_METADATA_BYTES);
        progress.durable = committed.sequence;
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
    kind: crate::HistoryFault,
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
            if kind == crate::HistoryFault::BlobFailed {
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
    pub(crate) fn reserve_observed_item(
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
                    crate::HistoryFault::QueueFull
                } else {
                    crate::HistoryFault::WriteFailed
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

    pub(crate) fn subscribe_pressure(
        &self,
        thread_id: &str,
    ) -> Option<tokio::sync::watch::Receiver<()>> {
        (thread_id == self.0.thread_id).then(|| self.0.channel.pressure_changed.subscribe())
    }

    pub(crate) fn reserve_operation_output(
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

    pub(crate) fn charge_operation_output(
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

    pub(crate) fn release_operation_output(&self, thread_id: &str, operation_id: &str) {
        if thread_id == self.0.thread_id {
            self.0.channel.release_operation_output(operation_id);
        }
    }

    pub(crate) fn pressure(&self, thread_id: &str) -> StoragePressure {
        self.storage_status(thread_id, false).pressure
    }

    pub(crate) fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
        self.storage_status(thread_id, true)
    }

    pub(crate) fn admit_export(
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
                crate::HistoryFault::WriteFailed,
                FaultTarget::NextWrite,
                "Thread persistence ticket mismatch".to_owned(),
                &["ticket_mismatch"],
            );
            return Err(ColdStoreError {
                source: Box::new(std::io::Error::other("Thread persistence ticket mismatch")),
            });
        }
        let sequence = write.effect.sequence;
        #[cfg(feature = "benchmarks")]
        if let Some(desktop) = &self.0.desktop {
            desktop
                .store
                .calls()
                .observation()
                .increment(BenchMetric::EffectEncode);
        }
        let bytes = encoded_bytes(&write.effect);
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
                progress.fault = Some(crate::HistoryFault::WriteFailed);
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
                progress.fault = Some(crate::HistoryFault::WriteFailed);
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
                _conversation: self
                    .0
                    .desktop
                    .as_ref()
                    .map(|desktop| desktop.conversation.clone()),
                sequence,
                admitted_at,
                write: write.clone(),
                bytes,
                // The projection owner takes this entry over from the same queue, in this order.
                prepared: None,
                prepared_bytes: 0,
            });
            progress.refresh_head_stage(admitted_at);
            progress.effect_bytes += bytes;
            progress.admit_saved_at(write.effect.committed_at);
            self.0.channel.commit_residents(&progress, &index);
            drop(index);
            // Notify before the writer can acknowledge this commit and the owner can release it.
            if let Some(completion) = &self.0.connector_completion {
                completion.admitted(&write);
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
fn storage_fault_kind(fault: crate::HistoryFault) -> any_agent::thread::cold::StorageFaultKind {
    use crate::HistoryFault;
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
        let cut = self.0.channel.subscribe().borrow().admitted_sequence;
        self.0
            .channel
            .await_admitted_durable(thread, cut)
            .await
            .map_err(|error| ColdStoreError {
                source: error.into_boxed_dyn_error(),
            })?;
        let reader = self.0.history.reader();
        let result = crate::studio::history_delivery::read_inbox(
            &reader,
            &self.0.resources,
            thread,
            epoch,
            sequence,
        )
        .await;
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
            let result =
                crate::studio::storage::tool_task::read(&reader, &inner.resources, id).await;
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
        let result = crate::studio::storage::tool_task::read_capture_repair(
            &reader,
            &self.0.resources,
            call,
            stream,
        )
        .await;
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
        ids.push(crate::studio::thread_projection::order::turn_id(
            &turn.turn_id,
        ));
    }
    let fresh_background = if matches!(
        effect.context,
        Some(any_agent::thread::journal::ContextChange::Append { .. })
    ) {
        crate::studio::thread_projection::order::background_receipts(effect)
            .filter(|(_, receipt)| receipt.is_some())
            .map(|(task, _)| {
                crate::studio::thread_projection::order::tool_background_started_id(&task.call_id)
            })
            .collect::<std::collections::BTreeSet<_>>()
    } else {
        Default::default()
    };
    ids.extend(fresh_background);
    ids
}
