use super::*;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const SNAPSHOT_WARMUP: usize = 10;
const SNAPSHOT_REPEATS: usize = 100;
const SNAPSHOT_WORKERS: usize = 2;
/// Diagnostic rounds run with the production depth probe switched on.
const SNAPSHOT_DIAGNOSTIC_ROUNDS: usize = 5;
const SNAPSHOT_PREFILL_TOTALS: [usize; 5] = [0, 1, 50, 1000, 10_000];
const SNAPSHOT_BARRIER_PAIRS: [(usize, usize); 4] = [(1, 1), (1, 50), (50, 1), (50, 50)];
const SNAPSHOT_SUSTAINED_PRODUCERS: usize = 2;
const SNAPSHOT_SUSTAINED_TOTAL: usize = 4_000;
/// The marked command whose enqueue-to-receipt time the sustained group reports.
const SNAPSHOT_MARKED_SEQUENCE: usize = SNAPSHOT_SUSTAINED_TOTAL / 2;

type SnapshotReceipt = oneshot::Receiver<Result<(), ThreadError>>;

/// One lightweight business command: both inner protocols, one `()` answer each.
fn snapshot_command(sequence: usize, force_user: bool) -> (OwnerCommand, SnapshotReceipt) {
    let (reply, receipt) = oneshot::channel();
    let command: OwnerCommand = if sequence.is_multiple_of(2) && !force_user {
        LoopEvent::ResumeStorage {
            generation: sequence as u64,
            reply,
        }
        .into()
    } else {
        UserCommand::BindWakeKey(format!("s-{sequence}"), reply).into()
    };
    (command, receipt)
}

