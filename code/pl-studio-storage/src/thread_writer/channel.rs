//! Reliable admission, retained-byte accounting and per-Thread writer lifecycle.

use super::*;

pub(super) const NO_PROGRESS_WINDOW: Duration = Duration::from_secs(60);
/// Conservative retained charge for the bounded age index entry owned by one queued effect.
pub(super) const PENDING_AGE_METADATA_BYTES: u64 = std::mem::size_of::<(i64, u64)>() as u64 + 64;
/// Sanity ceiling on a single review/terminal delivery payload.
const MAX_SINGLE_DELIVERY_BYTES: u64 = 64 * 1024 * 1024;

/// One admitted effect waiting for its ordered durable write.
#[derive(Debug)]
pub(super) struct QueuedEffect {
    pub(super) _projection: Option<Arc<dyn std::fmt::Debug + Send + Sync>>,
    pub(super) sequence: u64,
    /// Starts the private batching deadline; later arrivals never reset it.
    pub(super) admitted_at: Instant,
    pub(super) write: QueuedWrite,
    /// Encoded size of the original effect, measured once at admission.
    pub(super) bytes: u64,
    /// Retained bytes of `prepared`, charged to the reliable budget while this entry holds it.
    pub(super) prepared_bytes: u64,
}

/// Projection consumes the original cut exactly once. A prepared prefix can be retried
/// or transferred to another writer without keeping ordinary Thread snapshots alive.
#[derive(Debug)]
pub(super) enum QueuedWrite {
    Admitted(Arc<HistoryExport>),
    Prepared(Arc<batch::Effect>),
}

impl QueuedEffect {
    pub(super) fn prepared(&self) -> Option<&Arc<batch::Effect>> {
        match &self.write {
            QueuedWrite::Admitted(_) => None,
            QueuedWrite::Prepared(effect) => Some(effect),
        }
    }

