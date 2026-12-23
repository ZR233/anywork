use super::*;
use crate::thread::native_tests::install_idle_controls;
use crate::{
    model::{ModelSession, PreparedModelCall},
    thread::input::{InputPurpose, ThreadInput},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError},
    },
};
use futures::FutureExt;
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

type ExtensionReply =
    oneshot::Sender<Result<BTreeMap<String, extensions::ExtensionRecord>, ThreadError>>;

/// A business command whose reply shows exactly which earlier commands the Owner had already
/// applied, so one receipt proves FIFO order, no skipping and no early take.
fn probe_put(id: &str, reply: ExtensionReply) -> OwnerCommand {
    LoopEvent::MutateExtensions(
        vec![extensions::ExtensionMutation::Put {
            id: id.to_owned(),
            expected_revision: None,
            payload: OpaquePayload::text("probe"),
        }],
        reply,
    )
    .into()
}

fn applied_keys(records: &BTreeMap<String, extensions::ExtensionRecord>) -> BTreeSet<String> {
    records.keys().cloned().collect()
}

struct BlockingModel {
    started: CancellationToken,
}

impl ModelSession for BlockingModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let started = self.started.clone();
        Ok(PreparedModelCall::new(async move {
            started.cancel();
            request.cancellation.cancelled().await;
            Err(ModelError {
                context_recovery: None,
                kind: crate::model::ModelFailureKind::Cancelled,
                details: None,
                usage: Box::default(),
                source: None,
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

struct BlockingCloseModel {
    entered: CancellationToken,
    release: CancellationToken,
}

impl ModelSession for BlockingCloseModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: vec![],
                tool_calls: vec![],
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        self.entered.cancel();
        self.release.cancelled().await;
        Ok(())
    }
}

#[tokio::test]
async fn commands_appended_while_a_batch_is_processed_wait_for_the_next_round() {
    const GROUP_A: usize = 24;
    let thread = AgentHost::start_current("batch-boundary".into(), None).unwrap();
    let mut receipts = Vec::with_capacity(GROUP_A);
    for index in 0..GROUP_A {
        let (reply, receipt) = oneshot::channel();
        thread
            .commands
            .send(probe_put(&format!("a-{index}"), reply))
            .unwrap();
        receipts.push(receipt);
    }

    // The first receipt proves the Owner already swapped this batch and started applying it.
    let first = (&mut receipts[0]).await.unwrap().unwrap();
    let expected: BTreeSet<String> = std::iter::once("a-0".to_owned()).collect();
    assert_eq!(applied_keys(&first), expected);

    // Append the second group while the Owner is still inside the batch it swapped.
    let (reply, second) = oneshot::channel();
    thread.commands.send(probe_put("b", reply)).unwrap();

    for (index, receipt) in receipts.iter_mut().enumerate().skip(1) {
        let records = receipt.await.unwrap().unwrap();
        let expected = (0..=index)
            .map(|applied| format!("a-{applied}"))
            .collect::<BTreeSet<_>>();
        assert_eq!(
            applied_keys(&records),
            expected,
            "reply {index} must see exactly the commands applied before it"
        );
    }

    let records = second.await.unwrap().unwrap();
    let mut expected = (0..GROUP_A)
        .map(|applied| format!("a-{applied}"))
        .collect::<BTreeSet<_>>();
    expected.insert("b".to_owned());
    assert_eq!(
        applied_keys(&records),
        expected,
        "the appended group must only be applied after the batch it did not belong to"
    );

    thread.close().await.unwrap();
}

#[tokio::test]
async fn a_parked_owner_wakes_on_the_first_command_and_drains_the_whole_burst() {
    const BURST: usize = 32;
    let thread = AgentHost::start_current("wait-wake".into(), None).unwrap();
    // One round trip proves the Owner is running and parked again on its native wait.
    let (reply, receipt) = oneshot::channel();
    thread
        .commands
        .send(LoopEvent::RetryToolCleanup(reply).into())
        .unwrap();
    receipt.await.unwrap().unwrap();

    let mut receipts = Vec::with_capacity(BURST);
    for index in 0..BURST {
        let (reply, receipt) = oneshot::channel();
        thread
            .commands
            .send(probe_put(&format!("burst-{index}"), reply))
            .unwrap();
        receipts.push(receipt);
    }

    for (index, receipt) in receipts.iter_mut().enumerate() {
        let records = receipt.await.unwrap().unwrap();
        let expected = (0..=index)
            .map(|applied| format!("burst-{applied}"))
            .collect::<BTreeSet<_>>();
        assert_eq!(
            applied_keys(&records),
            expected,
            "a woken Owner must drain the burst in order without skipping or repeating"
        );
    }

    thread.close().await.unwrap();
}

#[tokio::test]
async fn releasing_a_partial_handle_set_keeps_the_owner_open_and_the_last_handle_closes_it() {
    let thread = AgentHost::start_current("handle-release".into(), None).unwrap();
    let commands = thread.commands.clone();
    let final_current = thread.final_current.clone();
    let second = thread.clone();
    let third = thread.clone();

    drop(second);
    // A partial release is not the host leaving: the Owner must still serve commands.
    let (reply, receipt) = oneshot::channel();
    commands
        .send(LoopEvent::RetryToolCleanup(reply).into())
        .unwrap();
    receipt.await.unwrap().unwrap();
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Open);

    drop(third);
    drop(thread);
    tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
        .await
        .expect("the last handle release must end the Owner");
    assert!(
        final_current.borrow().is_some(),
        "the Owner must hand off a final Current when the last handle is released"
    );
}

#[tokio::test]
async fn a_retained_background_sender_does_not_keep_an_idle_owner_alive() {
    let thread = AgentHost::start_current("retained-idle".into(), None).unwrap();
    let commands = thread.commands.clone();
    let final_current = thread.final_current.clone();
    drop(thread);

    tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
        .await
        .expect("a retained background sender must not keep the Owner alive");
    assert!(final_current.borrow().is_some());

    // The queue itself is closed, so a later send comes back to its own sender.
    let (reply, _receipt) = oneshot::channel();
    assert!(
        commands
            .send(LoopEvent::RetryToolCleanup(reply).into())
            .is_err()
    );
}

#[tokio::test]
async fn a_retained_background_sender_does_not_keep_a_backlogged_owner_alive() {
    const BACKLOG: usize = 512;
    let thread = AgentHost::start_current("retained-backlog".into(), None).unwrap();
    let commands = thread.commands.clone();
    let final_current = thread.final_current.clone();
    let mut receipts = Vec::with_capacity(BACKLOG);
    for _ in 0..BACKLOG {
        let (reply, receipt) = oneshot::channel();
        commands
            .send(LoopEvent::RetryToolCleanup(reply).into())
            .unwrap();
        receipts.push(receipt);
    }
    drop(thread);

    tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
        .await
        .expect("a backlog must not keep the Owner alive");
    assert!(final_current.borrow().is_some());

    // Every receipt has a result or an explicit close; none may be left disconnected.
    for receipt in receipts {
        let outcome = tokio::time::timeout(Duration::from_secs(10), receipt)
            .await
            .expect("every receipt must settle")
            .expect("no receipt may be left disconnected");
        assert!(matches!(outcome, Ok(()) | Err(ThreadError::Closed)));
    }
}

/// A background task may keep its own command sender after every host handle is gone; that
/// sender must not keep a running Owner alive, not even with a model step in flight.
#[tokio::test]
async fn a_retained_background_sender_does_not_keep_a_running_owner_alive() {
    let started = CancellationToken::new();
    let thread = AgentHost::start(
        "retained-running".into(),
        DynModelSession::new(BlockingModel {
            started: started.clone(),
        }),
    )
    .unwrap();
    install_idle_controls(&thread).await;
    // The retained background sender, plus a turn taken straight from the queue: awaiting a
    // host handle would keep that handle, and its lifetime token, alive for the whole turn.
    let commands = thread.commands.clone();
    let final_current = thread.final_current.clone();
    let (reply, receipt) = oneshot::channel();
    thread
        .commands
        .send(
            UserCommand::Turn(
                TurnInput {
                    turn_id: "running".into(),
                    attempt_prefix: "attempt".into(),
                    content: vec![ContextContent::Text { text: "go".into() }],
                    max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                    cancellation: CancellationToken::new(),
                },
                reply,
            )
            .into(),
        )
        .expect("the fixture queue stays open");
    tokio::time::timeout(Duration::from_secs(10), started.cancelled())
        .await
        .expect("the submitted turn must reach the model");
    drop(thread);

    tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
        .await
        .expect("a running Turn must not keep the Owner alive");
    assert!(final_current.borrow().is_some());

    let result = tokio::time::timeout(Duration::from_secs(10), receipt)
        .await
        .expect("the accepted turn must settle")
        .expect("the Owner answers the turn it took");
    assert!(matches!(result, Err(ThreadError::Cancelled)));
}

#[tokio::test]
async fn internal_settlement_still_runs_while_the_owner_is_closing() {
    let entered = CancellationToken::new();
    let release = CancellationToken::new();
    let thread = AgentHost::start(
        "closing-settlement".into(),
        DynModelSession::new(BlockingCloseModel {
            entered: entered.clone(),
            release: release.clone(),
        }),
    )
    .unwrap();
    let closing = tokio::spawn({
        let thread = thread.clone();
        async move { thread.close().await }
    });
    entered.cancelled().await;
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closing);

    // An internal settlement command must still be answered while the close machine runs.
    let (reply, receipt) = oneshot::channel();
    thread
        .commands
        .send(LoopEvent::RetryToolCleanup(reply).into())
        .unwrap();
    assert!(receipt.await.unwrap().is_ok());

    release.cancel();
    closing.await.unwrap().unwrap();
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
}

#[tokio::test]
async fn concurrent_close_waiters_all_settle_once_and_a_delete_upgrade_joins_them() {
    let entered = CancellationToken::new();
    let release = CancellationToken::new();
    let thread = AgentHost::start(
        "close-waiters".into(),
        DynModelSession::new(BlockingCloseModel {
            entered: entered.clone(),
            release: release.clone(),
        }),
    )
    .unwrap();
    let first = tokio::spawn({
        let thread = thread.clone();
        async move { thread.close().await }
    });
    entered.cancelled().await;

    // Both extra waiters are enqueued while the close machine is still parked, so they join
    // the same machine instead of racing its exit.
    let (second_reply, second) = oneshot::channel();
    thread
        .commands
        .send(UserCommand::Close(ClosePurpose::Preserve, second_reply).into())
        .unwrap();
    let (third_reply, third) = oneshot::channel();
    thread
        .commands
        .send(UserCommand::Close(ClosePurpose::Delete, third_reply).into())
        .unwrap();

    release.cancel();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    third.await.unwrap().unwrap();
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
}

#[tokio::test]
async fn close_if_idle_and_a_concurrent_submit_cannot_both_win() {
    let thread = AgentHost::start_current("idle-close-race".into(), None).unwrap();
    let idle = tokio::spawn({
        let thread = thread.clone();
        async move { thread.close_if_idle().await }
    });
    let submitted = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .submit_input(
                    ThreadInput {
                        id: "race-input".into(),
                        purpose: InputPurpose::Message,
                        payload: OpaquePayload::text("race"),
                        context: vec![ContextContent::Text {
                            text: "race".into(),
                        }],
                    },
                    None,
                )
                .await
        }
    });
    let idle = idle.await.unwrap();
    let submitted = submitted.await.unwrap();

    assert!(
        !(matches!(idle, Ok(true)) && submitted.is_ok()),
        "an admitted idle close and an accepted input must not both win"
    );
    if thread.snapshot().lifecycle != ThreadLifecycle::Closed {
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_closed_owner_exits_instead_of_spinning_and_returns_later_commands() {
    let thread = AgentHost::start_current("no-spin".into(), None).unwrap();
    let commands = thread.commands.clone();
    thread.close().await.unwrap();

    tokio::time::timeout(Duration::from_secs(10), commands.exited().cancelled())
        .await
        .expect("a closed Owner must return instead of spinning");

    // The queue is closed, so later commands come back to their sender untouched.
    let (reply, mut receipt) = oneshot::channel();
    let returned = commands
        .send(LoopEvent::RetryToolCleanup(reply).into())
        .unwrap_err();
    assert!(matches!(returned, OwnerCommand::Runtime(_)));
    assert!((&mut receipt).now_or_never().is_none());
}

#[derive(Debug, Default)]
struct CountingTool {
    closes: Arc<AtomicUsize>,
}

struct CountingToolInstance(Arc<CountingTool>);

impl Tool for CountingToolInstance {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("counting", "Counts its own resource release")
                .expect("valid definition")
        });
        &DEFINITION
    }

    async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput::text("ok".into()))
    }

    async fn close(&self) -> Result<(), ToolError> {
        self.0.closes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn registered_tool_resources_are_released_exactly_once() {
    let probe = Arc::new(CountingTool::default());
    let instance = CountingToolInstance(Arc::clone(&probe));
    let registration =
        Registration::prepare("counting".into(), instance.definition().clone(), false).unwrap();
    let thread = AgentHost::start_current("release-once".into(), None).unwrap();
    thread
        .register_tools(vec![registration.attach(ToolHandle::new(instance))])
        .await
        .unwrap();

    thread.close().await.unwrap();
    assert_eq!(probe.closes.load(Ordering::SeqCst), 1);

    // A repeated close reports the closed queue and never releases the resources again.
    let _ = thread.close().await;
    assert_eq!(probe.closes.load(Ordering::SeqCst), 1);
}

/// What one queued command's receipt shows once its batch is gone.
#[derive(Debug)]
enum Settled {
    Applied,
    Rejected(ThreadError),
    /// The sender was dropped without an answer: exactly the leak the batch guard prevents.
    Disconnected,
    Pending,
}

/// Watches one receipt. Each observer is called once, so a second settlement cannot hide.
type Observer = Box<dyn FnMut() -> Settled>;

fn observer<T: 'static>(mut receipt: oneshot::Receiver<Result<T, ThreadError>>) -> Observer {
    // `try_recv` instead of polling: every poll of a `oneshot` spends the task's coop budget,
    // so a loop over a thousand receipts read `Pending` past the first 128.
    Box::new(move || match receipt.try_recv() {
        Err(oneshot::error::TryRecvError::Empty) => Settled::Pending,
        Ok(Ok(_)) => Settled::Applied,
        Ok(Err(error)) => Settled::Rejected(error),
        Err(oneshot::error::TryRecvError::Closed) => Settled::Disconnected,
    })
}

