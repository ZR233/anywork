#[expect(dead_code, reason = "shared fixtures also support integration tests")]
#[path = "../tests/support/native_program.rs"]
mod native_program;
#[expect(dead_code, reason = "shared fixtures also support integration tests")]
#[path = "../tests/support/mod.rs"]
mod support;
use any_agent::context::{ContextSnapshot, OpaquePayload};
use any_agent::model::{
    DynModelSession, ModelError, ModelFailureKind, ModelProgress, ModelRequest, ModelSession,
    ModelTextChannel, ObservedItemKind, ObservedPart, ObservedPartIdentity, ObservedPartKind,
    PreparedModelCall, ProviderPartIdentity,
};
use any_agent::thread::context_preparation::{
    ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
};
use any_agent::thread::inbox::ThreadMessage;
use any_agent::thread::input::{
    InputChange, InputDriverOptions, InputPurpose, InputState, ThreadInput,
};
use any_agent::thread::{
    AgentHost, AttemptOutcome, ModelStepLimit, ThreadEffectBatch, ThreadSnapshot,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc, oneshot};

const BATCH_WARMUP: usize = 10;
const BATCH_REPEATS: usize = 100;
const BATCH_BURST_SIZES: [usize; 5] = [1, 8, 50, 150, 512];
const BATCH_OVERLOAD_EVENTS: usize = 512;
const BATCH_PASSIVE_REPORTS: usize = 8;
const BATCH_PROGRESS_UPDATES: u64 = 10;
const BATCH_TIMEOUT: Duration = Duration::from_secs(30);
const BATCH_IDLE_TIMEOUT: Duration = Duration::from_secs(5);

/// Every identity the report expects the owner to admit and account for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum BatchTarget {
    /// A user input identity; its context record is `input:<id>` and its effect transition
    /// carries the raw input id.
    Input(String),
    /// An accepted Inbox sequence; its context record is `inbox:<sequence>`.
    Inbox(u64),
}

impl BatchTarget {
    fn context_id(&self) -> String {
        match self {
            Self::Input(id) => format!("input:{id}"),
            Self::Inbox(sequence) => format!("inbox:{sequence}"),
        }
    }
}

type BatchGate = (ContextSnapshot, oneshot::Sender<()>);

fn step_batch_input(id: &str) -> ThreadInput {
    ThreadInput {
        id: id.into(),
        purpose: InputPurpose::Message,
        payload: OpaquePayload::text(id),
        context: vec![support::text(id)],
    }
}

fn step_batch_message(id: &str) -> ThreadMessage {
    ThreadMessage {
        id: id.into(),
        source_id: "agent:child".into(),
        kind: any_agent::context::AgentMessageKind::Report,
        payload: OpaquePayload::text(id),
        context: vec![support::text(id)],
    }
}

fn step_batch_terminal(source: &str) -> ThreadMessage {
    ThreadMessage {
        id: format!("task-result:{source}"),
        source_id: source.into(),
        kind: any_agent::context::AgentMessageKind::Report,
        payload: OpaquePayload::new(
            "pl.core.tool-result-reference",
            1,
            format!("result:{source}"),
        )
        .expect("the terminal reference envelope is valid"),
        context: vec![support::text(source)],
    }
}

fn step_batch_progress_part(item_id: &str, chunk: &str) -> ObservedPart {
    let identity = ObservedPartIdentity::Provider(ProviderPartIdentity {
        item_id: Arc::from(item_id),
        output_index: Some(0),
        item_kind: ObservedItemKind::Text(ModelTextChannel::Commentary),
        part: ObservedPartKind::OutputText,
        content_index: 0,
    });
    ObservedPart::new(identity).appended(chunk)
}

fn unlimited_batch_driver() -> InputDriverOptions {
    InputDriverOptions {
        max_model_steps: ModelStepLimit::Unlimited,
    }
}

fn limited_batch_driver() -> InputDriverOptions {
    InputDriverOptions {
        max_model_steps: ModelStepLimit::Limited(8.try_into().expect("a bounded step limit")),
    }
}

async fn step_batch_wait_gate(receiver: &mut mpsc::UnboundedReceiver<BatchGate>) -> BatchGate {
    tokio::time::timeout(BATCH_IDLE_TIMEOUT, receiver.recv())
        .await
        .expect("the next gated boundary must be reached")
        .expect("the candidate producer remains alive")
}

async fn step_batch_idle(thread: &AgentHost) {
    let mut updates = thread.subscribe();
    let settled = tokio::time::timeout(BATCH_IDLE_TIMEOUT, async {
        while let Some(snapshot) = updates.next().await {
            if snapshot.execution.is_none() && snapshot.inputs.is_empty() {
                return;
            }
        }
        panic!("owner closed before the input batch completed");
    })
    .await;
    if settled.is_err() {
        let snapshot = thread.snapshot();
        let pending: Vec<String> = snapshot
            .inputs
            .iter()
            .take(8)
            .map(|record| format!("{:?}/{:?}", record.input.id, record.state))
            .collect();
        panic!(
            "the thread never went idle while the input batch was still pending: execution={:?} inputs={} pending={:?} inbox_sequence={} consumed_messages={}",
            snapshot.execution.as_ref().map(|execution| execution.phase),
            snapshot.inputs.len(),
            pending,
            snapshot.inbox_sequence,
            snapshot.consumed_messages,
        );
    }
}

/// Waits until no execution is active, without requiring the pending inputs to be empty.
async fn step_batch_wait_execution_released(thread: &AgentHost) {
    let mut updates = thread.subscribe();
    if thread.snapshot().execution.is_none() {
        return;
    }
    tokio::time::timeout(BATCH_IDLE_TIMEOUT, async {
        while let Some(snapshot) = updates.next().await {
            if snapshot.execution.is_none() {
                return;
            }
        }
        panic!("owner closed before the stopped Turn released its execution");
    })
    .await
    .expect("the stopped Turn releases its execution");
}

