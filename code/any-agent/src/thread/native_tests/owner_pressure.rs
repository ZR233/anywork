//! Real Owner suspension under the crate-private asynchronous `OwnerTestControl` barriers.
use super::*;

/// Bounded wait for one Owner barrier, one receipt and one Owner exit.
const PRESSURE_GATE_TIMEOUT: Duration = Duration::from_secs(60);
const PRESSURE_REPORT_BYTES: usize = 64;

/// One reliable Inbox report of the fixed bounded body.
fn reliable_report(index: usize) -> inbox::ThreadMessage {
    let mut body = format!("pressure-report-{index} ");
    while body.len() < PRESSURE_REPORT_BYTES {
        body.push('x');
    }
    assert_eq!(
        body.len(),
        PRESSURE_REPORT_BYTES,
        "the report body keeps its bounded size"
    );
    inbox::ThreadMessage {
        id: format!("pressure-report-{index}"),
        source_id: "tool:pressure".into(),
        kind: crate::context::AgentMessageKind::Report,
        payload: OpaquePayload::text(body.as_str()),
        context: vec![ContextContent::Text { text: body.into() }],
    }
}

/// One reliable report command together with its caller's own receipt.
fn report_command(index: usize) -> (OwnerCommand, oneshot::Receiver<Result<u64, ThreadError>>) {
    let (reply, receipt) = oneshot::channel();
    (
        LoopEvent::Message(reliable_report(index), inbox::MessageWake::None, reply).into(),
        receipt,
    )
}

