//! The single unbounded business command FIFO: a shared `Vec` double buffer plus one Tokio
//! notification.
//!
//! Only the Owner swaps a whole batch out of the shared buffer, and only the Owner can close the
//! inbox. Enqueue is not acceptance: every command still carries its own validation and receipt.
//! Lock order is defined by the push order inside the lock, and the swap is the batch boundary.
use super::*;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use tokio::sync::Notify;

/// The allocation every producer and the single consumer share.
#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    ready: Notify,
    /// Test-only replacement for the removed sender EOF wait: it is cancelled once the inbox
    /// finished closing, so a test can await the physical owner exit without polling.
    #[cfg(test)]
    exited: CancellationToken,
    /// Test-only control over this instance's real Owner task. It never exists in a production
    /// build and never changes how the Owner is spawned.
    #[cfg(test)]
    control: OwnerTestControl,
    /// Test-only diagnostic counters for one comparison round. Disabled everywhere else.
    #[cfg(test)]
    diag: QueueDiag,
}

#[derive(Debug, Default)]
struct State {
    pending: Vec<OwnerCommand>,
    closed: bool,
    /// Test-only: this queue records one diagnostic round. It lives inside the lock so the
    /// production `send` path never reads an atomic or takes an extra branch when diagnostics are
    /// off.
    #[cfg(test)]
    diag_enabled: bool,
}

impl Shared {
    /// Poison only means a producer panicked while holding the lock; the buffer itself stays
    /// consistent because every critical section is a check, a push, a swap or a close take.
    ///
    /// The critical section is one push, one close check or one swap. A waiter that misses the
    /// fast path retries `try_lock` a few times around `yield_now` before it parks in the kernel:
    /// taking the lock through `try_lock` keeps the mutex uncontended, so its unlock needs no
    /// `futex_wake` syscall.
    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.try_lock() {
            Ok(guard) => return guard,
            Err(TryLockError::Poisoned(poisoned)) => return poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {}
        }
        for _ in 0..LOCK_RETRIES {
            std::thread::yield_now();
            match self.state.try_lock() {
                Ok(guard) => return guard,
                Err(TryLockError::Poisoned(poisoned)) => return poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => {}
            }
        }
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Bounded `try_lock` retries of a waiter before it blocks. The critical section is one `Vec`
/// push, close check or swap, so a short wait is cheaper than the contended futex path.
const LOCK_RETRIES: u32 = 4;

/// A cheap producer handle. Cloning it imposes no concurrency or memory bound on the host.
#[derive(Debug, Clone)]
pub(super) struct CommandSender(Arc<Shared>);

/// A producer handle that does not keep the shared queue alive.
#[derive(Debug, Clone)]
pub(super) struct WeakCommandSender(Weak<Shared>);

/// The single consumer. It is deliberately not `Clone`.
#[derive(Debug)]
pub(super) struct CommandInbox(Arc<Shared>);

pub(super) fn new() -> (CommandSender, CommandInbox) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State::default()),
        ready: Notify::new(),
        #[cfg(test)]
        exited: CancellationToken::new(),
        #[cfg(test)]
        control: OwnerTestControl::default(),
        #[cfg(test)]
        diag: QueueDiag::default(),
    });
    (CommandSender(Arc::clone(&shared)), CommandInbox(shared))
}

impl CommandSender {
    /// Appends one command, or returns it unchanged when the inbox already closed.
    ///
    /// Only the empty-to-non-empty transition wakes the Owner, so a paused consumer receives one
    /// notification per burst instead of one per command.
    pub(super) fn send(&self, command: OwnerCommand) -> Result<(), OwnerCommand> {
        self.push::<false>(command)
    }

    /// Test-only: the same append while recording one diagnostic round.
    #[cfg(test)]
    pub(super) fn send_diag(&self, command: OwnerCommand) -> Result<(), OwnerCommand> {
        self.push::<true>(command)
    }

    /// The single append implementation. `DIAG` is a const parameter, so the production
    /// monomorphization drops every diagnostic branch and keeps the lock, the close check, the
    /// push and the notification.
    fn push<const DIAG: bool>(&self, command: OwnerCommand) -> Result<(), OwnerCommand> {
        #[cfg(test)]
        let wait_start = DIAG.then(std::time::Instant::now);
        #[cfg(test)]
        let mut waited = None;
        #[cfg(test)]
        let mut growth = None;
        #[cfg(test)]
        let mut depth_after = 0_usize;
        let wake = {
            let mut state = self.0.lock();
            #[cfg(test)]
            if let Some(started) = wait_start {
                waited = Some(started.elapsed());
            }
            if state.closed {
                return Err(command);
            }
            let wake = state.pending.is_empty();
            #[cfg(test)]
            let capacity_before = DIAG.then(|| state.pending.capacity());
            state.pending.push(command);
            #[cfg(test)]
            if let Some(before) = capacity_before {
                let after = state.pending.capacity();
                if after != before {
                    growth = Some((before, after));
                }
                depth_after = state.pending.len();
            }
            wake
        };
        #[cfg(test)]
        if DIAG {
            if let Some(duration) = waited {
                self.0.diag.record_lock_wait(duration);
            }
            if let Some((before, after)) = growth {
                self.0.diag.record_growth(before, after);
            }
            self.0.diag.record_depth(depth_after);
            if wake {
                self.0.diag.record_notify();
            }
        }
        if wake {
            self.0.ready.notify_one();
        }
        Ok(())
    }

    pub(super) fn downgrade(&self) -> WeakCommandSender {
        WeakCommandSender(Arc::downgrade(&self.0))
    }

    pub(super) fn same_queue(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Test-only signal that the inbox finished closing.
    #[cfg(test)]
    pub(super) fn exited(&self) -> CancellationToken {
        self.0.exited.clone()
    }

    /// Test-only control over this instance's Owner task and its loop gates.
    #[cfg(test)]
    pub(super) fn control(&self) -> &OwnerTestControl {
        &self.0.control
    }

    /// Test-only depth of the shared buffer, so a test can prove what the Owner already took.
    #[cfg(test)]
    pub(super) fn pending_len(&self) -> usize {
        self.0.lock().pending.len()
    }

    /// Test-only observable shape of the shared pending `Vec`.
    #[cfg(test)]
    pub(super) fn pending_buffer_stats(&self) -> QueueBufferStats {
        let state = self.0.lock();
        QueueBufferStats {
            len: state.pending.len(),
            capacity: state.pending.capacity(),
        }
    }

    /// Test-only: resets the diagnostic counters and records this round's queue events.
    #[cfg(test)]
    pub(super) fn diag_enable(&self) {
        self.0.diag.reset();
        self.0.lock().diag_enabled = true;
    }

    /// Test-only: stops recording and returns one round of queue diagnostics.
    #[cfg(test)]
    pub(super) fn diag_take(&self) -> QueueDiagReport {
        self.0.lock().diag_enabled = false;
        self.0.diag.report()
    }
}

impl WeakCommandSender {
    /// A successful upgrade only proves the allocation is still alive; closure is decided by the
    /// closed check inside [`CommandSender::send`].
    pub(super) fn upgrade(&self) -> Option<CommandSender> {
        self.0.upgrade().map(CommandSender)
    }
}

impl CommandInbox {
    /// Swaps the whole shared buffer into `batch`, keeping both capacities for later rounds.
    pub(super) fn take_all(&mut self, batch: &mut Vec<OwnerCommand>) {
        debug_assert!(batch.is_empty());
        let mut state = self.0.lock();
        if state.pending.is_empty() {
            return;
        }
        std::mem::swap(&mut state.pending, batch);
        #[cfg(test)]
        let record_swap = state.diag_enabled;
        drop(state);
        #[cfg(test)]
        if record_swap {
            self.0.diag.record_swap();
        }
    }

    /// Waits until at least one command is pending.
    ///
    /// The real state is read first; a `notify_one` that lands between that read and the wait
    /// keeps its permit, so the wait cannot lose a wakeup. A stale permit costs one extra check.
    pub(super) async fn wait_ready(&self) {
        loop {
            if !self.0.lock().pending.is_empty() {
                return;
            }
            self.0.ready.notified().await;
        }
    }

    /// Closes the queue and rejects every command that was never taken. Repeated calls are
    /// no-ops. The rejects happen outside the lock because they settle host receipts.
    pub(super) fn close_and_reject(&mut self) {
        let pending = {
            let mut state = self.0.lock();
            if state.closed {
                return;
            }
            state.closed = true;
            std::mem::take(&mut state.pending)
        };
        for command in pending {
            command.reject_with(ThreadError::Closed);
        }
    }

    /// Trace-only depth of the shared buffer. Callers must gate it on the trace level so a
    /// disabled trace never takes this extra lock.
    pub(super) fn pending_len(&self) -> usize {
        self.0.lock().pending.len()
    }

    /// Test-only gate that parks the Owner before it swaps a batch out of the shared buffer.
    #[cfg(test)]
    pub(super) async fn test_before_take(&self) {
        self.0.control.before_take().await;
    }

    /// Test-only gate that parks the Owner right after one command reached `apply_command`.
    #[cfg(test)]
    pub(super) async fn test_after_apply(&self) {
        self.0.control.after_apply().await;
    }

    /// Test-only gate that parks the Owner right after it swapped the shared batch.
    #[cfg(test)]
    pub(super) async fn test_after_swap(&self) {
        self.0.control.after_swap().await;
    }

    /// Test-only observation of the swapped batch shape before any command is applied.
    #[cfg(test)]
    pub(super) fn test_record_swap(&self, len: usize, capacity: usize) {
        self.0.control.record_swap(len, capacity);
    }

    /// Test-only observation of the capacity the local batch keeps after a round.
    #[cfg(test)]
    pub(super) fn test_record_batch_retained(&self, capacity: usize) {
        self.0.control.record_batch_retained(capacity);
    }

    /// Test-only: counts when the Owner loop's local batch is dropped with its future.
    #[cfg(test)]
    pub(super) fn batch_probe(&self) -> BatchDropProbe {
        BatchDropProbe {
            shared: Arc::clone(&self.0),
        }
    }

    /// Test-only: records the moment a marked command reaches `apply_command`.
    #[cfg(test)]
    pub(super) fn test_before_apply(&self, command: &OwnerCommand) {
        self.0.control.note_apply_begin(command);
    }

    /// Test-only Owner loop phase timer start.
    #[cfg(test)]
    pub(super) fn phase_start(&self, phase: OwnerPhase) -> Option<std::time::Instant> {
        self.0.control.phase_start(phase)
    }

    /// Test-only Owner loop phase timer record.
    #[cfg(test)]
    pub(super) fn phase_record(&self, phase: OwnerPhase, started: Option<std::time::Instant>) {
        self.0.control.phase_record(phase, started);
    }
}

impl Drop for CommandInbox {
    /// Closing here covers an aborted or unwound Owner future, including one that was dropped
    /// before its first poll. It never waits for the last strong sender, spawns or awaits.
    fn drop(&mut self) {
        self.close_and_reject();
        #[cfg(test)]
        self.0.exited.cancel();
    }
}

/// Owns one swapped batch for as long as the Owner may still be cancelled.
///
/// A command leaves the guard only when it is handed to `apply_command`, so an aborted, panicking
/// or early-returning Owner future settles every command it never applied instead of dropping it.
/// The rejects run from `Drop`: no queue lock is held, and nothing awaits, locks or spawns. The
/// batch keeps its FIFO order and its capacity, so a normally exhausted round hands the same
/// allocation back to the next round.
pub(super) struct CommandBatchGuard<'a> {
    remaining: std::vec::Drain<'a, OwnerCommand>,
}

impl<'a> CommandBatchGuard<'a> {
    pub(super) fn new(batch: &'a mut Vec<OwnerCommand>) -> Self {
        Self {
            remaining: batch.drain(..),
        }
    }

    pub(super) fn take_next(&mut self) -> Option<OwnerCommand> {
        self.remaining.next()
    }
}

impl Drop for CommandBatchGuard<'_> {
    fn drop(&mut self) {
        for command in self.remaining.by_ref() {
            command.reject_with(ThreadError::Closed);
        }
    }
}

/// Test-only latency histogram with nanosecond resolution: exact 1 ns buckets below 1 µs, then
/// 32 sub-buckets per octave up to about 18 minutes. Its size is fixed, so no report ever keeps
/// the raw sample set of a large round in memory.
#[cfg(test)]
const HIST_NS_EXACT: usize = 1024;
/// log2 of [`HIST_NS_EXACT`], the exponent where the log-linear buckets start.
#[cfg(test)]
const HIST_BASE_BITS: u32 = 10;
#[cfg(test)]
const HIST_SUB_BITS: u32 = 5;
#[cfg(test)]
const HIST_SUB: usize = 32;
#[cfg(test)]
const HIST_OCTAVES: usize = 30;
#[cfg(test)]
const HIST_BUCKETS: usize = HIST_NS_EXACT + HIST_SUB * HIST_OCTAVES;

#[cfg(test)]
#[derive(Debug, Clone)]
pub(super) struct LatencyHistogram {
    counts: Box<[u32]>,
    total: u64,
    sum_ns: u128,
    max_ns: u64,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub(super) struct HistogramSummary {
    pub(super) count: u64,
    pub(super) p50_ns: u64,
    pub(super) p95_ns: u64,
    pub(super) p99_ns: u64,
    pub(super) max_ns: u64,
    pub(super) mean_ns: u64,
}

#[cfg(test)]
impl Default for LatencyHistogram {
    fn default() -> Self {
        Self {
            counts: vec![0_u32; HIST_BUCKETS].into_boxed_slice(),
            total: 0,
            sum_ns: 0,
            max_ns: 0,
        }
    }
}

#[cfg(test)]
fn hist_bucket_index(ns: u64) -> usize {
    if ns < HIST_NS_EXACT as u64 {
        return ns as usize;
    }
    let exponent = 63 - ns.leading_zeros();
    let octave = (exponent - HIST_BASE_BITS) as usize;
    let shift = exponent - HIST_SUB_BITS;
    let sub = ((ns >> shift) & (HIST_SUB as u64 - 1)) as usize;
    (HIST_NS_EXACT + octave * HIST_SUB + sub).min(HIST_BUCKETS - 1)
}

#[cfg(test)]
fn hist_bucket_upper_ns(index: usize) -> u64 {
    if index < HIST_NS_EXACT {
        return index as u64;
    }
    let relative = index - HIST_NS_EXACT;
    let octave = relative / HIST_SUB;
    let sub = relative % HIST_SUB;
    let exponent = HIST_BASE_BITS + octave as u32;
    let width = 1_u64 << (exponent - HIST_SUB_BITS);
    let lower = (1_u64 << exponent) + sub as u64 * width;
    lower.saturating_add(width - 1)
}

#[cfg(test)]
impl LatencyHistogram {
    pub(super) fn record(&mut self, duration: std::time::Duration) {
        let ns = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        self.max_ns = self.max_ns.max(ns);
        self.sum_ns += u128::from(ns);
        self.total += 1;
        let index = hist_bucket_index(ns);
        let count = &mut self.counts[index];
        *count = count.saturating_add(1);
    }