/// Stands in for the synchronous `Owner::apply_command`: it answers the command it was handed
/// and reports the sequence that command carries.
fn snapshot_apply(command: OwnerCommand) -> u64 {
    match command {
        OwnerCommand::User(command) => match *command {
            UserCommand::BindWakeKey(key, reply) => {
                let _ = reply.send(Ok(()));
                key.strip_prefix("s-")
                    .and_then(|value| value.parse::<u64>().ok())
                    .expect("a snapshot key carries its own sequence")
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

fn settle_snapshot_receipts(receipts: &mut [SnapshotReceipt]) {
    for receipt in receipts.iter_mut() {
        // `try_recv` instead of polling: every poll of a `oneshot` spends the task's coop
        // budget, so a long report round would read unsent answers as still pending.
        match receipt.try_recv() {
            Ok(Ok(())) => {}
            other => panic!("every command must be answered exactly once: {other:?}"),
        }
    }
}

/// Reads the sequence a snapshot command carries without consuming it, so the marked
/// command's apply start is observable.
fn snapshot_id(command: &OwnerCommand) -> u64 {
    match command {
        OwnerCommand::User(command) => match &**command {
            UserCommand::BindWakeKey(key, _) => key
                .strip_prefix("s-")
                .and_then(|value| value.parse::<u64>().ok())
                .expect("a snapshot key carries its own sequence"),
            other => panic!("unexpected user command: {other:?}"),
        },
        OwnerCommand::Runtime(event) => match &**event {
            LoopEvent::ResumeStorage { generation, .. } => *generation,
            other => panic!("unexpected runtime event: {other:?}"),
        },
    }
}

struct SnapshotState {
    seen: Vec<bool>,
    processed: usize,
    rounds: usize,
    marked: Option<u64>,
    apply_at: Option<Instant>,
    replied_at: Option<Instant>,
    last_round_start: Option<Instant>,
    max_advance_interval: Duration,
    max_batch_depth: usize,
}

impl SnapshotState {
    fn new(total: usize, marked: Option<u64>) -> Self {
        Self {
            seen: vec![false; total],
            processed: 0,
            rounds: 0,
            marked,
            apply_at: None,
            replied_at: None,
            last_round_start: None,
            max_advance_interval: Duration::ZERO,
            max_batch_depth: 0,
        }
    }

    fn record(&mut self, id: u64) {
        let index = usize::try_from(id).expect("a snapshot id fits a usize");
        assert!(index < self.seen.len(), "command {id} was never queued");
        assert!(!self.seen[index], "command {id} was processed twice");
        self.seen[index] = true;
        self.processed += 1;
        if self.marked == Some(id) {
            // The simulated apply sent the reply before returning; this is the reply instant.
            self.replied_at = Some(Instant::now());
        }
    }
}

/// One Owner round: swap the whole shared buffer, apply every command of the batch through the
/// production batch guard and hand the buffer back for the next round.
fn owner_round(
    inbox: &mut command_queue::CommandInbox,
    batch: &mut Vec<OwnerCommand>,
    state: &mut SnapshotState,
) -> (Duration, usize) {
    let started = Instant::now();
    if let Some(previous) = state.last_round_start {
        state.max_advance_interval = state
            .max_advance_interval
            .max(started.saturating_duration_since(previous));
    }
    state.last_round_start = Some(started);
    inbox.take_all(batch);
    let taken = batch.len();
    state.max_batch_depth = state.max_batch_depth.max(taken);
    {
        let mut guard = command_queue::CommandBatchGuard::new(batch);
        while let Some(command) = guard.take_next() {
            let id = snapshot_id(&command);
            if state.marked == Some(id) {
                state.apply_at = Some(Instant::now());
            }
            let applied = snapshot_apply(command);
            assert_eq!(applied, id, "the snapshot command carries its own id");
            state.record(applied);
        }
    }
    state.rounds += 1;
    (started.elapsed(), taken)
}

struct PrefillOutcome {
    batch: Duration,
    taken: usize,
    rounds: usize,
    capacity: usize,
    shared_pending_capacity: usize,
    shared_pending_bytes: usize,
    retained_batch_bytes: usize,
}

/// Queues the whole backlog while the Owner is not running, then times one Owner round from
/// entering `take_all` until every command of the batch is processed.
fn prefill_round(total: usize) -> PrefillOutcome {
    let (sender, mut inbox) = command_queue::new();
    let mut receipts = Vec::with_capacity(total);
    for sequence in 0..total {
        let (command, receipt) = snapshot_command(sequence, false);
        sender.send(command).expect("the report queue stays open");
        receipts.push(receipt);
    }
    assert_eq!(
        inbox.pending_len(),
        total,
        "a prefilled backlog is still unprocessed work"
    );
    let pending_stats = sender.pending_buffer_stats();
    assert_eq!(pending_stats.len, total);

    let mut state = SnapshotState::new(total, None);
    let mut batch: Vec<OwnerCommand> = Vec::new();
    let (duration, taken) = owner_round(&mut inbox, &mut batch, &mut state);
    assert_eq!(taken, total, "the first batch must cover the whole backlog");
    assert_eq!(
        state.processed, total,
        "every prefilled command is processed"
    );
    assert_eq!(
        state.rounds, 1,
        "the original prefix drains in one Owner round"
    );
    assert_eq!(
        inbox.pending_len(),
        0,
        "the first batch leaves nothing behind"
    );
    assert!(
        state.seen.iter().all(|seen| *seen),
        "no command may be lost"
    );
    settle_snapshot_receipts(&mut receipts);
    PrefillOutcome {
        batch: duration,
        taken,
        rounds: state.rounds,
        capacity: batch.capacity(),
        shared_pending_capacity: pending_stats.capacity,
        shared_pending_bytes: pending_stats.owner_command_bytes(),
        retained_batch_bytes: batch
            .capacity()
            .saturating_mul(std::mem::size_of::<OwnerCommand>()),
    }
}

struct BarrierOutcome {
    first_batch: Duration,
    b_in_first_batch: usize,
    second_batch: Duration,
    rounds: usize,
}

/// Group A is queued before the swap; an explicit barrier releases group B only after the
/// consumer swapped, so the first batch may only hold group A.
fn barrier_round(a: usize, b: usize) -> BarrierOutcome {
    let (sender, mut inbox) = command_queue::new();
    let mut receipts = Vec::with_capacity(a + b);
    for sequence in 0..a {
        let (command, receipt) = snapshot_command(sequence, false);
        sender.send(command).expect("the report queue stays open");
        receipts.push(receipt);
    }

    let (release, release_receipt) = std::sync::mpsc::channel::<()>();
    let (appended, appended_receipt) = std::sync::mpsc::channel::<Vec<SnapshotReceipt>>();
    let producer = {
        let sender = sender.clone();
        std::thread::spawn(move || {
            release_receipt
                .recv()
                .expect("the barrier releases group B");
            let mut group_b = Vec::with_capacity(b);
            for offset in 0..b {
                let (command, receipt) = snapshot_command(a + offset, false);
                sender.send(command).expect("the report queue stays open");
                group_b.push(receipt);
            }
            appended
                .send(group_b)
                .expect("the barrier reports the append");
        })
    };

    let mut state = SnapshotState::new(a + b, None);
    let mut batch: Vec<OwnerCommand> = Vec::new();
    let started = Instant::now();
    inbox.take_all(&mut batch);
    let swapped = batch.len();
    release
        .send(())
        .expect("the barrier is released after the swap");
    let group_b = appended_receipt
        .recv()
        .expect("group B is queued after the swap");
    receipts.extend(group_b);

    let mut b_in_first_batch = 0_usize;
    {
        let mut guard = command_queue::CommandBatchGuard::new(&mut batch);
        while let Some(command) = guard.take_next() {
            let id = snapshot_apply(command);
            if usize::try_from(id).expect("a snapshot id fits a usize") >= a {
                b_in_first_batch += 1;
            }
            state.record(id);
        }
    }
    state.rounds += 1;
    let first_batch = started.elapsed();

    assert_eq!(swapped, a, "the swapped batch holds group A only");
    assert_eq!(
        b_in_first_batch, 0,
        "group B must not join the batch that was already swapped"
    );
    assert_eq!(
        state.processed, a,
        "only group A is applied in the first round"
    );

    // Only an advance may take group B.
    let (second_batch, second_taken) = owner_round(&mut inbox, &mut batch, &mut state);
    assert_eq!(second_taken, b, "the advance takes group B");
    assert_eq!(
        state.processed,
        a + b,
        "both groups are processed exactly once"
    );
    assert_eq!(
        state.rounds, 2,
        "the original prefix needs two Owner rounds"
    );
    assert_eq!(inbox.pending_len(), 0, "the advance leaves nothing behind");
    assert!(
        state.seen.iter().all(|seen| *seen),
        "no command may be lost"
    );
    producer.join().expect("the barrier producer never panics");
    settle_snapshot_receipts(&mut receipts);
    BarrierOutcome {
        first_batch,
        b_in_first_batch,
        second_batch,
        rounds: state.rounds,
    }
}

struct SnapshotMarked {
    send: Duration,
    enqueue_to_apply: Duration,
    apply_to_reply: Duration,
    tq_to_reply: Duration,
    ts_before_ta: bool,
}

struct SustainedOutcome {
    batch_hist: command_queue::LatencyHistogram,
    interval_hist: command_queue::LatencyHistogram,
    marked: Option<SnapshotMarked>,
    sent: usize,
    processed: usize,
    drained: bool,
    rounds: usize,
    wall: Duration,
    peak_depth: Option<usize>,
    peak_capacity: usize,
    max_batch_depth: usize,
    max_advance_interval: Duration,
}

/// Independent producers keep topping the queue up while the Owner drains it on the real
/// clock. One marked user command carries a receipt, so its enqueue-to-answer time shows how
/// long a command waits behind the backlog.
async fn sustained_round(diagnostic: bool) -> SustainedOutcome {
    let (sender, mut inbox) = command_queue::new();
    let mark_stamp = Arc::new(Mutex::new(None::<(Instant, Instant)>));
    let ready = Arc::new(std::sync::Barrier::new(SNAPSHOT_SUSTAINED_PRODUCERS + 1));
    let start_barrier = Arc::new(std::sync::Barrier::new(SNAPSHOT_SUSTAINED_PRODUCERS + 1));
    let handles = (0..SNAPSHOT_SUSTAINED_PRODUCERS)
        .map(|producer| {
            let sender = sender.clone();
            let mark_stamp = Arc::clone(&mark_stamp);
            let ready = Arc::clone(&ready);
            let start_barrier = Arc::clone(&start_barrier);
            std::thread::spawn(move || {
                ready.wait();
                start_barrier.wait();
                let mut receipts = Vec::new();
                let mut sequence = producer;
                while sequence < SNAPSHOT_SUSTAINED_TOTAL {
                    let marked = sequence == SNAPSHOT_MARKED_SEQUENCE;
                    let (command, receipt) = snapshot_command(sequence, marked);
                    if marked {
                        let tq = Instant::now();
                        sender.send(command).expect("the report queue stays open");
                        let ts = Instant::now();
                        *mark_stamp
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((tq, ts));
                    } else {
                        sender.send(command).expect("the report queue stays open");
                    }
                    receipts.push(receipt);
                    sequence += SNAPSHOT_SUSTAINED_PRODUCERS;
                }
                receipts
            })
        })
        .collect::<Vec<_>>();
    // Thread startup stays outside T0: producers park on `ready` first, then one barrier
    // releases them together.
    ready.wait();
    let started = Instant::now();
    start_barrier.wait();

    let mut state = SnapshotState::new(
        SNAPSHOT_SUSTAINED_TOTAL,
        Some(SNAPSHOT_MARKED_SEQUENCE as u64),
    );
    let mut batch: Vec<OwnerCommand> = Vec::new();
    let mut batch_hist = command_queue::LatencyHistogram::default();
    let mut interval_hist = command_queue::LatencyHistogram::default();
    let mut peak_depth = 0_usize;
    let mut peak_capacity = 0_usize;
    let mut last_advance: Option<Instant> = None;
    while state.processed < SNAPSHOT_SUSTAINED_TOTAL {
        inbox.wait_ready().await;
        let now = Instant::now();
        if let Some(previous) = last_advance {
            interval_hist.record(now.saturating_duration_since(previous));
        }
        last_advance = Some(now);
        if diagnostic {
            // The production depth probe is trace-gated; only a diagnostic round pays for it.
            peak_depth = peak_depth.max(inbox.pending_len());
        }
        let (duration, taken) = owner_round(&mut inbox, &mut batch, &mut state);
        assert!(
            taken > 0,
            "a waiting round always takes at least one command"
        );
        batch_hist.record(duration);
        peak_capacity = peak_capacity.max(batch.capacity());
    }
    let wall = started.elapsed();

    let mut sent = 0_usize;
    let mut receipts = Vec::with_capacity(SNAPSHOT_SUSTAINED_TOTAL);
    for handle in handles {
        let mut producer_receipts = handle.join().expect("a producer never panics");
        sent += producer_receipts.len();
        receipts.append(&mut producer_receipts);
    }
    assert_eq!(
        sent, SNAPSHOT_SUSTAINED_TOTAL,
        "every producer sent its share"
    );
    assert_eq!(
        state.processed, SNAPSHOT_SUSTAINED_TOTAL,
        "every sent command was processed"
    );
    let drained = inbox.pending_len() == 0;
    assert!(drained, "the sustained round must drain the queue");
    assert!(
        state.seen.iter().all(|seen| *seen),
        "no command may be lost"
    );
    settle_snapshot_receipts(&mut receipts);

    let stamp = mark_stamp
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let marked = match (stamp, state.apply_at, state.replied_at) {
        (Some((tq, ts)), Some(ta), Some(t1)) => Some(SnapshotMarked {
            send: ts.saturating_duration_since(tq),
            enqueue_to_apply: ta.saturating_duration_since(tq),
            apply_to_reply: t1.saturating_duration_since(ta),
            tq_to_reply: t1.saturating_duration_since(tq),
            ts_before_ta: ts < ta,
        }),
        _ => None,
    };
    SustainedOutcome {
        batch_hist,
        interval_hist,
        marked,
        sent,
        processed: state.processed,
        drained,
        rounds: state.rounds,
        wall,
        peak_depth: diagnostic.then_some(peak_depth),
        peak_capacity,
        max_batch_depth: state.max_batch_depth,
        max_advance_interval: state.max_advance_interval,
    }
}

/// Nearest-rank percentiles of one bounded per-round sample set, in microseconds.
fn snapshot_summarize(samples: &mut [Duration]) -> (usize, f64, f64, f64, f64) {
    if samples.is_empty() {
        return (0, f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    samples.sort_unstable();
    let last = samples.len() - 1;
    let pick = |percent: f64| {
        let rank = (last as f64 * percent).round() as usize;
        samples[rank.min(last)].as_secs_f64() * 1_000_000.0
    };
    (
        samples.len(),
        pick(0.50),
        pick(0.95),
        pick(0.99),
        samples[last].as_secs_f64() * 1_000_000.0,
    )
}

fn print_snapshot_row(group: &str, metric: &str, samples: &mut [Duration], extra: &str) {
    let (count, p50, p95, p99, max) = snapshot_summarize(samples);
    println!(
        "group={group} metric={metric} count={count} p50_us={p50:.3} p95_us={p95:.3} p99_us={p99:.3} max_us={max:.3}{extra}"
    );
}

fn print_snapshot_hist_row(
    group: &str,
    metric: &str,
    hist: &command_queue::LatencyHistogram,
    extra: &str,
) {
    match hist.summary() {
        Some(summary) => println!(
            "group={group} metric={metric} count={} p50_us={:.3} p95_us={:.3} p99_us={:.3} max_us={:.3} mean_us={:.3}{extra}",
            summary.count,
            summary.p50_ns as f64 / 1000.0,
            summary.p95_ns as f64 / 1000.0,
            summary.p99_ns as f64 / 1000.0,
            summary.max_ns as f64 / 1000.0,
            summary.mean_ns as f64 / 1000.0,
        ),
        None => println!(
            "group={group} metric={metric} count=0 p50_us=N/A p95_us=N/A p99_us=N/A max_us=N/A mean_us=N/A{extra}"
        ),
    }
}

async fn owner_snapshot_report_async() {
    println!(
        "report=owner_snapshot warmup={SNAPSHOT_WARMUP} repeats={SNAPSHOT_REPEATS} workers={SNAPSHOT_WORKERS} prefill_totals={SNAPSHOT_PREFILL_TOTALS:?} barrier_pairs={SNAPSHOT_BARRIER_PAIRS:?} sustained_producers={SNAPSHOT_SUSTAINED_PRODUCERS} sustained_total={SNAPSHOT_SUSTAINED_TOTAL} marked_sequence={SNAPSHOT_MARKED_SEQUENCE} trace=off_in_timing_rounds depth_probe=diagnostic_rounds_only"
    );

    // 1. Static backlog: how much of it one Owner round covers, and what that round costs.
    for total in SNAPSHOT_PREFILL_TOTALS {
        let mut samples = Vec::with_capacity(SNAPSHOT_REPEATS);
        let mut last = None;
        for round in 0..(SNAPSHOT_WARMUP + SNAPSHOT_REPEATS) {
            let outcome = prefill_round(total);
            if round < SNAPSHOT_WARMUP {
                continue;
            }
            samples.push(outcome.batch);
            last = Some(outcome);
        }
        let outcome = last.expect("the formal rounds ran");
        let ratio = if total == 0 {
            "N/A".to_owned()
        } else {
            format!("{:.3}", outcome.taken as f64 / total as f64)
        };
        let throughput = if outcome.batch.is_zero() {
            f64::NAN
        } else {
            total as f64 / outcome.batch.as_secs_f64()
        };
        print_snapshot_row(
            &format!("prefill total={total}"),
            "batch",
            &mut samples,
            &format!(
                " first_batch_ratio={ratio} taken={} owner_rounds={} swapped_batch_capacity={} swapped_batch_capacity_bytes={} shared_pending_capacity={} shared_pending_capacity_bytes={} cmds_per_s={throughput:.0}",
                outcome.taken,
                outcome.rounds,
                outcome.capacity,
                outcome.retained_batch_bytes,
                outcome.shared_pending_capacity,
                outcome.shared_pending_bytes
            ),
        );
    }

    // 2. Explicit barrier: group B only exists after the swap, so it belongs to the advance.
    for (a, b) in SNAPSHOT_BARRIER_PAIRS {
        let mut first = Vec::with_capacity(SNAPSHOT_REPEATS);
        let mut second = Vec::with_capacity(SNAPSHOT_REPEATS);
        let mut last = None;
        for round in 0..(SNAPSHOT_WARMUP + SNAPSHOT_REPEATS) {
            let outcome = barrier_round(a, b);
            if round < SNAPSHOT_WARMUP {
                continue;
            }
            first.push(outcome.first_batch);
            second.push(outcome.second_batch);
            last = Some(outcome);
        }
        let outcome = last.expect("the formal rounds ran");
        print_snapshot_row(
            &format!("barrier a={a} b={b}"),
            "first_batch",
            &mut first,
            &format!(
                " b_in_first_batch={} owner_rounds={}",
                outcome.b_in_first_batch, outcome.rounds
            ),
        );
        print_snapshot_row(
            &format!("barrier a={a} b={b}"),
            "second_batch",
            &mut second,
            "",
        );
    }

    // 3. Sustained load: independent producers top the queue up while the Owner drains it.
    let mut batch_hist = command_queue::LatencyHistogram::default();
    let mut interval_hist = command_queue::LatencyHistogram::default();
    let mut marker_send = command_queue::LatencyHistogram::default();
    let mut marker_enqueue = command_queue::LatencyHistogram::default();
    let mut marker_apply = command_queue::LatencyHistogram::default();
    let mut marker_tq_reply = command_queue::LatencyHistogram::default();
    let mut marker_samples = 0_usize;
    let mut marker_ts_before_ta = 0_usize;
    let mut wall = Duration::ZERO;
    let mut commands = 0_usize;
    let mut rounds = 0_usize;
    let mut sent = 0_usize;
    let mut processed = 0_usize;
    let mut drained = true;
    let mut peak_capacity = 0_usize;
    let mut max_batch_depth = 0_usize;
    let mut max_advance_interval = Duration::ZERO;
    for round in 0..(SNAPSHOT_WARMUP + SNAPSHOT_REPEATS) {
        let outcome = sustained_round(false).await;
        if round < SNAPSHOT_WARMUP {
            continue;
        }
        batch_hist.merge(&outcome.batch_hist);
        interval_hist.merge(&outcome.interval_hist);
        if let Some(marked) = outcome.marked {
            marker_send.record(marked.send);
            marker_enqueue.record(marked.enqueue_to_apply);
            marker_apply.record(marked.apply_to_reply);
            marker_tq_reply.record(marked.tq_to_reply);
            marker_samples += 1;
            if marked.ts_before_ta {
                marker_ts_before_ta += 1;
            }
        }
        wall += outcome.wall;
        commands += outcome.processed;
        rounds += outcome.rounds;
        sent += outcome.sent;
        processed += outcome.processed;
        drained = drained && outcome.drained;
        peak_capacity = peak_capacity.max(outcome.peak_capacity);
        max_batch_depth = max_batch_depth.max(outcome.max_batch_depth);
        max_advance_interval = max_advance_interval.max(outcome.max_advance_interval);
    }
    let throughput = if wall.is_zero() {
        f64::NAN
    } else {
        commands as f64 / wall.as_secs_f64()
    };
    print_snapshot_hist_row(
        "sustained",
        "batch_duration",
        &batch_hist,
        &format!(" cmds_per_s={throughput:.0}"),
    );
    print_snapshot_hist_row(
        "sustained",
        "advance_interval",
        &interval_hist,
        &format!(
            " max_advance_interval_us={:.3}",
            max_advance_interval.as_secs_f64() * 1_000_000.0
        ),
    );
    print_snapshot_hist_row(
        "sustained",
        "marked_send_ts_minus_tq",
        &marker_send,
        " marked=user_command_with_receipt",
    );
    print_snapshot_hist_row(
        "sustained",
        "marked_enqueue_to_apply_ta_minus_tq",
        &marker_enqueue,
        "",
    );
    print_snapshot_hist_row(
        "sustained",
        "marked_apply_to_reply_t1_minus_ta",
        &marker_apply,
        "",
    );
    print_snapshot_hist_row(
        "sustained",
        "marked_tq_to_reply",
        &marker_tq_reply,
        &format!(
            " marked_samples={marker_samples} ts_before_ta_count={marker_ts_before_ta} note=Ta_can_precede_Ts"
        ),
    );
    println!(
        "group=sustained metric=accounting runs={SNAPSHOT_REPEATS} sent={sent} processed={processed} drained={drained} owner_rounds_per_run={:.2} peak_swapped_batch_capacity={peak_capacity} max_batch_depth={max_batch_depth} max_advance_interval_us={:.3} shared_buffer_capacity=N/A reason=private_to_command_queue",
        rounds as f64 / SNAPSHOT_REPEATS as f64,
        max_advance_interval.as_secs_f64() * 1_000_000.0
    );

    // 4. Diagnostic rounds: the trace-gated depth probe is switched on.
    for round in 0..SNAPSHOT_DIAGNOSTIC_ROUNDS {
        let outcome = sustained_round(true).await;
        println!(
            "group=sustained_diagnostic round={round} metric=depth peak_pending_depth={} peak_swapped_batch_capacity={} max_batch_depth={} max_advance_interval_us={:.3} owner_rounds={} sent={} processed={} drained={}",
            outcome.peak_depth.unwrap_or(0),
            outcome.peak_capacity,
            outcome.max_batch_depth,
            outcome.max_advance_interval.as_secs_f64() * 1_000_000.0,
            outcome.rounds,
            outcome.sent,
            outcome.processed,
            outcome.drained
        );
    }
}

#[test]
#[ignore = "performance report: run with --ignored --nocapture --test-threads=1"]
fn owner_snapshot_report() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(SNAPSHOT_WORKERS)
        .enable_all()
        .build()
        .expect("a multi-thread runtime for the snapshot report");
    runtime.block_on(owner_snapshot_report_async());
}
