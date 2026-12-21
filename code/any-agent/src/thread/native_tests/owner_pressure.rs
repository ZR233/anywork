//! Real Owner suspension under the crate-private asynchronous `OwnerTestControl` barriers.
//!
//! The integration report cannot reach the `#[cfg(test)]` Owner gates, so the half of the
//! pressure review that needs the Owner itself to be paused lives here. The real Owner task parks
//! at its own loop gates while reliable callers and a large reliable Inbox backlog accumulate;
//! the release then measures T1/T2, the batch-guard invariants and the remaining pending work.
//!
//! Every synchronization point is a `Notify` barrier the Owner itself awaits, and every wait is
//! bounded by a timeout. No test sleeps to guess a state: the parked window is proven by the
//! shared buffer depth, the Owner loop statistics and the receipts nobody answered yet.
use super::*;

/// Bounded wait for one Owner barrier, one receipt and one Owner exit.
const PRESSURE_GATE_TIMEOUT: Duration = Duration::from_secs(60);
/// Bounded wait for the released backlog to apply and answer every record it took.
const PRESSURE_DRAIN_TIMEOUT: Duration = Duration::from_secs(300);
/// Declared memory ceiling of the paused reliable Inbox backlog: a wrong constant fails the test
/// instead of queueing more pending bytes than the fixture is allowed to hold.
const PRESSURE_BACKLOG_BYTES_LIMIT: u64 = 64 * 1024 * 1024;
/// Bounded body of one reliable report, so the paused backlog's memory is this constant times the
/// number of queued records instead of a per-record surprise.
const PRESSURE_REPORT_BYTES: usize = 64;
/// How long the gate really holds the Owner before its release, in virtual time. T1 and T2 are
/// measured from the release, so neither may reach it: a metric that started at the caller's send
/// would always be at least this long and fail instead of hiding the parked window.
const PRESSURE_GATE_HOLD: Duration = Duration::from_secs(600);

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

/// What one reliable caller collected: only its own admission sequences, in the order the Owner
/// answered them, plus the wall and runtime clocks at its first and last answered receipt.
struct CallerAnswers {
    sequences: Vec<u64>,
    first_wall: std::time::Instant,
    last_wall: std::time::Instant,
    first_virtual: tokio::time::Instant,
    last_virtual: tokio::time::Instant,
}