    fn diagnostic_ids(&self) -> (&str, Option<&str>) {
        match &self.write {
            QueuedWrite::Admitted(write) => (
                &write.effect.thread_id,
                write.state.execution.as_ref().map(|run| run.id.as_str()),
            ),
            QueuedWrite::Prepared(batch) => {
                (&batch.effect.thread_id, batch.execution_id.as_deref())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HistoryStage {
    ProjectionPrepare,
    WriterQueue,
    SqlCommit,
}

impl HistoryStage {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::ProjectionPrepare => "projection_prepare",
            Self::WriterQueue => "writer_queue",
            Self::SqlCommit => "sql_commit",
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Progress {
    pub(super) stopped: bool,
    pub(super) deleting: bool,
    isolated_projection_failed: bool,
    /// Highest effect sequence whose History transaction completed.
    pub(super) durable: u64,
    /// Admitted effects awaiting their ordered History transaction.
    ///
    /// An entry leaves the queue only once the durable store committed it *and* the Thread's single
    /// live projection owner took it over, so this queue is the one reliable handoff between a core
    /// commit and both durable history and the live product.
    pub(super) effects: VecDeque<QueuedEffect>,
    /// The original queue's frozen transaction prefix.
    pub(super) in_flight: Option<batch::FrozenBatch>,
    /// Highest fixed barrier target; cancelling a waiter does not retract its request.
    pub(super) flush_target: u64,
    /// Frozen effect boundaries awaiting the corresponding committed event position.
    pub(super) write_cuts: BTreeMap<u64, Arc<std::sync::OnceLock<u64>>>,
    pub(super) effect_bytes: u64,
    /// Conservatively charged entries in `pending_saved_at`.
    pub(super) queue_metadata_bytes: u64,
    /// Counts original effect timestamps so the maximum age needs no queue scan.
    pub(super) pending_saved_at: BTreeMap<i64, u64>,
    /// Retained bytes of the prepared batches the queue still holds.
    ///
    /// A prepared batch is the immutable product content the projection owner published, and the
    /// queue holds it until the effect is durable: its text is real resident memory, so it is
    /// charged to the Thread's reliable budget instead of hiding outside it. It is released with the
    /// queue entry and never double-counted against that effect's own encoded size.
    pub(super) prepared_bytes: u64,
    pub(super) handoff: u64,
    /// Encoded bytes of the effect currently being written.
    pub(super) in_flight_bytes: u64,
    pub(super) error: Option<String>,
    pub(super) fault: Option<HistoryFault>,
    pub(super) fault_generation: u64,
    /// Whether the newest fault generation's retry has been verified as really landed.
    pub(super) fault_recovered: bool,
    pub(super) fault_target: u64,
    pub(super) retry_requested: bool,
    /// The oldest undurable obligation's actual stage, shared with the existing watchdog.
    pub(super) stage: Option<HistoryStage>,
    pub(super) last_progress_at: Option<Instant>,
}

impl Progress {
    pub(super) fn enter_stage(&mut self, stage: Option<HistoryStage>, now: Instant) {
        if self.stage != stage {
            self.stage = stage;
            self.last_progress_at = stage.map(|_| now);
        }
    }

    pub(super) fn refresh_head_stage(&mut self, now: Instant) {
        // Admissions and projection handoffs cannot end an outstanding SQL call.
        if self.stage == Some(HistoryStage::SqlCommit) {
            return;
        }
        let stage = self.effects.front().map(|head| {
            if head.prepared().is_some() {
                HistoryStage::WriterQueue
            } else {
                HistoryStage::ProjectionPrepare
            }
        });
        self.enter_stage(stage, now);
    }

    pub(super) fn prepared_through(&self) -> u64 {
        let mut through = self.durable;
        for effect in &self.effects {
            if effect.prepared().is_none() || through.checked_add(1) != Some(effect.sequence) {
                break;
            }
            through = effect.sequence;
        }
        through
    }
    /// Locate a sequence in the continuous original queue without scanning it.
    pub(super) fn queue_offset(&self, sequence: u64) -> Option<usize> {
        let first = self.effects.front()?.sequence;
        let offset = usize::try_from(sequence.checked_sub(first)?).ok()?;
        self.effects
            .get(offset)
            .is_some_and(|queued| queued.sequence == sequence)
            .then_some(offset)
    }

    /// The projection handoff advances continuously from the durable or handed-over tail.
    fn next_unprojected_offset(&self) -> Option<usize> {
        let sequence = self.durable.max(self.handoff).checked_add(1)?;
        self.queue_offset(sequence)
    }

    pub(super) fn admit_saved_at(&mut self, saved_at: i64) {
        *self.pending_saved_at.entry(saved_at).or_default() += 1;
        self.queue_metadata_bytes = self
            .queue_metadata_bytes
            .saturating_add(PENDING_AGE_METADATA_BYTES);
    }

    pub(super) fn release_saved_at(&mut self, saved_at: i64) {
        let remove = {
            let count = self
                .pending_saved_at
                .get_mut(&saved_at)
                .expect("queued effect has an age index entry");
            *count -= 1;
            *count == 0
        };
        if remove {
            self.pending_saved_at.remove(&saved_at);
        }
        self.queue_metadata_bytes = self
            .queue_metadata_bytes
            .saturating_sub(PENDING_AGE_METADATA_BYTES);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryStatus {
    pub fault_generation: u64,
    pub fault: Option<HistoryFault>,
    pub error: Option<String>,
    pub admitted_sequence: u64,
    pub committed_sequence: u64,
    pub queued_records: u64,
    pub queued_bytes: u64,
    isolated_projection_failed: bool,
}

/// The admitted effect prefix of one History channel, not an event sequence.
#[derive(Debug, Clone)]
pub struct HistoryWriteTarget {
    owner: std::sync::Weak<HistoryChannel>,
    effect_sequence: u64,
    event_position: Arc<std::sync::OnceLock<u64>>,
}

impl HistoryWriteTarget {
    pub fn effect_sequence(&self) -> u64 {
        self.effect_sequence
    }

    pub(super) fn event_position(&self) -> Option<u64> {
        self.event_position.get().copied()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("history target belongs to another channel")]
pub struct HistoryTargetWrongOwner;

/// Synchronous projection of tool events whose resource grants have committed.
/// Implementations borrow the frozen batch; they must not block or perform I/O.
pub type ToolEventObserver = Arc<
    dyn Fn(&crate::history::HistoryEvent, u64, Option<&any_agent::thread::task::TaskRecord>)
        + Send
        + Sync,
>;

/// Reliable persistence state owned by the session manager, not by a writer incarnation.
pub struct HistoryChannel {
    pub(super) tool_observer: Option<ToolEventObserver>,
    pub(super) progress: Mutex<Progress>,
    pub(super) changed: Arc<tokio::sync::Notify>,
    pub(super) step_lock: tokio::sync::Mutex<()>,
    /// Every writer incarnation's physical workers remain registered until actually joined.
    /// Registration and explicit stop share this gate, including cancellation during startup.
    pub(super) workers: tokio::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    worker_failure: Mutex<Option<Arc<tokio::task::JoinError>>>,
    deletion_joined: std::sync::atomic::AtomicBool,
    pub(super) stopping: tokio_util::sync::CancellationToken,
    /// Diagnostic byte counter across queued effects and active review/terminal deliveries.
    pub(super) process_bytes: Arc<AtomicU64>,
    /// Active review/terminal delivery bytes for this Thread; keeps idle eviction conservative.
    pub(super) delivery_bytes: Arc<AtomicU64>,
    /// Short admission pins share the logical delivery source across replacements.
    pub(super) delivery_admissions: Arc<AtomicU64>,
    pub(super) status: tokio::sync::watch::Sender<HistoryStatus>,
    /// Lock-free signal observed by the Core Agent Loop (durable watermark, idle status, hard fault).
    pub(super) signal: tokio::sync::watch::Sender<StorageSignal>,
    pub(super) capacity_changed: Option<tokio::sync::watch::Sender<u64>>,
}

/// A managed producer releases its additional resident copy on success, error or cancellation.
pub struct ReviewDeliveryRetention {
    channel: Arc<HistoryChannel>,
    bytes: u64,
    coordinator: crate::coordinator::ThreadPersistenceCoordinator,
    thread_id: String,
}

/// Keeps the registry row alive while channel accounting runs outside its lock.
pub struct ReviewDeliveryAdmission {
    channel: Arc<HistoryChannel>,
    coordinator: crate::coordinator::ThreadPersistenceCoordinator,
    thread_id: String,
}

impl Drop for ReviewDeliveryAdmission {
    fn drop(&mut self) {
        self.channel
            .delivery_admissions
            .fetch_sub(1, Ordering::AcqRel);
        self.coordinator
            .release_delivery_channel(&self.thread_id, &self.channel);
    }
}

impl Drop for ReviewDeliveryRetention {
    fn drop(&mut self) {
        let progress = self
            .channel
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.channel
            .delivery_bytes
            .fetch_sub(self.bytes, Ordering::AcqRel);
        self.channel.report(&progress);
        drop(progress);
        self.channel.release_process_bytes(self.bytes);
        self.coordinator
            .release_delivery_channel(&self.thread_id, &self.channel);
    }
}

impl HistoryChannel {
    /// Called under the registry lock; this only pins an atomic logical source,
    /// and never acquires progress or index.
    pub(crate) fn pin_review_delivery(
        self: &Arc<Self>,
        coordinator: crate::coordinator::ThreadPersistenceCoordinator,
        thread_id: String,
    ) -> ReviewDeliveryAdmission {
        self.delivery_admissions.fetch_add(1, Ordering::AcqRel);
        ReviewDeliveryAdmission {
            channel: self.clone(),
            coordinator,
            thread_id,
        }
    }

    pub(super) fn release_process_bytes(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.process_bytes.fetch_sub(bytes, Ordering::AcqRel);
        if let Some(capacity) = &self.capacity_changed {
            capacity.send_modify(|revision| *revision = revision.wrapping_add(1));
        }
    }

    #[cfg(test)]
    pub fn retained_delivery_bytes(&self) -> u64 {
        self.delivery_bytes.load(Ordering::Acquire)
    }

    pub(crate) fn with_capacity(
        process_bytes: Arc<AtomicU64>,
        capacity: tokio::sync::watch::Sender<u64>,
    ) -> Self {
        let mut channel = Self::new(process_bytes);
        channel.capacity_changed = Some(capacity);
        channel
    }

    pub(crate) fn retain_terminal_bytes(&self, bytes: u64) -> Result<Arc<AtomicU64>> {
        self.charge_review_delivery(bytes)?;
        Ok(self.delivery_bytes.clone())
    }

    pub(crate) fn refresh_terminal_bytes(&self) {
        let progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.report(&progress);
    }

    pub fn delivery_retry_mark(&self) -> (u64, u64, bool, u64, u64) {
        let status = self.status.borrow();
        (
            status.committed_sequence,
            status.fault_generation,
            status.error.is_some(),
            status.queued_bytes,
            self.process_bytes.load(Ordering::Acquire),
        )
    }

    pub(crate) fn charge_review_delivery(&self, bytes: u64) -> Result<()> {
        anyhow::ensure!(
            bytes <= MAX_SINGLE_DELIVERY_BYTES,
            super::TerminalIntegrityError("terminal material exceeds the reliable byte ceiling")
        );
        self.process_bytes.fetch_add(bytes, Ordering::AcqRel);
        self.delivery_bytes.fetch_add(bytes, Ordering::AcqRel);
        let progress = self
            .progress
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.report(&progress);
        Ok(())
    }

    pub(crate) fn retain_charged_review_delivery(
        self: &Arc<Self>,
        bytes: u64,
        coordinator: crate::coordinator::ThreadPersistenceCoordinator,
        thread_id: String,
    ) -> Result<ReviewDeliveryRetention> {
        let retained = ReviewDeliveryRetention {
            channel: self.clone(),
            bytes,
            coordinator,
            thread_id,
        };
        let progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.report(&progress);
        Ok(retained)
    }

    pub(crate) fn has_delivery_bytes(&self) -> bool {
        self.delivery_bytes.load(Ordering::Acquire) > 0
            || self.delivery_admissions.load(Ordering::Acquire) > 0
    }

    pub(crate) fn shares_delivery_budget(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.delivery_bytes, &other.delivery_bytes)
    }

    /// The old physical workers were joined by the storage-only owner. Carry only the logical
    /// producer budget/wakeup, never an old queue, core sequence or writer incarnation.
    pub fn next_storage_channel(&self) -> Self {
        let mut channel = Self::new(self.process_bytes.clone());
        channel.delivery_bytes = self.delivery_bytes.clone();
        channel.delivery_admissions = self.delivery_admissions.clone();
        channel.capacity_changed = self.capacity_changed.clone();
        channel
    }
    pub(super) fn freeze_write_target(
        self: &Arc<Self>,
        event_position: impl FnOnce() -> Option<u64>,
    ) -> HistoryWriteTarget {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let effect_sequence = progress
            .effects
            .back()
            .map_or(progress.durable, |tail| tail.sequence);
        let event_position = if effect_sequence <= progress.durable {
            let position = std::sync::OnceLock::new();
            if let Some(event_position) = event_position() {
                let _ = position.set(event_position);
            }
            Arc::new(position)
        } else {
            progress
                .write_cuts
                .entry(effect_sequence)
                .or_default()
                .clone()
        };
        drop(progress);
        self.changed.notify_one();
        HistoryWriteTarget {
            owner: Arc::downgrade(self),
            effect_sequence,
            event_position,
        }
    }

    pub(crate) fn freeze_admitted_prefix(self: &Arc<Self>) -> HistoryWriteTarget {
        // The coordinator acknowledges effects. Only the sink with a HistoryStore can
        // sign a reader's event boundary for an already-durable prefix.
        self.freeze_write_target(|| None)
    }

    pub(crate) async fn flush_admitted_prefix(
        &self,
        id: &str,
        target: &HistoryWriteTarget,
    ) -> Result<u64> {
        ensure!(
            std::ptr::eq(self, target.owner.as_ptr()),
            HistoryTargetWrongOwner
        );
        self.await_admitted_durable(id, target.effect_sequence)
            .await?;
        Ok(target.effect_sequence)
    }

    /// Wait only for an already handed-over effect, never for a producer's future projection.
    pub async fn await_handoff_durable(&self, id: &str, sequence: u64) -> Result<()> {
        ensure!(
            sequence <= self.handoff_ticket(),
            "history wait precedes reliable handoff"
        );
        self.await_admitted_durable(id, sequence).await
    }

    /// Wait for a fixed prefix already owned by this channel, including unprepared effects.
    pub async fn await_admitted_durable(&self, id: &str, sequence: u64) -> Result<()> {
        self.request_flush(sequence);
        let mut status = self.subscribe();
        loop {
            {
                let status = status.borrow_and_update();
                if status.committed_sequence >= sequence {
                    return Ok(());
                }
                if let Some(error) = &status.error {
                    anyhow::bail!(
                        "Thread {id} history did not become durable through {sequence}: {error}"
                    );
                }
            }
            tokio::select! {
                biased;
                changed = status.changed() => changed.context("Thread history progress channel closed")?,
                () = self.stopping.cancelled() => anyhow::bail!(
                    "Thread {id} history stopped before becoming durable through {sequence}"
                ),
            }
        }
    }

    pub fn can_retry_close(&self) -> bool {
        let progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !progress.isolated_projection_failed && !progress.stopped
    }

    pub async fn drain_isolated_for_close(&self, id: &str) -> Result<()> {
        tokio::time::timeout(NO_PROGRESS_WINDOW, self.drain_isolated(id))
            .await
            .with_context(|| {
                format!("Thread {id} history close did not settle its pending facts")
            })?
    }

    /// Close the original ACP History owner. Delete may supersede an in-flight
    /// durability wait, but never cancels the actual writer join.
    pub async fn close_isolated(
        &self,
        id: &str,
        delete: &tokio_util::sync::CancellationToken,
    ) -> Result<()> {
        tokio::select! {
            biased;
            () = delete.cancelled() => {}
            drained = self.drain_isolated(id) => {
                if !delete.is_cancelled() {
                    drained?;
                }
            }
        }
        self.stop_and_join_with_purpose(crate::ClosePurpose::Preserve, Some(delete))
            .await
    }

    /// A persistent closer waits for a durable fence or a confirmed writer fault;
    /// observing the close with a deadline must not interrupt this drain.
    async fn drain_isolated(&self, id: &str) -> Result<()> {
        let mut updates = self.subscribe();
        let initial = updates.borrow_and_update().clone();
        self.request_flush(initial.admitted_sequence);
        let retry_generation = if initial.error.is_some() && !initial.isolated_projection_failed {
            self.retry(initial.fault_generation)?;
            Some(initial.fault_generation)
        } else {
            None
        };
        loop {
            {
                let status = updates.borrow_and_update();
                if let Some(error) = &status.error {
                    ensure!(
                        !status.isolated_projection_failed
                            && retry_generation == Some(status.fault_generation),
                        "Thread {id} history close failed: {error}"
                    );
                } else if status.committed_sequence >= initial.admitted_sequence {
                    return Ok(());
                }
            }
            tokio::select! {
                biased;
                changed = updates.changed() => changed.context("Thread history progress channel closed")?,
                () = self.stopping.cancelled() => anyhow::bail!(
                    "Thread {id} history stopped before the preserving close drained its facts"
                ),
            }
        }
    }

    pub(super) fn request_flush(&self, sequence: u64) {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        progress.flush_target = progress.flush_target.max(sequence);
        drop(progress);
        self.changed.notify_one();
    }

    pub async fn stopping(&self) {
        self.stopping.cancelled().await;
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.is_cancelled()
    }

    pub fn new(process_bytes: Arc<AtomicU64>) -> Self {
        let (status, _) = tokio::sync::watch::channel(HistoryStatus::default());
        let (signal, _) = tokio::sync::watch::channel(StorageSignal {
            durable_sequence: 0,
            idle_reclaimable: true,
            fault: None,
            recovered_generation: None,
        });
        Self {
            tool_observer: None,
            progress: Mutex::new(Progress::default()),
            changed: Arc::new(tokio::sync::Notify::new()),
            step_lock: tokio::sync::Mutex::new(()),
            workers: tokio::sync::Mutex::new(Vec::new()),
            worker_failure: Mutex::new(None),
            deletion_joined: std::sync::atomic::AtomicBool::new(false),
            stopping: tokio_util::sync::CancellationToken::new(),
            process_bytes,
            delivery_bytes: Arc::new(AtomicU64::new(0)),
            delivery_admissions: Arc::new(AtomicU64::new(0)),
            status,
            signal,
            capacity_changed: None,
        }
    }

    pub fn with_tool_observer(mut self, observer: Option<ToolEventObserver>) -> Self {
        self.tool_observer = observer;
        self
    }

    pub fn subscribe_signal(&self) -> tokio::sync::watch::Receiver<StorageSignal> {
        self.signal.subscribe()
    }

    /// Snapshot a single watermark without registering a transient watch receiver.
    pub fn admitted_sequence(&self) -> u64 {
        self.status.borrow().admitted_sequence
    }

    pub fn committed_sequence(&self) -> u64 {
        self.status.borrow().committed_sequence
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<HistoryStatus> {
        self.status.subscribe()
    }

    /// Newest commit the Thread's live projection owner has handed over to this channel.
    pub fn handoff_ticket(&self) -> u64 {
        self.progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .handoff
    }

    /// Hands the Thread's single live projection owner's prepared batch to the reliable handoff.
    pub fn accept_prepared(
        &self,
        original: &Arc<HistoryExport>,
        prepared: Arc<PreparedHistoryFacts>,
    ) -> Result<()> {
        let bytes = prepared.retained_bytes();
        let sequence = prepared.sequence;
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sequence <= progress.durable {
            anyhow::bail!("reliable channel refused prepared effect");
        }
        let Some(index) = progress.queue_offset(sequence) else {
            anyhow::bail!("reliable channel refused prepared effect");
        };
        match &progress.effects[index].write {
            QueuedWrite::Admitted(write) => ensure!(
                Arc::ptr_eq(write, original),
                "original effect is not this channel's accepted write"
            ),
            QueuedWrite::Prepared(existing) => {
                ensure!(
                    existing.accepts(original),
                    "original effect is not this channel's accepted write"
                );
                ensure!(
                    Arc::ptr_eq(&existing.prepared, &prepared),
                    "prepared effect identity differs"
                );
                return Ok(());
            }
        }
        if progress.next_unprojected_offset() != Some(index) {
            anyhow::bail!("reliable channel refused prepared effect");
        }
        progress.prepared_bytes = progress.prepared_bytes.saturating_add(bytes);
        progress.effects[index].prepared_bytes = bytes;
        let queued = &mut progress.effects[index];
        queued.write = QueuedWrite::Prepared(Arc::new(batch::Effect::new(
            original,
            prepared,
            queued.bytes,
        )));
        progress.handoff = sequence;
        progress.refresh_head_stage(Instant::now());
        let reported = self.report(&progress);
        drop(progress);
        if !reported {
            self.status.send_modify(|_| {});
        }
        self.changed.notify_one();
        Ok(())
    }

    /// Oldest admitted effect the Thread's live projection owner has not taken over yet.
    ///
    /// The reliable queue is the Thread's one ordered handoff, so the projection owner consumes it in
    /// admission order: this is the next fact it owes a projection, and `None` while every admitted
    /// effect is already prepared. Nothing waits for a GUI — a Thread without subscribers still
    /// drains the queue, because the writer cannot save a fact no projection holds.
    pub fn next_unprojected(&self) -> Option<Arc<HistoryExport>> {
        let progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        progress
            .next_unprojected_offset()
            .and_then(|offset| progress.effects.get(offset))
            .and_then(|queued| match &queued.write {
                QueuedWrite::Admitted(write) => Some(Arc::clone(write)),
                QueuedWrite::Prepared(_) => None,
            })
    }

    /// Publishes the failure of one admitted fact's projection.
    ///
    /// The writer never projects an effect itself, so a fact the projection owner cannot project is
    /// never handed over and never saved. Reporting it here is what makes the durable barrier fail
    /// closed with the projection's own reason — and what keeps `pressure()` agreeing with it —
    /// instead of waiting forever for a batch that will never arrive.
    ///
    /// An unchanged fault is published once. The projection owner re-observes the same pending fact
    /// on every owner snapshot, so re-publishing the identical status would wake its own status
    /// watcher and turn the failure into a busy loop instead of a paused, fail-closed Thread.
    pub fn fail_projection(&self, sequence: u64, message: String) {
        self.record_projection_failure(sequence, message, false);
    }

    pub fn fail_isolated_projection(&self, sequence: u64, message: String) {
        self.record_projection_failure(sequence, message, true);
    }

    fn record_projection_failure(&self, sequence: u64, message: String, isolated: bool) {
        let published = {
            let mut progress = self
                .progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let published = progress.error.as_deref() != Some(message.as_str())
                || (isolated && !progress.isolated_projection_failed);
            progress.isolated_projection_failed |= isolated;
            if progress.error.is_none() {
                progress.fault_generation = progress.fault_generation.saturating_add(1);
                progress.retry_requested = false;
            }
            progress.fault_target = progress.fault_target.max(sequence);
            progress.fault = Some(HistoryFault::WriteFailed);
            progress.error = Some(message);
            progress.fault_recovered = false;
            if published {
                self.diagnose(
                    &progress,
                    Instant::now(),
                    "projection_prepare",
                    HistoryFault::WriteFailed,
                    &["projection_failed"],
                );
                self.report(&progress);
            }
            published
        };
        if published {
            self.changed.notify_one();
        }
    }

    pub(super) fn report(&self, progress: &Progress) -> bool {
        let previous_bytes = self.status.borrow().queued_bytes;
        let delivery_bytes = self.delivery_bytes.load(Ordering::Acquire);
        let delivery_admissions = self.delivery_admissions.load(Ordering::Acquire);
        let next = HistoryStatus {
            fault_generation: progress.fault_generation,
            fault: progress.fault,
            error: progress.error.clone(),
            isolated_projection_failed: progress.isolated_projection_failed,
            admitted_sequence: progress
                .effects
                .back()
                .map_or(progress.durable, |queued| queued.sequence),
            committed_sequence: progress.durable,
            queued_records: progress.effects.len() as u64,
            queued_bytes: progress
                .effect_bytes
                .saturating_add(progress.queue_metadata_bytes)
                .saturating_add(progress.prepared_bytes)
                .saturating_add(delivery_bytes),
        };
        let decreased = next.queued_bytes < previous_bytes;
        let changed = self.status.send_if_modified(|status| {
            if *status == next {
                return false;
            }
            *status = next;
            true
        });
        let next_signal = StorageSignal {
            durable_sequence: progress.durable,
            idle_reclaimable: progress.effects.is_empty()
                && progress.in_flight.is_none()
                && delivery_bytes == 0
                && delivery_admissions == 0,
            fault: progress.error.as_deref().map(|message| StorageFaultReport {
                kind: progress
                    .fault
                    .map(super::sink::storage_fault_kind)
                    .unwrap_or(any_agent::thread::cold::StorageFaultKind::WriteFailed),
                generation: progress.fault_generation,
                error: super::sink::storage_error(message),
            }),
            recovered_generation: progress
                .fault_recovered
                .then_some(progress.fault_generation),
        };
        self.signal.send_if_modified(|current| {
            let same = current.durable_sequence == next_signal.durable_sequence
                && current.idle_reclaimable == next_signal.idle_reclaimable
                && current.recovered_generation == next_signal.recovered_generation
                && match (&current.fault, &next_signal.fault) {
                    (None, None) => true,
                    (Some(a), Some(b)) => {
                        a.kind == b.kind
                            && a.generation == b.generation
                            && a.error.to_string() == b.error.to_string()
                    }
                    _ => false,
                };
            if same {
                return false;
            }
            *current = next_signal;
            true
        });
        if decreased && let Some(capacity) = &self.capacity_changed {
            capacity.send_modify(|revision| *revision = revision.wrapping_add(1));
        }
        changed
    }

    pub fn retry(&self, generation: u64) -> Result<()> {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ensure!(
            progress.error.is_some() && progress.fault_generation == generation,
            "history fault generation changed; refresh the session status"
        );
        progress.retry_requested = true;
        drop(progress);
        // Explicit retry is an owner action even when its public status is unchanged.
        self.status.send_modify(|_| {});
        self.changed.notify_one();
        Ok(())
    }

    /// Recheck the owning registry while holding progress, before publishing its terminal fault.
    /// The callback only inspects that registry and follows the report's progress -> registry order.
    pub(crate) fn mark_unavailable(&self, still_unowned: impl FnOnce() -> bool) {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if progress.effects.is_empty() || !still_unowned() {
            return;
        }
        if progress.error.is_none() {
            progress.fault_generation = progress.fault_generation.saturating_add(1);
        }
        progress.fault = Some(HistoryFault::WriterUnavailable);
        progress.error = Some("history writer unavailable; queued facts retained".to_owned());
        progress.fault_recovered = false;
        progress.retry_requested = false;
        progress.fault_target = progress
            .effects
            .back()
            .map_or(progress.durable, |queued| queued.sequence);
        self.report(&progress);
    }

    pub fn is_clean(&self) -> bool {
        self.with_clean_status(std::convert::identity)
    }

    pub(crate) fn with_clean_status<T>(&self, inspect: impl FnOnce(bool) -> T) -> T {
        let progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inspect(progress.effects.is_empty() && progress.error.is_none())
    }

    /// Called only after the producer stopped and the observation's handoff became durable.
    /// Cancelling the waiter leaves the workers in this owner for a subsequent join.
    pub async fn stop_and_join(&self) -> Result<()> {
        self.stop_and_join_with_purpose(crate::ClosePurpose::Preserve, None)
            .await
    }

    pub async fn stop_and_join_for_deletion(&self) -> Result<()> {
        self.stop_and_join_with_purpose(crate::ClosePurpose::Delete, None)
            .await
    }

    #[cfg(feature = "test-support")]
    pub fn deletion_joined_for_test(&self) -> bool {
        self.deletion_joined()
    }

    pub(crate) fn deletion_joined(&self) -> bool {
        self.deletion_joined.load(Ordering::Acquire)
    }

    async fn stop_and_join_with_purpose(
        &self,
        purpose: crate::ClosePurpose,
        upgrade: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<()> {
        use crate::ClosePurpose;
        let delete_requested = || {
            purpose == ClosePurpose::Delete
                || upgrade.is_some_and(tokio_util::sync::CancellationToken::is_cancelled)
        };
        let mut workers = self.workers.lock().await;
        let deleting = {
            let mut progress = self
                .progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let deleting = progress.deleting || delete_requested();
            ensure!(
                deleting || (progress.effects.is_empty() && progress.error.is_none()),
                "cannot stop a history writer with undurable facts"
            );
            progress.stopped = true;
            progress.deleting = deleting;
            deleting
        };
        self.stopping.cancel();
        self.changed.notify_waiters();
        while let Some(worker) = workers.last_mut() {
            let joined = worker.await;
            workers.pop();
            if let Err(error) = joined {
                self.worker_failure
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_or_insert_with(|| Arc::new(error));
            }
        }
        let failure = self
            .worker_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(error) = failure {
            return Err(error).context("history worker failed while stopping");
        }
        let deleting = deleting || delete_requested();
        if deleting {
            let (released, discarded) = {
                let mut progress = self
                    .progress
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                progress.deleting = true;
                let released = progress
                    .effect_bytes
                    .saturating_add(progress.queue_metadata_bytes);
                let discarded = (
                    std::mem::take(&mut progress.effects),
                    progress.in_flight.take(),
                );
                progress.effect_bytes = 0;
                progress.queue_metadata_bytes = 0;
                progress.prepared_bytes = 0;
                progress.in_flight_bytes = 0;
                progress.pending_saved_at.clear();
                self.report(&progress);
                (released, discarded)
            };
            // Prepared material may release delivery guards that re-enter this channel.
            drop(discarded);
            self.release_process_bytes(released);
            self.deletion_joined.store(true, Ordering::Release);
        }
        ensure!(
            deleting || self.is_clean(),
            "history writer stopped with undurable facts"
        );
        Ok(())
    }

    pub(super) fn detect_stall(&self) {
        self.detect_stall_at(Instant::now());
    }

    pub(super) fn detect_stall_at(&self, now: Instant) {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if progress.error.is_some()
            || progress.effects.is_empty()
            || !progress
                .last_progress_at
                .is_some_and(|last| now.saturating_duration_since(last) >= NO_PROGRESS_WINDOW)
        {
            return;
        }
        progress.fault_generation = progress.fault_generation.saturating_add(1);
        progress.fault = Some(HistoryFault::NoProgress);
        progress.fault_target = progress
            .effects
            .back()
            .map_or(progress.durable, |queued| queued.sequence);
        progress.error = Some("history writer made no progress with queued facts".to_owned());
        progress.fault_recovered = false;
        progress.retry_requested = false;
        self.diagnose(
            &progress,
            now,
            "watchdog",
            HistoryFault::NoProgress,
            &["no_progress"],
        );
        self.report(&progress);
    }

    /// Log only identities, counters and bounded reason categories. Raw error Display/source
    /// strings may contain provider responses, paths or credentials and never enter this event.
    pub(super) fn diagnose(
        &self,
        progress: &Progress,
        now: Instant,
        source: &str,
        kind: HistoryFault,
        reasons: &[&str],
    ) {
        let head = progress.effects.front();
        let ids = head.map(QueuedEffect::diagnostic_ids);
        // The reliable queue carries execution identity, not live provider request/generation
        // metadata. Attempt IDs and the execution counter cannot substitute for those identities.
        tracing::warn!(
            target: "conversation_work",
            operation = "history_persistence",
            thread_id = ?ids.map(|(thread, _)| thread),
            execution_id = ?ids.and_then(|(_, execution)| execution),
            request_id = ?Option::<&str>::None,
            generation = ?Option::<u32>::None,
            effect = ?head.map(|effect| effect.sequence),
            stage = ?progress.stage.map(HistoryStage::as_str),
            stage_started_at = ?progress.last_progress_at,
            stage_elapsed_ms = ?progress.last_progress_at.map(|started|
                now.saturating_duration_since(started).as_millis().min(u128::from(u64::MAX)) as u64),
            head = ?head.map(|effect| effect.sequence),
            admitted = progress.effects.back().map_or(progress.durable, |effect| effect.sequence),
            prepared_through = progress.prepared_through(),
            durable = progress.durable,
            flush_target = ?(progress.flush_target > progress.durable).then_some(progress.flush_target),
            pending_count = progress.effects.len(),
            pending_bytes = progress.effect_bytes.saturating_add(progress.queue_metadata_bytes)
                .saturating_add(progress.prepared_bytes),
            fault_kind = ?kind,
            fault_generation = progress.fault_generation,
            error_source = source,
            reason_chain = ?reasons,
            "history persistence stalled or failed"
        );
    }
}

impl std::fmt::Debug for HistoryChannel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HistoryChannel")
            .finish_non_exhaustive()
    }
}