/// A command that carries its own position, so one receipt proves the FIFO order.
fn plain(index: usize) -> (OwnerCommand, Observer) {
    let (reply, receipt) = oneshot::channel();
    let command: OwnerCommand = if index.is_multiple_of(2) {
        LoopEvent::ResumeStorage {
            generation: index as u64,
            reply,
        }
        .into()
    } else {
        UserCommand::BindWakeKey(format!("probe-{index}"), reply).into()
    };
    (command, observer(receipt))
}

/// The resource-bearing commands a host hands over with a transfer lease.
enum TransferKind {
    Register,
    Retire,
    Bundle,
}

/// The sender-side lease production keeps until its receipt lands.
struct Transfer {
    index: usize,
    batch: crate::tool::opaque::RegistrationBatch,
    probe: Arc<CountingTool>,
}

fn counting_registration() -> (Registration, Arc<CountingTool>) {
    let probe = Arc::new(CountingTool::default());
    let instance = CountingToolInstance(Arc::clone(&probe));
    let registration =
        Registration::prepare("counting".into(), instance.definition().clone(), false).unwrap();
    (registration.attach(ToolHandle::new(instance)), probe)
}

fn transfer_command(
    index: usize,
    kind: TransferKind,
    host: &AgentHost,
) -> (OwnerCommand, Observer, Transfer) {
    let (registration, probe) = counting_registration();
    let batch = crate::tool::opaque::RegistrationBatch::new(vec![registration]);
    let (command, watch): (OwnerCommand, Observer) = match kind {
        TransferKind::Register => {
            let (reply, receipt) = oneshot::channel();
            (
                LoopEvent::RegisterTools(batch.clone(), reply).into(),
                observer(receipt),
            )
        }
        TransferKind::Retire => {
            let (reply, receipt) = oneshot::channel();
            (
                LoopEvent::RetireTools(batch.clone(), reply).into(),
                observer(receipt),
            )
        }
        TransferKind::Bundle => {
            let (reply, receipt) = oneshot::channel();
            let bundle = RuntimeBundle {
                base: host.runtime_bundle_base(&host.snapshot()),
                desired: Arc::from("guard"),
                model: None,
                require_idle: false,
                wait_for_model_before_input: false,
                model_context_revision: None,
                tools: None,
                application: None,
                is_current: Arc::new(|| true),
            };
            (
                LoopEvent::InstallRuntimeBundle(Box::new(bundle), batch.clone(), reply).into(),
                observer(receipt),
            )
        }
    };
    (
        command,
        watch,
        Transfer {
            index,
            batch,
            probe,
        },
    )
}

