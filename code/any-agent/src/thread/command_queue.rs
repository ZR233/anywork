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
        if !state.pending.is_empty() {
            std::mem::swap(&mut state.pending, batch);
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
                let (command, receipt) = if index % 2 == 0 {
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
                        let (command, _receipt) = if producer % 2 == 0 {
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
                if id / PER_PRODUCER % 2 == 0 {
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
            let (command, receipt) = if id % 2 == 0 { runtime(id) } else { user(id) };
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

    #[test]
    fn concurrent_sends_and_a_close_account_for_every_command_exactly_once() {
        const PRODUCERS: usize = 4;
        const PER_PRODUCER: usize = 500;
        let (sender, mut inbox) = new();
        let records: Arc<Mutex<Vec<(Option<OwnerCommand>, Receipt)>>> =
            Arc::new(Mutex::new(Vec::new()));
        std::thread::scope(|scope| {
            for producer in 0..PRODUCERS {
                let sender = sender.clone();
                let records = Arc::clone(&records);
                scope.spawn(move || {
                    for sequence in 0..PER_PRODUCER {
                        let id = (producer * PER_PRODUCER + sequence) as u64;
                        let (command, receipt) = if producer % 2 == 0 {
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
    // tokio's unbounded mpsc, under the same producers, the same commands and
    // the same processing function.
    //
    // Run with:
    // cargo test --locked --release -p any-agent --lib queue_compare_report -- --ignored --nocapture --test-threads=1
    // -----------------------------------------------------------------------

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;

    const REPORT_PRODUCERS: [usize; 3] = [1, 8, 64];
    const REPORT_TOTALS: [usize; 4] = [1, 50, 1000, 10_000];
    const REPORT_WARMUP: usize = 10;
    const REPORT_REPEATS: usize = 100;
    const REPORT_WORKERS: usize = 2;
    /// Only a backlog this small may be queued completely before the consumer starts.
    const REPORT_PREFILL_LIMIT: usize = 50;
    /// Bounds the diagnostic lock probe so one round cannot grow without limit.
    const REPORT_PROBE_LIMIT: usize = 200_000;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ReportGroup {
        Control,
        Experiment,
    }

    impl ReportGroup {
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
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ReportMode {
        Prefill,
        Parallel,
        IdleWake,
    }

    impl ReportMode {
        fn name(self) -> &'static str {
            match self {
                Self::Prefill => "prefill",
                Self::Parallel => "parallel",
                Self::IdleWake => "idle_wake",
            }
        }

        /// The large totals must start from an empty queue with concurrent producers and
        /// consumer, so only the small totals may be prefilled.
        fn runs(self, total: usize) -> bool {
            match self {
                Self::Prefill => total <= REPORT_PREFILL_LIMIT,
                _ => true,
            }
        }
    }

    type ReportReceipt = oneshot::Receiver<Result<(), ThreadError>>;
    type ProducerOutput = (Vec<Duration>, Vec<ReportReceipt>);

    /// One lightweight command of the report. Both inner protocols carry one `()` answer, so a
    /// command costs one boxed payload and one oneshot, exactly like a real host command.
    fn report_command(sequence: u64) -> (OwnerCommand, ReportReceipt) {
        let (reply, receipt) = oneshot::channel();
        let command: OwnerCommand = if sequence % 2 == 0 {
            LoopEvent::ResumeStorage {
                generation: sequence,
                reply,
            }
            .into()
        } else {
            UserCommand::BindWakeKey(format!("q-{sequence}"), reply).into()
        };
        (command, receipt)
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
        Mpsc(mpsc::UnboundedSender<OwnerCommand>),
    }

    impl ReportSender {
        fn send(&self, command: OwnerCommand) -> Result<(), OwnerCommand> {
            match self {
                Self::Queue(sender) => sender.send(command),
                Self::Mpsc(sender) => sender.send(command).map_err(|error| error.0),
            }
        }
    }

    /// Starts the producers that own every sequence `producer`, `producer + producers`, ... and
    /// returns their handles without waiting for them.
    fn spawn_producers(
        sender: &ReportSender,
        producers: usize,
        total: usize,
    ) -> Vec<std::thread::JoinHandle<ProducerOutput>> {
        (0..producers)
            .map(|producer| {
                let sender = sender.clone();
                std::thread::spawn(move || {
                    let mut sends = Vec::new();
                    let mut receipts = Vec::new();
                    let mut sequence = producer;
                    while sequence < total {
                        let (command, receipt) = report_command(sequence as u64);
                        let at = Instant::now();
                        let outcome = sender.send(command);
                        sends.push(at.elapsed());
                        outcome.expect("the report queue stays open for the whole round");
                        receipts.push(receipt);
                        sequence += producers;
                    }
                    (sends, receipts)
                })
            })
            .collect()
    }

    fn join_producers(
        joined: Vec<std::thread::JoinHandle<ProducerOutput>>,
    ) -> (Vec<Duration>, Vec<ReportReceipt>) {
        let mut sends = Vec::new();
        let mut receipts = Vec::new();
        for handle in joined {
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

    struct ReportState {
        start: Instant,
        seen: Vec<bool>,
        processed: usize,
        rounds: usize,
        batches: usize,
        first_ready: Option<Duration>,
        done: Option<Duration>,
    }

    impl ReportState {
        fn new(total: usize) -> Self {
            Self {
                start: Instant::now(),
                seen: vec![false; total],
                processed: 0,
                rounds: 0,
                batches: 0,
                first_ready: None,
                done: None,
            }
        }

        fn record(&mut self, id: u64) {
            let index = usize::try_from(id).expect("a report id fits a usize");
            assert!(index < self.seen.len(), "command {id} was never queued");
            assert!(!self.seen[index], "command {id} was processed twice");
            self.seen[index] = true;
            self.processed += 1;
            if self.first_ready.is_none() {
                self.first_ready = Some(self.start.elapsed());
            }
        }
    }

    enum ReportConsumer {
        Queue {
            inbox: CommandInbox,
            batch: Vec<OwnerCommand>,
        },
        Mpsc {
            receiver: mpsc::UnboundedReceiver<OwnerCommand>,
        },
    }

    impl ReportConsumer {
        /// Drains one round and processes everything it obtains.
        ///
        /// With `wait` the round first parks until at least one command exists; without it only
        /// what is already queued is taken. The control group waits for the first item, counts
        /// it, reads `len` once and `try_recv`s exactly that many items, so it never pays for an
        /// extra `Vec` copy. The experiment group uses the production `wait_ready` and
        /// `take_all`.
        async fn drain_round(&mut self, wait: bool, state: &mut ReportState) -> usize {
            let before = state.processed;
            match self {
                Self::Queue { inbox, batch } => {
                    if wait {
                        inbox.wait_ready().await;
                    }
                    batch.clear();
                    inbox.take_all(batch);
                    if !batch.is_empty() {
                        state.batches += 1;
                    }
                    for command in batch.drain(..) {
                        let id = report_process(command);
                        state.record(id);
                    }
                }
                Self::Mpsc { receiver } => {
                    if wait {
                        let first = receiver
                            .recv()
                            .await
                            .expect("the control channel stays open");
                        let id = report_process(first);
                        state.record(id);
                    }
                    let queued = receiver.len();
                    for _ in 0..queued {
                        match receiver.try_recv() {
                            Ok(command) => {
                                let id = report_process(command);
                                state.record(id);
                            }
                            Err(_) => break,
                        }
                    }
                    if state.processed > before {
                        state.batches += 1;
                    }
                }
            }
            state.rounds += 1;
            state.done = Some(state.start.elapsed());
            state.processed - before
        }
    }

    async fn drive_waiting(consumer: &mut ReportConsumer, total: usize, state: &mut ReportState) {
        while state.processed < total {
            let taken = consumer.drain_round(true, state).await;
            assert!(
                taken > 0,
                "a waiting round always takes at least one command"
            );
        }
    }

    async fn drive_without_waiting(
        consumer: &mut ReportConsumer,
        total: usize,
        state: &mut ReportState,
    ) {
        while state.processed < total {
            if consumer.drain_round(false, state).await == 0 {
                break;
            }
        }
    }

    struct ReportRound {
        sends: Vec<Duration>,
        first_ready: Duration,
        batch_done: Duration,
        rounds: usize,
        batches: usize,
    }

    /// One measured round of one group.
    ///
    /// `Prefill` queues everything before the consumer starts, so its `T0` is the moment the
    /// consumer starts. `Parallel` starts the producers and the consumer together from an empty
    /// queue. `IdleWake` registers the waiter on an empty queue first and only then starts the
    /// producers, so the first command really wakes a parked consumer.
    async fn run_round(
        group: ReportGroup,
        mode: ReportMode,
        producers: usize,
        total: usize,
    ) -> ReportRound {
        let mut state = ReportState::new(total);
        let (sends, mut receipts) = match (group, mode) {
            (ReportGroup::Experiment, ReportMode::Prefill) => {
                let (sender, inbox) = new();
                let handle = ReportSender::Queue(sender);
                let (sends, receipts) = join_producers(spawn_producers(&handle, producers, total));
                state.start = Instant::now();
                let mut consumer = ReportConsumer::Queue {
                    inbox,
                    batch: Vec::new(),
                };
                drive_without_waiting(&mut consumer, total, &mut state).await;
                (sends, receipts)
            }
            (ReportGroup::Experiment, ReportMode::Parallel) => {
                let (sender, inbox) = new();
                let handle = ReportSender::Queue(sender);
                state.start = Instant::now();
                let joined = spawn_producers(&handle, producers, total);
                let mut consumer = ReportConsumer::Queue {
                    inbox,
                    batch: Vec::new(),
                };
                drive_waiting(&mut consumer, total, &mut state).await;
                join_producers(joined)
            }
            (ReportGroup::Experiment, ReportMode::IdleWake) => {
                let (sender, inbox) = new();
                let handle = ReportSender::Queue(sender);
                let mut parked = Box::pin(async move {
                    inbox.wait_ready().await;
                    inbox
                });
                assert!(
                    futures::poll!(&mut parked).is_pending(),
                    "the consumer must already be parked before the first send"
                );
                state.start = Instant::now();
                let joined = spawn_producers(&handle, producers, total);
                let inbox = parked.await;
                state.first_ready = Some(state.start.elapsed());
                let mut consumer = ReportConsumer::Queue {
                    inbox,
                    batch: Vec::new(),
                };
                consumer.drain_round(false, &mut state).await;
                drive_waiting(&mut consumer, total, &mut state).await;
                join_producers(joined)
            }
            (ReportGroup::Control, ReportMode::Prefill) => {
                let (sender, receiver) = mpsc::unbounded_channel::<OwnerCommand>();
                let handle = ReportSender::Mpsc(sender);
                let (sends, receipts) = join_producers(spawn_producers(&handle, producers, total));
                state.start = Instant::now();
                let mut consumer = ReportConsumer::Mpsc { receiver };
                drive_without_waiting(&mut consumer, total, &mut state).await;
                (sends, receipts)
            }
            (ReportGroup::Control, ReportMode::Parallel) => {
                let (sender, receiver) = mpsc::unbounded_channel::<OwnerCommand>();
                let handle = ReportSender::Mpsc(sender);
                state.start = Instant::now();
                let joined = spawn_producers(&handle, producers, total);
                let mut consumer = ReportConsumer::Mpsc { receiver };
                drive_waiting(&mut consumer, total, &mut state).await;
                join_producers(joined)
            }
            (ReportGroup::Control, ReportMode::IdleWake) => {
                let (sender, mut receiver) = mpsc::unbounded_channel::<OwnerCommand>();
                let handle = ReportSender::Mpsc(sender);
                let mut parked = Box::pin(async move {
                    let first = receiver
                        .recv()
                        .await
                        .expect("the control channel stays open");
                    (receiver, first)
                });
                assert!(
                    futures::poll!(&mut parked).is_pending(),
                    "the consumer must already be parked before the first send"
                );
                state.start = Instant::now();
                let joined = spawn_producers(&handle, producers, total);
                let (receiver, first) = parked.await;
                state.first_ready = Some(state.start.elapsed());
                let id = report_process(first);
                state.record(id);
                let mut consumer = ReportConsumer::Mpsc { receiver };
                consumer.drain_round(false, &mut state).await;
                drive_waiting(&mut consumer, total, &mut state).await;
                join_producers(joined)
            }
        };

        assert_eq!(
            state.processed, total,
            "every queued command must be processed"
        );
        assert!(
            state.seen.iter().all(|seen| *seen),
            "no command may be lost or duplicated"
        );
        settle_receipts(&mut receipts);
        ReportRound {
            sends,
            first_ready: state
                .first_ready
                .expect("a round processes at least one command"),
            batch_done: state.done.expect("a round finishes at least one drain"),
            rounds: state.rounds,
            batches: state.batches,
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

    /// Nearest-rank percentiles of one sample set, in milliseconds.
    fn summarize(samples: &mut [Duration]) -> (usize, f64, f64, f64, f64) {
        if samples.is_empty() {
            return (0, f64::NAN, f64::NAN, f64::NAN, f64::NAN);
        }
        samples.sort_unstable();
        let last = samples.len() - 1;
        let pick = |percent: f64| {
            let rank = (last as f64 * percent).round() as usize;
            samples[rank.min(last)].as_secs_f64() * 1000.0
        };
        (
            samples.len(),
            pick(0.50),
            pick(0.95),
            pick(0.99),
            samples[last].as_secs_f64() * 1000.0,
        )
    }

    fn print_duration_row(
        group: ReportGroup,
        mode: ReportMode,
        producers: usize,
        total: usize,
        metric: &str,
        samples: &mut [Duration],
    ) {
        let (count, p50, p95, p99, max) = summarize(samples);
        println!(
            "group={} mode={} producers={producers} total={total} metric={metric} count={count} p50_ms={p50:.3} p95_ms={p95:.3} p99_ms={p99:.3} max_ms={max:.3}",
            group.name(),
            mode.name()
        );
    }

    fn print_note(
        group: ReportGroup,
        mode: ReportMode,
        producers: usize,
        total: usize,
        metric: &str,
        extra: &str,
    ) {
        println!(
            "group={} mode={} producers={producers} total={total} metric={metric} {extra}",
            group.name(),
            mode.name()
        );
    }

    #[derive(Default)]
    struct ReportAggregate {
        sends: Vec<Duration>,
        first_ready: Vec<Duration>,
        batch_done: Vec<Duration>,
        commands: usize,
        rounds: usize,
        batches: usize,
        wall: Duration,
        cpu: Option<Duration>,
        rss_start: Option<u64>,
        rss_peak: Option<u64>,
        hwm: Option<u64>,
    }

    fn print_combination(
        group: ReportGroup,
        mode: ReportMode,
        producers: usize,
        total: usize,
        aggregate: &mut ReportAggregate,
    ) {
        print_duration_row(group, mode, producers, total, "send", &mut aggregate.sends);
        print_duration_row(
            group,
            mode,
            producers,
            total,
            "first_ready",
            &mut aggregate.first_ready,
        );
        print_duration_row(
            group,
            mode,
            producers,
            total,
            "batch_done",
            &mut aggregate.batch_done,
        );

        let throughput = if aggregate.wall.is_zero() {
            f64::NAN
        } else {
            aggregate.commands as f64 / aggregate.wall.as_secs_f64()
        };
        print_note(
            group,
            mode,
            producers,
            total,
            "throughput",
            &format!(
                "commands={} wall_ms={:.3} cmds_per_s={throughput:.0}",
                aggregate.commands,
                aggregate.wall.as_secs_f64() * 1000.0
            ),
        );

        let cpu_note = match aggregate.cpu {
            Some(cpu) => format!(
                "source={} cpu_ms_total={:.3} cpu_ms_per_round={:.3} cpu_to_wall={:.3}",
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
        print_note(group, mode, producers, total, "cpu", &cpu_note);

        let memory_note = match (aggregate.rss_start, aggregate.rss_peak, aggregate.hwm) {
            (Some(start), Some(peak), Some(hwm)) => format!(
                "source={} rss_start_mib={:.2} rss_peak_mib={:.2} hwm_mib={:.2}",
                memory_source(),
                mib(start),
                mib(peak),
                mib(hwm)
            ),
            _ => format!("source={} rss=N/A hwm=N/A", memory_source()),
        };
        print_note(group, mode, producers, total, "memory", &memory_note);

        print_note(
            group,
            mode,
            producers,
            total,
            "allocs",
            "allocs=N/A reason=no_counting_global_allocator_in_this_test_binary",
        );
        print_note(
            group,
            mode,
            producers,
            total,
            "consumer_rounds",
            &format!(
                "drain_rounds_per_run={:.2} non_empty_batches_per_run={:.2}",
                aggregate.rounds as f64 / REPORT_REPEATS as f64,
                aggregate.batches as f64 / REPORT_REPEATS as f64
            ),
        );
    }

    struct ReportDiagnostic {
        probe_waits: Option<Vec<Duration>>,
        take_costs: Option<Vec<Duration>>,
        capacity_growth: Option<usize>,
        final_capacity: Option<usize>,
        waits: usize,
        batches: usize,
    }

    /// One diagnostic round that is never part of the formal statistics. It adds an external
    /// lock observer, times every swap and samples the shared buffer capacity.
    async fn diagnostic_round(
        group: ReportGroup,
        producers: usize,
        total: usize,
    ) -> ReportDiagnostic {
        match group {
            ReportGroup::Experiment => {
                let (sender, mut inbox) = new();
                let shared = Arc::clone(&inbox.0);
                let stop = Arc::new(AtomicBool::new(false));
                let probe = {
                    let shared = Arc::clone(&shared);
                    let stop = Arc::clone(&stop);
                    std::thread::spawn(move || {
                        let mut waits = Vec::new();
                        while !stop.load(Ordering::Relaxed) && waits.len() < REPORT_PROBE_LIMIT {
                            let at = Instant::now();
                            let guard = shared.lock();
                            let waited = at.elapsed();
                            drop(guard);
                            waits.push(waited);
                            std::thread::yield_now();
                        }
                        waits
                    })
                };
                let handle = ReportSender::Queue(sender);
                let joined = spawn_producers(&handle, producers, total);

                let mut seen = vec![false; total];
                let mut processed = 0_usize;
                let mut batch: Vec<OwnerCommand> = Vec::new();
                let mut take_costs = Vec::new();
                let mut capacities = Vec::new();
                let mut waits = 0_usize;
                let mut batches = 0_usize;
                while processed < total {
                    inbox.wait_ready().await;
                    waits += 1;
                    capacities.push(shared.lock().pending.capacity());
                    let at = Instant::now();
                    batch.clear();
                    inbox.take_all(&mut batch);
                    take_costs.push(at.elapsed());
                    if !batch.is_empty() {
                        batches += 1;
                    }
                    for command in batch.drain(..) {
                        let id = report_process(command);
                        let index = usize::try_from(id).expect("a report id fits a usize");
                        assert!(!seen[index], "command {id} was processed twice");
                        seen[index] = true;
                        processed += 1;
                    }
                }
                let (sends, mut receipts) = join_producers(joined);
                drop(sends);
                stop.store(true, Ordering::Relaxed);
                let probe_waits = probe.join().expect("the lock probe never panics");
                assert!(seen.iter().all(|seen| *seen), "no command may be lost");
                settle_receipts(&mut receipts);

                let mut growth = 0_usize;
                for pair in capacities.windows(2) {
                    if pair[1] > pair[0] {
                        growth += 1;
                    }
                }
                ReportDiagnostic {
                    probe_waits: Some(probe_waits),
                    take_costs: Some(take_costs),
                    capacity_growth: Some(growth),
                    final_capacity: capacities.last().copied(),
                    waits,
                    batches,
                }
            }
            ReportGroup::Control => {
                let (sender, mut receiver) = mpsc::unbounded_channel::<OwnerCommand>();
                let handle = ReportSender::Mpsc(sender);
                let joined = spawn_producers(&handle, producers, total);
                let mut seen = vec![false; total];
                let mut processed = 0_usize;
                let mut waits = 0_usize;
                let mut batches = 0_usize;
                while processed < total {
                    let first = receiver
                        .recv()
                        .await
                        .expect("the control channel stays open");
                    waits += 1;
                    batches += 1;
                    let id = report_process(first);
                    let index = usize::try_from(id).expect("a report id fits a usize");
                    assert!(!seen[index], "command {id} was processed twice");
                    seen[index] = true;
                    processed += 1;
                    let queued = receiver.len();
                    for _ in 0..queued {
                        match receiver.try_recv() {
                            Ok(command) => {
                                let id = report_process(command);
                                let index = usize::try_from(id).expect("a report id fits a usize");
                                assert!(!seen[index], "command {id} was processed twice");
                                seen[index] = true;
                                processed += 1;
                            }
                            Err(_) => break,
                        }
                    }
                }
                let (sends, mut receipts) = join_producers(joined);
                drop(sends);
                assert!(seen.iter().all(|seen| *seen), "no command may be lost");
                settle_receipts(&mut receipts);
                ReportDiagnostic {
                    probe_waits: None,
                    take_costs: None,
                    capacity_growth: None,
                    final_capacity: None,
                    waits,
                    batches,
                }
            }
        }
    }

    fn print_diagnostic(
        group: ReportGroup,
        producers: usize,
        total: usize,
        diagnostic: ReportDiagnostic,
    ) {
        match diagnostic.probe_waits {
            Some(mut waits) => {
                let (count, p50, p95, p99, max) = summarize(&mut waits);
                println!(
                    "report=queue_compare_diagnostic group={} producers={producers} total={total} metric=lock_wait source=external_observer_on_the_queue_mutex count={count} p50_ms={p50:.3} p95_ms={p95:.3} p99_ms={p99:.3} max_ms={max:.3}",
                    group.name()
                );
            }
            None => println!(
                "report=queue_compare_diagnostic group={} producers={producers} total={total} metric=lock_wait source=N/A p50_ms=N/A p95_ms=N/A p99_ms=N/A max_ms=N/A reason=mpsc_has_no_observable_mutex",
                group.name()
            ),
        }
        match diagnostic.take_costs {
            Some(mut costs) => {
                let (count, p50, p95, p99, max) = summarize(&mut costs);
                println!(
                    "report=queue_compare_diagnostic group={} producers={producers} total={total} metric=swap_cost source=take_all(counts_lock_and_swap) count={count} p50_ms={p50:.3} p95_ms={p95:.3} p99_ms={p99:.3} max_ms={max:.3}",
                    group.name()
                );
            }
            None => println!(
                "report=queue_compare_diagnostic group={} producers={producers} total={total} metric=swap_cost source=N/A p50_ms=N/A p95_ms=N/A p99_ms=N/A max_ms=N/A reason=control_has_no_swap",
                group.name()
            ),
        }
        match (diagnostic.capacity_growth, diagnostic.final_capacity) {
            (Some(growth), Some(final_capacity)) => println!(
                "report=queue_compare_diagnostic group={} producers={producers} total={total} metric=vec_growth shared_capacity_increases={growth} final_shared_capacity={final_capacity}",
                group.name()
            ),
            _ => println!(
                "report=queue_compare_diagnostic group={} producers={producers} total={total} metric=vec_growth shared_capacity_increases=N/A final_shared_capacity=N/A reason=mpsc_block_list_is_not_observable",
                group.name()
            ),
        }
        println!(
            "report=queue_compare_diagnostic group={} producers={producers} total={total} metric=signals wait_ready_or_recv_calls={} non_empty_batches={} notify_calls=N/A reason=notify_one_is_internal_and_only_fires_on_empty_to_non_empty",
            group.name(),
            diagnostic.waits,
            diagnostic.batches
        );
    }

    async fn queue_compare_report_async() {
        println!(
            "report=queue_compare workers={REPORT_WORKERS} warmup={REPORT_WARMUP} repeats={REPORT_REPEATS} producers={REPORT_PRODUCERS:?} totals={REPORT_TOTALS:?} modes=prefill(<= {REPORT_PREFILL_LIMIT}),parallel,idle_wake order=alternating cpu={} memory={} allocs=N/A",
            cpu_source(),
            memory_source()
        );
        for producers in REPORT_PRODUCERS {
            for total in REPORT_TOTALS {
                for mode in [
                    ReportMode::Prefill,
                    ReportMode::Parallel,
                    ReportMode::IdleWake,
                ] {
                    if !mode.runs(total) {
                        continue;
                    }
                    let mut aggregates = [ReportAggregate::default(), ReportAggregate::default()];
                    for round in 0..(REPORT_WARMUP + REPORT_REPEATS) {
                        // The two groups alternate their order so neither always runs first.
                        let order = if round % 2 == 0 {
                            [ReportGroup::Control, ReportGroup::Experiment]
                        } else {
                            [ReportGroup::Experiment, ReportGroup::Control]
                        };
                        for group in order {
                            let cpu_before = process_cpu();
                            let memory_before = process_memory_bytes();
                            let outcome = run_round(group, mode, producers, total).await;
                            let cpu_after = process_cpu();
                            let memory_after = process_memory_bytes();
                            if round < REPORT_WARMUP {
                                continue;
                            }
                            let aggregate = &mut aggregates[group.slot()];
                            aggregate.sends.extend(outcome.sends);
                            aggregate.first_ready.push(outcome.first_ready);
                            aggregate.batch_done.push(outcome.batch_done);
                            aggregate.commands += total;
                            aggregate.rounds += outcome.rounds;
                            aggregate.batches += outcome.batches;
                            aggregate.wall += outcome.batch_done;
                            if let (Some(before), Some(after)) = (cpu_before, cpu_after) {
                                aggregate.cpu = Some(
                                    aggregate.cpu.unwrap_or_default()
                                        + after.saturating_sub(before),
                                );
                            }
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
                    for group in [ReportGroup::Control, ReportGroup::Experiment] {
                        print_combination(
                            group,
                            mode,
                            producers,
                            total,
                            &mut aggregates[group.slot()],
                        );
                    }
                    for group in [ReportGroup::Control, ReportGroup::Experiment] {
                        let diagnostic = diagnostic_round(group, producers, total).await;
                        print_diagnostic(group, producers, total, diagnostic);
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "performance report: run with --ignored --nocapture --test-threads=1"]
    fn queue_compare_report() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(REPORT_WORKERS)
            .enable_all()
            .build()
            .expect("a multi-thread runtime for the queue report");
        runtime.block_on(queue_compare_report_async());
    }
}
