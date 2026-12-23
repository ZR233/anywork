//! The single unbounded business command FIFO: a shared `Vec` double buffer plus one Tokio
//! notification.
//!
//! Only the Owner swaps a whole batch out of the shared buffer, and only the Owner can close the
//! inbox. Enqueue is not acceptance: every command still carries its own validation and receipt.
//! Lock order is defined by the push order inside the lock, and the swap is the batch boundary.
use super::*;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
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
}

#[derive(Debug, Default)]
struct State {
    pending: Vec<OwnerCommand>,
    closed: bool,
}

impl Shared {
    /// Poison only means a producer panicked while holding the lock; the buffer itself stays
    /// consistent because every critical section is a check, a push, a swap or a close take.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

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
    });
    (CommandSender(Arc::clone(&shared)), CommandInbox(shared))
}

impl CommandSender {
    /// Appends one command, or returns it unchanged when the inbox already closed.
    ///
    /// Only the empty-to-non-empty transition wakes the Owner, so a paused consumer receives one
    /// notification per burst instead of one per command.
    pub(super) fn send(&self, command: OwnerCommand) -> Result<(), OwnerCommand> {
        let wake = {
            let mut state = self.0.lock();
            if state.closed {
                return Err(command);
            }
            let wake = state.pending.is_empty();
            state.pending.push(command);
            wake
        };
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
        drop(state);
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
    pub(super) fn test_record_swap(&self, len: usize) {
        self.0.control.record_swap(len);
    }

    /// Test-only: counts when the Owner loop's local batch is dropped with its future.
    #[cfg(test)]
    pub(super) fn batch_probe(&self) -> BatchDropProbe {
        BatchDropProbe {
            shared: Arc::clone(&self.0),
        }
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

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct OwnerLoopStats {
    pub(super) swaps: usize,
    pub(super) last_swap_len: usize,
    pub(super) max_swap_len: usize,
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
    batch_drops: usize,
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
    pub(super) fn record_swap(&self, len: usize) {
        let mut state = self.lock();
        state.swaps += 1;
        state.last_swap_len = len;
        state.max_swap_len = state.max_swap_len.max(len);
    }

    fn record_batch_drop(&self) {
        self.lock().batch_drops += 1;
    }

    pub(super) fn loop_stats(&self) -> OwnerLoopStats {
        let state = self.lock();
        OwnerLoopStats {
            swaps: state.swaps,
            last_swap_len: state.last_swap_len,
            max_swap_len: state.max_swap_len,
            batch_drops: state.batch_drops,
            applied: state.applied,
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
}