/// Waits until the shared buffer holds `expected` commands. The parked Owner takes nothing while
/// the test yields, so this advances the runtime instead of guessing a duration.
async fn wait_shared_pending(commands: &command_queue::CommandSender, expected: usize) {
    tokio::time::timeout(PRESSURE_GATE_TIMEOUT, async {
        while commands.pending_len() < expected {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the queued commands reach the shared buffer");
}

/// Asserts that a command that was never applied settled with an explicit `Closed` answer.
fn expect_closed(receipt: &mut oneshot::Receiver<Result<u64, ThreadError>>, what: &str) {
    match receipt.try_recv() {
        Ok(Err(ThreadError::Closed)) => {}
        Ok(Ok(sequence)) => {
            panic!("{what} was applied as sequence {sequence} instead of settling Closed")
        }
        Ok(Err(error)) => panic!("{what} must settle with an explicit Closed, not {error:?}"),
        Err(oneshot::error::TryRecvError::Empty) => panic!("{what} still owes its receipt"),
        Err(oneshot::error::TryRecvError::Closed) => {
            panic!("{what} disconnected its sender instead of answering Closed")
        }
    }
}
#[tokio::test(start_paused = true)]
async fn paused_owner_preserves_per_caller_order_after_release() {
    for (callers, updates) in [(1_usize, 2_usize), (3, 3)] {
        let total = callers * updates;
        let host = AgentHost::start_current(format!("owner-pressure-callers-{callers}"), None)
            .expect("the pressure host starts");
        // Nothing yielded yet on this current-thread runtime, so the gate is installed before the
        // Owner's first poll: its first loop iteration parks before it takes any command.
        let commands = host.commands.clone();
        commands.control().park_before_take();

        let mut running = Vec::with_capacity(callers);
        for caller in 0..callers {
            let commands = commands.clone();
            running.push(tokio::spawn(async move {
                let mut sequences = Vec::with_capacity(updates);
                for update in 0..updates {
                    let index = caller * updates + update;
                    let (command, receipt) = report_command(index);
                    commands
                        .send(command)
                        .expect("the fixture queue stays open");
                    let sequence = match receipt.await {
                        Ok(Ok(sequence)) => sequence,
                        Ok(Err(error)) => {
                            panic!("report {index} must be accepted, not rejected: {error:?}")
                        }
                        Err(_) => {
                            panic!("report {index} lost its sender instead of answering Closed")
                        }
                    };
                    sequences.push(sequence);
                }
                sequences
            }));
        }

        // The closed gate holds one command per caller and admits nothing.
        wait_shared_pending(&commands, callers).await;
        let parked = commands.control().loop_stats();
        assert_eq!(parked.swaps, 0, "the parked Owner took no batch");
        assert_eq!(parked.applied, 0, "the parked Owner applied no command");
        assert!(
            host.snapshot().inbox.is_empty(),
            "a parked Owner admits no report"
        );
        assert_eq!(host.snapshot().inbox_sequence, 0);
        assert!(
            running.iter().all(|task| !task.is_finished()),
            "every caller still waits for its one receipt"
        );

        commands.control().release_before_take();

        let mut admitted = Vec::with_capacity(total);
        let mut received = 0_usize;
        for (caller, task) in running.into_iter().enumerate() {
            let sequences = tokio::time::timeout(PRESSURE_GATE_TIMEOUT, task)
                .await
                .expect("every caller finishes after the release")
                .expect("no caller panics");
            // One caller awaits each receipt before it sends the next, so its own admission
            // sequences are strictly increasing. Concurrent callers interleave in whatever order
            // the Owner admitted their reports, so only that per-caller order is guaranteed.
            assert_eq!(
                sequences.len(),
                updates,
                "caller {caller} receives exactly one receipt per report it queued"
            );
            for pair in sequences.windows(2) {
                assert!(
                    pair[0] < pair[1],
                    "caller {caller} receives its own admission sequences in increasing order, not {} then {}",
                    pair[0],
                    pair[1]
                );
            }
            received += sequences.len();
            admitted.extend(sequences);
        }
        assert_eq!(received, total, "every queued report carries one receipt");

        // Across callers the admission sequences are unique and gapless, so no report was lost or
        // admitted twice; they are not ordered by caller because the callers ran concurrently.
        admitted.sort_unstable();
        assert_eq!(
            admitted,
            (1..=total as u64).collect::<Vec<_>>(),
            "every queued report is admitted exactly once: no gap and no repeat across callers"
        );

        let after = commands.control().loop_stats();
        assert_eq!(after.batch_drops, 0, "the batch guard dropped no command");
        assert_eq!(
            after.applied, total,
            "every queued report was applied exactly once"
        );
        assert!(
            after.max_swap_len <= callers,
            "one reliable caller holds at most one unconfirmed command: a batch took {} with {callers} callers",
            after.max_swap_len
        );
        assert_eq!(
            commands.pending_len(),
            0,
            "nothing stays pending after the release"
        );
        let snapshot = host.snapshot();
        assert_eq!(snapshot.inbox_sequence, total as u64);
        assert_eq!(
            snapshot.inbox.len(),
            total,
            "every admitted report waits for a consumer"
        );
        assert_eq!(
            snapshot.consumed_messages, 0,
            "the fixture runs no consumer for the admitted reports"
        );
        host.close().await.expect("the pressure host closes");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn paused_owner_drains_one_complete_batch() {
    let backlog = 8;
    let host = AgentHost::start_current(format!("owner-pressure-backlog-{backlog}"), None)
        .expect("the pressure host starts");
    let commands = host.commands.clone();
    // Installed before the Owner's first poll: its first loop iteration parks before the swap,
    // and it parks again right after the last applied command of the released batch.
    let control = commands.control();
    control.park_before_take();
    control.park_after_apply(backlog);

    let mut receipts = Vec::with_capacity(backlog);
    for index in 0..backlog {
        let (command, receipt) = report_command(index);
        commands
            .send(command)
            .expect("the backlog queue stays open while the Owner is parked");
        receipts.push(receipt);
    }
    assert_eq!(
        commands.pending_len(),
        backlog,
        "the parked Owner took nothing before the release"
    );
    let parked = control.loop_stats();
    assert_eq!(parked.swaps, 0, "the parked Owner swapped nothing yet");
    assert_eq!(parked.applied, 0, "the parked Owner applied nothing yet");
    let frozen = host.snapshot();
    assert!(frozen.inbox.is_empty(), "a parked Owner admits no record");
    assert_eq!(frozen.inbox_sequence, 0);
    assert!(
        matches!(
            receipts[0].try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ),
        "the parked Owner answered no receipt yet"
    );

    control.release_before_take();
    let first = tokio::time::timeout(PRESSURE_GATE_TIMEOUT, &mut receipts[0])
        .await
        .expect("the released Owner answers the first record within the bound")
        .expect("the first receipt is answered instead of disconnected")
        .unwrap_or_else(|error| panic!("the first record must be admitted: {error:?}"));
    assert_eq!(
        first, 1,
        "the first queued record is the first admitted one"
    );
    tokio::time::timeout(PRESSURE_GATE_TIMEOUT, control.wait_after_apply_parked())
        .await
        .expect("the Owner applies the whole backlog and parks after its last command");

    let drained = control.loop_stats();
    assert_eq!(drained.swaps, 1, "the whole backlog took exactly one swap");
    assert_eq!(
        drained.last_swap_len, backlog,
        "the released swap carried every queued record"
    );
    assert_eq!(drained.max_swap_len, backlog);
    assert_eq!(
        drained.applied, backlog,
        "every queued record was applied exactly once"
    );
    assert_eq!(drained.batch_drops, 0, "the batch guard dropped no record");
    assert_eq!(
        commands.pending_len(),
        0,
        "the swap moved every record out of the shared buffer"
    );

    for (index, receipt) in receipts.iter_mut().enumerate().skip(1) {
        match receipt.try_recv() {
            Ok(Ok(sequence)) => assert_eq!(
                sequence,
                index as u64 + 1,
                "admission keeps the FIFO order of the paused backlog: record {index}"
            ),
            other => panic!("record {index} must be answered exactly once, not {other:?}"),
        }
    }
    let snapshot = host.snapshot();
    assert_eq!(
        snapshot.inbox_sequence, backlog as u64,
        "every paused record was admitted exactly once"
    );
    assert_eq!(
        snapshot.inbox.len(),
        backlog,
        "no paused record was lost or duplicated"
    );
    assert_eq!(
        snapshot.consumed_messages, 0,
        "the fixture runs no consumer"
    );
    for (position, record) in snapshot.inbox.iter().enumerate() {
        assert_eq!(record.sequence, position as u64 + 1);
        assert_eq!(record.message.id, format!("pressure-report-{position}"));
    }
    control.release_after_apply();
    host.close().await.expect("the pressure host closes");
}

/// The batch guard owns a swapped-but-unapplied batch: interrupting the parked Owner settles every
/// un-applied reliable report with an explicit `Closed` answer instead of dropping its sender.
#[tokio::test(flavor = "current_thread")]
async fn parked_owner_settles_unapplied_reliable_reports_with_closed() {
    const BATCH: usize = 16;
    const LATE: usize = 4;
    let host = AgentHost::start_current("owner-pressure-guard".into(), None)
        .expect("the pressure host starts");
    let commands = host.commands.clone();
    // Both gates are installed before the Owner's first poll, so the whole batch below is swapped
    // in one round and the Owner parks before it applies a single command.
    let control = commands.control();
    control.park_before_take();
    control.park_after_swap();

    let mut receipts = Vec::with_capacity(BATCH);
    for index in 0..BATCH {
        let (command, receipt) = report_command(index);
        commands
            .send(command)
            .expect("the fixture queue stays open");
        receipts.push(receipt);
    }
    wait_shared_pending(&commands, BATCH).await;
    assert_eq!(
        commands.pending_len(),
        BATCH,
        "the parked Owner has not taken a single record yet"
    );

    control.release_before_take();
    tokio::time::timeout(PRESSURE_GATE_TIMEOUT, control.wait_after_swap_parked())
        .await
        .expect("the Owner swaps the whole batch and parks before apply");
    let swapped = control.loop_stats();
    assert_eq!(swapped.swaps, 1, "the batch took exactly one swap");
    assert_eq!(swapped.last_swap_len, BATCH);
    assert_eq!(
        swapped.applied, 0,
        "the after-swap gate parks the Owner before its first applied command"
    );
    assert_eq!(
        commands.pending_len(),
        0,
        "the swap moved the whole batch out of the shared buffer"
    );
    let swapped_snapshot = host.snapshot();
    assert!(
        swapped_snapshot.inbox.is_empty(),
        "a swapped but unapplied batch admits no record"
    );
    assert_eq!(swapped_snapshot.inbox_sequence, 0);
    for (index, receipt) in receipts.iter_mut().enumerate() {
        assert!(
            matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "the swapped batch still owes the receipt of record {index}"
        );
    }

    // Records that arrive after the swap wait in the shared buffer; the closed inbox, not the
    // batch guard, must refuse them.
    let mut late = Vec::with_capacity(LATE);
    for index in BATCH..BATCH + LATE {
        let (command, receipt) = report_command(index);
        commands
            .send(command)
            .expect("the queue stays open while the Owner is parked");
        late.push(receipt);
    }
    assert_eq!(
        commands.pending_len(),
        LATE,
        "a record sent after the swap waits in the shared buffer"
    );

    control.abort_owner();
    tokio::time::timeout(PRESSURE_GATE_TIMEOUT, commands.exited().cancelled())
        .await
        .expect("the interrupted Owner closes its inbox");

    // Nothing is applied, nothing is lost and nothing disconnects: every un-applied record settles
    // with its own explicit `Closed` answer.
    assert_eq!(
        control.loop_stats().applied,
        0,
        "an abort before the first apply never applies a record"
    );
    for (index, receipt) in receipts.iter_mut().enumerate() {
        expect_closed(receipt, &format!("swapped record {index}"));
    }
    for (offset, receipt) in late.iter_mut().enumerate() {
        expect_closed(receipt, &format!("late record {offset}"));
    }
    let dropped = control.loop_stats();
    assert!(
        dropped.batch_drops >= 1,
        "the batch guard really dropped the batch it still owned"
    );
    assert_eq!(
        dropped.applied, 0,
        "no record of the interrupted batch was applied"
    );
    assert_eq!(commands.pending_len(), 0);
    let refused = host.snapshot();
    assert!(
        refused.inbox.is_empty(),
        "no refused record reaches the Inbox"
    );
    assert_eq!(refused.inbox_sequence, 0);
}