async fn step_batch_drain(thread: &AgentHost) -> ThreadSnapshot {
    step_batch_idle(thread).await;
    let snapshot = thread.snapshot();
    assert!(
        snapshot.execution.is_none(),
        "the owner settles with no active execution"
    );
    assert!(
        snapshot.inputs.is_empty(),
        "the owner settles with no pending input"
    );
    snapshot
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchTransitionKind {
    Pending,
    Consumed,
    Discarded,
}

#[derive(Debug, Clone)]
struct BatchInputTransition {
    kind: BatchTransitionKind,
    attempt_id: Option<String>,
}

#[derive(Debug, Clone)]
struct BatchWatermarkStep {
    from: u64,
    to: u64,
    admitted_attempt: Option<String>,
}

/// Minimal effect evidence collected from the live commits of one scenario iteration. Only
/// identities, states and admitted-attempt names are kept; message bodies never are.
#[derive(Debug, Clone, Default)]
struct BatchEffectLedger {
    transitions: BTreeMap<String, Vec<BatchInputTransition>>,
    watermarks: Vec<BatchWatermarkStep>,
    admitted_attempts: BTreeSet<String>,
    turns: BTreeSet<String>,
    consumed_messages: u64,
    last_sequence: u64,
    gaps: usize,
}

impl BatchEffectLedger {
    fn record(&mut self, effect: &ThreadEffectBatch) {
        if self.last_sequence != 0 && effect.sequence != self.last_sequence + 1 {
            self.gaps += 1;
        }
        self.last_sequence = effect.sequence;
        if let Some(attempt) = &effect.attempt {
            self.admitted_attempts.insert(attempt.attempt_id.clone());
        }
        if let Some(turn) = &effect.turn {
            self.turns.insert(turn.turn_id.clone());
        }
        for change in effect.inputs.iter() {
            let InputChange::Transition { id, state, .. } = change else {
                continue;
            };
            let transition = match state {
                InputState::Pending => BatchInputTransition {
                    kind: BatchTransitionKind::Pending,
                    attempt_id: None,
                },
                InputState::Consumed { attempt_id, .. } => BatchInputTransition {
                    kind: BatchTransitionKind::Consumed,
                    attempt_id: Some(attempt_id.clone()),
                },
                InputState::Discarded => BatchInputTransition {
                    kind: BatchTransitionKind::Discarded,
                    attempt_id: None,
                },
            };
            self.transitions
                .entry(id.clone())
                .or_default()
                .push(transition);
        }
        if let Some(consumed) = effect.consumed_messages {
            assert!(
                consumed >= self.consumed_messages,
                "the consumed_messages watermark never regresses"
            );
            if consumed > self.consumed_messages {
                let admitted_attempt = effect
                    .attempt
                    .as_ref()
                    .filter(|attempt| matches!(attempt.outcome, AttemptOutcome::Running))
                    .map(|attempt| attempt.attempt_id.clone());
                self.watermarks.push(BatchWatermarkStep {
                    from: self.consumed_messages,
                    to: consumed,
                    admitted_attempt,
                });
                self.consumed_messages = consumed;
            }
        }
    }

    fn consumed_inputs(&self, id: &str) -> Vec<&BatchInputTransition> {
        self.transitions
            .get(id)
            .map(|transitions| {
                transitions
                    .iter()
                    .filter(|transition| transition.kind == BatchTransitionKind::Consumed)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn watermark_crossings(&self, sequence: u64) -> Vec<&BatchWatermarkStep> {
        self.watermarks
            .iter()
            .filter(|step| step.from < sequence && sequence <= step.to)
            .collect()
    }
}

struct BatchEffectCollector {
    ledger: Arc<Mutex<BatchEffectLedger>>,
    task: tokio::task::JoinHandle<()>,
}

impl BatchEffectCollector {
    fn start(host: &AgentHost) -> Self {
        let ledger = Arc::new(Mutex::new(BatchEffectLedger::default()));
        let shared = Arc::clone(&ledger);
        let host = host.clone();
        let task = tokio::spawn(async move {
            let mut updates = host.subscribe();
            let mut merged = 0u64;
            loop {
                merge_batch_effects(&host, &shared, &mut merged).await;
                if updates.next().await.is_none() {
                    break;
                }
            }
            merge_batch_effects(&host, &shared, &mut merged).await;
        });
        Self { ledger, task }
    }

    async fn finish(self) -> BatchEffectLedger {
        tokio::time::timeout(BATCH_TIMEOUT, self.task)
            .await
            .expect("the effect collector observes the closed owner")
            .expect("the effect collector does not panic");
        let ledger = self.ledger.lock().unwrap().clone();
        assert_eq!(
            ledger.gaps, 0,
            "the live effect window lost commits while the report collected them"
        );
        ledger
    }
}

async fn merge_batch_effects(
    host: &AgentHost,
    ledger: &Mutex<BatchEffectLedger>,
    merged: &mut u64,
) {
    if host.snapshot().commit_sequence <= *merged {
        return;
    }
    let effects = host
        .effects()
        .await
        .expect("the live effect window is readable");
    let mut ledger = ledger.lock().unwrap();
    for effect in effects {
        if effect.sequence <= *merged {
            continue;
        }
        ledger.record(&effect);
        *merged = effect.sequence;
    }
}

#[derive(Debug)]
struct BatchProbe {
    prepares: AtomicUsize,
    executes: AtomicUsize,
    active: AtomicUsize,
    maximum: AtomicUsize,
    cancelled_requests: AtomicUsize,
    provider_stop: Mutex<Option<Instant>>,
    stop_notify: Notify,
    executed_contexts: Mutex<Vec<Vec<String>>>,
    execute_times: Mutex<Vec<Instant>>,
    first_enter: Mutex<BTreeMap<String, Instant>>,
}

impl BatchProbe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            prepares: AtomicUsize::new(0),
            executes: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            maximum: AtomicUsize::new(0),
            cancelled_requests: AtomicUsize::new(0),
            provider_stop: Mutex::new(None),
            stop_notify: Notify::new(),
            executed_contexts: Mutex::new(Vec::new()),
            execute_times: Mutex::new(Vec::new()),
            first_enter: Mutex::new(BTreeMap::new()),
        })
    }

    /// Records the start of one real execute, its complete record identities, and the first
    /// instant each identity entered any executed request.
    fn record_execute(&self, context: &ContextSnapshot) -> usize {
        let index = self.executes.fetch_add(1, Ordering::SeqCst);
        let ids: Vec<String> = context
            .records
            .iter()
            .map(|record| record.id.clone())
            .collect();
        let now = Instant::now();
        {
            let mut first = self.first_enter.lock().unwrap();
            for id in &ids {
                first.entry(id.clone()).or_insert(now);
            }
        }
        self.executed_contexts.lock().unwrap().push(ids);
        self.execute_times.lock().unwrap().push(now);
        index
    }

    fn first_enter(&self, context_id: &str) -> Option<Instant> {
        self.first_enter.lock().unwrap().get(context_id).copied()
    }

    fn executed_contexts(&self) -> Vec<Vec<String>> {
        self.executed_contexts.lock().unwrap().clone()
    }

    fn execute_started_at(&self, index: usize) -> Option<Instant> {
        self.execute_times.lock().unwrap().get(index).copied()
    }

    fn record_provider_stop(&self, at: Instant) {
        self.cancelled_requests.fetch_add(1, Ordering::SeqCst);
        let mut slot = self.provider_stop.lock().unwrap();
        if slot.is_none() {
            *slot = Some(at);
        }
        drop(slot);
        self.stop_notify.notify_one();
    }
}

struct BatchActive(Arc<BatchProbe>);