/// Stands in for the synchronous `apply_command`: it answers the command it was handed and
/// takes what an applied transfer owns, exactly like an open owner.
fn apply_queued(index: usize, command: OwnerCommand, installed: &mut Vec<Vec<Registration>>) {
    match command {
        OwnerCommand::Runtime(event) => match *event {
            LoopEvent::ResumeStorage { generation, reply } => {
                assert_eq!(
                    generation, index as u64,
                    "the guard must hand commands out in FIFO order"
                );
                let _ = reply.send(Ok(()));
            }
            LoopEvent::RegisterTools(batch, reply) | LoopEvent::RetireTools(batch, reply) => {
                installed.push(batch.take().expect("an applied transfer takes its tools"));
                let _ = reply.send(Ok(()));
            }
            other => panic!("unexpected runtime command at {index}: {other:?}"),
        },
        OwnerCommand::User(command) => match *command {
            UserCommand::BindWakeKey(key, reply) => {
                assert_eq!(
                    key,
                    format!("probe-{index}"),
                    "the guard must hand commands out in FIFO order"
                );
                let _ = reply.send(Ok(()));
            }
            other => panic!("unexpected host command at {index}: {other:?}"),
        },
    }
}

#[tokio::test]
async fn an_aborted_batch_rejects_every_command_it_never_applied() {
    const COMMANDS: usize = 1000;
    const REGISTER: usize = 10;
    const RETIRE: usize = 400;
    const BUNDLE: usize = 900;

    for applied in [1_usize, COMMANDS / 2] {
        let host = AgentHost::start_current("batch-guard-abort".into(), None).unwrap();
        let (sender, mut inbox) = command_queue::new();
        let mut observers: Vec<Observer> = Vec::with_capacity(COMMANDS);
        let mut transfers: Vec<Transfer> = Vec::new();
        for index in 0..COMMANDS {
            let mut transfer = None;
            let (command, watch) = match index {
                REGISTER => {
                    let (command, watch, owned) =
                        transfer_command(index, TransferKind::Register, &host);
                    transfer = Some(owned);
                    (command, watch)
                }
                RETIRE => {
                    let (command, watch, owned) =
                        transfer_command(index, TransferKind::Retire, &host);
                    transfer = Some(owned);
                    (command, watch)
                }
                BUNDLE => {
                    let (command, watch, owned) =
                        transfer_command(index, TransferKind::Bundle, &host);
                    transfer = Some(owned);
                    (command, watch)
                }
                _ => plain(index),
            };
            sender.send(command).expect("the fixture queue stays open");
            observers.push(watch);
            if let Some(owned) = transfer {
                transfers.push(owned);
            }
        }

        let mut batch: Vec<OwnerCommand> = Vec::with_capacity(COMMANDS);
        inbox.take_all(&mut batch);
        assert_eq!(batch.len(), COMMANDS);
        let swapped_capacity = batch.capacity();

        let mut installed: Vec<Vec<Registration>> = Vec::new();
        {
            let mut guard = command_queue::CommandBatchGuard::new(&mut batch);
            for index in 0..applied {
                let command = guard
                    .take_next()
                    .expect("the guard still holds the queued commands");
                apply_queued(index, command, &mut installed);
                // `run` awaits `consume_budget` right here, so an abort at this point leaves
                // every later command to the guard's Drop.
            }
            // The next command is still the guard's duty: nothing settled it yet.
            assert!(
                matches!((*observers[applied])(), Settled::Pending),
                "an aborted Owner still owes the command after its applied prefix"
            );
        }
        assert!(
            batch.is_empty(),
            "the dropped guard handed the batch back without a command"
        );
        assert_eq!(
            batch.capacity(),
            swapped_capacity,
            "the loop must keep reusing the swapped buffer instead of reallocating"
        );

        // The guard settles receipts only: it takes no transfer lease and releases no tool.
        for transfer in &transfers {
            assert_eq!(
                transfer.probe.closes.load(Ordering::SeqCst),
                0,
                "the guard must not release the tools of command {}",
                transfer.index
            );
        }

        // Nothing is lost and nothing is settled twice: an applied command keeps its own
        // answer, and every unapplied one is refused with `Closed` instead of a disconnect.
        for (index, watch) in observers.iter_mut().enumerate() {
            let settled = (*watch)();
            if index < applied {
                assert!(
                    matches!(settled, Settled::Applied),
                    "applied command {index} shows {settled:?}"
                );
            } else {
                assert!(
                    matches!(settled, Settled::Rejected(ThreadError::Closed)),
                    "unapplied command {index} must be refused with Closed, not {settled:?}"
                );
            }
        }

        // The cleanup a refused transfer still owns on its own side.
        for transfer in &transfers {
            if transfer.index < applied {
                assert!(
                    transfer.batch.take().is_none(),
                    "an applied transfer already handed its tools over"
                );
                continue;
            }
            let tools = transfer
                .batch
                .take()
                .expect("a refused transfer keeps its tools for its own cleanup");
            assert!(
                transfer.batch.take().is_none(),
                "a RegistrationBatch hands its tools over exactly once"
            );
            crate::tool::opaque::close_rejected(tools)
                .await
                .expect("the refused candidate closes cleanly");
        }

        // The registry releases what an applied transfer installed, exactly once.
        for tools in installed {
            crate::tool::opaque::close_rejected(tools)
                .await
                .expect("the installed tools close cleanly");
        }
        for transfer in &transfers {
            assert_eq!(
                transfer.probe.closes.load(Ordering::SeqCst),
                1,
                "command {} must release its tools exactly once",
                transfer.index
            );
        }

        host.close().await.unwrap();
    }
}

#[tokio::test]
async fn a_fully_applied_batch_is_recycled_without_rejecting_anything() {
    const COMMANDS: usize = 1000;
    let (sender, mut inbox) = command_queue::new();
    let mut observers: Vec<Observer> = Vec::with_capacity(COMMANDS);
    for index in 0..COMMANDS {
        let (command, watch) = plain(index);
        sender.send(command).expect("the fixture queue stays open");
        observers.push(watch);
    }

    let mut batch: Vec<OwnerCommand> = Vec::with_capacity(4096);
    inbox.take_all(&mut batch);
    let swapped_capacity = batch.capacity();
    let mut installed: Vec<Vec<Registration>> = Vec::new();
    {
        let mut guard = command_queue::CommandBatchGuard::new(&mut batch);
        for index in 0..COMMANDS {
            let command = guard
                .take_next()
                .expect("the guard holds every queued command");
            apply_queued(index, command, &mut installed);
        }
        assert!(
            guard.take_next().is_none(),
            "a fully applied batch owes nothing"
        );
    }
    assert!(batch.is_empty(), "the recycled buffer holds no command");
    assert_eq!(
        batch.capacity(),
        swapped_capacity,
        "the loop must keep reusing the swapped buffer instead of reallocating"
    );
    assert!(installed.is_empty(), "a plain command owns no resource");

    for (index, watch) in observers.iter_mut().enumerate() {
        let settled = (*watch)();
        assert!(
            matches!(settled, Settled::Applied),
            "command {index} must stay applied, not {settled:?}"
        );
    }
}