    pub(super) fn record_slice(&mut self, samples: &[std::time::Duration]) {
        for sample in samples {
            self.record(*sample);
        }
    }

    pub(super) fn merge(&mut self, other: &Self) {
        for (target, source) in self.counts.iter_mut().zip(other.counts.iter()) {
            *target = target.saturating_add(*source);
        }
        self.total += other.total;
        self.sum_ns += other.sum_ns;
        self.max_ns = self.max_ns.max(other.max_ns);
    }

    pub(super) fn summary(&self) -> Option<HistogramSummary> {
        if self.total == 0 {
            return None;
        }
        let pick = |percent: u64| -> u64 {
            let rank = (u128::from(self.total) * u128::from(percent)).div_ceil(100) as u64;
            let rank = rank.clamp(1, self.total);
            let mut seen = 0_u64;
            for (index, count) in self.counts.iter().enumerate() {
                if *count > 0 {
                    seen += u64::from(*count);
                    if seen >= rank {
                        return hist_bucket_upper_ns(index).min(self.max_ns);
                    }
                }
            }
            self.max_ns
        };
        Some(HistogramSummary {
            count: self.total,
            p50_ns: pick(50),
            p95_ns: pick(95),
            p99_ns: pick(99),
            max_ns: self.max_ns,
            mean_ns: (self.sum_ns / u128::from(self.total)) as u64,
        })
    }
}

/// Test-only shape of the shared pending `Vec`.
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct QueueBufferStats {
    pub(super) len: usize,
    pub(super) capacity: usize,
}

#[cfg(test)]
impl QueueBufferStats {
    pub(super) fn owner_command_bytes(self) -> usize {
        self.capacity
            .saturating_mul(std::mem::size_of::<OwnerCommand>())
    }
}

/// Test-only counters for the comparison diagnostics. Every field is only written by the
/// diagnostic round (`CommandSender::send_diag` and a queue that marked itself enabled), so the
/// formal timing rounds and the production send path never touch them.
#[cfg(test)]
#[derive(Debug, Default)]
struct QueueDiag {
    notify_count: std::sync::atomic::AtomicUsize,
    swap_count: std::sync::atomic::AtomicUsize,
    max_depth: std::sync::atomic::AtomicUsize,
    lock_wait: Mutex<Vec<std::time::Duration>>,
    growths: Mutex<Vec<(usize, usize)>>,
}

#[cfg(test)]
#[derive(Debug)]
pub(super) struct QueueDiagReport {
    pub(super) notifies: usize,
    pub(super) swaps: usize,
    pub(super) growths: Vec<(usize, usize)>,
    pub(super) lock_waits: Vec<std::time::Duration>,
    pub(super) max_depth: usize,
}

#[cfg(test)]
impl QueueDiag {
    fn reset(&self) {
        use std::sync::atomic::Ordering;
        self.notify_count.store(0, Ordering::Relaxed);
        self.swap_count.store(0, Ordering::Relaxed);
        self.max_depth.store(0, Ordering::Relaxed);
        self.lock_wait
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.growths
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    fn record_lock_wait(&self, duration: std::time::Duration) {
        self.lock_wait
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(duration);
    }

    fn record_growth(&self, before: usize, after: usize) {
        self.growths
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((before, after));
    }

    fn record_depth(&self, depth: usize) {
        use std::sync::atomic::Ordering;
        let mut current = self.max_depth.load(Ordering::Relaxed);
        while depth > current {
            match self.max_depth.compare_exchange_weak(
                current,
                depth,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
    }

    fn record_notify(&self) {
        self.notify_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn record_swap(&self) {
        self.swap_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn report(&self) -> QueueDiagReport {
        QueueDiagReport {
            notifies: self.notify_count.load(std::sync::atomic::Ordering::Relaxed),
            swaps: self.swap_count.load(std::sync::atomic::Ordering::Relaxed),
            growths: self
                .growths
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            lock_waits: self
                .lock_wait
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            max_depth: self.max_depth.load(std::sync::atomic::Ordering::Relaxed),
        }
    }
}

/// Test-only Owner loop phases probed by the real-Owner diagnostics.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnerPhase {
    Swap,
    Apply,
    Reconcile,
    Advance,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
struct PhaseStat {
    count: usize,
    total: std::time::Duration,
    max: std::time::Duration,
}

#[cfg(test)]
impl PhaseStat {
    fn record(&mut self, duration: std::time::Duration) {
        self.count += 1;
        self.total += duration;
        self.max = self.max.max(duration);
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct OwnerPhaseStat {
    pub(super) count: usize,
    pub(super) total: std::time::Duration,
    pub(super) max: std::time::Duration,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct OwnerPhaseStats {
    pub(super) swap: OwnerPhaseStat,
    pub(super) apply: OwnerPhaseStat,
    pub(super) reconcile: OwnerPhaseStat,
    pub(super) advance: OwnerPhaseStat,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct OwnerLoopStats {
    pub(super) swaps: usize,
    pub(super) last_swap_len: usize,
    pub(super) max_swap_len: usize,
    pub(super) last_swapped_capacity: usize,
    pub(super) max_swapped_capacity: usize,
    pub(super) retained_batch_capacity: usize,
    pub(super) batch_drops: usize,
    pub(super) applied: usize,
}

/// Test-only proof that the Owner future's local batch was dropped with the task.
#[cfg(test)]
pub(super) struct BatchDropProbe {
    shared: Arc<Shared>,
}

#[cfg(test)]
impl Drop for BatchDropProbe {
    fn drop(&mut self) {
        self.shared.control.record_batch_drop();
    }
}

/// Test-only control over one instance's real Owner task.
///
/// The abort handle only remembers the task `spawn_owner` already created, so a test can
/// interrupt the real future without changing production spawning. The gates park the Owner at a
/// chosen point of its own loop; none of them holds the queue lock while it waits.
#[cfg(test)]
#[derive(Debug, Default)]
pub(super) struct OwnerTestControl {
    state: Mutex<OwnerTestState>,
    phase_enabled: std::sync::atomic::AtomicBool,
    marker_active: std::sync::atomic::AtomicBool,
    before_take_parked: Notify,
    before_take_release: Notify,
    after_swap_parked: Notify,
    after_swap_release: Notify,
    after_apply_parked: Notify,
    after_apply_release: Notify,
}

#[cfg(test)]
#[derive(Debug, Default)]
struct OwnerTestState {
    owner: Option<tokio::task::AbortHandle>,
    park_before_take: bool,
    park_after_swap: bool,
    /// The applied-command ordinal this instance parks at, counted from the first applied one.
    park_after_apply: Option<usize>,
    applied: usize,
    swaps: usize,
    last_swap_len: usize,
    max_swap_len: usize,
    last_swapped_capacity: usize,
    max_swapped_capacity: usize,
    retained_batch_capacity: usize,
    batch_drops: usize,
    marker_prefix: Option<String>,
    marked_apply_at: Option<std::time::Instant>,
    phase_swap: PhaseStat,
    phase_apply: PhaseStat,
    phase_reconcile: PhaseStat,
    phase_advance: PhaseStat,
}

#[cfg(test)]
impl OwnerTestControl {
    fn lock(&self) -> MutexGuard<'_, OwnerTestState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers how this instance's Owner task may be interrupted.
    pub(super) fn install_owner(&self, owner: tokio::task::AbortHandle) {
        self.lock().owner = Some(owner);
    }

    /// Parks the Owner before its next batch swap.
    pub(super) fn park_before_take(&self) {
        self.lock().park_before_take = true;
    }

    /// Parks the Owner right after it swapped a non-empty batch and before any command applies.
    pub(super) fn park_after_swap(&self) {
        self.lock().park_after_swap = true;
    }

    /// Parks the Owner right after it applied the `applied`-th command of this instance.
    pub(super) fn park_after_apply(&self, applied: usize) {
        let mut state = self.lock();
        state.park_after_apply = Some(applied);
        state.applied = 0;
    }

    pub(super) fn release_before_take(&self) {
        self.before_take_release.notify_one();
    }

    pub(super) fn release_after_swap(&self) {
        self.after_swap_release.notify_one();
    }

    pub(super) fn release_after_apply(&self) {
        self.after_apply_release.notify_one();
    }

    pub(super) async fn wait_after_swap_parked(&self) {
        self.after_swap_parked.notified().await;
    }

    pub(super) async fn wait_after_apply_parked(&self) {
        self.after_apply_parked.notified().await;
    }

    /// Interrupts the real Owner future; the batch guard and the inbox settle what it still owed.
    pub(super) fn abort_owner(&self) {
        let owner = self.lock().owner.clone();
        if let Some(owner) = owner {
            owner.abort();
        }
    }

    /// Records the shape of the batch the Owner just swapped out of the shared buffer.
    pub(super) fn record_swap(&self, len: usize, capacity: usize) {
        let mut state = self.lock();
        state.swaps += 1;
        state.last_swap_len = len;
        state.max_swap_len = state.max_swap_len.max(len);
        state.last_swapped_capacity = capacity;
        state.max_swapped_capacity = state.max_swapped_capacity.max(capacity);
    }

    /// Records the capacity the owner-local batch keeps after its last round.
    pub(super) fn record_batch_retained(&self, capacity: usize) {
        self.lock().retained_batch_capacity = capacity;
    }

    fn record_batch_drop(&self) {
        self.lock().batch_drops += 1;
    }

    /// Marks a user key prefix as the applied-command probe.
    pub(super) fn install_marker_prefix(&self, prefix: &str) {
        let mut state = self.lock();
        state.marker_prefix = Some(prefix.to_owned());
        state.marked_apply_at = None;
        self.marker_active
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) fn marked_apply_at(&self) -> Option<std::time::Instant> {
        self.lock().marked_apply_at
    }

    pub(super) fn loop_stats(&self) -> OwnerLoopStats {
        let state = self.lock();
        OwnerLoopStats {
            swaps: state.swaps,
            last_swap_len: state.last_swap_len,
            max_swap_len: state.max_swap_len,
            last_swapped_capacity: state.last_swapped_capacity,
            max_swapped_capacity: state.max_swapped_capacity,
            retained_batch_capacity: state.retained_batch_capacity,
            batch_drops: state.batch_drops,
            applied: state.applied,
        }
    }

    /// Resets the phase statistics and starts recording the real Owner loop phases.
    pub(super) fn enable_phase_probe(&self) {
        let mut state = self.lock();
        state.phase_swap = PhaseStat::default();
        state.phase_apply = PhaseStat::default();
        state.phase_reconcile = PhaseStat::default();
        state.phase_advance = PhaseStat::default();
        self.phase_enabled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) fn disable_phase_probe(&self) {
        self.phase_enabled
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) fn phase_stats(&self) -> OwnerPhaseStats {
        let state = self.lock();
        let convert = |stat: PhaseStat| OwnerPhaseStat {
            count: stat.count,
            total: stat.total,
            max: stat.max,
        };
        OwnerPhaseStats {
            swap: convert(state.phase_swap),
            apply: convert(state.phase_apply),
            reconcile: convert(state.phase_reconcile),
            advance: convert(state.phase_advance),
        }
    }

    fn phase_start(&self, phase: OwnerPhase) -> Option<std::time::Instant> {
        if !self
            .phase_enabled
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return None;
        }
        let _ = phase;
        Some(std::time::Instant::now())
    }

    fn phase_record(&self, phase: OwnerPhase, started: Option<std::time::Instant>) {
        if let Some(started) = started {
            let duration = started.elapsed();
            let mut state = self.lock();
            match phase {
                OwnerPhase::Swap => state.phase_swap.record(duration),
                OwnerPhase::Apply => state.phase_apply.record(duration),
                OwnerPhase::Reconcile => state.phase_reconcile.record(duration),
                OwnerPhase::Advance => state.phase_advance.record(duration),
            }
        }
    }

    fn note_apply_begin(&self, command: &OwnerCommand) {
        if !self
            .marker_active
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        let mut state = self.lock();
        let target_prefix = state.marker_prefix.clone();
        let matched = match command {
            OwnerCommand::User(command) => match &**command {
                UserCommand::BindWakeKey(key, _) => target_prefix
                    .as_deref()
                    .is_some_and(|prefix| key.starts_with(prefix)),
                _ => false,
            },
            OwnerCommand::Runtime(_) => false,
        };
        if matched && state.marked_apply_at.is_none() {
            state.marked_apply_at = Some(std::time::Instant::now());
        }
    }

    /// Owner side: parks before the shared buffer is swapped into the local batch.
    pub(super) async fn before_take(&self) {
        let parked = std::mem::take(&mut self.lock().park_before_take);
        if parked {
            self.before_take_parked.notify_one();
            self.before_take_release.notified().await;
        }
    }

    /// Owner side: parks right after a non-empty swap and before the first command applies.
    pub(super) async fn after_swap(&self) {
        let parked = std::mem::take(&mut self.lock().park_after_swap);
        if parked {
            self.after_swap_parked.notify_one();
            self.after_swap_release.notified().await;
        }
    }

    /// Owner side: parks right after one command reached `apply_command`.
    pub(super) async fn after_apply(&self) {
        let parked = {
            let mut state = self.lock();
            state.applied += 1;
            if state.park_after_apply == Some(state.applied) {
                state.park_after_apply = None;
                true
            } else {
                false
            }
        };
        if parked {
            self.after_apply_parked.notify_one();
            self.after_apply_release.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use std::collections::BTreeSet;

    /// Which inner protocol a queued command belongs to.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Source {
        User,
        Runtime,
    }

    /// One lightweight command's receipt. The two inner protocols carry different reply types, so
    /// they share one enum instead of a second queue shape.
    enum Receipt {
        User(oneshot::Receiver<Result<crate::thread::external::EventOriginal, ThreadError>>),
        Runtime(oneshot::Receiver<Result<(), ThreadError>>),
    }

    impl Receipt {
        /// The settled error, or `None` while the Owner has not answered yet.
        ///
        /// A disconnected oneshot is what a host maps to `Closed`, so it reads as `Closed` here.
        fn settled(&mut self) -> Option<ThreadError> {
            // `try_recv` instead of polling: every poll of a `oneshot` spends the task's coop
            // budget, so reading a thousand receipts would look pending past the first 128.
            match self {
                Self::User(receipt) => match receipt.try_recv() {
                    Err(oneshot::error::TryRecvError::Empty) => None,
                    Ok(Ok(_)) => panic!("a rejected command must not be accepted"),
                    Ok(Err(error)) => Some(error),
                    Err(oneshot::error::TryRecvError::Closed) => Some(ThreadError::Closed),
                },
                Self::Runtime(receipt) => match receipt.try_recv() {
                    Err(oneshot::error::TryRecvError::Empty) => None,
                    Ok(Ok(())) => panic!("a rejected command must not be accepted"),
                    Ok(Err(error)) => Some(error),
                    Err(oneshot::error::TryRecvError::Closed) => Some(ThreadError::Closed),
                },
            }
        }

        fn is_pending(&mut self) -> bool {
            self.settled().is_none()
        }
    }

    fn user(id: u64) -> (OwnerCommand, Receipt) {
        let (reply, receipt) = oneshot::channel();
        (
            UserCommand::ExternalEventOriginal(id, reply).into(),
            Receipt::User(receipt),
        )
    }

    fn runtime(id: u64) -> (OwnerCommand, Receipt) {
        let (reply, receipt) = oneshot::channel();
        (
            LoopEvent::ResumeStorage {
                generation: id,
                reply,
            }
            .into(),
            Receipt::Runtime(receipt),
        )
    }

    fn marker(command: &OwnerCommand) -> (Source, u64) {
        match command {
            OwnerCommand::User(command) => match &**command {
                UserCommand::ExternalEventOriginal(id, _) => (Source::User, *id),
                other => panic!("unexpected user command: {other:?}"),
            },
            OwnerCommand::Runtime(event) => match &**event {
                LoopEvent::ResumeStorage { generation, .. } => (Source::Runtime, *generation),
                other => panic!("unexpected runtime event: {other:?}"),
            },
        }
    }

    #[test]
    fn a_paused_consumer_accepts_every_send_and_keeps_every_receipt_pending() {
        for count in [0_usize, 1, 50, 1000, 10_000] {
            let (sender, mut inbox) = new();
            let mut receipts = Vec::with_capacity(count);
            let mut expected = Vec::with_capacity(count);
            for index in 0..count {
                let id = index as u64;
                // Runtime → User → Runtime keeps both inner protocols in one FIFO.
                let (command, receipt) = if index.is_multiple_of(2) {
                    runtime(id)
                } else {
                    user(id)
                };
                expected.push(marker(&command));
                sender
                    .send(command)
                    .expect("a paused consumer still accepts every send");
                receipts.push(receipt);
            }
            assert_eq!(inbox.pending_len(), count);
            for receipt in &mut receipts {
                assert!(
                    receipt.is_pending(),
                    "enqueue is not acceptance: no receipt may be ready while the Owner is paused"
                );
            }

            let mut batch = Vec::new();
            inbox.take_all(&mut batch);
            assert_eq!(batch.len(), count);
            assert_eq!(
                batch.iter().map(marker).collect::<Vec<_>>(),
                expected,
                "the push order inside the lock is the FIFO order"
            );
            assert_eq!(inbox.pending_len(), 0);
            for receipt in &mut receipts {
                assert!(receipt.is_pending(), "taking a batch is not acceptance");
            }

            for command in batch {
                command.reject_with(ThreadError::Closed);
            }
            for receipt in &mut receipts {
                assert!(matches!(receipt.settled(), Some(ThreadError::Closed)));
            }
        }
    }

    #[test]
    fn runtime_user_runtime_order_survives_the_swap() {
        let (sender, mut inbox) = new();
        let mut expected = Vec::new();
        let mut receipts = Vec::new();
        for (source, id) in [
            (Source::Runtime, 1_u64),
            (Source::User, 2),
            (Source::Runtime, 3),
        ] {
            let (command, receipt) = match source {
                Source::Runtime => runtime(id),
                Source::User => user(id),
            };
            expected.push((source, id));
            sender.send(command).unwrap();
            receipts.push(receipt);
        }

        let mut batch = Vec::new();
        inbox.take_all(&mut batch);
        assert_eq!(batch.iter().map(marker).collect::<Vec<_>>(), expected);
        for command in batch {
            command.reject_with(ThreadError::Closed);
        }
        for receipt in &mut receipts {
            assert!(matches!(receipt.settled(), Some(ThreadError::Closed)));
        }
    }

    #[tokio::test]
    async fn a_group_appended_after_the_swap_only_belongs_to_the_next_advance() {
        let (sender, mut inbox) = new();
        let mut receipts = Vec::new();
        for id in 0..3_u64 {
            let (command, receipt) = runtime(id);
            sender.send(command).unwrap();
            receipts.push(receipt);
        }

        // The barrier keeps the second group strictly after the consumer's swap.
        let (swapped, swapped_receipt) = oneshot::channel::<()>();
        let (appended, appended_receipt) = oneshot::channel::<()>();
        let producer = tokio::spawn({
            let sender = sender.clone();
            async move {
                swapped_receipt.await.unwrap();
                for id in 100..103_u64 {
                    let (command, _receipt) = user(id);
                    sender.send(command).unwrap();
                }
                appended.send(()).unwrap();
            }
        });

        let mut batch = Vec::new();
        inbox.take_all(&mut batch);
        swapped.send(()).unwrap();
        appended_receipt.await.unwrap();
        producer.await.unwrap();

        assert_eq!(inbox.pending_len(), 3);
        assert_eq!(
            batch.iter().map(marker).collect::<Vec<_>>(),
            [
                (Source::Runtime, 0),
                (Source::Runtime, 1),
                (Source::Runtime, 2)
            ],
            "the first batch may only hold what was written before the swap"
        );

        // Only an advance may take the second group.
        let mut next = Vec::new();
        inbox.take_all(&mut next);
        assert_eq!(
            next.iter().map(marker).collect::<Vec<_>>(),
            [
                (Source::User, 100),
                (Source::User, 101),
                (Source::User, 102)
            ]
        );
        assert_eq!(inbox.pending_len(), 0);

        for command in batch.into_iter().chain(next) {
            command.reject_with(ThreadError::Closed);
        }
        for receipt in &mut receipts {
            assert!(matches!(receipt.settled(), Some(ThreadError::Closed)));
        }
    }

    #[test]
    fn two_non_empty_rounds_reuse_both_buffers_and_an_empty_round_does_not_swap() {
        let (sender, mut inbox) = new();
        // A distinctive capacity makes the buffer hand-over observable.
        let mut batch: Vec<OwnerCommand> = Vec::with_capacity(1024);
        assert!(batch.capacity() >= 1024);

        let (first, _first_receipt) = runtime(1);
        sender.send(first).unwrap();
        let shared_before = inbox.0.lock().pending.capacity();
        assert!(
            shared_before < 1024,
            "one push must not reach the batch's own capacity"
        );
        inbox.take_all(&mut batch);
        assert_eq!(batch.len(), 1);
        // The swap handed the batch's buffer to the shared side and vice versa.
        assert!(batch.capacity() < 1024);
        assert!(inbox.0.lock().pending.capacity() >= 1024);

        batch.clear();
        let (second, _second_receipt) = runtime(2);
        sender.send(second).unwrap();
        inbox.take_all(&mut batch);
        assert_eq!(batch.len(), 1);
        // The retained buffer came back, so a busy queue keeps both capacities.
        assert!(batch.capacity() >= 1024);

        // An empty round must not swap: both buffers keep their identity.
        batch.clear();
        let batch_capacity = batch.capacity();
        let shared_capacity = inbox.0.lock().pending.capacity();
        inbox.take_all(&mut batch);
        assert!(batch.is_empty());
        assert_eq!(batch.capacity(), batch_capacity);
        assert_eq!(inbox.0.lock().pending.capacity(), shared_capacity);
        assert!(inbox.0.lock().pending.is_empty());
    }

    #[test]
    fn concurrent_producers_keep_their_own_order_and_lose_nothing() {
        const PRODUCERS: u64 = 8;
        const PER_PRODUCER: u64 = 500;
        let (sender, mut inbox) = new();
        std::thread::scope(|scope| {
            for producer in 0..PRODUCERS {
                let sender = sender.clone();
                scope.spawn(move || {
                    for sequence in 0..PER_PRODUCER {
                        let id = producer * PER_PRODUCER + sequence;
                        let (command, _receipt) = if producer.is_multiple_of(2) {
                            runtime(id)
                        } else {
                            user(id)
                        };
                        sender.send(command).expect("the inbox stays open");
                    }
                });
            }
        });

        let mut batch = Vec::new();
        inbox.take_all(&mut batch);
        assert_eq!(batch.len(), (PRODUCERS * PER_PRODUCER) as usize);

        let markers = batch.iter().map(marker).collect::<Vec<_>>();
        let mut seen = BTreeSet::new();
        for (source, id) in &markers {
            assert!(seen.insert(*id), "command {id} was queued twice");
            assert_eq!(
                *source,
                if (id / PER_PRODUCER).is_multiple_of(2) {
                    Source::Runtime
                } else {
                    Source::User
                },
                "a producer must keep its own protocol"
            );
        }
        assert_eq!(seen.len(), (PRODUCERS * PER_PRODUCER) as usize);

        // No cross-source order is assumed: only each producer's own push order is asserted.
        for producer in 0..PRODUCERS {
            let ids = markers
                .iter()
                .filter(|(_, id)| id / PER_PRODUCER == producer)
                .map(|(_, id)| *id)
                .collect::<Vec<_>>();
            assert_eq!(ids.len(), PER_PRODUCER as usize);
            assert!(
                ids.windows(2).all(|pair| pair[0] < pair[1]),
                "producer {producer} lost its own push order"
            );
        }

        for command in batch {
            command.reject_with(ThreadError::Closed);
        }
    }

    #[tokio::test]
    async fn a_send_before_the_wait_resolves_without_a_notification_round_trip() {
        let (sender, inbox) = new();
        let (command, _receipt) = runtime(1);
        sender.send(command).unwrap();
        // The real state is read first, so no notification is needed at all.
        let mut wait = Box::pin(inbox.wait_ready());
        assert!(futures::poll!(&mut wait).is_ready());
    }

    #[tokio::test]
    async fn a_notification_that_lands_before_the_waiter_registers_is_kept_as_a_permit() {
        let (sender, inbox) = new();
        // Exactly what a send in the check-to-register window does when no waiter exists yet.
        inbox.0.ready.notify_one();
        // The permit survives until the waiter that registers afterwards.
        assert!(inbox.0.ready.notified().now_or_never().is_some());
        assert!(inbox.0.lock().pending.is_empty());

        let (command, _receipt) = user(1);
        sender.send(command).unwrap();
        let mut wait = Box::pin(inbox.wait_ready());
        assert!(futures::poll!(&mut wait).is_ready());
    }

    #[tokio::test]
    async fn a_send_while_the_consumer_is_already_waiting_wakes_it() {
        let (sender, inbox) = new();
        let mut wait = Box::pin(inbox.wait_ready());
        assert!(futures::poll!(&mut wait).is_pending());

        let (command, _receipt) = user(1);
        sender.send(command).unwrap();
        assert!(futures::poll!(&mut wait).is_ready());
    }

    #[tokio::test]
    async fn a_command_taken_before_its_notification_leaves_no_busy_wait() {
        let (sender, mut inbox) = new();
        let (command, mut receipt) = runtime(1);
        sender.send(command).unwrap();

        // The consumer already took the command, so the producer's notification is stale.
        let mut batch = Vec::new();
        inbox.take_all(&mut batch);
        assert_eq!(batch.len(), 1);
        assert!(receipt.is_pending(), "taking a batch is not acceptance");
        inbox.0.ready.notify_one();

        let mut wait = Box::pin(inbox.wait_ready());
        assert!(
            futures::poll!(&mut wait).is_pending(),
            "a notification for an already-taken command must not turn into a busy loop"
        );
        assert_eq!(inbox.pending_len(), 0);
    }

    #[tokio::test]
    async fn a_stale_permit_keeps_wait_ready_pending_until_a_new_write() {
        let (sender, inbox) = new();
        // A permit left behind by an earlier notification costs one extra check and nothing more.
        inbox.0.ready.notify_one();
        let mut wait = Box::pin(inbox.wait_ready());
        assert!(
            futures::poll!(&mut wait).is_pending(),
            "an absorbed permit must not make wait_ready spin"
        );

        let (command, _receipt) = runtime(1);
        sender.send(command).unwrap();
        assert!(
            futures::poll!(&mut wait).is_ready(),
            "a new write must still wake the waiter"
        );
    }

    #[tokio::test]
    async fn another_select_branch_winning_moves_nothing_out_of_the_buffer() {
        let (sender, mut inbox) = new();
        let (command, mut receipt) = user(1);
        sender.send(command).unwrap();

        let mut wait = Box::pin(inbox.wait_ready());
        let winner = tokio::select! {
            biased;
            value = std::future::ready(7_u8) => value,
            () = &mut wait => panic!("the biased branch must win"),
        };
        assert_eq!(winner, 7);
        // Losing the race moves nothing out: the command is still the next batch's.
        assert_eq!(inbox.pending_len(), 1);
        assert!(receipt.is_pending());
        drop(wait);

        let mut batch = Vec::new();
        inbox.take_all(&mut batch);
        assert_eq!(
            batch.iter().map(marker).collect::<Vec<_>>(),
            [(Source::User, 1)]
        );
    }

    #[test]
    fn a_write_right_after_the_swap_belongs_to_the_next_batch() {
        let (sender, mut inbox) = new();
        let (first, _first_receipt) = runtime(1);
        sender.send(first).unwrap();

        let mut batch = Vec::new();
        inbox.take_all(&mut batch);

        let (second, _second_receipt) = user(2);
        sender.send(second).unwrap();
        assert_eq!(inbox.pending_len(), 1);
        assert_eq!(
            batch.iter().map(marker).collect::<Vec<_>>(),
            [(Source::Runtime, 1)],
            "the swapped batch is a boundary: later writes must not join it"
        );

        let mut next = Vec::new();
        inbox.take_all(&mut next);
        assert_eq!(
            next.iter().map(marker).collect::<Vec<_>>(),
            [(Source::User, 2)]
        );
        assert_eq!(inbox.pending_len(), 0);
    }

    #[tokio::test]
    async fn a_burst_while_the_consumer_is_paused_needs_one_wake_to_drain_everything() {
        const BURST: u64 = 1000;
        let (sender, mut inbox) = new();
        let mut wait = Box::pin(inbox.wait_ready());
        assert!(futures::poll!(&mut wait).is_pending());

        let mut receipts = Vec::with_capacity(BURST as usize);
        for id in 0..BURST {
            let (command, receipt) = if id.is_multiple_of(2) {
                runtime(id)
            } else {
                user(id)
            };
            sender.send(command).unwrap();
            receipts.push(receipt);
        }

        // Only the empty-to-non-empty transition notifies, so one wake drains the whole burst.
        assert!(futures::poll!(&mut wait).is_ready());
        drop(wait);
        let mut batch = Vec::new();
        inbox.take_all(&mut batch);
        assert_eq!(batch.len(), BURST as usize);

        // Draining the burst leaves nothing behind, so the consumer parks again.
        let mut again = Box::pin(inbox.wait_ready());
        assert!(futures::poll!(&mut again).is_pending());
        drop(again);

        for command in batch {
            command.reject_with(ThreadError::Closed);
        }
        for receipt in &mut receipts {
            assert!(matches!(receipt.settled(), Some(ThreadError::Closed)));
        }
    }

    #[test]
    fn a_send_before_the_close_is_rejected_and_a_send_after_it_comes_back_unchanged() {
        let (sender, mut inbox) = new();
        let (before, mut before_receipt) = runtime(1);
        sender.send(before).unwrap();
        let (after, mut after_receipt) = user(2);

        inbox.close_and_reject();
        assert!(matches!(
            before_receipt.settled(),
            Some(ThreadError::Closed)
        ));

        // Closing again is a no-op and never settles a command twice.
        inbox.close_and_reject();
        assert_eq!(inbox.pending_len(), 0);

        // A send after the close comes back unchanged; the sender keeps its own cleanup duty.
        let returned = sender.send(after).unwrap_err();
        assert_eq!(marker(&returned), (Source::User, 2));
        assert!(
            after_receipt.is_pending(),
            "a returned command must not be settled by the queue"
        );
        drop(returned);
        assert!(matches!(after_receipt.settled(), Some(ThreadError::Closed)));
    }

    type SettlementRecord = (Option<OwnerCommand>, Receipt);
    type SettlementRecords = Arc<Mutex<Vec<SettlementRecord>>>;

    #[test]
    fn concurrent_sends_and_a_close_account_for_every_command_exactly_once() {
        const PRODUCERS: usize = 4;
        const PER_PRODUCER: usize = 500;
        let (sender, mut inbox) = new();
        let records: SettlementRecords = Arc::new(Mutex::new(Vec::new()));
        std::thread::scope(|scope| {
            for producer in 0..PRODUCERS {
                let sender = sender.clone();
                let records = Arc::clone(&records);
                scope.spawn(move || {
                    for sequence in 0..PER_PRODUCER {
                        let id = (producer * PER_PRODUCER + sequence) as u64;
                        let (command, receipt) = if producer.is_multiple_of(2) {
                            runtime(id)
                        } else {
                            user(id)
                        };
                        let returned = sender.send(command).err();
                        records
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((returned, receipt));
                    }
                });
            }
            // Close while the producers are still running: the lock decides who wins.
            inbox.close_and_reject();
        });

        let mut records = records.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(records.len(), PRODUCERS * PER_PRODUCER);
        let mut accepted = 0_usize;
        let mut returned = 0_usize;
        for (command, receipt) in records.iter_mut() {
            match command {
                None => {
                    assert!(
                        matches!(receipt.settled(), Some(ThreadError::Closed)),
                        "a command enqueued before the close must be rejected by the queue"
                    );
                    accepted += 1;
                }
                Some(_) => {
                    assert!(
                        receipt.is_pending(),
                        "a returned command keeps its own cleanup duty"
                    );
                    returned += 1;
                }
            }
        }
        assert_eq!(accepted + returned, PRODUCERS * PER_PRODUCER);
    }

    #[test]
    fn a_weak_sender_upgrades_while_a_strong_one_lives_but_the_send_comes_back() {
        let (sender, mut inbox) = new();
        let weak = sender.downgrade();
        inbox.close_and_reject();

        // A successful upgrade only proves the allocation is alive; closure is decided by `send`.
        let upgraded = weak
            .upgrade()
            .expect("a strong sender keeps the allocation alive");
        assert!(upgraded.same_queue(&sender));

        let (command, mut receipt) = user(7);
        let returned = upgraded.send(command).unwrap_err();
        assert_eq!(marker(&returned), (Source::User, 7));
        assert!(receipt.is_pending());
        drop(returned);
        assert!(matches!(receipt.settled(), Some(ThreadError::Closed)));
    }

    #[test]
    fn a_weak_sender_stops_upgrading_once_every_strong_reference_is_released() {
        let (sender, inbox) = new();
        let weak = sender.downgrade();
        drop(sender);
        // The inbox itself is still a strong reference.
        assert!(weak.upgrade().is_some());
        drop(inbox);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn dropping_an_inbox_that_was_never_polled_still_rejects_the_shared_pending_commands() {
        let (sender, inbox) = new();
        let (command, mut receipt) = runtime(1);
        sender.send(command).unwrap();

        // The Owner future was dropped before its first poll: only the inbox Drop can settle this.
        drop(inbox);
        assert!(matches!(receipt.settled(), Some(ThreadError::Closed)));

        let (later, mut later_receipt) = user(2);
        // The caller keeps the returned command, so its receipt stays unanswered until the
        // caller settles its own copy instead of the queue doing it behind its back.
        let returned = sender.send(later).unwrap_err();
        assert_eq!(marker(&returned), (Source::User, 2));
        assert!(later_receipt.is_pending());
        drop(returned);
        assert!(matches!(later_receipt.settled(), Some(ThreadError::Closed)));
    }

    #[test]
    fn dropping_a_local_batch_disconnects_its_receipts_while_the_shared_rest_is_rejected() {
        let (sender, mut inbox) = new();
        let (first, mut first_receipt) = runtime(1);
        sender.send(first).unwrap();

        let mut batch = Vec::new();
        inbox.take_all(&mut batch);
        let (second, mut second_receipt) = user(2);
        sender.send(second).unwrap();

        // An aborted Owner drops its local batch and then its inbox.
        drop(batch);
        assert!(
            matches!(first_receipt.settled(), Some(ThreadError::Closed)),
            "a disconnected oneshot must read as Closed"
        );
        drop(inbox);
        assert!(matches!(
            second_receipt.settled(),
            Some(ThreadError::Closed)
        ));
    }

    #[test]
    fn close_and_reject_keeps_each_protocol_specific_error_mapping() {
        let (sender, mut inbox) = new();
        let (auxiliary_reply, auxiliary_receipt) = oneshot::channel();
        sender
            .send(
                LoopEvent::OpenAuxiliaryModel {
                    caller: None,
                    turn_id: None,
                    reply: auxiliary_reply,
                }
                .into(),
            )
            .unwrap();
        let (storage_reply, storage_receipt) = oneshot::channel();
        sender
            .send(LoopEvent::RetryOutputStorage(storage_reply).into())
            .unwrap();
        // A notification without a receipt must not be mistaken for a command with one.
        sender
            .send(LoopEvent::RuntimeAuthorizationChanged.into())
            .unwrap();

        inbox.close_and_reject();

        assert!(matches!(
            auxiliary_receipt.now_or_never(),
            Some(Ok(Err(crate::model::ModelMemberError::Closed)))
        ));
        assert!(matches!(
            storage_receipt.now_or_never(),
            Some(Ok(crate::thread::cold::OutputRetryReply::Finished(Err(
                ThreadError::Closed
            ))))
        ));
    }

    // -----------------------------------------------------------------------
    // Ignored performance report: the production shared double buffer against
    // tokio's unbounded mpsc, under the same producers, the same commands, the
    // same processing function and the same cooperative yield condition.
    //
    // Run with:
    // cargo test --locked --release -p any-agent --lib queue_compare_report -- --ignored --nocapture --test-threads=1
    //
    // Both groups in one process, which is the only mode that can emit the per-combination
    // `queue_compare_verdict` PASS/FAIL line. Separate processes stay the right carrier for
    // RSS/VmHWM comparison:
    // QUEUE_COMPARE_GROUPS=control_mpsc|experiment_queue
    // QUEUE_COMPARE_PHASES=cold_start|repeated_steady
    // QUEUE_COMPARE_MODES=prefill|parallel|idle_wake
    // QUEUE_COMPARE_SCOPES=queue_only|execute
    // QUEUE_COMPARE_PRODUCERS=1,8,64
    // QUEUE_COMPARE_TOTALS=1,50,1000,10000
    // Every variable accepts a comma-separated subset; unset runs the whole matrix.
    // -----------------------------------------------------------------------

    use std::sync::Barrier;
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;

    const REPORT_PRODUCERS: [usize; 3] = [1, 8, 64];
    const REPORT_TOTALS: [usize; 4] = [1, 50, 1000, 10_000];
    const REPORT_WARMUP: usize = 10;
    const REPORT_REPEATS: usize = 100;
    const REPORT_WORKERS: usize = 2;
    /// Printed raw diagnostic samples are capped; the measured round itself is never capped.
    const REPORT_RAW_LIMIT: usize = 128;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ReportGroup {
        Control,
        Experiment,
    }

    impl ReportGroup {
        const ALL: [Self; 2] = [Self::Control, Self::Experiment];

        fn name(self) -> &'static str {
            match self {
                Self::Control => "control_mpsc",
                Self::Experiment => "experiment_queue",
            }
        }

        fn slot(self) -> usize {
            match self {
                Self::Control => 0,
                Self::Experiment => 1,
            }
        }

        fn parse(value: &str) -> Option<Self> {
            match value {
                "control_mpsc" => Some(Self::Control),
                "experiment_queue" => Some(Self::Experiment),
                _ => None,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ReportMode {
        Prefill,
        Parallel,
        IdleWake,
    }

    impl ReportMode {
        const ALL: [Self; 3] = [Self::Prefill, Self::Parallel, Self::IdleWake];

        fn name(self) -> &'static str {
            match self {
                Self::Prefill => "prefill",
                Self::Parallel => "parallel",
                Self::IdleWake => "idle_wake",
            }
        }

        fn parse(value: &str) -> Option<Self> {
            match value {
                "prefill" => Some(Self::Prefill),
                "parallel" => Some(Self::Parallel),
                "idle_wake" => Some(Self::IdleWake),
                _ => None,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ReportScope {
        QueueOnly,
        Execute,
    }

    impl ReportScope {
        const ALL: [Self; 2] = [Self::QueueOnly, Self::Execute];

        fn name(self) -> &'static str {
            match self {
                Self::QueueOnly => "queue_only",
                Self::Execute => "execute",
            }
        }

        fn parse(value: &str) -> Option<Self> {
            match value {
                "queue_only" => Some(Self::QueueOnly),
                "execute" => Some(Self::Execute),
                _ => None,
            }
        }
    }

    /// Which queue state a measured round starts from. Both groups are measured in both phases:
    /// `cold_start` opens a brand new empty queue (and a brand new mpsc channel) for every round,
    /// while `repeated_steady` keeps one queue instance alive across the warmup and measured
    /// rounds, so the two `Vec` capacities of the shared double buffer and the mpsc block list
    /// reach their long-running shape before the timed repeats begin.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ReportPhase {
        ColdStart,
        RepeatedSteady,
    }

    impl ReportPhase {
        const ALL: [Self; 2] = [Self::ColdStart, Self::RepeatedSteady];

        fn name(self) -> &'static str {
            match self {
                Self::ColdStart => "cold_start",
                Self::RepeatedSteady => "repeated_steady",
            }
        }

        fn parse(value: &str) -> Option<Self> {
            match value {
                "cold_start" => Some(Self::ColdStart),
                "repeated_steady" => Some(Self::RepeatedSteady),
                _ => None,
            }
        }
    }

    fn env_csv(name: &str) -> Option<Vec<String>> {
        let raw = std::env::var(name).ok()?;
        let values = raw
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if values.is_empty() {
            None
        } else {
            Some(values)
        }
    }

    fn select_enum_list<T: Copy>(
        name: &str,
        all: &[T],
        label: impl Fn(T) -> &'static str,
        parse: impl Fn(&str) -> Option<T>,
    ) -> Vec<T> {
        let Some(values) = env_csv(name) else {
            return all.to_vec();
        };
        values
            .into_iter()
            .map(|value| {
                parse(&value).unwrap_or_else(|| {
                    let allowed = all
                        .iter()
                        .map(|item| label(*item))
                        .collect::<Vec<_>>()
                        .join(",");
                    panic!("invalid {name} value {value:?}; expected one of {allowed}")
                })
            })
            .collect()
    }

    fn env_usize_list(name: &str) -> Option<Vec<usize>> {
        env_csv(name).map(|values| {
            values
                .into_iter()
                .map(|value| {
                    value
                        .parse::<usize>()
                        .unwrap_or_else(|_| panic!("invalid {name} value {value:?}"))
                })
                .collect()
        })
    }

    type ReportReceipt = oneshot::Receiver<Result<(), ThreadError>>;
    type ProducerOutput = (Vec<Duration>, Vec<ReportReceipt>);

    /// One lightweight command of the report. Both inner protocols carry one `()` answer, so a
    /// command costs one boxed payload and one oneshot, exactly like a real host command.
    fn report_command(sequence: u64) -> (OwnerCommand, ReportReceipt) {
        let (reply, receipt) = oneshot::channel();
        let command: OwnerCommand = if sequence.is_multiple_of(2) {
            UserCommand::BindWakeKey(format!("q-{sequence}"), reply).into()
        } else {
            LoopEvent::ResumeStorage {
                generation: sequence,
                reply,
            }
            .into()
        };
        (command, receipt)
    }

    /// The extra marked command of an execute round: always the host-protocol user command.
    fn report_user_command(sequence: u64) -> (OwnerCommand, ReportReceipt) {
        let (reply, receipt) = oneshot::channel();
        (
            UserCommand::BindWakeKey(format!("q-{sequence}"), reply).into(),
            receipt,
        )
    }

    /// Reads the sequence a report command carries without consuming it.
    fn report_id(command: &OwnerCommand) -> u64 {
        match command {
            OwnerCommand::User(command) => match &**command {
                UserCommand::BindWakeKey(key, _) => key
                    .strip_prefix("q-")
                    .and_then(|value| value.parse::<u64>().ok())
                    .expect("a report key carries its own sequence"),
                other => panic!("unexpected user command: {other:?}"),
            },
            OwnerCommand::Runtime(event) => match &**event {
                LoopEvent::ResumeStorage { generation, .. } => *generation,
                other => panic!("unexpected runtime event: {other:?}"),
            },
        }
    }

    /// The single processing function both groups run for every command they take. It answers the
    /// receipt and reports the sequence the command carries.
    fn report_process(command: OwnerCommand) -> u64 {
        match command {
            OwnerCommand::User(command) => match *command {
                UserCommand::BindWakeKey(key, reply) => {
                    let _ = reply.send(Ok(()));
                    key.strip_prefix("q-")
                        .and_then(|value| value.parse::<u64>().ok())
                        .expect("a report key carries its own sequence")
                }
                other => panic!("unexpected user command: {other:?}"),
            },
            OwnerCommand::Runtime(event) => match *event {
                LoopEvent::ResumeStorage { generation, reply } => {
                    let _ = reply.send(Ok(()));
                    generation
                }
                other => panic!("unexpected runtime event: {other:?}"),
            },
        }
    }

    #[derive(Clone)]
    enum ReportSender {
        Queue(CommandSender),
        /// Test-only: the experiment group's diagnostic round, which records lock wait, growth,
        /// depth and notifications through the diagnostic send path.
        QueueDiag(CommandSender),
        Mpsc(mpsc::UnboundedSender<OwnerCommand>),
    }

    impl ReportSender {
        fn send(&self, command: OwnerCommand) -> Result<(), OwnerCommand> {
            match self {
                Self::Queue(sender) => sender.send(command),
                Self::QueueDiag(sender) => sender.send_diag(command),
                Self::Mpsc(sender) => sender.send(command).map_err(|error| error.0),
            }
        }
    }

    /// Producers are created and parked on `ready` before timing starts, so 64 OS thread
    /// startups never enter the first-wakeup or send latency; `start` releases all of them at T0.
    struct ProducerRig {
        ready: Arc<Barrier>,
        start: Arc<Barrier>,
        handles: Vec<JoinHandle<ProducerOutput>>,
    }

    fn spawn_producer_rig(
        sender: &ReportSender,
        producers: usize,
        total: usize,
        keep_receipts: bool,
    ) -> ProducerRig {
        let ready = Arc::new(Barrier::new(producers + 1));
        let start = Arc::new(Barrier::new(producers + 1));
        let handles = (0..producers)
            .map(|producer| {
                let sender = sender.clone();
                let ready = Arc::clone(&ready);
                let start = Arc::clone(&start);
                std::thread::spawn(move || {
                    ready.wait();
                    start.wait();
                    let mut sends = Vec::new();
                    let mut receipts = Vec::new();
                    let mut sequence = producer;
                    while sequence < total {
                        let (command, receipt) = report_command(sequence as u64);
                        let at = Instant::now();
                        let outcome = sender.send(command);
                        sends.push(at.elapsed());
                        outcome.expect("the report queue stays open for the whole round");
                        if keep_receipts {
                            receipts.push(receipt);
                        } else {
                            drop(receipt);
                        }
                        sequence += producers;
                    }
                    (sends, receipts)
                })
            })
            .collect();
        ProducerRig {
            ready,
            start,
            handles,
        }
    }

    fn join_producer_rig(rig: ProducerRig) -> (Vec<Duration>, Vec<ReportReceipt>) {
        let mut sends = Vec::new();
        let mut receipts = Vec::new();
        for handle in rig.handles {
            let (mut producer_sends, mut producer_receipts) =
                handle.join().expect("a report producer never panics");
            sends.append(&mut producer_sends);
            receipts.append(&mut producer_receipts);
        }
        (sends, receipts)
    }

    fn settle_receipts(receipts: &mut [ReportReceipt]) {
        for receipt in receipts.iter_mut() {
            // `try_recv` for the same reason as `Receipt::settled`: polling spends coop budget.
            match receipt.try_recv() {
                Ok(Ok(())) => {}
                other => panic!("every processed command must be answered once: {other:?}"),
            }
        }
    }

    struct MarkedState {
        id: u64,
        tq: Instant,
        ts: Instant,
        ta: Option<Instant>,
        t1: Option<Instant>,
        receipt: ReportReceipt,
        settled: bool,
    }

    #[derive(Debug, Clone, Copy)]
    struct MarkedTimes {
        tq_offset: Duration,
        ts_offset: Duration,
        ta_offset: Duration,
        t1_offset: Duration,
    }

    impl MarkedTimes {
        /// `Tq` is taken immediately before `send`, `Ts` immediately after it returns.
        fn send_latency(self) -> Duration {
            self.ts_offset.saturating_sub(self.tq_offset)
        }

        /// `Ta` is when the consumer starts `report_process` for the marked command. `Ts` may be
        /// later than `Ta`, so this is never asserted against the send latency.
        fn enqueue_to_apply(self) -> Duration {
            self.ta_offset.saturating_sub(self.tq_offset)
        }

        fn apply_to_reply(self) -> Duration {
            self.t1_offset.saturating_sub(self.ta_offset)
        }

        fn tq_to_reply(self) -> Duration {
            self.t1_offset.saturating_sub(self.tq_offset)
        }

        fn ts_before_ta(self) -> bool {
            self.ts_offset < self.ta_offset
        }
    }

    struct ReportState {
        start: Instant,
        seen: Vec<bool>,
        processed: usize,
        taken: usize,
        rounds: usize,
        batches: usize,
        first_ready: Option<Duration>,
        done: Option<Duration>,
        wait_hist: LatencyHistogram,
        round_hist: LatencyHistogram,
        last_round_start: Option<Instant>,
        max_advance_interval: Duration,
        max_batch_depth: usize,
        marked: Option<MarkedState>,
    }

    impl ReportState {
        fn new(total: usize, start: Instant) -> Self {
            Self {
                start,
                seen: vec![false; total + 1],
                processed: 0,
                taken: 0,
                rounds: 0,
                batches: 0,
                first_ready: None,
                done: None,
                wait_hist: LatencyHistogram::default(),
                round_hist: LatencyHistogram::default(),
                last_round_start: None,
                max_advance_interval: Duration::ZERO,
                max_batch_depth: 0,
                marked: None,
            }
        }

        fn record(&mut self, id: u64) {
            let index = usize::try_from(id).expect("a report id fits a usize");
            assert!(index < self.seen.len(), "command {id} was never queued");
            assert!(!self.seen[index], "command {id} was processed twice");
            self.seen[index] = true;
            self.processed += 1;
        }

        fn progress(&self, scope: ReportScope) -> usize {
            match scope {
                ReportScope::QueueOnly => self.taken,
                ReportScope::Execute => self.processed,
            }
        }

        fn marked_matches(&self, id: u64) -> bool {
            self.marked.as_ref().is_some_and(|marked| marked.id == id)
        }

        fn begin_marked_apply(&mut self, id: u64, at: Instant) {
            if let Some(marked) = &mut self.marked
                && marked.id == id
            {
                marked.ta.get_or_insert(at);
            }
        }

        fn finish_marked(&mut self, id: u64, at: Instant) {
            if let Some(marked) = &mut self.marked
                && marked.id == id
                && !marked.settled
            {
                match marked.receipt.try_recv() {
                    Ok(Ok(())) => {
                        marked.t1 = Some(at);
                        marked.settled = true;
                    }
                    other => {
                        panic!("the marked user command must be answered exactly once: {other:?}")
                    }
                }
            }
        }

        fn marked_times(&self, start: Instant) -> Option<MarkedTimes> {
            self.marked.as_ref().map(|marked| {
                assert!(
                    marked.settled,
                    "the marked user command must be processed before the round ends"
                );
                let ta = marked.ta.expect("the marked user command reached apply");
                let t1 = marked.t1.expect("the marked user command replied");
                MarkedTimes {
                    tq_offset: marked.tq.saturating_duration_since(start),
                    ts_offset: marked.ts.saturating_duration_since(start),
                    ta_offset: ta.saturating_duration_since(start),
                    t1_offset: t1.saturating_duration_since(start),
                }
            })
        }
    }

    /// Processes one taken command with the same yield condition for both groups: in execute
    /// scope both pay one `consume_budget` after each command, exactly like the Owner loop.
    async fn consume_one(command: OwnerCommand, scope: ReportScope, state: &mut ReportState) {
        match scope {
            ReportScope::QueueOnly => {
                drop(command);
                state.taken += 1;
            }
            ReportScope::Execute => {
                let id_hint = report_id(&command);
                if state.marked_matches(id_hint) {
                    state.begin_marked_apply(id_hint, Instant::now());
                }
                let id = report_process(command);
                state.record(id);
                if state.marked_matches(id) {
                    state.finish_marked(id, Instant::now());
                }
                tokio::task::consume_budget().await;
            }
        }
    }

    fn send_marked(
        handle: &ReportSender,
        scope: ReportScope,
        total: usize,
        state: &mut ReportState,
    ) {
        if scope != ReportScope::Execute {
            return;
        }
        let (command, receipt) = report_user_command(total as u64);
        let tq = Instant::now();
        handle
            .send(command)
            .expect("the report queue stays open for the marked command");
        let ts = Instant::now();
        state.marked = Some(MarkedState {
            id: total as u64,
            tq,
            ts,
            ta: None,
            t1: None,
            receipt,
            settled: false,
        });
    }

    struct DrainSample {
        taken: usize,
    }

    /// One queue instance of one group, reusable across rounds.
    ///
    /// `cold_start` opens one per round and drops it once the round ended, so the round starts
    /// from zero capacity. `repeated_steady` opens one per combination and keeps handing the same
    /// instance to every warmup and measured round: the shared `Vec` double buffer, the local
    /// batch `Vec` and the mpsc channel keep every allocation the previous round left behind.
    enum ReportChannel {
        Queue {
            sender: CommandSender,
            inbox: CommandInbox,
            batch: Vec<OwnerCommand>,
        },
        Mpsc {
            sender: mpsc::UnboundedSender<OwnerCommand>,
            receiver: mpsc::UnboundedReceiver<OwnerCommand>,
        },
    }

    impl ReportChannel {
        fn open(group: ReportGroup) -> Self {
            match group {
                ReportGroup::Experiment => {
                    let (sender, inbox) = new();
                    Self::Queue {
                        sender,
                        inbox,
                        batch: Vec::new(),
                    }
                }
                ReportGroup::Control => {
                    let (sender, receiver) = mpsc::unbounded_channel::<OwnerCommand>();
                    Self::Mpsc { sender, receiver }
                }
            }
        }
    }

    /// The consumer of one round. It borrows the channel it drains, so a round leaves both the
    /// queue and its local batch alive for the next round of the same instance.
    enum ReportConsumer<'a> {
        Queue {
            inbox: &'a mut CommandInbox,
            batch: &'a mut Vec<OwnerCommand>,
        },
        Mpsc {
            receiver: &'a mut mpsc::UnboundedReceiver<OwnerCommand>,
        },
    }

    impl ReportConsumer<'_> {
        /// Drains one round and consumes what it obtains.
        ///
        /// The control group waits for the first item with `recv`, reads `len` once and
        /// `try_recv`s exactly that many items, so it never pays for an extra `Vec` copy. The
        /// experiment group uses production `wait_ready`, `take_all` and the batch guard. In
        /// queue_only scope both groups only take and drop every command: neither calls the
        /// processing function, and the drained count is recorded once per round instead of once
        /// per command. In execute scope both run the same processing function and yield
        /// condition, so every per-command step of the harness is identical for both groups.
        async fn drain_round(
            &mut self,
            scope: ReportScope,
            wait: bool,
            state: &mut ReportState,
        ) -> DrainSample {
            let round_start = Instant::now();
            if let Some(previous) = state.last_round_start {
                state.max_advance_interval = state
                    .max_advance_interval
                    .max(round_start.saturating_duration_since(previous));
            }
            state.last_round_start = Some(round_start);
            let mut wait_duration = Duration::ZERO;
            let mut taken_this = 0_usize;
            match self {
                Self::Queue { inbox, batch } => {
                    let inbox = &mut **inbox;
                    let batch = &mut **batch;
                    if wait {
                        let at = Instant::now();
                        inbox.wait_ready().await;
                        wait_duration = at.elapsed();
                    }
                    batch.clear();
                    inbox.take_all(batch);
                    let taken = batch.len();
                    taken_this = taken;
                    if taken > 0 {
                        state.batches += 1;
                        state.max_batch_depth = state.max_batch_depth.max(taken);
                        if state.first_ready.is_none() {
                            let start = state.start;
                            state.first_ready =
                                Some(Instant::now().saturating_duration_since(start));
                        }
                    }
                    if scope == ReportScope::Execute {
                        let mut guard = CommandBatchGuard::new(&mut *batch);
                        while let Some(command) = guard.take_next() {
                            consume_one(command, scope, state).await;
                        }
                    } else {
                        batch.clear();
                        state.taken += taken;
                    }
                }
                Self::Mpsc { receiver } => {
                    let receiver = &mut **receiver;
                    if wait {
                        let at = Instant::now();
                        let first = receiver
                            .recv()
                            .await
                            .expect("the control channel stays open");
                        wait_duration = at.elapsed();
                        taken_this += 1;
                        if state.first_ready.is_none() {
                            let start = state.start;
                            state.first_ready =
                                Some(Instant::now().saturating_duration_since(start));
                        }
                        if scope == ReportScope::Execute {
                            consume_one(first, scope, state).await;
                        } else {
                            drop(first);
                        }
                    }
                    let queued = receiver.len();
                    for _ in 0..queued {
                        match receiver.try_recv() {
                            Ok(command) => {
                                taken_this += 1;
                                if scope == ReportScope::Execute {
                                    consume_one(command, scope, state).await;
                                } else {
                                    drop(command);
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    if scope == ReportScope::QueueOnly {
                        state.taken += taken_this;
                    }
                    if taken_this > 0 {
                        state.batches += 1;
                        state.max_batch_depth = state.max_batch_depth.max(taken_this);
                        if state.first_ready.is_none() {
                            let start = state.start;
                            state.first_ready =
                                Some(Instant::now().saturating_duration_since(start));
                        }
                    }
                }
            }
            state.rounds += 1;
            let duration = round_start.elapsed();
            state.wait_hist.record(wait_duration);
            state.round_hist.record(duration);
            let start = state.start;
            state.done = Some(Instant::now().saturating_duration_since(start));
            DrainSample { taken: taken_this }
        }
    }

    async fn drive_waiting(
        consumer: &mut ReportConsumer<'_>,
        scope: ReportScope,
        expected: usize,
        state: &mut ReportState,
    ) {
        while state.progress(scope) < expected {
            let sample = consumer.drain_round(scope, true, state).await;
            assert!(
                sample.taken > 0,
                "a waiting round always takes at least one command"
            );
        }
    }

    async fn drive_without_waiting(
        consumer: &mut ReportConsumer<'_>,
        scope: ReportScope,
        expected: usize,
        state: &mut ReportState,
    ) {
        while state.progress(scope) < expected {
            let sample = consumer.drain_round(scope, false, state).await;
            if sample.taken == 0 {
                break;
            }
        }
    }

    struct RoundOutcome {
        sends: Vec<Duration>,
        wait_hist: LatencyHistogram,
        round_hist: LatencyHistogram,
        first_ready: Duration,
        batch_done: Duration,
        rounds: usize,
        batches: usize,
        wall: Duration,
        cpu: Option<Duration>,
        prefill_send: Option<(Duration, Option<Duration>)>,
        prefill_drain: Option<(Duration, Option<Duration>)>,
        marked: Option<MarkedTimes>,
        max_batch_depth: usize,
        max_advance_interval: Duration,
    }

    fn elapsed_cpu(before: Option<Duration>, after: Option<Duration>) -> Option<Duration> {
        before
            .zip(after)
            .map(|(before, after)| after.saturating_sub(before))
    }

    /// One measured round of one group on one queue instance.
    ///
    /// `Prefill` queues everything before the consumer starts and times the send phase and the
    /// drain phase separately. `Parallel` starts producers and consumer together from an empty
    /// queue. `IdleWake` parks the consumer first and only then releases the producers, so the
    /// first command really wakes a parked consumer. Every mode releases all producers from one
    /// barrier after they reached it, keeping OS thread startup out of T0.
    ///
    /// The channel is borrowed instead of opened here, so `repeated_steady` hands the very same
    /// queue, local batch and mpsc channel to the next round.
    async fn run_round(
        channel: &mut ReportChannel,
        mode: ReportMode,
        scope: ReportScope,
        producers: usize,
        total: usize,
    ) -> RoundOutcome {
        let keep_receipts = scope == ReportScope::Execute;
        let expected = match scope {
            ReportScope::QueueOnly => total,
            ReportScope::Execute => total + 1,
        };
        let (start, sends, mut receipts, mut state, wall, cpu, prefill_send, prefill_drain) =
            match (channel, mode) {
                (
                    ReportChannel::Queue {
                        sender,
                        inbox,
                        batch,
                    },
                    ReportMode::Prefill,
                ) => {
                    let handle = ReportSender::Queue(sender.clone());
                    let rig = spawn_producer_rig(&handle, producers, total, keep_receipts);
                    rig.ready.wait();
                    let start = Instant::now();
                    let cpu_before = process_cpu();
                    rig.start.wait();
                    let mut state = ReportState::new(total, start);
                    send_marked(&handle, scope, total, &mut state);
                    let (sends, receipts) = join_producer_rig(rig);
                    let send_done = Instant::now();
                    let cpu_after_send = process_cpu();
                    let mut consumer = ReportConsumer::Queue {
                        inbox: &mut *inbox,
                        batch: &mut *batch,
                    };
                    drive_without_waiting(&mut consumer, scope, expected, &mut state).await;
                    let done = Instant::now();
                    let cpu_after = process_cpu();
                    let wall = done.saturating_duration_since(start);
                    let cpu = elapsed_cpu(cpu_before, cpu_after);
                    let send_phase = (
                        send_done.saturating_duration_since(start),
                        elapsed_cpu(cpu_before, cpu_after_send),
                    );
                    let drain_phase = (
                        done.saturating_duration_since(send_done),
                        elapsed_cpu(cpu_after_send, cpu_after),
                    );
                    (
                        start,
                        sends,
                        receipts,
                        state,
                        wall,
                        cpu,
                        Some(send_phase),
                        Some(drain_phase),
                    )
                }
                (
                    ReportChannel::Queue {
                        sender,
                        inbox,
                        batch,
                    },
                    ReportMode::Parallel,
                ) => {
                    let handle = ReportSender::Queue(sender.clone());
                    let rig = spawn_producer_rig(&handle, producers, total, keep_receipts);
                    rig.ready.wait();
                    let start = Instant::now();
                    let cpu_before = process_cpu();
                    rig.start.wait();
                    let mut state = ReportState::new(total, start);
                    send_marked(&handle, scope, total, &mut state);
                    let mut consumer = ReportConsumer::Queue {
                        inbox: &mut *inbox,
                        batch: &mut *batch,
                    };
                    drive_waiting(&mut consumer, scope, expected, &mut state).await;
                    let (sends, receipts) = join_producer_rig(rig);
                    let done = Instant::now();
                    let cpu_after = process_cpu();
                    (
                        start,
                        sends,
                        receipts,
                        state,
                        done.saturating_duration_since(start),
                        elapsed_cpu(cpu_before, cpu_after),
                        None,
                        None,
                    )
                }
                (
                    ReportChannel::Queue {
                        sender,
                        inbox,
                        batch,
                    },
                    ReportMode::IdleWake,
                ) => {
                    let handle = ReportSender::Queue(sender.clone());
                    let mut parked = Box::pin(inbox.wait_ready());
                    assert!(
                        futures::poll!(&mut parked).is_pending(),
                        "the consumer must already be parked before the first send"
                    );
                    let rig = spawn_producer_rig(&handle, producers, total, keep_receipts);
                    rig.ready.wait();
                    let start = Instant::now();
                    let cpu_before = process_cpu();
                    rig.start.wait();
                    let mut state = ReportState::new(total, start);
                    send_marked(&handle, scope, total, &mut state);
                    parked.await;
                    state.first_ready = Some(start.elapsed());
                    let mut consumer = ReportConsumer::Queue {
                        inbox: &mut *inbox,
                        batch: &mut *batch,
                    };
                    consumer.drain_round(scope, false, &mut state).await;
                    drive_waiting(&mut consumer, scope, expected, &mut state).await;
                    let (sends, receipts) = join_producer_rig(rig);
                    let done = Instant::now();
                    let cpu_after = process_cpu();
                    (
                        start,
                        sends,
                        receipts,
                        state,
                        done.saturating_duration_since(start),
                        elapsed_cpu(cpu_before, cpu_after),
                        None,
                        None,
                    )
                }
                (ReportChannel::Mpsc { sender, receiver }, ReportMode::Prefill) => {
                    let handle = ReportSender::Mpsc(sender.clone());
                    let rig = spawn_producer_rig(&handle, producers, total, keep_receipts);
                    rig.ready.wait();
                    let start = Instant::now();
                    let cpu_before = process_cpu();
                    rig.start.wait();
                    let mut state = ReportState::new(total, start);
                    send_marked(&handle, scope, total, &mut state);
                    let (sends, receipts) = join_producer_rig(rig);
                    let send_done = Instant::now();
                    let cpu_after_send = process_cpu();
                    let mut consumer = ReportConsumer::Mpsc {
                        receiver: &mut *receiver,
                    };
                    drive_without_waiting(&mut consumer, scope, expected, &mut state).await;
                    let done = Instant::now();
                    let cpu_after = process_cpu();
                    let wall = done.saturating_duration_since(start);
                    let cpu = elapsed_cpu(cpu_before, cpu_after);
                    let send_phase = (
                        send_done.saturating_duration_since(start),
                        elapsed_cpu(cpu_before, cpu_after_send),
                    );
                    let drain_phase = (
                        done.saturating_duration_since(send_done),
                        elapsed_cpu(cpu_after_send, cpu_after),
                    );
                    (
                        start,
                        sends,
                        receipts,
                        state,
                        wall,
                        cpu,
                        Some(send_phase),
                        Some(drain_phase),
                    )
                }
                (ReportChannel::Mpsc { sender, receiver }, ReportMode::Parallel) => {
                    let handle = ReportSender::Mpsc(sender.clone());
                    let rig = spawn_producer_rig(&handle, producers, total, keep_receipts);
                    rig.ready.wait();
                    let start = Instant::now();
                    let cpu_before = process_cpu();
                    rig.start.wait();
                    let mut state = ReportState::new(total, start);
                    send_marked(&handle, scope, total, &mut state);
                    let mut consumer = ReportConsumer::Mpsc {
                        receiver: &mut *receiver,
                    };
                    drive_waiting(&mut consumer, scope, expected, &mut state).await;
                    let (sends, receipts) = join_producer_rig(rig);
                    let done = Instant::now();
                    let cpu_after = process_cpu();
                    (
                        start,
                        sends,
                        receipts,
                        state,
                        done.saturating_duration_since(start),
                        elapsed_cpu(cpu_before, cpu_after),
                        None,
                        None,
                    )
                }
                (ReportChannel::Mpsc { sender, receiver }, ReportMode::IdleWake) => {
                    let handle = ReportSender::Mpsc(sender.clone());
                    let mut parked = Box::pin(receiver.recv());
                    assert!(
                        futures::poll!(&mut parked).is_pending(),
                        "the consumer must already be parked before the first send"
                    );
                    let rig = spawn_producer_rig(&handle, producers, total, keep_receipts);
                    rig.ready.wait();
                    let start = Instant::now();
                    let cpu_before = process_cpu();
                    rig.start.wait();
                    let mut state = ReportState::new(total, start);
                    send_marked(&handle, scope, total, &mut state);
                    let first = parked.await.expect("the control channel stays open");
                    state.first_ready = Some(start.elapsed());
                    consume_one(first, scope, &mut state).await;
                    let mut consumer = ReportConsumer::Mpsc {
                        receiver: &mut *receiver,
                    };
                    consumer.drain_round(scope, false, &mut state).await;
                    drive_waiting(&mut consumer, scope, expected, &mut state).await;
                    let (sends, receipts) = join_producer_rig(rig);
                    let done = Instant::now();
                    let cpu_after = process_cpu();
                    (
                        start,
                        sends,
                        receipts,
                        state,
                        done.saturating_duration_since(start),
                        elapsed_cpu(cpu_before, cpu_after),
                        None,
                        None,
                    )
                }
            };

        match scope {
            ReportScope::Execute => {
                assert_eq!(
                    state.processed, expected,
                    "every queued command and the marked command must be processed"
                );
                assert!(
                    state.seen.iter().all(|seen| *seen),
                    "no command may be lost or duplicated"
                );
                settle_receipts(&mut receipts);
                assert!(
                    state.marked.is_some(),
                    "execute scope sends one marked user command"
                );
            }
            ReportScope::QueueOnly => {
                assert_eq!(
                    state.taken, expected,
                    "every queued command must be taken by the consumer"
                );
            }
        }

        let first_ready = state
            .first_ready
            .expect("a round takes at least one command");
        let batch_done = state.done.expect("a round finishes at least one drain");
        let marked = state.marked_times(start);
        let max_batch_depth = state.max_batch_depth;
        let max_advance_interval = state.max_advance_interval;
        let rounds = state.rounds;
        let batches = state.batches;
        let wait_hist = std::mem::take(&mut state.wait_hist);
        let round_hist = std::mem::take(&mut state.round_hist);
        RoundOutcome {
            sends,
            wait_hist,
            round_hist,
            first_ready,
            batch_done,
            rounds,
            batches,
            wall,
            cpu,
            prefill_send,
            prefill_drain,
            marked,
            max_batch_depth,
            max_advance_interval,
        }
    }

    /// `getrusage(RUSAGE_SELF)` user plus system time. The struct is deliberately larger than the
    /// platform's `struct rusage`, which only ever writes its own size.
    #[cfg(unix)]
    fn process_cpu() -> Option<Duration> {
        #[repr(C)]
        struct TimeValue {
            seconds: i64,
            microseconds: i64,
        }
        #[repr(C)]
        #[allow(dead_code)]
        struct ResourceUsage {
            user: TimeValue,
            system: TimeValue,
            rest: [i64; 16],
        }
        unsafe extern "C" {
            fn getrusage(who: i32, usage: *mut ResourceUsage) -> i32;
        }
        let mut usage = ResourceUsage {
            user: TimeValue {
                seconds: 0,
                microseconds: 0,
            },
            system: TimeValue {
                seconds: 0,
                microseconds: 0,
            },
            rest: [0; 16],
        };
        // SAFETY: `usage` is a plain `repr(C)` value at least as large as the platform's
        // `struct rusage`, and `RUSAGE_SELF` (0) is valid on every unix target.
        let code = unsafe { getrusage(0, &mut usage as *mut ResourceUsage) };
        if code != 0 {
            return None;
        }
        let to_duration = |value: &TimeValue| {
            Duration::from_micros(
                (value.seconds.max(0) as u64) * 1_000_000 + (value.microseconds.max(0) as u64),
            )
        };
        Some(to_duration(&usage.user) + to_duration(&usage.system))
    }

    #[cfg(not(unix))]
    fn process_cpu() -> Option<Duration> {
        None
    }

    /// `VmRSS` and `VmHWM` of this process in bytes.
    #[cfg(target_os = "linux")]
    fn process_memory_bytes() -> Option<(u64, u64)> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let mut rss = None;
        let mut hwm = None;
        for line in status.lines() {
            if let Some(value) = line.strip_prefix("VmRSS:") {
                rss = value
                    .split_whitespace()
                    .next()
                    .and_then(|kib| kib.parse::<u64>().ok())
                    .map(|kib| kib * 1024);
            } else if let Some(value) = line.strip_prefix("VmHWM:") {
                hwm = value
                    .split_whitespace()
                    .next()
                    .and_then(|kib| kib.parse::<u64>().ok())
                    .map(|kib| kib * 1024);
            }
        }
        Some((rss?, hwm?))
    }

    #[cfg(not(target_os = "linux"))]
    fn process_memory_bytes() -> Option<(u64, u64)> {
        None
    }

    fn cpu_source() -> &'static str {
        if cfg!(unix) {
            "getrusage(RUSAGE_SELF)"
        } else {
            "N/A"
        }
    }

    fn memory_source() -> &'static str {
        if cfg!(target_os = "linux") {
            "/proc/self/status(VmRSS,VmHWM)"
        } else {
            "N/A"
        }
    }

    fn mib(bytes: u64) -> f64 {
        bytes as f64 / (1024.0 * 1024.0)
    }

    fn ns_to_us(ns: u64) -> f64 {
        ns as f64 / 1000.0
    }

    #[derive(Default)]
    struct ReportAggregate {
        sends: LatencyHistogram,
        first_ready: LatencyHistogram,
        batch_done: LatencyHistogram,
        wait_hist: LatencyHistogram,
        round_hist: LatencyHistogram,
        marker_send: LatencyHistogram,
        marker_enqueue_to_apply: LatencyHistogram,
        marker_apply_to_reply: LatencyHistogram,
        marker_tq_to_reply: LatencyHistogram,
        marker_samples: usize,
        marker_ts_before_ta: usize,
        commands: usize,
        rounds: usize,
        batches: usize,
        max_batch_depth: usize,
        max_advance_interval: Duration,
        wall: Duration,
        cpu: Option<Duration>,
        prefill_send_wall: Duration,
        prefill_drain_wall: Duration,
        prefill_send_cpu: Option<Duration>,
        prefill_drain_cpu: Option<Duration>,
        rss_start: Option<u64>,
        rss_peak: Option<u64>,
        hwm: Option<u64>,
    }

    fn record_outcome(
        aggregate: &mut ReportAggregate,
        scope: ReportScope,
        total: usize,
        outcome: RoundOutcome,
    ) {
        aggregate.sends.record_slice(&outcome.sends);
        aggregate.first_ready.record(outcome.first_ready);
        aggregate.batch_done.record(outcome.batch_done);
        aggregate.wait_hist.merge(&outcome.wait_hist);
        aggregate.round_hist.merge(&outcome.round_hist);
        if let Some(marked) = outcome.marked {
            aggregate.marker_send.record(marked.send_latency());
            aggregate
                .marker_enqueue_to_apply
                .record(marked.enqueue_to_apply());
            aggregate
                .marker_apply_to_reply
                .record(marked.apply_to_reply());
            aggregate.marker_tq_to_reply.record(marked.tq_to_reply());
            aggregate.marker_samples += 1;
            if marked.ts_before_ta() {
                aggregate.marker_ts_before_ta += 1;
            }
        }
        aggregate.commands += match scope {
            ReportScope::QueueOnly => total,
            ReportScope::Execute => total + 1,
        };
        aggregate.rounds += outcome.rounds;
        aggregate.batches += outcome.batches;
        aggregate.max_batch_depth = aggregate.max_batch_depth.max(outcome.max_batch_depth);
        aggregate.max_advance_interval = aggregate
            .max_advance_interval
            .max(outcome.max_advance_interval);
        aggregate.wall += outcome.wall;
        if let Some(cpu) = outcome.cpu {
            aggregate.cpu = Some(aggregate.cpu.unwrap_or_default() + cpu);
        }
        if let Some((wall, cpu)) = outcome.prefill_send {
            aggregate.prefill_send_wall += wall;
            if let Some(cpu) = cpu {
                aggregate.prefill_send_cpu =
                    Some(aggregate.prefill_send_cpu.unwrap_or_default() + cpu);
            }
        }
        if let Some((wall, cpu)) = outcome.prefill_drain {
            aggregate.prefill_drain_wall += wall;
            if let Some(cpu) = cpu {
                aggregate.prefill_drain_cpu =
                    Some(aggregate.prefill_drain_cpu.unwrap_or_default() + cpu);
            }
        }
    }

    /// The coordinate every `queue_compare` report line carries: which phase, group, mode and
    /// scope produced the numbers, and the producer and command counts behind them.
    #[derive(Clone, Copy)]
    struct ReportPoint {
        phase: ReportPhase,
        group: ReportGroup,
        mode: ReportMode,
        scope: ReportScope,
        producers: usize,
        total: usize,
    }

    fn print_hist_row(point: ReportPoint, metric: &str, hist: &LatencyHistogram) {
        let ReportPoint {
            phase,
            group,
            mode,
            scope,
            producers,
            total,
        } = point;
        match hist.summary() {
            Some(summary) => println!(
                "report=queue_compare phase={} group={} mode={} scope={} producers={producers} total={total} metric={metric} count={} p50_us={:.3} p95_us={:.3} p99_us={:.3} max_us={:.3} mean_us={:.3}",
                phase.name(),
                group.name(),
                mode.name(),
                scope.name(),
                summary.count,
                ns_to_us(summary.p50_ns),
                ns_to_us(summary.p95_ns),
                ns_to_us(summary.p99_ns),
                ns_to_us(summary.max_ns),
                ns_to_us(summary.mean_ns),
            ),
            None => println!(
                "report=queue_compare phase={} group={} mode={} scope={} producers={producers} total={total} metric={metric} count=0 p50_us=N/A p95_us=N/A p99_us=N/A max_us=N/A mean_us=N/A",
                phase.name(),
                group.name(),
                mode.name(),
                scope.name(),
            ),
        }
    }

    fn print_note(point: ReportPoint, metric: &str, extra: &str) {
        let ReportPoint {
            phase,
            group,
            mode,
            scope,
            producers,
            total,
        } = point;
        println!(
            "report=queue_compare phase={} group={} mode={} scope={} producers={producers} total={total} metric={metric} {extra}",
            phase.name(),
            group.name(),
            mode.name(),
            scope.name(),
        );
    }

    fn print_combination(
        phase: ReportPhase,
        group: ReportGroup,
        mode: ReportMode,
        scope: ReportScope,
        producers: usize,
        total: usize,
        aggregate: &ReportAggregate,
    ) {
        let point = ReportPoint {
            phase,
            group,
            mode,
            scope,
            producers,
            total,
        };
        print_hist_row(point, "send", &aggregate.sends);
        print_hist_row(point, "first_ready", &aggregate.first_ready);
        print_hist_row(point, "batch_done", &aggregate.batch_done);
        print_hist_row(point, "wait_first", &aggregate.wait_hist);
        print_hist_row(point, "round_duration", &aggregate.round_hist);

        if scope == ReportScope::Execute {
            print_hist_row(point, "marked_send_ts_minus_tq", &aggregate.marker_send);
            print_hist_row(
                point,
                "marked_enqueue_to_apply_ta_minus_tq",
                &aggregate.marker_enqueue_to_apply,
            );
            print_hist_row(
                point,
                "marked_apply_to_reply_t1_minus_ta",
                &aggregate.marker_apply_to_reply,
            );
            print_hist_row(point, "marked_tq_to_reply", &aggregate.marker_tq_to_reply);
            print_note(
                point,
                "marked_clock_order",
                &format!(
                    "marked_samples={} ts_before_ta_count={} note=Ta_can_precede_Ts",
                    aggregate.marker_samples, aggregate.marker_ts_before_ta
                ),
            );
        } else {
            print_note(
                point,
                "marked_clock_order",
                "marked_samples=0 note=queue_only_scope_sends_no_marked_processing_command",
            );
        }

        let throughput = if aggregate.wall.is_zero() {
            f64::NAN
        } else {
            aggregate.commands as f64 / aggregate.wall.as_secs_f64()
        };
        print_note(
            point,
            "throughput",
            &format!(
                "commands={} wall_ms={:.3} cmds_per_s={throughput:.0}",
                aggregate.commands,
                aggregate.wall.as_secs_f64() * 1000.0
            ),
        );

        if mode == ReportMode::Prefill {
            let send_cpu = match aggregate.prefill_send_cpu {
                Some(cpu) => format!(
                    "source={} cpu_ms_total={:.3} cpu_ms_per_round={:.3} cpu_to_wall={:.3}",
                    cpu_source(),
                    cpu.as_secs_f64() * 1000.0,
                    cpu.as_secs_f64() * 1000.0 / REPORT_REPEATS as f64,
                    if aggregate.prefill_send_wall.is_zero() {
                        f64::NAN
                    } else {
                        cpu.as_secs_f64() / aggregate.prefill_send_wall.as_secs_f64()
                    }
                ),
                None => format!("source={} cpu=N/A", cpu_source()),
            };
            print_note(
                point,
                "prefill_send",
                &format!(
                    "wall_ms_total={:.3} wall_ms_per_round={:.3} {send_cpu}",
                    aggregate.prefill_send_wall.as_secs_f64() * 1000.0,
                    aggregate.prefill_send_wall.as_secs_f64() * 1000.0 / REPORT_REPEATS as f64
                ),
            );
            let drain_cpu = match aggregate.prefill_drain_cpu {
                Some(cpu) => format!(
                    "source={} cpu_ms_total={:.3} cpu_ms_per_round={:.3} cpu_to_wall={:.3}",
                    cpu_source(),
                    cpu.as_secs_f64() * 1000.0,
                    cpu.as_secs_f64() * 1000.0 / REPORT_REPEATS as f64,
                    if aggregate.prefill_drain_wall.is_zero() {
                        f64::NAN
                    } else {
                        cpu.as_secs_f64() / aggregate.prefill_drain_wall.as_secs_f64()
                    }
                ),
                None => format!("source={} cpu=N/A", cpu_source()),
            };
            print_note(
                point,
                "prefill_drain",
                &format!(
                    "wall_ms_total={:.3} wall_ms_per_round={:.3} {drain_cpu}",
                    aggregate.prefill_drain_wall.as_secs_f64() * 1000.0,
                    aggregate.prefill_drain_wall.as_secs_f64() * 1000.0 / REPORT_REPEATS as f64
                ),
            );
        }

        let cpu_note = match aggregate.cpu {
            Some(cpu) => format!(
                "source={} cpu_ms_total={:.3} cpu_ms_per_round={:.3} cpu_to_wall={:.3} boundary=same_as_wall",
                cpu_source(),
                cpu.as_secs_f64() * 1000.0,
                cpu.as_secs_f64() * 1000.0 / REPORT_REPEATS as f64,
                if aggregate.wall.is_zero() {
                    f64::NAN
                } else {
                    cpu.as_secs_f64() / aggregate.wall.as_secs_f64()
                }
            ),
            None => format!("source={} cpu=N/A", cpu_source()),
        };
        print_note(point, "cpu", &cpu_note);

        let memory_note = match (aggregate.rss_start, aggregate.rss_peak, aggregate.hwm) {
            (Some(start), Some(peak), Some(hwm)) => format!(
                "source={} rss_start_mib={:.2} rss_peak_mib={:.2} hwm_mib={:.2} note=run_groups_in_separate_processes_for_rss_comparison",
                memory_source(),
                mib(start),
                mib(peak),
                mib(hwm)
            ),
            _ => format!(
                "source={} rss=N/A hwm=N/A note=run_groups_in_separate_processes_for_rss_comparison",
                memory_source()
            ),
        };
        print_note(point, "memory", &memory_note);
        print_note(
            point,
            "allocs",
            "allocs=N/A reason=no_counting_global_allocator_in_this_test_binary_use_separate_profiler_round",
        );
        print_note(
            point,
            "consumer_rounds",
            &format!(
                "drain_rounds_per_run={:.2} non_empty_batches_per_run={:.2} max_batch_depth={} max_advance_interval_us={:.3}",
                aggregate.rounds as f64 / REPORT_REPEATS as f64,
                aggregate.batches as f64 / REPORT_REPEATS as f64,
                aggregate.max_batch_depth,
                aggregate.max_advance_interval.as_secs_f64() * 1_000_000.0
            ),
        );
    }

    /// The issue verdict threshold for throughput: losing more than 10 % of the control
    /// throughput fails.
    const VERDICT_THROUGHPUT_DROP_PCT: f64 = 10.0;
    /// The issue verdict thresholds for receipt latency: more than 10 % growth fails once that
    /// growth is also larger than one millisecond.
    const VERDICT_P99_GROWTH_PCT: f64 = 10.0;
    const VERDICT_P99_GROWTH_US: f64 = 1_000.0;

    fn fmt_number(value: Option<f64>, precision: usize) -> String {
        match value {
            Some(value) if value.is_finite() => format!("{:.*}", precision, value),
            Some(value) => value.to_string(),
            None => "N/A".to_owned(),
        }
    }

    fn aggregate_throughput(aggregate: &ReportAggregate) -> Option<f64> {
        if aggregate.commands == 0 || aggregate.wall.is_zero() {
            None
        } else {
            Some(aggregate.commands as f64 / aggregate.wall.as_secs_f64())
        }
    }

    /// The receipt latency of one side: the worse of the send p99 and the whole-batch p99.
    ///
    /// Both groups record one send latency per command and one batch completion per drain, so
    /// these two p99 values are what a host waits for one send and for a whole batch. The verdict
    /// takes the worse of the two, never the friendlier one.
    fn aggregate_receipt_p99_us(aggregate: &ReportAggregate) -> Option<f64> {
        let send = aggregate
            .sends
            .summary()
            .map(|summary| ns_to_us(summary.p99_ns));
        let batch = aggregate
            .batch_done
            .summary()
            .map(|summary| ns_to_us(summary.p99_ns));
        match (send, batch) {
            (Some(send), Some(batch)) => Some(send.max(batch)),
            (Some(send), None) => Some(send),
            (None, Some(batch)) => Some(batch),
            (None, None) => None,
        }
    }

    /// Prints the verdict of one (phase, mode, scope, producers, total) combination and returns
    /// whether it failed. A missing measurement is a failure, never a pass.
    fn print_verdict(
        phase: ReportPhase,
        mode: ReportMode,
        scope: ReportScope,
        producers: usize,
        total: usize,
        control: &ReportAggregate,
        experiment: &ReportAggregate,
    ) -> bool {
        let control_throughput = aggregate_throughput(control);
        let experiment_throughput = aggregate_throughput(experiment);
        let control_p99_us = aggregate_receipt_p99_us(control);
        let experiment_p99_us = aggregate_receipt_p99_us(experiment);
        let throughput_delta_pct = match (control_throughput, experiment_throughput) {
            (Some(control), Some(experiment)) if control > 0.0 => {
                Some((experiment - control) / control * 100.0)
            }
            _ => None,
        };
        let p99_delta_us = match (control_p99_us, experiment_p99_us) {
            (Some(control), Some(experiment)) => Some(experiment - control),
            _ => None,
        };
        let p99_delta_pct = match (control_p99_us, p99_delta_us) {
            (Some(control), Some(delta)) if control > 0.0 => Some(delta / control * 100.0),
            (Some(_), Some(delta)) if delta > 0.0 => Some(f64::INFINITY),
            (Some(_), Some(_)) => Some(0.0),
            _ => None,
        };
        let throughput_failed = match throughput_delta_pct {
            Some(delta) => -delta > VERDICT_THROUGHPUT_DROP_PCT,
            None => true,
        };
        let p99_failed = match (p99_delta_pct, p99_delta_us) {
            (Some(delta_pct), Some(delta_us)) => {
                delta_pct > VERDICT_P99_GROWTH_PCT && delta_us > VERDICT_P99_GROWTH_US
            }
            _ => true,
        };
        let failed = throughput_failed || p99_failed;
        println!(
            "report=queue_compare_verdict phase={} mode={} scope={} producers={producers} total={total} control_throughput={} experiment_throughput={} throughput_delta_pct={} control_p99_us={} experiment_p99_us={} p99_delta_pct={} p99_delta_us={} verdict={}",
            phase.name(),
            mode.name(),
            scope.name(),
            fmt_number(control_throughput, 0),
            fmt_number(experiment_throughput, 0),
            fmt_number(throughput_delta_pct, 3),
            fmt_number(control_p99_us, 3),
            fmt_number(experiment_p99_us, 3),
            fmt_number(p99_delta_pct, 3),
            fmt_number(p99_delta_us, 3),
            if failed { "FAIL" } else { "PASS" },
        );
        failed
    }

    struct DiagnosticOutcome {
        lock_waits: Option<Vec<Duration>>,
        growths: Option<Vec<(usize, usize)>>,
        notifies: Option<usize>,
        swaps: Option<usize>,
        peak_depth: Option<usize>,
        peak_source: &'static str,
        swap_costs: Option<Vec<Duration>>,
        max_batch_depth: usize,
        max_interval: Duration,
        rounds: usize,
        batches: usize,
    }

    /// One diagnostic round outside the formal statistics. It records the real producer lock
    /// wait, actual `Vec` reallocations, empty-to-non-empty notifications and real swaps, without
    /// adding an external observer thread that would compete for the same mutex.
    async fn diagnostic_round(
        group: ReportGroup,
        producers: usize,
        total: usize,
    ) -> DiagnosticOutcome {
        match group {
            ReportGroup::Experiment => {
                let (sender, mut inbox) = new();
                sender.diag_enable();
                let handle = ReportSender::QueueDiag(sender.clone());
                let rig = spawn_producer_rig(&handle, producers, total, true);
                rig.ready.wait();
                rig.start.wait();
                let mut seen = vec![false; total];
                let mut processed = 0_usize;
                let mut batch: Vec<OwnerCommand> = Vec::new();
                let mut swap_costs = Vec::new();
                let mut max_batch_depth = 0_usize;
                let mut max_interval = Duration::ZERO;
                let mut last_round: Option<Instant> = None;
                let mut rounds = 0_usize;
                let mut batches = 0_usize;
                while processed < total {
                    let round_start = Instant::now();
                    if let Some(previous) = last_round {
                        max_interval =
                            max_interval.max(round_start.saturating_duration_since(previous));
                    }
                    last_round = Some(round_start);
                    inbox.wait_ready().await;
                    let at = Instant::now();
                    batch.clear();
                    inbox.take_all(&mut batch);
                    swap_costs.push(at.elapsed());
                    let taken = batch.len();
                    if taken > 0 {
                        batches += 1;
                        max_batch_depth = max_batch_depth.max(taken);
                    }
                    {
                        let mut guard = CommandBatchGuard::new(&mut batch);
                        while let Some(command) = guard.take_next() {
                            let id = report_process(command);
                            let index = usize::try_from(id).expect("a report id fits a usize");
                            assert!(index < total, "the diagnostic id is in range");
                            assert!(!seen[index], "command {id} was processed twice");
                            seen[index] = true;
                            processed += 1;
                            tokio::task::consume_budget().await;
                        }
                    }
                    rounds += 1;
                }
                let (_sends, mut receipts) = join_producer_rig(rig);
                assert!(seen.iter().all(|seen| *seen), "no command may be lost");
                settle_receipts(&mut receipts);
                let diag = sender.diag_take();
                DiagnosticOutcome {
                    lock_waits: Some(diag.lock_waits),
                    growths: Some(diag.growths),
                    notifies: Some(diag.notifies),
                    swaps: Some(diag.swaps),
                    peak_depth: Some(diag.max_depth),
                    peak_source: "exact_under_queue_lock",
                    swap_costs: Some(swap_costs),
                    max_batch_depth,
                    max_interval,
                    rounds,
                    batches,
                }
            }
            ReportGroup::Control => {
                let (sender, mut receiver) = mpsc::unbounded_channel::<OwnerCommand>();
                let handle = ReportSender::Mpsc(sender);
                let rig = spawn_producer_rig(&handle, producers, total, true);
                rig.ready.wait();
                rig.start.wait();
                let mut seen = vec![false; total];
                let mut processed = 0_usize;
                let mut peak_sampled = 0_usize;
                let mut max_batch_depth = 0_usize;
                let mut max_interval = Duration::ZERO;
                let mut last_round: Option<Instant> = None;
                let mut rounds = 0_usize;
                let mut batches = 0_usize;
                while processed < total {
                    let round_start = Instant::now();
                    if let Some(previous) = last_round {
                        max_interval =
                            max_interval.max(round_start.saturating_duration_since(previous));
                    }
                    last_round = Some(round_start);
                    let first = receiver
                        .recv()
                        .await
                        .expect("the control channel stays open");
                    peak_sampled = peak_sampled.max(receiver.len() + 1);
                    let mut taken = 1_usize;
                    let id = report_process(first);
                    let index = usize::try_from(id).expect("a report id fits a usize");
                    assert!(index < total, "the diagnostic id is in range");
                    assert!(!seen[index], "command {id} was processed twice");
                    seen[index] = true;
                    processed += 1;
                    tokio::task::consume_budget().await;
                    let queued = receiver.len();
                    for _ in 0..queued {
                        match receiver.try_recv() {
                            Ok(command) => {
                                taken += 1;
                                let id = report_process(command);
                                let index = usize::try_from(id).expect("a report id fits a usize");
                                assert!(index < total, "the diagnostic id is in range");
                                assert!(!seen[index], "command {id} was processed twice");
                                seen[index] = true;
                                processed += 1;
                                tokio::task::consume_budget().await;
                            }
                            Err(_) => break,
                        }
                    }
                    if taken > 0 {
                        batches += 1;
                        max_batch_depth = max_batch_depth.max(taken);
                    }
                    rounds += 1;
                }
                let (_sends, mut receipts) = join_producer_rig(rig);
                assert!(seen.iter().all(|seen| *seen), "no command may be lost");
                settle_receipts(&mut receipts);
                DiagnosticOutcome {
                    lock_waits: None,
                    growths: None,
                    notifies: None,
                    swaps: None,
                    peak_depth: Some(peak_sampled),
                    peak_source: "sampled_at_recv_lower_bound",
                    swap_costs: None,
                    max_batch_depth,
                    max_interval,
                    rounds,
                    batches,
                }
            }
        }
    }

    fn raw_ns_list(samples: &[Duration]) -> String {
        let shown = samples.len().min(REPORT_RAW_LIMIT);
        let mut text = samples[..shown]
            .iter()
            .map(|sample| sample.as_nanos().to_string())
            .collect::<Vec<_>>()
            .join(",");
        if samples.len() > shown {
            text.push_str(&format!("...truncated_total={}", samples.len()));
        }
        text
    }

    fn raw_growth_list(growths: &[(usize, usize)]) -> String {
        let shown = growths.len().min(REPORT_RAW_LIMIT);
        let mut text = growths[..shown]
            .iter()
            .map(|(before, after)| format!("{before}->{after}"))
            .collect::<Vec<_>>()
            .join(",");
        if growths.len() > shown {
            text.push_str(&format!("...truncated_total={}", growths.len()));
        }
        text
    }

    fn print_diagnostic_durations(head: &str, metric: &str, source: &str, samples: &[Duration]) {
        let mut hist = LatencyHistogram::default();
        hist.record_slice(samples);
        match hist.summary() {
            Some(summary) => println!(
                "{head} metric={metric} source={source} count={} p50_us={:.3} p95_us={:.3} p99_us={:.3} max_us={:.3} raw_sample_count={} raw_ns=[{}]",
                summary.count,
                ns_to_us(summary.p50_ns),
                ns_to_us(summary.p95_ns),
                ns_to_us(summary.p99_ns),
                ns_to_us(summary.max_ns),
                samples.len(),
                raw_ns_list(samples)
            ),
            None => println!(
                "{head} metric={metric} source={source} count=0 p50_us=N/A p95_us=N/A p99_us=N/A max_us=N/A raw_ns=[]"
            ),
        }
    }

    fn print_diagnostic(
        group: ReportGroup,
        producers: usize,
        total: usize,
        outcome: DiagnosticOutcome,
    ) {
        let head = format!(
            "report=queue_compare_diagnostic group={} mode=parallel scope=execute producers={producers} total={total}",
            group.name()
        );
        match outcome.lock_waits {
            Some(waits) => print_diagnostic_durations(
                &head,
                "producer_lock_wait",
                "producer_send_cfg_test_instrumentation",
                &waits,
            ),
            None => println!(
                "{head} metric=producer_lock_wait source=N/A reason=mpsc_has_no_observable_mutex"
            ),
        }
        match outcome.swap_costs {
            Some(costs) => {
                print_diagnostic_durations(&head, "swap_cost", "take_all_lock_and_swap", &costs)
            }
            None => println!("{head} metric=swap_cost source=N/A reason=control_has_no_swap"),
        }
        match outcome.growths {
            Some(growths) => println!(
                "{head} metric=vec_growth actual_capacity_increases={} events=[{}]",
                growths.len(),
                raw_growth_list(&growths)
            ),
            None => println!(
                "{head} metric=vec_growth actual_capacity_increases=N/A reason=mpsc_block_list_is_not_observable"
            ),
        }
        match (outcome.notifies, outcome.swaps) {
            (Some(notifies), Some(swaps)) => println!(
                "{head} metric=notify_and_swap empty_to_non_empty_notify_one_calls={notifies} actual_take_all_swaps={swaps}"
            ),
            _ => println!(
                "{head} metric=notify_and_swap empty_to_non_empty_notify_one_calls=N/A actual_take_all_swaps=N/A reason=control_has_no_queue_mutex_or_swap"
            ),
        }
        println!(
            "{head} metric=depth peak_pending_depth={} peak_source={} max_batch_depth={} rounds={} batches={} max_advance_interval_us={:.3}",
            outcome.peak_depth.unwrap_or(0),
            outcome.peak_source,
            outcome.max_batch_depth,
            outcome.rounds,
            outcome.batches,
            outcome.max_interval.as_secs_f64() * 1_000_000.0
        );
    }

    async fn queue_compare_report_async(
        groups: Vec<ReportGroup>,
        phases: Vec<ReportPhase>,
        modes: Vec<ReportMode>,
        scopes: Vec<ReportScope>,
        producers_list: Vec<usize>,
        totals: Vec<usize>,
    ) {
        // A verdict always compares both groups of the same combination, so a single-group
        // process (the RSS/VmHWM carrier) reports its rows without a verdict.
        let verdict_enabled = ReportGroup::ALL.iter().all(|group| groups.contains(group));
        println!(
            "report=queue_compare groups={groups:?} phases={phases:?} modes={modes:?} scopes={scopes:?} producers={producers_list:?} totals={totals:?} workers={REPORT_WORKERS} warmup={REPORT_WARMUP} repeats={REPORT_REPEATS} order=alternating_within_selected_groups phase_semantics=cold_start_new_channel_per_round|repeated_steady_same_channel_across_warmup_and_repeats coop_yield=consume_budget_after_each_command_in_execute_scope env=QUEUE_COMPARE_GROUPS,QUEUE_COMPARE_PHASES,QUEUE_COMPARE_MODES,QUEUE_COMPARE_SCOPES,QUEUE_COMPARE_PRODUCERS,QUEUE_COMPARE_TOTALS cpu={} memory={} allocs=N/A reason=no_counting_global_allocator_in_this_test_binary",
            cpu_source(),
            memory_source()
        );
        if !verdict_enabled {
            println!(
                "report=queue_compare_verdict_skipped reason=needs_both_control_mpsc_and_experiment_queue_in_one_process groups={groups:?}"
            );
        }
        let mut verdicts_total = 0_usize;
        let mut verdicts_failed = 0_usize;
        for &producers in producers_list.as_slice() {
            for &total in totals.as_slice() {
                for &scope in scopes.as_slice() {
                    for &mode in modes.as_slice() {
                        for &phase in phases.as_slice() {
                            // `repeated_steady` opens one channel per selected group here, so every
                            // warmup and every measured round of this combination drains the very same
                            // instance and inherits the capacities the previous round left behind.
                            let mut channels: [Option<ReportChannel>; 2] = [None, None];
                            if phase == ReportPhase::RepeatedSteady {
                                for group in ReportGroup::ALL {
                                    if groups.contains(&group) {
                                        channels[group.slot()] = Some(ReportChannel::open(group));
                                    }
                                }
                            }
                            let mut aggregates =
                                [ReportAggregate::default(), ReportAggregate::default()];
                            for round in 0..(REPORT_WARMUP + REPORT_REPEATS) {
                                // The selected groups alternate their order so neither always runs first.
                                let order = if round.is_multiple_of(2) {
                                    [ReportGroup::Control, ReportGroup::Experiment]
                                } else {
                                    [ReportGroup::Experiment, ReportGroup::Control]
                                };
                                for group in order {
                                    if !groups.contains(&group) {
                                        continue;
                                    }
                                    let memory_before = process_memory_bytes();
                                    // `cold_start` opens a brand new channel for this round only and
                                    // drops it right after, so the next round starts from zero
                                    // capacity in both groups.
                                    let mut fresh: Option<ReportChannel> = None;
                                    let outcome = {
                                        let channel = match &mut channels[group.slot()] {
                                            Some(channel) => &mut *channel,
                                            None => fresh.insert(ReportChannel::open(group)),
                                        };
                                        run_round(channel, mode, scope, producers, total).await
                                    };
                                    drop(fresh);
                                    let memory_after = process_memory_bytes();
                                    if round < REPORT_WARMUP {
                                        continue;
                                    }
                                    let aggregate = &mut aggregates[group.slot()];
                                    record_outcome(aggregate, scope, total, outcome);
                                    if let (Some((before_rss, _)), Some((after_rss, after_hwm))) =
                                        (memory_before, memory_after)
                                    {
                                        if aggregate.rss_start.is_none() {
                                            aggregate.rss_start = Some(before_rss);
                                        }
                                        aggregate.rss_peak = Some(
                                            aggregate
                                                .rss_peak
                                                .unwrap_or(0)
                                                .max(before_rss)
                                                .max(after_rss),
                                        );
                                        aggregate.hwm = Some(after_hwm);
                                    }
                                }
                            }
                            for group in ReportGroup::ALL {
                                if groups.contains(&group) {
                                    print_combination(
                                        phase,
                                        group,
                                        mode,
                                        scope,
                                        producers,
                                        total,
                                        &aggregates[group.slot()],
                                    );
                                }
                            }
                            if verdict_enabled {
                                verdicts_total += 1;
                                let failed = print_verdict(
                                    phase,
                                    mode,
                                    scope,
                                    producers,
                                    total,
                                    &aggregates[ReportGroup::Control.slot()],
                                    &aggregates[ReportGroup::Experiment.slot()],
                                );
                                if failed {
                                    verdicts_failed += 1;
                                }
                            }
                        }
                    }
                }
                for group in ReportGroup::ALL {
                    if groups.contains(&group) {
                        let diagnostic = diagnostic_round(group, producers, total).await;
                        print_diagnostic(group, producers, total, diagnostic);
                    }
                }
            }
        }
        println!("report=queue_compare_verdicts total={verdicts_total} failed={verdicts_failed}");
    }

    #[test]
    #[ignore = "performance report: run with --ignored --nocapture --test-threads=1"]
    fn queue_compare_report() {
        let groups = select_enum_list(
            "QUEUE_COMPARE_GROUPS",
            &ReportGroup::ALL,
            ReportGroup::name,
            ReportGroup::parse,
        );
        let phases = select_enum_list(
            "QUEUE_COMPARE_PHASES",
            &ReportPhase::ALL,
            ReportPhase::name,
            ReportPhase::parse,
        );
        let modes = select_enum_list(
            "QUEUE_COMPARE_MODES",
            &ReportMode::ALL,
            ReportMode::name,
            ReportMode::parse,
        );
        let scopes = select_enum_list(
            "QUEUE_COMPARE_SCOPES",
            &ReportScope::ALL,
            ReportScope::name,
            ReportScope::parse,
        );
        let producers =
            env_usize_list("QUEUE_COMPARE_PRODUCERS").unwrap_or_else(|| REPORT_PRODUCERS.to_vec());
        let totals =
            env_usize_list("QUEUE_COMPARE_TOTALS").unwrap_or_else(|| REPORT_TOTALS.to_vec());
        assert!(
            producers.iter().all(|value| *value > 0),
            "QUEUE_COMPARE_PRODUCERS must be positive"
        );
        assert!(
            totals.iter().all(|value| *value > 0),
            "QUEUE_COMPARE_TOTALS must be positive"
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(REPORT_WORKERS)
            .enable_all()
            .build()
            .expect("a multi-thread runtime for the queue report");
        runtime.block_on(queue_compare_report_async(
            groups, phases, modes, scopes, producers, totals,
        ));
    }
}