impl Drop for BatchActive {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The shared provider for idle, burst, passive and overload scenarios. It gates only the
/// first execute when requested, and can hold that execute until a cooperative stop cancels it.
struct StepBatchModel {
    probe: Arc<BatchProbe>,
    first_execute_gate: Option<mpsc::UnboundedSender<BatchGate>>,
    progress_updates: u64,
    hold_first_until_cancel: bool,
}

impl ModelSession for StepBatchModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.probe.prepares.fetch_add(1, Ordering::SeqCst);
        let probe = Arc::clone(&self.probe);
        let gate = self.first_execute_gate.clone();
        let progress = self.progress_updates;
        let hold_first_until_cancel = self.hold_first_until_cancel;
        Ok(PreparedModelCall::new(async move {
            let active = probe.active.fetch_add(1, Ordering::SeqCst) + 1;
            probe.maximum.fetch_max(active, Ordering::SeqCst);
            let _active = BatchActive(Arc::clone(&probe));
            let index = probe.record_execute(&request.context);
            for version in 1..=progress {
                if let Some(stream) = &request.stream {
                    stream.publish(ModelProgress::new(
                        version,
                        vec![step_batch_progress_part("step-batch-progress", "progress")],
                    ));
                }
            }
            if index == 0 {
                if let Some(gates) = gate {
                    let (release, wait) = oneshot::channel();
                    gates
                        .send((request.context.clone(), release))
                        .expect("the report observes the gated execute");
                    wait.await.expect("the report releases the gated execute");
                }
                if hold_first_until_cancel {
                    request.cancellation.cancelled().await;
                    probe.record_provider_stop(Instant::now());
                    return Err(ModelError {
                        context_recovery: None,
                        details: None,
                        kind: ModelFailureKind::Cancelled,
                        usage: Default::default(),
                        source: None,
                    });
                }
            }
            Ok(support::response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

async fn start_batch_report_thread(
    id: String,
    probe: Arc<BatchProbe>,
    first_execute_gate: Option<mpsc::UnboundedSender<BatchGate>>,
    progress_updates: u64,
    hold_first_until_cancel: bool,
) -> AgentHost {
    support::start(
        id,
        DynModelSession::new(StepBatchModel {
            probe,
            first_execute_gate,
            progress_updates,
            hold_first_until_cancel,
        }),
    )
    .await
    .expect("the report thread starts")
}

async fn batch_wait_executes(probe: &Arc<BatchProbe>, target: usize, what: &str) {
    let deadline = Instant::now() + BATCH_TIMEOUT;
    while probe.executes.load(Ordering::SeqCst) < target {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[derive(Debug)]
struct StepBatchPreparationHook {
    gates: mpsc::UnboundedSender<BatchGate>,
}

impl ContextPreparationHook for StepBatchPreparationHook {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        let (release, wait) = oneshot::channel();
        self.gates
            .send((request.model.context.clone(), release))
            .expect("the report observes every frozen prepare");
        let _ = wait.await;
        ContextPreparation::Unchanged
    }
}

struct StepBatchPreparationModel {
    probe: Arc<BatchProbe>,
    execute_gates: mpsc::UnboundedSender<BatchGate>,
}

impl ModelSession for StepBatchPreparationModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.probe.prepares.fetch_add(1, Ordering::SeqCst);
        let probe = Arc::clone(&self.probe);
        let gates = self.execute_gates.clone();
        Ok(PreparedModelCall::new(async move {
            let active = probe.active.fetch_add(1, Ordering::SeqCst) + 1;
            probe.maximum.fetch_max(active, Ordering::SeqCst);
            let _active = BatchActive(Arc::clone(&probe));
            probe.record_execute(&request.context);
            let (release, wait) = oneshot::channel();
            gates
                .send((request.context.clone(), release))
                .expect("the report observes every execute");
            let _ = wait.await;
            Ok(support::response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[derive(Debug)]
struct BatchGateEvent {
    at: Instant,
    ids: Vec<String>,
}

fn batch_context_ids(context: &ContextSnapshot) -> Vec<String> {
    context
        .records
        .iter()
        .map(|record| record.id.clone())
        .collect()
}

#[derive(Debug, Default)]
struct BatchOutcome {
    prepares: usize,
    prepare_gates: usize,
    executes: usize,
    attempts: usize,
    turns: usize,
    maximum_concurrency: usize,
    consumed: usize,
    pending_inputs: usize,
    pending_messages: usize,
    discarded: usize,
    lost: usize,
    duplicate: usize,
    rejected: usize,
    old_candidate_executes: usize,
    appended_executes: usize,
    complete_candidates: usize,
    cancelled_requests: usize,
    last_target_enter: Option<Duration>,
    release_to_execute: Option<Duration>,
    last_prepare_to_execute: Option<Duration>,
    stop_confirm: Option<Duration>,
    stop_provider: Option<Duration>,
    receipt_latencies: Vec<Duration>,
    submit_to_execute: Vec<Duration>,
}

fn batch_outcome(probe: &Arc<BatchProbe>, ledger: &BatchEffectLedger) -> BatchOutcome {
    BatchOutcome {
        prepares: probe.prepares.load(Ordering::SeqCst),
        executes: probe.executes.load(Ordering::SeqCst),
        attempts: ledger.admitted_attempts.len(),
        turns: ledger.turns.len(),
        maximum_concurrency: probe.maximum.load(Ordering::SeqCst),
        cancelled_requests: probe.cancelled_requests.load(Ordering::SeqCst),
        ..BatchOutcome::default()
    }
}

fn snapshot_input_state(snapshot: &ThreadSnapshot, id: &str) -> Option<InputState> {
    if let Some(record) = snapshot.inputs.iter().find(|record| record.input.id == id) {
        return Some(record.state.clone());
    }
    snapshot
        .terminal_inputs
        .iter()
        .find(|identity| identity.id == id)
        .map(|identity| identity.state.clone())
}

/// Data-correctness check shared by both versions: no single executed request may carry a
/// target identity twice, every accepted identity must really be consumed exactly once (from
/// effect transitions for user inputs, and from the `consumed_messages` watermark crossing plus
/// its admitted attempt for Inbox sequences), and identities that are still legitimately
/// Pending or Discarded in the final snapshot are counted separately instead of as lost.
fn check_batch_consumption(
    probe: &Arc<BatchProbe>,
    ledger: &BatchEffectLedger,
    snapshot: &ThreadSnapshot,
    targets: &[BatchTarget],
    outcome: &mut BatchOutcome,
) {
    let target_ids: BTreeSet<String> = targets.iter().map(BatchTarget::context_id).collect();
    let executed = probe.executed_contexts();
    for context in &executed {
        let mut counted: BTreeMap<&str, usize> = BTreeMap::new();
        for id in context {
            if target_ids.contains(id) {
                *counted.entry(id.as_str()).or_default() += 1;
            }
        }
        for (id, count) in counted {
            if count > 1 {
                outcome.duplicate += 1;
                println!("step_batch_duplicate_request id={id} count={count}");
            }
        }
    }
    for target in targets {
        let context_id = target.context_id();
        let appeared = executed
            .iter()
            .any(|context| context.iter().any(|candidate| candidate == &context_id));
        match target {
            BatchTarget::Input(id) => {
                let consumed = ledger.consumed_inputs(id);
                if consumed.len() > 1 {
                    outcome.duplicate += 1;
                } else if consumed.len() == 1 {
                    let attempt_admitted = consumed[0]
                        .attempt_id
                        .as_ref()
                        .is_some_and(|attempt| ledger.admitted_attempts.contains(attempt));
                    if attempt_admitted && appeared {
                        outcome.consumed += 1;
                    } else {
                        outcome.lost += 1;
                    }
                } else {
                    match snapshot_input_state(snapshot, id) {
                        Some(InputState::Pending) => outcome.pending_inputs += 1,
                        Some(InputState::Discarded) => outcome.discarded += 1,
                        _ => outcome.lost += 1,
                    }
                }
            }
            BatchTarget::Inbox(sequence) => {
                let crossings = ledger.watermark_crossings(*sequence);
                if crossings.len() > 1 {
                    outcome.duplicate += 1;
                } else if crossings.len() == 1 {
                    let attempt_admitted = crossings[0]
                        .admitted_attempt
                        .as_ref()
                        .is_some_and(|attempt| ledger.admitted_attempts.contains(attempt));
                    if attempt_admitted && appeared {
                        outcome.consumed += 1;
                    } else {
                        outcome.lost += 1;
                    }
                } else if snapshot
                    .inbox
                    .iter()
                    .any(|record| record.sequence == *sequence)
                {
                    outcome.pending_messages += 1;
                } else {
                    outcome.lost += 1;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct BatchLatency {
    count: usize,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
}

fn batch_latency(samples: &mut [Duration]) -> Option<BatchLatency> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    let last = samples.len() - 1;
    let pick = |percent: f64| {
        let rank = (last as f64 * percent).round() as usize;
        samples[rank.min(last)].as_secs_f64() * 1000.0
    };
    Some(BatchLatency {
        count: samples.len(),
        p50_ms: pick(0.50),
        p95_ms: pick(0.95),
        p99_ms: pick(0.99),
        max_ms: samples[last].as_secs_f64() * 1000.0,
    })
}

fn batch_report_row(group: &str, metric: &str, samples: &mut [Duration], extra: &str) {
    let Some(summary) = batch_latency(samples) else {
        println!(
            "group={group} metric={metric} count=0 p50_ms=N/A p95_ms=N/A p99_ms=N/A max_ms=N/A{extra}"
        );
        return;
    };
    let count = summary.count;
    let p50 = summary.p50_ms;
    let p95 = summary.p95_ms;
    let p99 = summary.p99_ms;
    let max = summary.max_ms;
    println!(
        "group={group} metric={metric} count={count} p50_ms={p50:.3} p95_ms={p95:.3} p99_ms={p99:.3} max_ms={max:.3}{extra}"
    );
}

fn batch_p95_ms(samples: &mut [Duration]) -> Option<f64> {
    batch_latency(samples).map(|summary| summary.p95_ms)
}

#[derive(Debug, Default)]
struct ScenarioSamples {
    last_target_enter: Vec<Duration>,
    release_to_execute: Vec<Duration>,
    last_prepare_to_execute: Vec<Duration>,
    receipt_latencies: Vec<Duration>,
    submit_to_execute: Vec<Duration>,
    stop_confirm: Vec<Duration>,
    stop_provider: Vec<Duration>,
    prepares: usize,
    prepare_gates: usize,
    executes: usize,
    attempts: usize,
    turns: usize,
    maximum_concurrency: usize,
    consumed: usize,
    pending_inputs: usize,
    pending_messages: usize,
    discarded: usize,
    lost: usize,
    duplicate: usize,
    rejected: usize,
    old_candidate_executes: usize,
    appended_executes: usize,
    complete_candidates: usize,
    cancelled_requests: usize,
    repeats: usize,
}

impl ScenarioSamples {
    fn record(&mut self, measured: bool, outcome: BatchOutcome) {
        if !measured {
            return;
        }
        if let Some(value) = outcome.last_target_enter {
            self.last_target_enter.push(value);
        }
        if let Some(value) = outcome.release_to_execute {
            self.release_to_execute.push(value);
        }
        if let Some(value) = outcome.last_prepare_to_execute {
            self.last_prepare_to_execute.push(value);
        }
        if let Some(value) = outcome.stop_confirm {
            self.stop_confirm.push(value);
        }
        if let Some(value) = outcome.stop_provider {
            self.stop_provider.push(value);
        }
        self.receipt_latencies.extend(outcome.receipt_latencies);
        self.submit_to_execute.extend(outcome.submit_to_execute);
        self.prepares += outcome.prepares;
        self.prepare_gates += outcome.prepare_gates;
        self.executes += outcome.executes;
        self.attempts += outcome.attempts;
        self.turns += outcome.turns;
        self.maximum_concurrency = self.maximum_concurrency.max(outcome.maximum_concurrency);
        self.consumed += outcome.consumed;
        self.pending_inputs += outcome.pending_inputs;
        self.pending_messages += outcome.pending_messages;
        self.discarded += outcome.discarded;
        self.lost += outcome.lost;
        self.duplicate += outcome.duplicate;
        self.rejected += outcome.rejected;
        self.old_candidate_executes += outcome.old_candidate_executes;
        self.appended_executes += outcome.appended_executes;
        self.complete_candidates += outcome.complete_candidates;
        self.cancelled_requests += outcome.cancelled_requests;
        self.repeats += 1;
    }

    fn print(&mut self, label: &str) {
        batch_report_row(label, "last_target_enter", &mut self.last_target_enter, "");
        if !self.release_to_execute.is_empty() {
            batch_report_row(
                label,
                "release_to_execute",
                &mut self.release_to_execute,
                "",
            );
        }
        if !self.last_prepare_to_execute.is_empty() {
            batch_report_row(
                label,
                "last_prepare_to_execute",
                &mut self.last_prepare_to_execute,
                "",
            );
        }
        if !self.receipt_latencies.is_empty() {
            batch_report_row(label, "receipt", &mut self.receipt_latencies, "");
        }
        if !self.submit_to_execute.is_empty() {
            batch_report_row(label, "submit_to_execute", &mut self.submit_to_execute, "");
        }
        if !self.stop_confirm.is_empty() {
            batch_report_row(label, "stop_confirm", &mut self.stop_confirm, "");
        }
        if !self.stop_provider.is_empty() {
            batch_report_row(label, "stop_provider", &mut self.stop_provider, "");
        }
        let repeats = self.repeats.max(1) as f64;
        let rounds = self.repeats;
        let prepares = self.prepares;
        let prepare_gates = self.prepare_gates;
        let executes = self.executes;
        let attempts = self.attempts;
        let turns = self.turns;
        let maximum = self.maximum_concurrency;
        let consumed = self.consumed;
        let pending_inputs = self.pending_inputs;
        let pending_messages = self.pending_messages;
        let discarded = self.discarded;
        let lost = self.lost;
        let duplicate = self.duplicate;
        let rejected = self.rejected;
        let old_candidate_executes = self.old_candidate_executes;
        let appended_executes = self.appended_executes;
        let complete_candidates = self.complete_candidates;
        let cancelled_requests = self.cancelled_requests;
        println!(
            "group={label} summary repeats={rounds} prepares={prepares} prepare_gates={prepare_gates} executes={executes} attempts={attempts} turns={turns} maximum_concurrency={maximum} prepares_per_repeat={:.2} prepare_gates_per_repeat={:.2} executes_per_repeat={:.2} attempts_per_repeat={:.2} turns_per_repeat={:.2} consumed={consumed} pending_inputs={pending_inputs} pending_messages={pending_messages} discarded={discarded} lost={lost} duplicate={duplicate} rejected={rejected} old_candidate_executes={old_candidate_executes} appended_executes={appended_executes} complete_candidates={complete_candidates} cancelled_requests={cancelled_requests}",
            prepares as f64 / repeats,
            prepare_gates as f64 / repeats,
            executes as f64 / repeats,
            attempts as f64 / repeats,
            turns as f64 / repeats,
        );
        assert_eq!(self.lost, 0, "{label} lost an accepted identity");
        assert_eq!(self.duplicate, 0, "{label} consumed an identity twice");
        assert_eq!(
            self.pending_inputs, 0,
            "{label} left a pending input that the scenario should have drained"
        );
    }
}

/// 空载对照：单条输入，模型立即成功，一次执行且零刷新；记录 T2-T0。
async fn batch_idle_control(iteration: usize) -> BatchOutcome {
    let probe = BatchProbe::new();
    let host = start_batch_report_thread(
        format!("step-batch-idle-{iteration}"),
        Arc::clone(&probe),
        None,
        0,
        false,
    )
    .await;
    let collector = BatchEffectCollector::start(&host);
    let id = format!("idle-{iteration}");
    let target = BatchTarget::Input(id.clone());
    let submitted_at = Instant::now();
    let _accepted = host
        .submit_input(step_batch_input(&id), Some(unlimited_batch_driver()))
        .await
        .expect("the control input is accepted");
    let accepted_at = Instant::now();
    let snapshot = step_batch_drain(&host).await;
    host.close().await.expect("the report thread closes");
    let ledger = collector.finish().await;
    let targets = vec![target];
    let mut outcome = batch_outcome(&probe, &ledger);
    check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
    let entered = probe
        .first_enter(&targets[0].context_id())
        .expect("the control input enters an executed request");
    let t2_t0 = entered.saturating_duration_since(submitted_at);
    outcome.last_target_enter = Some(t2_t0);
    outcome.submit_to_execute = vec![t2_t0];
    outcome.receipt_latencies = vec![accepted_at.saturating_duration_since(submitted_at)];
    assert_eq!(outcome.prepares, 1, "the control request freezes once");
    assert_eq!(outcome.executes, 1, "the control request executes once");
    assert_eq!(outcome.attempts, 1, "the control Turn admits one attempt");
    assert_eq!(outcome.turns, 1, "the control input keeps one logical Turn");
    assert_eq!(outcome.consumed, 1, "the control input is consumed once");
    assert_eq!(
        outcome.maximum_concurrency, 1,
        "the control keeps one foreground request"
    );
    outcome
}

/// 冻结前突发：首次请求运行中接收 1/8/50/150/512 条小消息后释放首个请求；新版每组只增加
/// 一个执行请求并完整覆盖合格批次，未等待凑批。
async fn batch_burst_before_freeze(size: usize, iteration: usize) -> BatchOutcome {
    let probe = BatchProbe::new();
    let (gate_tx, mut gate_rx) = mpsc::unbounded_channel();
    let host = start_batch_report_thread(
        format!("step-batch-burst-{size}-{iteration}"),
        Arc::clone(&probe),
        Some(gate_tx),
        0,
        false,
    )
    .await;
    let collector = BatchEffectCollector::start(&host);
    let first_id = format!("burst-{size}-{iteration}-first");
    let _accepted = host
        .submit_input(step_batch_input(&first_id), Some(unlimited_batch_driver()))
        .await
        .expect("the first input is accepted");
    let (_, release) = step_batch_wait_gate(&mut gate_rx).await;
    let mut targets = vec![BatchTarget::Input(first_id.clone())];
    let mut last_accepted_at = Instant::now();
    let mut last_target = BatchTarget::Input(first_id);
    for index in 0..size {
        let sequence = host
            .send_message_wake_if_active(step_batch_message(&format!(
                "burst-{size}-{iteration}-wake-{index}"
            )))
            .await
            .expect("an eligible wake report is accepted");
        let target = BatchTarget::Inbox(sequence);
        targets.push(target.clone());
        last_accepted_at = Instant::now();
        last_target = target;
    }
    release
        .send(())
        .expect("the report releases the first request");
    let snapshot = step_batch_drain(&host).await;
    host.close().await.expect("the report thread closes");
    let ledger = collector.finish().await;
    let mut outcome = batch_outcome(&probe, &ledger);
    check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
    outcome.last_target_enter = probe
        .first_enter(&last_target.context_id())
        .map(|at| at.saturating_duration_since(last_accepted_at));
    assert!(
        outcome.last_target_enter.is_some(),
        "a {size} message burst expects the last identity to enter a request"
    );
    assert_eq!(
        outcome.pending_messages, 0,
        "a {size} message burst drains its Inbox"
    );
    let contexts = probe.executed_contexts();
    assert_eq!(
        contexts.len(),
        2,
        "a {size} message burst adds exactly one executed request"
    );
    assert_eq!(outcome.prepares, 2, "the burst adds exactly one prepare");
    assert_eq!(outcome.executes, 2, "the burst adds exactly one execute");
    assert_eq!(outcome.attempts, 2, "the burst adds exactly one attempt");
    assert_eq!(outcome.turns, 1, "the burst stays inside one logical Turn");
    for target in &targets[1..] {
        let context_id = target.context_id();
        let count = contexts[1]
            .iter()
            .filter(|candidate| **candidate == context_id)
            .count();
        assert_eq!(
            count, 1,
            "the added executed request carries {context_id} exactly once"
        );
    }
    outcome
}

/// 准备期突发：用同一份驱动同时服务 prepare 与 execute 屏障，两版都可运行。首次释放屏障前
/// 记录 release_at；报告旧候选执行次数、追加执行次数与新版实际次数。新版严格验证最多两次
/// prepare 且只有一份携带全部输入的候选执行；基线模式只放宽计数/时序断言，数据正确性不变。
async fn batch_burst_in_preparation(iteration: usize) -> BatchOutcome {
    let (prepare_tx, mut prepare_rx) = mpsc::unbounded_channel();
    let (execute_tx, mut execute_rx) = mpsc::unbounded_channel();
    let probe = BatchProbe::new();
    let thread = support::start(
        format!("step-batch-preparation-{iteration}"),
        DynModelSession::new(StepBatchPreparationModel {
            probe: Arc::clone(&probe),
            execute_gates: execute_tx,
        }),
    )
    .await
    .expect("the preparation report thread starts");
    let collector = BatchEffectCollector::start(&thread);
    thread
        .set_context_preparation(Some(ContextPreparer::new(StepBatchPreparationHook {
            gates: prepare_tx,
        })))
        .await
        .expect("the report installs its preparation hook");
    thread
        .submit_input(step_batch_input("initial"), Some(limited_batch_driver()))
        .await
        .expect("the preparation report input is accepted");
    let (initial_context, initial_release) = step_batch_wait_gate(&mut prepare_rx).await;
    let mut prepare_events = vec![BatchGateEvent {
        at: Instant::now(),
        ids: batch_context_ids(&initial_context),
    }];
    let mut targets = vec![BatchTarget::Input("initial".into())];
    for source in ["task:a", "task:b"] {
        let sequence = thread
            .send_message_wake_if_active(step_batch_terminal(source))
            .await
            .expect("an eligible Task terminal is accepted");
        targets.push(BatchTarget::Inbox(sequence));
    }
    let sequence = thread
        .send_message(step_batch_message(&format!("passive-{iteration}")))
        .await
        .expect("a passive report is accepted");
    targets.push(BatchTarget::Inbox(sequence));
    let sequence = thread
        .send_message_wake_if_active(step_batch_message(&format!("waking-{iteration}")))
        .await
        .expect("an eligible wake report is accepted");
    targets.push(BatchTarget::Inbox(sequence));
    let second_id = format!("second-{iteration}");
    let second_receipt = thread
        .submit_input(step_batch_input(&second_id), None)
        .await
        .expect("the second input is accepted during preparation");
    assert_eq!(second_receipt.state, InputState::Pending);
    targets.push(BatchTarget::Input(second_id.clone()));
    let last_accepted_at = Instant::now();
    let last_target = BatchTarget::Input(second_id);
    let release_at = Instant::now();
    initial_release
        .send(())
        .expect("the report releases the initial prepare");
    let mut execute_events: Vec<BatchGateEvent> = Vec::new();
    let mut updates = thread.subscribe();
    let driver = async {
        loop {
            let all_entered = targets
                .iter()
                .all(|target| probe.first_enter(&target.context_id()).is_some());
            let snapshot = thread.snapshot();
            if all_entered && snapshot.execution.is_none() && snapshot.inputs.is_empty() {
                break;
            }
            tokio::select! {
                Some((context, release)) = prepare_rx.recv() => {
                    prepare_events.push(BatchGateEvent {
                        at: Instant::now(),
                        ids: batch_context_ids(&context),
                    });
                    release.send(()).expect("the report releases a prepare gate");
                }
                Some((context, release)) = execute_rx.recv() => {
                    execute_events.push(BatchGateEvent {
                        at: Instant::now(),
                        ids: batch_context_ids(&context),
                    });
                    release.send(()).expect("the report releases an execute gate");
                }
                update = updates.next() => {
                    assert!(
                        update.is_some(),
                        "the owner closed before the preparation burst settled"
                    );
                }
            }
        }
    };
    tokio::time::timeout(BATCH_TIMEOUT, driver)
        .await
        .expect("the preparation burst settles without another input");
    let snapshot = step_batch_drain(&thread).await;
    thread.close().await.expect("the report thread closes");
    let ledger = collector.finish().await;
    let mut outcome = batch_outcome(&probe, &ledger);
    assert_eq!(
        outcome.executes,
        execute_events.len(),
        "every execute is observed at its gate"
    );
    let all_target_ids: BTreeSet<String> = targets.iter().map(BatchTarget::context_id).collect();
    let mut old_candidate_executes = 0usize;
    let mut complete_executes = 0usize;
    let mut complete_event: Option<&BatchGateEvent> = None;
    for event in &execute_events {
        if all_target_ids.iter().all(|id| event.ids.contains(id)) {
            complete_executes += 1;
            if complete_event.is_none() {
                complete_event = Some(event);
            }
        } else {
            old_candidate_executes += 1;
        }
    }
    let actual_executes = execute_events.len();
    outcome.prepare_gates = prepare_events.len();
    outcome.old_candidate_executes = old_candidate_executes;
    outcome.appended_executes = actual_executes.saturating_sub(1);
    outcome.complete_candidates = complete_executes;
    check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
    assert_eq!(
        outcome.pending_messages, 0,
        "the preparation burst consumes its Inbox"
    );
    let complete_event =
        complete_event.expect("one executed candidate carries every accepted target");
    for target in &targets {
        let context_id = target.context_id();
        let count = complete_event
            .ids
            .iter()
            .filter(|id| **id == context_id)
            .count();
        assert_eq!(
            count, 1,
            "the complete candidate carries {context_id} exactly once"
        );
    }
    outcome.last_target_enter = probe
        .first_enter(&last_target.context_id())
        .map(|at| at.saturating_duration_since(last_accepted_at));
    outcome.release_to_execute = Some(complete_event.at.saturating_duration_since(release_at));
    if let Some(last_prepare) = prepare_events.last() {
        outcome.last_prepare_to_execute =
            Some(complete_event.at.saturating_duration_since(last_prepare.at));
    }
    assert!(
        outcome.last_target_enter.is_some(),
        "the last accepted preparation target enters the complete request"
    );
    assert!(
        prepare_events
            .iter()
            .any(|event| event.ids.iter().any(|id| id == "input:initial")),
        "the first frozen prepare carries the initial input"
    );
    assert!(
        prepare_events.len() <= 2,
        "at most two prepares from the first freeze"
    );
    assert!(
        outcome.prepares <= 2,
        "at most two model prepares from the first freeze"
    );
    assert_eq!(
        complete_executes, 1,
        "one executed candidate carries every accepted target"
    );
    assert_eq!(
        old_candidate_executes, 0,
        "no old candidate executes before the rebuilt candidate"
    );
    assert_eq!(
        actual_executes, 1,
        "the preparation burst executes exactly one request"
    );
    assert_eq!(
        outcome.appended_executes, 0,
        "no appended request executes after the complete candidate"
    );
    outcome
}

/// One accepted overload event with the time it was accepted and, for user inputs, the T0/T1
/// boundary used for the receipt latency.
#[derive(Debug, Clone)]
struct BatchSubmission {
    target: BatchTarget,
    accepted_at: Instant,
    submitted_at: Option<Instant>,
    receipt_latency: Option<Duration>,
}

/// 持续过载：并发提交 512 个小事件、后台进度与带唯一 ID 的用户输入；stop 变体等待在途请求，
/// 记录定向 stop 的发起/确认/provider 实际停止三个时间并单独统计被取消的旧请求。
async fn batch_sustained_overload(stop: bool, iteration: usize) -> BatchOutcome {
    let probe = BatchProbe::new();
    let host = start_batch_report_thread(
        format!("step-batch-overload-{stop}-{iteration}"),
        Arc::clone(&probe),
        None,
        BATCH_PROGRESS_UPDATES,
        stop,
    )
    .await;
    let collector = BatchEffectCollector::start(&host);
    let mut submitters = Vec::with_capacity(BATCH_OVERLOAD_EVENTS);
    for index in 0..BATCH_OVERLOAD_EVENTS {
        let host = host.clone();
        submitters.push(tokio::spawn(async move {
            let id = format!("overload-{iteration}-{index}");
            match index % 3 {
                0 => {
                    let result = host
                        .send_message_wake_if_active(step_batch_message(&id))
                        .await;
                    let accepted_at = Instant::now();
                    result.ok().map(|sequence| BatchSubmission {
                        target: BatchTarget::Inbox(sequence),
                        accepted_at,
                        submitted_at: None,
                        receipt_latency: None,
                    })
                }
                1 => {
                    let result = host.send_message(step_batch_message(&id)).await;
                    let accepted_at = Instant::now();
                    result.ok().map(|sequence| BatchSubmission {
                        target: BatchTarget::Inbox(sequence),
                        accepted_at,
                        submitted_at: None,
                        receipt_latency: None,
                    })
                }
                _ => {
                    let submitted_at = Instant::now();
                    let result = host
                        .submit_input(step_batch_input(&id), Some(unlimited_batch_driver()))
                        .await;
                    let accepted_at = Instant::now();
                    result.ok().map(|_| BatchSubmission {
                        target: BatchTarget::Input(id),
                        accepted_at,
                        submitted_at: Some(submitted_at),
                        receipt_latency: Some(accepted_at.saturating_duration_since(submitted_at)),
                    })
                }
            }
        }));
    }
    let mut stop_confirm = None;
    let mut stop_provider = None;
    if stop {
        batch_wait_executes(&probe, 1, "the request in flight before the explicit stop").await;
        let initiate = Instant::now();
        host.interrupt_turn(None)
            .await
            .expect("the explicit stop is accepted");
        let confirm = Instant::now();
        stop_confirm = Some(confirm.saturating_duration_since(initiate));
        let provider_stopped = tokio::time::timeout(BATCH_TIMEOUT, async {
            loop {
                let seen = *probe.provider_stop.lock().unwrap();
                if let Some(at) = seen {
                    return at;
                }
                probe.stop_notify.notified().await;
            }
        })
        .await
        .expect("the provider observes the cooperative stop");
        stop_provider = Some(provider_stopped.saturating_duration_since(initiate));
    }
    let mut accepted = Vec::new();
    let mut rejected = 0usize;
    for submitter in submitters {
        match submitter.await.expect("the submitter finished") {
            Some(submission) => accepted.push(submission),
            None => rejected += 1,
        }
    }
    if stop {
        // The explicit stop settles asynchronously: driving the pending inputs before the
        // stopped Turn released its execution lets the settle reset the driver again, so the
        // accepted inputs would stay pending forever.
        step_batch_wait_execution_released(&host).await;
    }
    host.drive_pending(unlimited_batch_driver())
        .await
        .expect("pending inputs are driven after the burst");
    let snapshot = step_batch_drain(&host).await;
    host.close().await.expect("the report thread closes");
    let ledger = collector.finish().await;
    let targets: Vec<BatchTarget> = accepted
        .iter()
        .map(|submission| submission.target.clone())
        .collect();
    let mut outcome = batch_outcome(&probe, &ledger);
    outcome.rejected = rejected;
    outcome.stop_confirm = stop_confirm;
    outcome.stop_provider = stop_provider;
    check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
    let mut last_entered: Option<(Instant, Instant)> = None;
    for submission in &accepted {
        let context_id = submission.target.context_id();
        let entered = probe.first_enter(&context_id);
        if let Some(latency) = submission.receipt_latency {
            outcome.receipt_latencies.push(latency);
        }
        let Some(entered) = entered else {
            continue;
        };
        if let Some(submitted_at) = submission.submitted_at {
            outcome
                .submit_to_execute
                .push(entered.saturating_duration_since(submitted_at));
        }
        let reference = submission.submitted_at.unwrap_or(submission.accepted_at);
        match last_entered {
            Some((previous, _)) if reference < previous => {}
            _ => last_entered = Some((reference, entered)),
        }
    }
    outcome.last_target_enter =
        last_entered.map(|(reference, entered)| entered.saturating_duration_since(reference));
    assert!(
        outcome.last_target_enter.is_some(),
        "the overload measures the last target entering an executed request"
    );
    if stop {
        assert!(
            outcome.cancelled_requests >= 1,
            "the cooperative stop cancels the in-flight request"
        );
        assert_eq!(
            outcome.cancelled_requests, 1,
            "the stop cancels exactly one old request"
        );
        assert!(
            outcome.stop_confirm.is_some(),
            "the stop confirmation is measured"
        );
        assert!(
            outcome.stop_provider.is_some(),
            "the provider actual stop is measured"
        );
    } else {
        assert_eq!(
            outcome.cancelled_requests, 0,
            "a request without a stop is never cancelled"
        );
        assert!(
            !outcome.receipt_latencies.is_empty(),
            "the overload measures user input receipts"
        );
        assert!(
            !outcome.submit_to_execute.is_empty(),
            "the overload measures target entry into executed requests"
        );
        assert_eq!(
            outcome.submit_to_execute.len(),
            outcome.receipt_latencies.len(),
            "every accepted user input enters an executed request"
        );
    }
    outcome
}

/// 被动事件：只发进度和 StoreOnly，并保持独立 lease；随后一条合格用户输入。此前零新增执行，
/// 之后一次执行带齐全部被动报告。
async fn batch_passive_events(iteration: usize) -> BatchOutcome {
    let probe = BatchProbe::new();
    let (gate_tx, mut gate_rx) = mpsc::unbounded_channel();
    let host = start_batch_report_thread(
        format!("step-batch-passive-{iteration}"),
        Arc::clone(&probe),
        Some(gate_tx),
        BATCH_PROGRESS_UPDATES,
        false,
    )
    .await;
    let collector = BatchEffectCollector::start(&host);
    let first_id = format!("passive-{iteration}-first");
    host.submit_input(step_batch_input(&first_id), Some(unlimited_batch_driver()))
        .await
        .expect("the first input is accepted");
    let (_, release) = step_batch_wait_gate(&mut gate_rx).await;
    let lease = host
        .acquire_wake_lease("step-batch-report")
        .expect("the report holds an independent wake lease");
    let mut targets = vec![BatchTarget::Input(first_id)];
    for index in 0..BATCH_PASSIVE_REPORTS {
        let sequence = host
            .send_message(step_batch_message(&format!(
                "passive-{iteration}-report-{index}"
            )))
            .await
            .expect("a passive report is accepted");
        targets.push(BatchTarget::Inbox(sequence));
    }
    tokio::task::yield_now().await;
    assert_eq!(
        probe.executes.load(Ordering::SeqCst),
        1,
        "passive events start no new execution"
    );
    assert_eq!(
        probe.prepares.load(Ordering::SeqCst),
        1,
        "passive events freeze no new request"
    );
    lease.release();
    let second_id = format!("passive-{iteration}-second");
    host.submit_input(step_batch_input(&second_id), Some(unlimited_batch_driver()))
        .await
        .expect("the qualifying input is accepted");
    let second_target = BatchTarget::Input(second_id);
    targets.push(second_target.clone());
    let last_accepted_at = Instant::now();
    let release_at = Instant::now();
    release
        .send(())
        .expect("the report releases the first request");
    let snapshot = step_batch_drain(&host).await;
    host.close().await.expect("the report thread closes");
    let ledger = collector.finish().await;
    let mut outcome = batch_outcome(&probe, &ledger);
    check_batch_consumption(&probe, &ledger, &snapshot, &targets, &mut outcome);
    let entered = probe
        .first_enter(&second_target.context_id())
        .expect("the qualifying input enters the second request");
    let second_execute_at = probe
        .execute_started_at(1)
        .expect("the request carrying the passive reports starts");
    outcome.last_target_enter = Some(entered.saturating_duration_since(last_accepted_at));
    outcome.release_to_execute = Some(second_execute_at.saturating_duration_since(release_at));
    assert_eq!(
        outcome.pending_messages, 0,
        "the qualifying input consumes the passive reports"
    );
    assert_eq!(
        outcome.executes, 2,
        "one qualifying input adds exactly one execution"
    );
    assert_eq!(
        outcome.prepares, 2,
        "the qualifying input freezes one more request"
    );
    outcome
}

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a two worker runtime");
    runtime.block_on(async {
        println!(
            "report=step_batch workers=2 warmup={BATCH_WARMUP} repeats={BATCH_REPEATS} burst_sizes={BATCH_BURST_SIZES:?} overload_events={BATCH_OVERLOAD_EVENTS} passive_reports={BATCH_PASSIVE_REPORTS} progress_updates={BATCH_PROGRESS_UPDATES} real_clock=true"
        );

        let mut idle = ScenarioSamples::default();
        for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
            let outcome = batch_idle_control(iteration).await;
            idle.record(iteration >= BATCH_WARMUP, outcome);
        }
        idle.print("idle_control");
        assert_eq!(
            idle.last_target_enter.len(),
            idle.repeats,
            "idle control records T2-T0 every round"
        );
        let idle_p95 = batch_p95_ms(&mut idle.submit_to_execute)
            .expect("idle control measures T2-T0 every round");
        println!(
            "group=idle_control metric=submit_to_execute_p95 value_ms={idle_p95:.3}"
        );

        for size in BATCH_BURST_SIZES {
            let mut samples = ScenarioSamples::default();
            for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                let outcome = batch_burst_before_freeze(size, iteration).await;
                samples.record(iteration >= BATCH_WARMUP, outcome);
            }
            samples.print(&format!("burst_before_freeze_{size}"));
            assert_eq!(
                samples.last_target_enter.len(),
                samples.repeats,
                "a {size} message burst measures the last target entry every round"
            );
                assert_eq!(
                    samples.executes,
                    samples.repeats * 2,
                    "a {size} message burst adds one executed request"
                );
                assert_eq!(
                    samples.prepares,
                    samples.repeats * 2,
                    "a {size} message burst adds one prepare"
                );
                assert_eq!(
                    samples.attempts,
                    samples.repeats * 2,
                    "a {size} message burst adds one attempt"
                );
                assert_eq!(
                    samples.turns, samples.repeats,
                    "a {size} message burst stays inside one logical Turn"
                );
        }

        let mut preparation = ScenarioSamples::default();
        for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
            let outcome = batch_burst_in_preparation(iteration).await;
            preparation.record(iteration >= BATCH_WARMUP, outcome);
        }
        preparation.print("burst_during_preparation");
        assert_eq!(
            preparation.last_target_enter.len(),
            preparation.repeats,
            "a preparation burst measures the last target entry every round"
        );
        assert_eq!(
            preparation.release_to_execute.len(),
            preparation.repeats,
            "a preparation burst measures release-to-execute every round"
        );
            assert!(
                preparation.prepare_gates <= preparation.repeats * 2,
                "a preparation burst prepares at most twice per round"
            );
            assert!(
                preparation.prepares <= preparation.repeats * 2,
                "a preparation burst prepares the model at most twice per round"
            );
            assert_eq!(
                preparation.executes, preparation.repeats,
                "a preparation burst executes exactly one request per round"
            );
            assert_eq!(
                preparation.old_candidate_executes, 0,
                "no old candidate executes before the rebuilt candidate"
            );
            assert_eq!(
                preparation.appended_executes, 0,
                "no appended request executes after the complete candidate"
            );
            let p95 = batch_p95_ms(&mut preparation.release_to_execute)
                .expect("a preparation burst measures release-to-execute");
            println!("metric=preparation_release_p95_ms value_ms={p95:.3}");

        for stop in [false, true] {
            let mut samples = ScenarioSamples::default();
            for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
                let outcome = batch_sustained_overload(stop, iteration).await;
                samples.record(iteration >= BATCH_WARMUP, outcome);
            }
            samples.print(&format!("sustained_overload_stop_{stop}"));
            assert!(
                samples.receipt_latencies.len() >= samples.repeats,
                "sustained_overload_stop_{stop} measures user input receipts every round"
            );
            if stop {
                assert_eq!(
                    samples.stop_confirm.len(),
                    samples.repeats,
                    "every stop round records the confirm time"
                );
                assert_eq!(
                    samples.stop_provider.len(),
                    samples.repeats,
                    "every stop round records the provider actual stop time"
                );
                assert!(
                    samples.cancelled_requests >= samples.repeats,
                    "every stop round cancels the old request"
                );
                    assert_eq!(
                        samples.cancelled_requests, samples.repeats,
                        "every stop round cancels exactly one old request"
                    );
                    let p95 = batch_p95_ms(&mut samples.stop_confirm)
                        .expect("the cooperative stop confirm p95 is measured");
                    println!("metric=overload_stop_confirm_p95_ms value_ms={p95:.3}");
            } else {
                let p95 = batch_p95_ms(&mut samples.receipt_latencies)
                    .expect("the non-stop overload receipt p95 is measured");
                println!("metric=overload_receipt_p95_ms value_ms={p95:.3}");
            }
        }

        let mut passive = ScenarioSamples::default();
        for iteration in 0..(BATCH_WARMUP + BATCH_REPEATS) {
            let outcome = batch_passive_events(iteration).await;
            passive.record(iteration >= BATCH_WARMUP, outcome);
        }
        passive.print("passive_events");
        assert_eq!(
            passive.last_target_enter.len(),
            passive.repeats,
            "passive events measure the last target entry every round"
        );
        assert_eq!(
            passive.release_to_execute.len(),
            passive.repeats,
            "passive events measure release-to-execute every round"
        );
            assert_eq!(
                passive.executes,
                passive.repeats * 2,
                "passive events add one execution after the qualifying input"
            );
    });
}