/// How many commands the test queues before it lets the Owner swap them all at once.
const ABORT_PENDING: usize = 1000;
/// The small group that only arrives after the Owner already swapped its batch.
const ABORT_LATE: usize = 3;

/// A light command with its own receipt, so one settlement proves whether the Owner applied it.
fn light(index: usize) -> (OwnerCommand, Observer) {
    let (reply, receipt) = oneshot::channel();
    (
        UserCommand::BindWakeKey(format!("abort-{index}"), reply).into(),
        observer(receipt),
    )
}

/// A real host transfer: production `AgentHost` API, production cleanup task, and a probe on
/// the tool's own release.
struct HostTransfer {
    probe: Arc<CountingTool>,
    task: tokio::task::JoinHandle<Result<(), ThreadError>>,
}

fn runtime_bundle_with(host: &AgentHost, tool: Registration) -> RuntimeBundle {
    RuntimeBundle {
        base: host.runtime_bundle_base(&host.snapshot()),
        desired: Arc::from("abort"),
        model: None,
        require_idle: false,
        wait_for_model_before_input: false,
        model_context_revision: None,
        tools: Some(RuntimeTools {
            registrations: vec![tool],
            binding: RuntimeBinding::new(()),
            facts: Vec::new(),
        }),
        application: None,
        is_current: Arc::new(|| true),
    }
}

fn spawn_transfer(host: &AgentHost, kind: TransferKind) -> HostTransfer {
    let (registration, probe) = counting_registration();
    let host = host.clone();
    let task = tokio::spawn(async move {
        match kind {
            TransferKind::Register => host.register_tools(vec![registration]).await,
            TransferKind::Retire => host.retire_tools(vec![registration]).await,
            TransferKind::Bundle => host
                .apply_runtime_update(runtime_bundle_with(&host, registration))
                .await
                .map(|_| ()),
        }
    });
    HostTransfer { probe, task }
}