/// 1 and 100 reliable callers while the Owner itself is really parked before its batch swap.
///
/// Each caller awaits its own receipt, so while the gate is closed every caller holds exactly one
/// unconfirmed report in the shared buffer and nothing is admitted. The gate is then held for a
/// virtual ten minutes before the release.
///
/// T1 (release to the first answered receipt) and T2 (release to every caller finished) start at
/// the release and are measured with the real wall clock, so they are real microseconds even
/// though the runtime clock is paused. The paused runtime clock has one job: it proves the gate
/// really held the Owner for the declared virtual pause, and that neither metric was taken from
/// the caller's send instead of the release, because such a measurement would contain that whole
/// pause and fail the comparison below.
#[tokio::test(start_paused = true)]
async fn paused_owner_answers_one_and_a_hundred_reliable_callers_after_release() {
    for (callers, updates) in [(1_usize, 1_000_usize), (100, 100)] {
        let total = callers * updates;
        assert!(
            total as u64 * PRESSURE_REPORT_BYTES as u64 <= PRESSURE_BACKLOG_BYTES_LIMIT,
            "the fixture stays inside its declared memory ceiling"
        );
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
                let mut first_wall = None;
                let mut last_wall = None;
                let mut first_virtual = None;
                let mut last_virtual = None;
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
                    let wall = std::time::Instant::now();
                    let clock = tokio::time::Instant::now();
                    first_wall.get_or_insert(wall);
                    first_virtual.get_or_insert(clock);
                    last_wall = Some(wall);
                    last_virtual = Some(clock);
                    sequences.push(sequence);
                }
                CallerAnswers {
                    sequences,
                    first_wall: first_wall.expect("a caller answers at least once"),
                    last_wall: last_wall.expect("a caller answers at least once"),
                    first_virtual: first_virtual.expect("a caller answers at least once"),
                    last_virtual: last_virtual.expect("a caller answers at least once"),
                }
            }));
        }

        // The closed gate holds one command per caller and admits nothing.
        wait_shared_pending(&commands, callers).await;
        assert_eq!(
            commands.pending_buffer_stats().len,
            callers,
            "every reliable caller holds exactly one unconfirmed report in the shared buffer"
        );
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

        let hold_started = tokio::time::Instant::now();
        tokio::time::advance(PRESSURE_GATE_HOLD).await;
        let released_clock = tokio::time::Instant::now();
        let released_wall = std::time::Instant::now();
        let paused = released_clock.saturating_duration_since(hold_started);
        assert!(
            paused >= PRESSURE_GATE_HOLD,
            "the gate really held the Owner for the declared virtual pause: {paused:?}"
        );
        assert!(
            host.snapshot().inbox.is_empty(),
            "a still parked Owner admits nothing after the pause"
        );
        assert_eq!(commands.pending_len(), callers);
        commands.control().release_before_take();

        let mut admitted = Vec::with_capacity(total);
        let mut first_wall: Option<std::time::Instant> = None;
        let mut last_wall: Option<std::time::Instant> = None;
        let mut first_clock: Option<tokio::time::Instant> = None;
        let mut last_clock: Option<tokio::time::Instant> = None;
        let mut received = 0_usize;
        for (caller, task) in running.into_iter().enumerate() {
            let CallerAnswers {
                sequences,
                first_wall: caller_first_wall,
                last_wall: caller_last_wall,
                first_virtual: caller_first_clock,
                last_virtual: caller_last_clock,
            } = tokio::time::timeout(PRESSURE_GATE_TIMEOUT, task)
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
            first_wall = Some(match first_wall {
                Some(current) => current.min(caller_first_wall),
                None => caller_first_wall,
            });
            last_wall = Some(match last_wall {
                Some(current) => current.max(caller_last_wall),
                None => caller_last_wall,
            });
            first_clock = Some(match first_clock {
                Some(current) => current.min(caller_first_clock),
                None => caller_first_clock,
            });
            last_clock = Some(match last_clock {
                Some(current) => current.max(caller_last_clock),
                None => caller_last_clock,
            });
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

        // T1 and T2 start at the release and are measured with the real wall clock.
        let t1 = first_wall
            .expect("a caller answered")
            .saturating_duration_since(released_wall);
        let t2 = last_wall
            .expect("a caller answered")
            .saturating_duration_since(released_wall);
        assert!(t2 >= t1, "the last answer cannot precede the first one");
        assert!(
            t2 < PRESSURE_GATE_TIMEOUT,
            "the released Owner answers and applies every report inside the bounded wait: T1={t1:?} T2={t2:?}"
        );
        // The same window on the paused runtime clock: it held the Owner for ten virtual minutes,
        // so a T1 or T2 taken from the caller's send would contain that pause and fail here.
        let t1_clock = first_clock.expect("a caller answered") - released_clock;
        let t2_clock = last_clock.expect("a caller answered") - released_clock;
        assert!(
            t1_clock < paused && t2_clock < paused,
            "T1 and T2 start at the release, so neither may contain the parked window: T1={t1_clock:?} T2={t2_clock:?} paused={paused:?}"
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
        assert_eq!(commands.pending_buffer_stats().len, 0);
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
        println!(
            "report=owner_paused_pressure scenario=reliable_callers callers={callers} updates_per_caller={updates} accepted={total} parked_pause_ms={:.3} release_to_first_answer_us={:.3} release_to_all_answers_us={:.3} virtual_release_to_first_answer_us={:.3} virtual_release_to_all_answers_us={:.3} swaps={} max_swap_len={} applied={} batch_drops={} pending_after=0 inbox_sequence={} pending_inbox_records={} note=T1_and_T2_are_wall_clock_from_the_release",
            paused.as_secs_f64() * 1000.0,
            t1.as_secs_f64() * 1_000_000.0,
            t2.as_secs_f64() * 1_000_000.0,
            t1_clock.as_secs_f64() * 1_000_000.0,
            t2_clock.as_secs_f64() * 1_000_000.0,
            after.swaps,
            after.max_swap_len,
            after.applied,
            after.batch_drops,
            snapshot.inbox_sequence,
            snapshot.inbox.len(),
        );
        host.close().await.expect("the pressure host closes");
    }
}

/// 10k and 100k reliable Inbox records accumulated while the Owner itself is parked.
///
/// The Owner parks before its batch swap, so the whole backlog queues in the shared buffer and
/// nothing is admitted yet. The release then takes the entire backlog in one swap, applies it and
/// parks again right after the last applied command. That gives T1 (release to the first answered
/// receipt), T2 (release to every receipt answered and the shared buffer drained) and the exact
/// pending numbers on both sides of the release.
#[tokio::test(flavor = "current_thread")]
async fn paused_owner_drains_ten_thousand_and_hundred_thousand_reliable_records() {
    for backlog in [10_000_usize, 100_000] {
        assert!(
            backlog as u64 * PRESSURE_REPORT_BYTES as u64 <= PRESSURE_BACKLOG_BYTES_LIMIT,
            "the fixture stays inside its declared memory ceiling"
        );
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
        assert_eq!(commands.pending_buffer_stats().len, backlog);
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

        let released = std::time::Instant::now();
        control.release_before_take();
        let first = tokio::time::timeout(PRESSURE_DRAIN_TIMEOUT, &mut receipts[0])
            .await
            .expect("the released Owner answers the first record within the bound")
            .expect("the first receipt is answered instead of disconnected")
            .unwrap_or_else(|error| panic!("the first record must be admitted: {error:?}"));
        let t1 = released.elapsed();
        assert_eq!(
            first, 1,
            "the first queued record is the first admitted one"
        );
        tokio::time::timeout(PRESSURE_DRAIN_TIMEOUT, control.wait_after_apply_parked())
            .await
            .expect("the Owner applies the whole backlog and parks after its last command");
        let t2 = released.elapsed();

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
        assert_eq!(commands.pending_buffer_stats().len, 0);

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
        let pending_bytes = snapshot.inbox.logical_pending_bytes();
        assert!(
            pending_bytes <= PRESSURE_BACKLOG_BYTES_LIMIT,
            "the paused backlog stays inside its declared memory ceiling: {pending_bytes} bytes"
        );
        println!(
            "report=owner_paused_pressure scenario=message_backlog backlog={backlog} accepted={} pending_before_release={backlog} release_to_first_answer_ms={:.3} release_to_drained_ms={:.3} swaps={} last_swap_len={} applied={} batch_drops={} pending_after=0 inbox_sequence={} pending_inbox_records={} logical_pending_bytes={pending_bytes} note=T1_and_T2_start_at_the_release",
            snapshot.inbox_sequence,
            t1.as_secs_f64() * 1000.0,
            t2.as_secs_f64() * 1000.0,
            drained.swaps,
            drained.last_swap_len,
            drained.applied,
            drained.batch_drops,
            snapshot.inbox_sequence,
            snapshot.inbox.len(),
        );
        control.release_after_apply();
        host.close().await.expect("the pressure host closes");
    }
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
    assert_eq!(commands.pending_buffer_stats().len, 0);
    let refused = host.snapshot();
    assert!(
        refused.inbox.is_empty(),
        "no refused record reaches the Inbox"
    );
    assert_eq!(refused.inbox_sequence, 0);
    println!(
        "report=owner_paused_pressure scenario=batch_guard swapped={BATCH} late={LATE} applied=0 batch_drops={} pending_after=0 inbox_sequence=0 note=every_unapplied_record_settles_with_Closed_instead_of_disconnecting",
        dropped.batch_drops,
    );
}