/// Waits until the shared buffer holds `expected` commands. It advances the runtime instead
/// of guessing a duration, and the Owner stays parked at its own gate while it runs.
async fn wait_for_pending(commands: &command_queue::CommandSender, expected: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while commands.pending_len() < expected {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the queued commands reach the shared buffer");
}

async fn settle_cleanup_tasks() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

/// Interrupts the real Owner task while it still owns the rest of its own swapped batch.
///
/// Every gate is a `Notify` barrier, never a sleep: the Owner parks before the swap until the
/// whole backlog is queued, and parks again right after it applied `abort_after` commands.
async fn abort_the_owner_mid_batch(abort_after: usize, drop_a_caller: bool) {
    let host = AgentHost::start_current("owner-abort".into(), None).unwrap();
    // Nothing yielded yet on this current-thread runtime, so both gates are installed before
    // the Owner task's first poll.
    host.commands.control().park_before_take();
    host.commands.control().park_after_apply(abort_after);

    // The applied prefix: light commands whose own receipts prove what the Owner really took.
    let mut batch: Vec<(usize, Observer)> = Vec::with_capacity(ABORT_PENDING);
    for index in 0..abort_after {
        let (command, watch) = light(index);
        host.commands
            .send(command)
            .expect("the fixture queue stays open");
        batch.push((index, watch));
    }

    // The suffix the Owner never reaches mixes plain commands with real host transfers. Every
    // transfer sits after the abort point, so no applied command owns a resource here.
    let mut transfers: Vec<HostTransfer> = Vec::new();
    let suffix_end = ABORT_PENDING - usize::from(drop_a_caller);
    for index in abort_after..suffix_end {
        match index - abort_after {
            1 => transfers.push(spawn_transfer(&host, TransferKind::Register)),
            2 => transfers.push(spawn_transfer(&host, TransferKind::Retire)),
            3 => transfers.push(spawn_transfer(&host, TransferKind::Bundle)),
            _ => {
                let (command, watch) = light(index);
                host.commands
                    .send(command)
                    .expect("the fixture queue stays open");
                batch.push((index, watch));
            }
        }
    }

    // One transfer whose caller disappears after its own successful enqueue.
    let dropped_caller = if drop_a_caller {
        let (registration, probe) = counting_registration();
        let mut transfer = Box::pin(host.register_tools(vec![registration]));
        assert!(
            futures::poll!(&mut transfer).is_pending(),
            "a transfer waits for the receipt it does not have yet"
        );
        Some((probe, transfer))
    } else {
        None
    };

    wait_for_pending(&host.commands, ABORT_PENDING).await;
    assert_eq!(
        host.commands.pending_len(),
        ABORT_PENDING,
        "the parked Owner has not taken a single command yet"
    );
    let dropped_probe = dropped_caller.as_ref().map(|(probe, _)| Arc::clone(probe));
    drop(dropped_caller);

    host.commands.control().release_before_take();
    tokio::time::timeout(
        Duration::from_secs(10),
        host.commands.control().wait_after_apply_parked(),
    )
    .await
    .expect("the Owner parks right after its applied prefix");
    assert_eq!(
        host.commands.pending_len(),
        0,
        "the Owner really swapped the whole backlog out of the shared buffer"
    );
    if let Some(owed) = batch.iter().position(|(index, _)| *index >= abort_after) {
        let (_, watch) = &mut batch[owed];
        assert!(
            matches!((*watch)(), Settled::Pending),
            "the local batch still owes the command after the applied prefix"
        );
    }

    // A small group that only arrives after the swap: the closed inbox, not the local guard,
    // must refuse it.
    let mut late: Vec<Observer> = Vec::with_capacity(ABORT_LATE);
    for offset in 0..ABORT_LATE {
        let (command, watch) = light(ABORT_PENDING + offset);
        host.commands
            .send(command)
            .expect("the queue stays open while the Owner is parked");
        late.push(watch);
    }
    assert_eq!(
        host.commands.pending_len(),
        ABORT_LATE,
        "a command sent after the swap waits in the shared buffer"
    );

    host.commands.control().abort_owner();
    tokio::time::timeout(Duration::from_secs(10), host.commands.exited().cancelled())
        .await
        .expect("the interrupted Owner closes its inbox");

    // Production cleans up every refused transfer; the test never releases a tool itself.
    for transfer in &mut transfers {
        let result = tokio::time::timeout(Duration::from_secs(10), &mut transfer.task)
            .await
            .expect("every cleanup task finishes")
            .expect("no cleanup task panics");
        assert!(
            matches!(result, Err(ThreadError::Closed)),
            "a refused transfer reports the closed owner: {result:?}"
        );
    }
    if let Some(probe) = &dropped_probe {
        tokio::time::timeout(Duration::from_secs(10), async {
            while probe.closes.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a transfer whose caller dropped still releases its tools");
    }
    settle_cleanup_tasks().await;

    // Nothing is lost and nothing is settled twice: the applied prefix keeps its own answer
    // and every unapplied command is refused with an explicit `Closed`.
    for (index, watch) in batch.iter_mut() {
        let settled = (*watch)();
        if *index < abort_after {
            assert!(
                matches!(settled, Settled::Applied),
                "applied command {index} shows {settled:?}"
            );
        } else {
            assert!(
                matches!(settled, Settled::Rejected(ThreadError::Closed)),
                "unapplied command {index} must be refused with Closed, not {settled:?}"
            );
        }
    }
    for (offset, watch) in late.iter_mut().enumerate() {
        let settled = (*watch)();
        assert!(
            matches!(settled, Settled::Rejected(ThreadError::Closed)),
            "late command {offset} must be refused by the closed inbox, not {settled:?}"
        );
    }

    for transfer in &transfers {
        assert_eq!(
            transfer.probe.closes.load(Ordering::SeqCst),
            1,
            "a refused transfer releases its tools exactly once"
        );
    }
    if let Some(probe) = &dropped_probe {
        assert_eq!(
            probe.closes.load(Ordering::SeqCst),
            1,
            "a transfer whose caller dropped releases its tools exactly once"
        );
    }

    // The queue is closed, so a later send comes back to its own sender untouched.
    let (reply, mut receipt) = oneshot::channel();
    let returned = host
        .commands
        .send(UserCommand::BindWakeKey("after-close".into(), reply).into())
        .expect_err("a closed queue refuses a new command");
    assert!(matches!(returned, OwnerCommand::User(_)));
    assert!((&mut receipt).now_or_never().is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn an_interrupted_owner_rejects_the_rest_of_its_batch_after_one_command() {
    tokio::time::timeout(Duration::from_secs(60), abort_the_owner_mid_batch(1, false))
        .await
        .expect("the interrupted Owner settles everything it owed");
}

#[tokio::test(flavor = "current_thread")]
async fn an_interrupted_owner_rejects_the_rest_of_its_batch_mid_batch() {
    tokio::time::timeout(
        Duration::from_secs(60),
        abort_the_owner_mid_batch(500, false),
    )
    .await
    .expect("the interrupted Owner settles everything it owed");
}

#[tokio::test(flavor = "current_thread")]
async fn an_interrupted_owner_still_cleans_up_a_transfer_whose_caller_dropped() {
    tokio::time::timeout(Duration::from_secs(60), abort_the_owner_mid_batch(1, true))
        .await
        .expect("the interrupted Owner settles everything it owed");
}

/// Interrupts the real Owner at the after-swap gate, before it applied a single command.
///
/// The batch guard owns the whole swapped batch from the swap on, so an abort here must reject
/// every command of that batch with an explicit `Closed` and release every transfer's tools
/// exactly once, instead of leaving the receipts disconnected. The same gate without an abort
/// must leave the loop healthy for the next round.
async fn abort_the_owner_at_the_after_swap_gate() {
    let host = AgentHost::start_current("owner-abort-before-apply".into(), None).unwrap();
    // Nothing yielded yet on this current-thread runtime, so both gates are installed before
    // the Owner task's first poll.
    host.commands.control().park_before_take();
    host.commands.control().park_after_swap();

    // One swapped batch that mixes light commands with all three resource-bearing protocols.
    // No command here is ever applied, so none of them owns a resource when the abort lands.
    let mut batch: Vec<(usize, Observer)> = Vec::with_capacity(ABORT_PENDING);
    let mut transfers: Vec<HostTransfer> = Vec::with_capacity(3);
    for index in 0..ABORT_PENDING {
        match index {
            1 => transfers.push(spawn_transfer(&host, TransferKind::Register)),
            2 => transfers.push(spawn_transfer(&host, TransferKind::Retire)),
            3 => transfers.push(spawn_transfer(&host, TransferKind::Bundle)),
            _ => {
                let (command, watch) = light(index);
                host.commands
                    .send(command)
                    .expect("the fixture queue stays open");
                batch.push((index, watch));
            }
        }
    }

    wait_for_pending(&host.commands, ABORT_PENDING).await;
    assert_eq!(
        host.commands.pending_len(),
        ABORT_PENDING,
        "the parked Owner has not taken a single command yet"
    );

    host.commands.control().release_before_take();
    tokio::time::timeout(
        Duration::from_secs(10),
        host.commands.control().wait_after_swap_parked(),
    )
    .await
    .expect("the Owner parks right after swapping the whole batch");
    assert_eq!(
        host.commands.pending_len(),
        0,
        "the Owner really swapped the whole backlog out of the shared buffer"
    );
    let swapped = host.commands.control().loop_stats();
    assert_eq!(swapped.swaps, 1, "the backlog took exactly one swap");
    assert_eq!(swapped.last_swap_len, ABORT_PENDING);
    assert_eq!(
        swapped.applied, 0,
        "the after-swap gate parks the Owner before its first applied command"
    );
    let (first_index, first_watch) = batch
        .first_mut()
        .expect("the swapped batch still holds the light commands");
    assert!(
        matches!((*first_watch)(), Settled::Pending),
        "the guard still owes the swapped batch, starting with command {first_index}"
    );

    // A small group that only arrives after the swap: the closed inbox, not the local guard,
    // must refuse it.
    let mut late: Vec<Observer> = Vec::with_capacity(ABORT_LATE);
    for offset in 0..ABORT_LATE {
        let (command, watch) = light(ABORT_PENDING + offset);
        host.commands
            .send(command)
            .expect("the queue stays open while the Owner is parked");
        late.push(watch);
    }
    assert_eq!(
        host.commands.pending_len(),
        ABORT_LATE,
        "a command sent after the swap waits in the shared buffer"
    );

    host.commands.control().abort_owner();
    tokio::time::timeout(Duration::from_secs(10), host.commands.exited().cancelled())
        .await
        .expect("the interrupted Owner closes its inbox");

    // Production cleans up every refused transfer; the test never releases a tool itself.
    for transfer in &mut transfers {
        let result = tokio::time::timeout(Duration::from_secs(10), &mut transfer.task)
            .await
            .expect("every cleanup task finishes")
            .expect("no cleanup task panics");
        assert!(
            matches!(result, Err(ThreadError::Closed)),
            "a refused transfer reports the closed owner: {result:?}"
        );
    }
    settle_cleanup_tasks().await;

    // Nothing is applied, nothing is lost and nothing is settled twice: the abort leaves the
    // whole swapped batch to the guard, which refuses every command with `Closed`.
    assert_eq!(
        host.commands.control().loop_stats().applied,
        0,
        "an abort before the first apply never applies a command"
    );
    for (index, watch) in batch.iter_mut() {
        let settled = (*watch)();
        assert!(
            matches!(settled, Settled::Rejected(ThreadError::Closed)),
            "swapped command {index} must be refused with Closed, not {settled:?}"
        );
    }
    for (offset, watch) in late.iter_mut().enumerate() {
        let settled = (*watch)();
        assert!(
            matches!(settled, Settled::Rejected(ThreadError::Closed)),
            "late command {offset} must be refused by the closed inbox, not {settled:?}"
        );
    }
    for transfer in &transfers {
        assert_eq!(
            transfer.probe.closes.load(Ordering::SeqCst),
            1,
            "a refused transfer releases its tools exactly once"
        );
    }

    // The queue is closed, so a later send comes back to its own sender untouched.
    let (reply, mut receipt) = oneshot::channel();
    let returned = host
        .commands
        .send(UserCommand::BindWakeKey("after-close".into(), reply).into())
        .expect_err("a closed queue refuses a new command");
    assert!(matches!(returned, OwnerCommand::User(_)));
    assert!((&mut receipt).now_or_never().is_none());

    // The same gate without an abort keeps the loop healthy: releasing it applies its batch,
    // and the following round still swaps and answers a fresh command.
    let control = AgentHost::start_current("owner-after-swap-release".into(), None).unwrap();
    control.commands.control().park_after_swap();
    let mut released = Vec::with_capacity(4);
    for index in 0..4 {
        let (reply, receipt) = oneshot::channel();
        control
            .commands
            .send(UserCommand::BindWakeKey(format!("released-{index}"), reply).into())
            .expect("the control queue stays open");
        released.push(receipt);
    }
    wait_for_pending(&control.commands, 4).await;
    tokio::time::timeout(
        Duration::from_secs(10),
        control.commands.control().wait_after_swap_parked(),
    )
    .await
    .expect("the control Owner parks right after its swap");
    control.commands.control().release_after_swap();
    for (index, receipt) in released.into_iter().enumerate() {
        let answer = tokio::time::timeout(Duration::from_secs(10), receipt)
            .await
            .expect("a released batch command is answered");
        assert!(
            matches!(answer, Ok(Ok(()))),
            "released command {index} must be applied exactly once: {answer:?}"
        );
    }
    let (reply, receipt) = oneshot::channel();
    control
        .commands
        .send(UserCommand::BindWakeKey("next-round".into(), reply).into())
        .expect("the control queue stays open for the next round");
    let answer = tokio::time::timeout(Duration::from_secs(10), receipt)
        .await
        .expect("the next round answers its own command");
    assert!(
        matches!(answer, Ok(Ok(()))),
        "the next round must apply its command: {answer:?}"
    );
    assert_eq!(
        control.commands.control().loop_stats().swaps,
        2,
        "the next round took its own swap"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn an_interrupted_owner_rejects_the_swapped_batch_before_any_command_is_applied() {
    tokio::time::timeout(
        Duration::from_secs(60),
        abort_the_owner_at_the_after_swap_gate(),
    )
    .await
    .expect("the interrupted Owner settles everything it owed");
}

/// One mixed lightweight command of the backlog diagnostics with its own receipt.
///
/// `ResumeStorage` is a no-op while no storage recovery is pending; `BindWakeKey` cycles over
/// 64 keys so the wake registry stays bounded even for a 100000-command backlog.
fn diagnostic_command(index: usize) -> (OwnerCommand, oneshot::Receiver<Result<(), ThreadError>>) {
    let (reply, receipt) = oneshot::channel();
    let command: OwnerCommand = if index.is_multiple_of(2) {
        LoopEvent::ResumeStorage {
            generation: index as u64,
            reply,
        }
        .into()
    } else {
        UserCommand::BindWakeKey(format!("diag-{}", index % 64), reply).into()
    };
    (command, receipt)
}

fn diagnostic_command_body_bytes(command: &OwnerCommand) -> usize {
    match command {
        OwnerCommand::User(command) => match &**command {
            UserCommand::BindWakeKey(key, _) => key.len(),
            _ => 0,
        },
        OwnerCommand::Runtime(_) => 0,
    }
}

fn print_stage(stage: &str, count: usize, logical_bytes: usize, extra: &str) {
    println!(
        "report=owner_phase_accounting stage={stage} count={count} logical_body_bytes={logical_bytes} note=logical_payload_bytes_are_not_allocator_rss {extra}"
    );
}

struct StageRow {
    stage: &'static str,
    count: usize,
    logical_bytes: usize,
}

/// Snapshot-derived phase accounting. Bodies are counted once per stable identity; the
/// lightweight fixture keeps no model history, so its ledgers hold identities only.
fn snapshot_stage_rows(host: &AgentHost) -> Vec<StageRow> {
    let snapshot = host.snapshot();
    let mut input_ids = std::collections::HashSet::new();
    let mut input_bytes = 0_usize;
    let mut pending_inputs = 0_usize;
    for record in snapshot.inputs.iter() {
        if record.state == crate::thread::input::InputState::Pending {
            pending_inputs += 1;
        }
        if input_ids.insert(record.input.id.clone()) {
            input_bytes += record.input.payload.byte_len();
        }
    }
    let mut inbox_ids = std::collections::HashSet::new();
    let mut inbox_bytes = 0_usize;
    for record in snapshot.inbox.iter() {
        if inbox_ids.insert(record.message.id.clone()) {
            inbox_bytes += record.message.payload.byte_len();
        }
    }
    vec![
        StageRow {
            stage: "accepted_unconsumed_inputs",
            count: pending_inputs,
            logical_bytes: input_bytes,
        },
        StageRow {
            stage: "accepted_unconsumed_inbox",
            count: snapshot.inbox.len(),
            logical_bytes: inbox_bytes,
        },
        StageRow {
            stage: "wake_messages_unconsumed",
            count: usize::try_from(
                snapshot
                    .wake_messages_through
                    .saturating_sub(snapshot.consumed_messages),
            )
            .unwrap_or(usize::MAX),
            logical_bytes: 0,
        },
        StageRow {
            stage: "running_tasks",
            count: snapshot.tasks.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "running_execution",
            count: usize::from(snapshot.execution.is_some()),
            logical_bytes: 0,
        },
        StageRow {
            stage: "running_turns",
            count: snapshot.turns.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "unfinished_attempts",
            count: snapshot.attempts.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "business_slots_permissions",
            count: snapshot.permissions.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "business_slots_extensions",
            count: snapshot.extensions.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "business_slots_interactions",
            count: snapshot.interactions.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "business_slots_runtime_facts",
            count: snapshot.runtime_facts.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "history_cache_live_calls",
            count: snapshot.live_calls.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "history_cache_attempt_ids",
            count: snapshot.attempt_ids.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "history_cache_terminal_inputs",
            count: snapshot.terminal_inputs.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "history_cache_consumed_message_identities",
            count: snapshot.consumed_message_identities.len(),
            logical_bytes: 0,
        },
        StageRow {
            stage: "history_cache_deliveries",
            count: snapshot.deliveries.len(),
            logical_bytes: 0,
        },
    ]
}

fn print_snapshot_stage_rows(host: &AgentHost, source: &str) {
    for row in snapshot_stage_rows(host) {
        print_stage(row.stage, row.count, row.logical_bytes, source);
    }
}

fn assert_idle_snapshot(host: &AgentHost) {
    let snapshot = host.snapshot();
    assert!(snapshot.inputs.is_empty(), "the fixture submits no inputs");
    assert!(
        snapshot.inbox.is_empty(),
        "the fixture submits no inbox messages"
    );
    assert!(
        snapshot.tasks.is_empty(),
        "the fixture starts no background tasks"
    );
    assert!(snapshot.turns.is_empty(), "the fixture runs no turns");
    assert!(
        snapshot.attempts.is_empty(),
        "the fixture runs no model attempts"
    );
    assert!(
        snapshot.execution.is_none(),
        "the fixture owns no execution"
    );
    assert!(
        snapshot.permissions.is_empty(),
        "the fixture holds no business permission slot"
    );
    assert_eq!(
        snapshot.wake_messages_through, snapshot.consumed_messages,
        "every accepted message is consumed"
    );
}

async fn owner_command_backlog_case(count: usize) {
    let host = AgentHost::start_current("owner-command-backlog".into(), None).unwrap();
    host.commands.control().park_before_take();
    host.commands.control().park_after_apply(count);

    let mut receipts = Vec::with_capacity(count);
    let mut logical_bytes = 0_usize;
    for index in 0..count {
        let (command, receipt) = diagnostic_command(index);
        logical_bytes += diagnostic_command_body_bytes(&command);
        host.commands
            .send(command)
            .expect("the backlog queue stays open while the Owner is parked");
        receipts.push(receipt);
    }
    let pending = host.commands.pending_buffer_stats();
    assert_eq!(
        pending.len, count,
        "the parked Owner takes nothing before the gate release"
    );
    assert_eq!(host.commands.pending_len(), count);
    print_stage(
        "unsent",
        0,
        logical_bytes,
        "all commands were constructed and sent synchronously before the release",
    );
    print_stage(
        "shared_pending",
        pending.len,
        logical_bytes,
        &format!(
            "capacity={} capacity_times_size_of_owner_command={} size_of_owner_command={}",
            pending.capacity,
            pending.owner_command_bytes(),
            std::mem::size_of::<OwnerCommand>()
        ),
    );
    print_stage(
        "pending_receipts",
        receipts.len(),
        0,
        "the test fixture holds every unsettled oneshot receiver",
    );
    print_snapshot_stage_rows(&host, "from_thread_snapshot_while_owner_parked");

    let release_at = Instant::now();
    host.commands.control().release_before_take();
    let last = receipts
        .pop()
        .expect("a non-empty backlog has a last receipt");
    let answer = tokio::time::timeout(Duration::from_secs(60), last)
        .await
        .expect("the Owner drains the whole backlog within the test timeout");
    match answer {
        Ok(Ok(())) => {}
        other => panic!("the last command must be applied exactly once: {other:?}"),
    }
    let recovery = release_at.elapsed();
    tokio::time::timeout(
        Duration::from_secs(30),
        host.commands.control().wait_after_apply_parked(),
    )
    .await
    .expect("the Owner parks right after applying the whole first batch");
    let stats = host.commands.control().loop_stats();
    assert_eq!(
        stats.swaps, 1,
        "one swap must cover the entire queued backlog"
    );
    assert_eq!(
        stats.last_swap_len, count,
        "the first batch must carry every queued command"
    );
    assert_eq!(stats.max_swap_len, count);
    assert_eq!(stats.applied, count);
    assert_eq!(
        host.commands.pending_len(),
        0,
        "the swap moved every command out of the shared buffer"
    );
    for (index, receipt) in receipts.iter_mut().enumerate() {
        match receipt.try_recv() {
            Ok(Ok(())) => {}
            other => panic!("command {index} must be answered exactly once: {other:?}"),
        }
    }
    println!(
        "report=owner_command_backlog commands={count} swaps={} first_batch={} max_swapped_capacity={} peak_shared_len={} peak_shared_capacity={} shared_capacity_bytes={} local_batch_capacity={} local_batch_capacity_bytes={} recovery_ms={:.3} size_of_owner_command={}",
        stats.swaps,
        stats.last_swap_len,
        stats.max_swapped_capacity,
        pending.len,
        pending.capacity,
        pending.owner_command_bytes(),
        stats.last_swapped_capacity,
        stats
            .last_swapped_capacity
            .saturating_mul(std::mem::size_of::<OwnerCommand>()),
        recovery.as_secs_f64() * 1000.0,
        std::mem::size_of::<OwnerCommand>()
    );
    print_stage(
        "swapped_applied_batch",
        stats.last_swap_len,
        logical_bytes,
        &format!(
            "local_batch_capacity={} local_batch_capacity_times_size_of_owner_command={}",
            stats.last_swapped_capacity,
            stats
                .last_swapped_capacity
                .saturating_mul(std::mem::size_of::<OwnerCommand>())
        ),
    );

    host.commands.control().release_after_apply();
    assert_idle_snapshot(&host);
    let keep = host.commands.clone();
    drop(host);
    tokio::time::timeout(Duration::from_secs(10), keep.exited().cancelled())
        .await
        .expect("the Owner exits after its handles are gone");
    assert_eq!(keep.pending_buffer_stats().capacity, 0);
}

#[test]
#[ignore = "diagnostic report: run with --ignored --nocapture --test-threads=1"]
fn owner_command_backlog_report() {
    for count in [10_000_usize, 100_000] {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a current-thread runtime for the backlog diagnostic");
        runtime.block_on(owner_command_backlog_case(count));
    }
}

async fn owner_buffer_accounting_case() {
    const BACKLOG: usize = 100_000;
    const SMALL_ROUNDS: usize = 10;
    const SMALL_BATCH: usize = 8;
    let host = AgentHost::start_current("owner-buffer-accounting".into(), None).unwrap();
    let control = host.commands.control();
    control.park_before_take();
    control.park_after_swap();
    control.park_after_apply(BACKLOG);

    // Stage 1: commands constructed but not yet sent.
    let mut unsent = Vec::with_capacity(BACKLOG);
    let mut logical_bytes = 0_usize;
    for index in 0..BACKLOG {
        let (command, receipt) = diagnostic_command(index);
        logical_bytes += diagnostic_command_body_bytes(&command);
        unsent.push((command, receipt));
    }
    print_stage(
        "unsent",
        unsent.len(),
        logical_bytes,
        &format!(
            "fixture_vec_capacity={} note_commands_are_boxed_and_receivers_are_held_by_the_fixture",
            unsent.capacity()
        ),
    );

    // Stage 2: the parked Owner leaves every command in the shared pending Vec.
    let mut receipts = Vec::with_capacity(BACKLOG);
    for (command, receipt) in unsent.drain(..) {
        host.commands
            .send(command)
            .expect("the backlog queue stays open while the Owner is parked");
        receipts.push(receipt);
    }
    let pending = host.commands.pending_buffer_stats();
    assert_eq!(pending.len, BACKLOG);
    assert_eq!(host.commands.pending_len(), BACKLOG);
    let pending_peak_capacity = pending.capacity;
    print_stage(
        "shared_pending",
        pending.len,
        logical_bytes,
        &format!(
            "capacity={} capacity_times_size_of_owner_command={} size_of_owner_command={}",
            pending.capacity,
            pending.owner_command_bytes(),
            std::mem::size_of::<OwnerCommand>()
        ),
    );
    print_stage(
        "pending_receipts",
        receipts.len(),
        0,
        "the test fixture holds every unsettled oneshot receiver",
    );
    print_snapshot_stage_rows(&host, "from_thread_snapshot_while_owner_parked");

    // Stage 3: release the pre-swap gate; the Owner swaps everything and parks before apply.
    let release_at = Instant::now();
    control.release_before_take();
    tokio::time::timeout(Duration::from_secs(30), control.wait_after_swap_parked())
        .await
        .expect("the Owner parks right after swapping the whole backlog");
    let swapped = control.loop_stats();
    assert_eq!(swapped.swaps, 1);
    assert_eq!(swapped.last_swap_len, BACKLOG);
    assert_eq!(swapped.max_swap_len, BACKLOG);
    assert_eq!(host.commands.pending_len(), 0);
    let pending_after_swap = host.commands.pending_buffer_stats();
    print_stage(
        "swapped_unprocessed_batch",
        swapped.last_swap_len,
        logical_bytes,
        &format!(
            "local_batch_capacity={} local_batch_capacity_times_size_of_owner_command={} shared_pending_capacity_after_swap={} shared_pending_capacity_bytes_after_swap={} release_to_swap_ms={:.3}",
            swapped.last_swapped_capacity,
            swapped
                .last_swapped_capacity
                .saturating_mul(std::mem::size_of::<OwnerCommand>()),
            pending_after_swap.capacity,
            pending_after_swap.owner_command_bytes(),
            release_at.elapsed().as_secs_f64() * 1000.0
        ),
    );

    // Stage 4: apply the backlog and verify every receipt exactly once.
    control.release_after_swap();
    let last = receipts.pop().expect("the backlog has a last receipt");
    let answer = tokio::time::timeout(Duration::from_secs(120), last)
        .await
        .expect("the Owner drains the backlog within the test timeout");
    match answer {
        Ok(Ok(())) => {}
        other => panic!("the last backlog command must be applied exactly once: {other:?}"),
    }
    let recovery = release_at.elapsed();
    tokio::time::timeout(Duration::from_secs(30), control.wait_after_apply_parked())
        .await
        .expect("the Owner parks after applying the whole backlog");
    let drained = control.loop_stats();
    assert_eq!(drained.applied, BACKLOG);
    for (index, receipt) in receipts.iter_mut().enumerate() {
        match receipt.try_recv() {
            Ok(Ok(())) => {}
            other => panic!("backlog command {index} must be answered exactly once: {other:?}"),
        }
    }
    control.release_after_apply();
    tokio::time::timeout(Duration::from_secs(10), async {
        while control.loop_stats().retained_batch_capacity < BACKLOG {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the local batch records its retained capacity after the backlog round");
    let after_backlog = control.loop_stats();
    assert_eq!(after_backlog.swaps, 1, "the backlog took exactly one swap");
    assert_eq!(host.commands.pending_len(), 0);
    print_stage(
        "drained",
        0,
        0,
        &format!(
            "max_local_batch_capacity={} retained_local_batch_capacity={} retained_local_batch_capacity_bytes={} shared_pending_capacity_after_drain={} shared_pending_capacity_bytes_after_drain={} recovery_ms={:.3}",
            after_backlog.max_swapped_capacity,
            after_backlog.retained_batch_capacity,
            after_backlog
                .retained_batch_capacity
                .saturating_mul(std::mem::size_of::<OwnerCommand>()),
            host.commands.pending_buffer_stats().capacity,
            host.commands.pending_buffer_stats().owner_command_bytes(),
            recovery.as_secs_f64() * 1000.0
        ),
    );
    print_stage(
        "pending_receipts",
        0,
        0,
        "every backlog receipt settled exactly once",
    );

    // Stage 5: ten alternating small rounds on the real Owner; round 0 carries the marked
    // user command and records the real Owner apply/reconcile/advance phase timestamps.
    let mut small_rounds = Vec::with_capacity(SMALL_ROUNDS);
    for round in 0..SMALL_ROUNDS {
        if round == 0 {
            control.install_marker_prefix("marker-");
            control.enable_phase_probe();
        }
        control.park_after_swap();
        let mut round_receipts = Vec::with_capacity(SMALL_BATCH);
        let mut marker = None;
        for offset in 0..SMALL_BATCH {
            if round == 0 && offset == 0 {
                let (reply, receipt) = oneshot::channel();
                let command: OwnerCommand =
                    UserCommand::BindWakeKey("marker-0".into(), reply).into();
                let tq = Instant::now();
                host.commands
                    .send(command)
                    .expect("the marked command is queued while the Owner is idle");
                let ts = Instant::now();
                marker = Some((receipt, tq, ts));
                continue;
            }
            let index = round * SMALL_BATCH + offset;
            let (command, receipt) = diagnostic_command(index);
            host.commands
                .send(command)
                .expect("the small round commands are queued synchronously");
            round_receipts.push(receipt);
        }
        tokio::time::timeout(Duration::from_secs(10), control.wait_after_swap_parked())
            .await
            .expect("the Owner swaps the small batch and parks before apply");
        let swapped = control.loop_stats();
        let shared = host.commands.pending_buffer_stats();
        assert_eq!(shared.len, 0, "the swap leaves the shared buffer empty");
        assert_eq!(swapped.last_swap_len, SMALL_BATCH);
        small_rounds.push((swapped.last_swapped_capacity, shared.capacity));
        println!(
            "report=owner_buffer_round round={round} swapped_len={} local_batch_capacity={} local_batch_capacity_bytes={} shared_pending_capacity={} shared_pending_capacity_bytes={}",
            swapped.last_swap_len,
            swapped.last_swapped_capacity,
            swapped
                .last_swapped_capacity
                .saturating_mul(std::mem::size_of::<OwnerCommand>()),
            shared.capacity,
            shared.owner_command_bytes()
        );
        control.release_after_swap();
        if let Some((receipt, tq, ts)) = marker {
            let answer = tokio::time::timeout(Duration::from_secs(10), receipt)
                .await
                .expect("the marked command is answered within the test timeout");
            let t1 = Instant::now();
            match answer {
                Ok(Ok(())) => {}
                other => panic!("the marked command must be answered once: {other:?}"),
            }
            let ta = control
                .marked_apply_at()
                .expect("the real Owner records when the marked command reached apply");
            println!(
                "report=owner_phase_marker source=real_owner tq_to_ts_us={:.3} tq_to_ta_us={:.3} ts_before_ta={} ta_to_t1_us={:.3} tq_to_t1_us={:.3}",
                ts.saturating_duration_since(tq).as_secs_f64() * 1_000_000.0,
                ta.saturating_duration_since(tq).as_secs_f64() * 1_000_000.0,
                ts < ta,
                t1.saturating_duration_since(ta).as_secs_f64() * 1_000_000.0,
                t1.saturating_duration_since(tq).as_secs_f64() * 1_000_000.0
            );
        }
        for receipt in round_receipts {
            let answer = tokio::time::timeout(Duration::from_secs(10), receipt)
                .await
                .expect("a small round command is answered within the test timeout");
            match answer {
                Ok(Ok(())) => {}
                other => panic!("a small round command must be answered once: {other:?}"),
            }
        }
        if round == 0 {
            control.disable_phase_probe();
            let phases = control.phase_stats();
            println!(
                "report=owner_phase_probe source=real_owner_loop swap_count={} swap_total_us={:.3} swap_max_us={:.3} apply_count={} apply_total_us={:.3} apply_max_us={:.3} reconcile_count={} reconcile_total_us={:.3} reconcile_max_us={:.3} advance_count={} advance_total_us={:.3} advance_max_us={:.3}",
                phases.swap.count,
                phases.swap.total.as_secs_f64() * 1_000_000.0,
                phases.swap.max.as_secs_f64() * 1_000_000.0,
                phases.apply.count,
                phases.apply.total.as_secs_f64() * 1_000_000.0,
                phases.apply.max.as_secs_f64() * 1_000_000.0,
                phases.reconcile.count,
                phases.reconcile.total.as_secs_f64() * 1_000_000.0,
                phases.reconcile.max.as_secs_f64() * 1_000_000.0,
                phases.advance.count,
                phases.advance.total.as_secs_f64() * 1_000_000.0,
                phases.advance.max.as_secs_f64() * 1_000_000.0
            );
        }
    }
    assert_eq!(small_rounds.len(), SMALL_ROUNDS);
    let peak_local = small_rounds
        .iter()
        .map(|(local, _)| *local)
        .max()
        .unwrap_or(0);
    let peak_shared = small_rounds
        .iter()
        .map(|(_, shared)| *shared)
        .max()
        .unwrap_or(0);
    let final_local = small_rounds.last().map(|(local, _)| *local).unwrap_or(0);
    let final_shared = small_rounds.last().map(|(_, shared)| *shared).unwrap_or(0);
    assert_eq!(host.commands.pending_len(), 0, "every small round drained");
    // Let the Owner finish the last round and record its retained capacity, so the values
    // below are the settled result of the ten rounds.
    let expected_retained = small_rounds.last().map(|(local, _)| *local).unwrap_or(0);
    tokio::time::timeout(Duration::from_secs(10), async {
        while control.loop_stats().retained_batch_capacity != expected_retained {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Owner finishes the last small round and records its retained capacity");
    print_stage(
        "buffer_summary",
        SMALL_ROUNDS,
        logical_bytes,
        &format!(
            "backlog_commands={BACKLOG} peak_shared_pending_len={} peak_shared_pending_capacity={} peak_local_batch_capacity={} final_shared_pending_capacity={} final_local_batch_capacity={} size_of_owner_command={}",
            BACKLOG,
            pending_peak_capacity,
            peak_local.max(peak_shared),
            final_shared,
            final_local,
            std::mem::size_of::<OwnerCommand>()
        ),
    );
    print_stage(
        "pending_receipts",
        0,
        0,
        "every small round receipt and the marked command settled exactly once",
    );
    assert_idle_snapshot(&host);
    print_snapshot_stage_rows(&host, "from_thread_snapshot_after_small_rounds");

    // Stage 6: keep a strong sender and end the Owner; the shared capacity and the local
    // batch must be released even though the strong sender stays alive.
    let keep = host.commands.clone();
    let before_close = host.commands.pending_buffer_stats();
    let before_close_stats = control.loop_stats();
    drop(host);
    tokio::time::timeout(Duration::from_secs(10), keep.exited().cancelled())
        .await
        .expect("the Owner exits after its handles are gone");
    let closed_pending = keep.pending_buffer_stats();
    let closed_stats = keep.control().loop_stats();
    assert_eq!(closed_pending.len, 0);
    assert_eq!(
        closed_pending.capacity, 0,
        "the retained shared pending buffer must be released on close even with a live sender"
    );
    assert!(
        closed_stats.batch_drops >= 1,
        "the owner-local batch must be dropped with its task"
    );
    assert_eq!(
        closed_stats.retained_batch_capacity, before_close_stats.retained_batch_capacity,
        "the retained local batch capacity was recorded before the task dropped"
    );
    print_stage(
        "shared_pending_after_close",
        closed_pending.len,
        0,
        &format!(
            "capacity_before_close={} retained_capacity_before_close_bytes={} capacity_after_close={} capacity_bytes_after_close={}",
            before_close.capacity,
            before_close.owner_command_bytes(),
            closed_pending.capacity,
            closed_pending.owner_command_bytes()
        ),
    );
    print_stage(
        "local_batch_after_close",
        closed_stats.batch_drops,
        0,
        &format!(
            "local_batch_drops={} retained_local_batch_capacity_before_drop={} note_drop_probe_runs_when_the_owner_future_drops_its_batch",
            closed_stats.batch_drops, before_close_stats.retained_batch_capacity
        ),
    );
    print_stage(
        "pending_receipts_after_close",
        0,
        0,
        "all receipts were consumed and no command remained in either buffer",
    );
    print_stage(
        "running_tasks_after_close",
        0,
        0,
        "this fixture starts no model, tool or background task",
    );
}

#[test]
#[ignore = "diagnostic report: run with --ignored --nocapture --test-threads=1"]
fn owner_buffer_accounting_report() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread runtime for the buffer accounting diagnostic");
    runtime.block_on(owner_buffer_accounting_case());
}
