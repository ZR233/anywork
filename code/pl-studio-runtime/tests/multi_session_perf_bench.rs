//! Manual multi-session concurrency & performance benchmark backed by a
//! fully concurrent loopback Axum fake OpenAI Responses SSE server.
//!
//! **Not part of CI** — every scenario is marked `#[ignore]`. Run manually with:
//! ```bash
//! cargo test --release --locked -p pl-studio-runtime \
//!     --test multi_session_perf_bench -- --ignored --nocapture
//! ```

#[expect(
    dead_code,
    reason = "reuses isolated config store helper from shared test support"
)]
mod support;

use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::Body,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    routing::post,
};
use pl_model::{
    config::{AccountConfig, AccountId, ModelRouteConfig},
    model::{ModelDefinition, ModelTransportProfile},
};
use pl_provider_fixture::{RealtimeToolCall, responses_text_chunks, responses_tool_calls};
use pl_studio_runtime::{
    CreateThreadRequest, DelegationMode, NewThreadModelRoute, StudioHostKind, StudioPromptInput,
    StudioRuntime, StudioRuntimeOptions, SubmitPromptRequest, ThreadWorkspaceMode, TurnState,
    WorkspaceRecord,
    config::{ConfigPaths, StudioConfig},
    timeline::{ConversationEvent, LiveStatusPhase},
};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{Notify, mpsc},
};
use tokio_util::sync::CancellationToken;

const BENCH_MODEL: &str = "bench-fake-model";
const BENCH_ACCOUNT: &str = "bench-fake-openai";

#[derive(Default)]
struct StallGate {
    reached: Notify,
    reached_flag: AtomicUsize,
    release: CancellationToken,
}

impl StallGate {
    fn mark_reached(&self) {
        self.reached_flag.fetch_add(1, Ordering::Release);
        self.reached.notify_waiters();
    }

    async fn wait_reached(&self) {
        loop {
            let notified = self.reached.notified();
            if self.reached_flag.load(Ordering::Acquire) > 0 {
                return;
            }
            notified.await;
        }
    }

    fn release(&self) {
        self.release.cancel();
    }
}

struct FakeServerState {
    chunk_delay: Duration,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    total_requests: AtomicU64,
    response_seq: AtomicU64,
    stalls: Mutex<HashMap<String, Arc<StallGate>>>,
    shutdown: CancellationToken,
}

impl FakeServerState {
    fn new(chunk_delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            chunk_delay,
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            total_requests: AtomicU64::new(0),
            response_seq: AtomicU64::new(1),
            stalls: Mutex::new(HashMap::new()),
            shutdown: CancellationToken::new(),
        })
    }

    fn register_stall(&self, marker: impl Into<String>) -> Arc<StallGate> {
        let gate = Arc::new(StallGate::default());
        self.stalls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(marker.into(), Arc::clone(&gate));
        gate
    }

    fn lookup_stall(&self, body_text: &str) -> Option<Arc<StallGate>> {
        let guard = self.stalls.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .find(|(marker, _)| body_text.contains(marker.as_str()))
            .map(|(_, gate)| Arc::clone(gate))
    }

    fn enter_request(self: &Arc<Self>) -> InFlightGuard {
        self.total_requests.fetch_add(1, Ordering::Relaxed);
        let cur = self.in_flight.fetch_add(1, Ordering::AcqRel) + 1;
        let mut prev = self.max_in_flight.load(Ordering::Relaxed);
        while cur > prev {
            match self.max_in_flight.compare_exchange_weak(
                prev,
                cur,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => prev = actual,
            }
        }
        InFlightGuard(Arc::clone(self))
    }
}

struct InFlightGuard(Arc<FakeServerState>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ConcurrentFakeOpenAiServer {
    base_url: String,
    state: Arc<FakeServerState>,
    handle: tokio::task::JoinHandle<()>,
}

impl ConcurrentFakeOpenAiServer {
    async fn start(chunk_delay: Duration) -> Result<Self> {
        let state = FakeServerState::new(chunk_delay);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let router = Router::new()
            .route("/responses", post(handle_responses))
            .route("/v1/responses", post(handle_responses))
            .with_state(Arc::clone(&state));
        let shutdown = state.shutdown.clone();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move { shutdown.cancelled().await })
                .await;
        });
        Ok(Self {
            base_url: format!("http://{addr}"),
            state,
            handle,
        })
    }

    async fn shutdown(self) {
        self.state.shutdown.cancel();
        let _ = self.handle.await;
    }
}

fn encode_sse(event: &Value) -> String {
    format!("data: {}\n\n", serde_json::to_string(event).unwrap())
}

async fn handle_responses(State(state): State<Arc<FakeServerState>>, body: String) -> Response {
    let guard = state.enter_request();
    let seq = state.response_seq.fetch_add(1, Ordering::Relaxed);
    let resp_id = format!("resp-bench-{seq}");

    let has_tool_output = body.contains("\"function_call_output\"");
    let wants_tool = body.contains("[bench:tool]") && !has_tool_output;
    let stall_gate = state.lookup_stall(&body);
    let chunk_delay = state.chunk_delay;
    let shutdown = state.shutdown.clone();

    let (tx, rx) = mpsc::channel::<Result<String, std::io::Error>>(32);
    tokio::spawn(async move {
        let _guard = guard;

        if let Some(gate) = stall_gate {
            let created = serde_json::json!({
                "type": "response.created",
                "response": { "id": resp_id, "model": BENCH_MODEL }
            });
            if tx.send(Ok(encode_sse(&created))).await.is_err() {
                return;
            }
            gate.mark_reached();
            tokio::select! {
                _ = gate.release.cancelled() => {}
                _ = shutdown.cancelled() => return,
                _ = tx.closed() => return,
            }
            let tail = responses_text_chunks(&["stalled-", "released"], &resp_id, BENCH_MODEL);
            for event in tail.into_iter().skip(1) {
                if tx.send(Ok(encode_sse(&event))).await.is_err() {
                    return;
                }
            }
            let _ = tx.send(Ok("data: [DONE]\n\n".to_owned())).await;
            return;
        }

        let events: Vec<Value> = if wants_tool {
            let call_id = format!("call-bench-{seq}");
            let call = RealtimeToolCall {
                item_id: &call_id,
                call_id: &call_id,
                name: "run_code",
                arguments: serde_json::json!({
                    "input": "local total = 0; for i = 1, 200 do total = total + i end; return tostring(total)"
                })
                .to_string(),
            };
            responses_tool_calls(&resp_id, BENCH_MODEL, &[call])
        } else {
            let chunks = [
                "Chunk-0 ", "Chunk-1 ", "Chunk-2 ", "Chunk-3 ", "Chunk-4 ", "Chunk-5 ", "Chunk-6 ",
                "Chunk-7.",
            ];
            responses_text_chunks(&chunks, &resp_id, BENCH_MODEL)
        };

        for event in events {
            if !chunk_delay.is_zero() {
                tokio::select! {
                    _ = tokio::time::sleep(chunk_delay) => {}
                    _ = shutdown.cancelled() => return,
                    _ = tx.closed() => return,
                }
            }
            if tx.send(Ok(encode_sse(&event))).await.is_err() {
                return;
            }
        }
        let _ = tx.send(Ok("data: [DONE]\n\n".to_owned())).await;
    });

    let stream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|chunk| (chunk, rx))
    });
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(stream),
    )
        .into_response()
}

struct BenchCluster {
    _temp: tempfile::TempDir,
    server: ConcurrentFakeOpenAiServer,
    runtime: Arc<StudioRuntime>,
    workspaces: Vec<WorkspaceRecord>,
}

impl BenchCluster {
    async fn start(num_workspaces: usize, chunk_delay: Duration) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let server = ConcurrentFakeOpenAiServer::start(chunk_delay).await?;

        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        let mut model = ModelDefinition::compatible(BENCH_MODEL);
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        model.extra.capabilities.instruction_snapshot_overrides = true;
        model.base.model_messages.instructions_template = "Bench fake model".into();
        config.models.accounts.insert(
            AccountId::new(BENCH_ACCOUNT)?,
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    BENCH_ACCOUNT,
                    &server.base_url,
                ),
                vec![model],
            ),
        );
        let route = ModelRouteConfig {
            account_id: AccountId::new(BENCH_ACCOUNT)?,
            model_id: BENCH_MODEL.into(),
            effort: None,
        };
        for selected in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *selected = route.clone();
        }
        let paths = ConfigPaths::from_config_dir(&home);
        support::config_store(paths).save(&config)?;

        let options = StudioRuntimeOptions {
            studio_home: Some(home),
            host: StudioHostKind::Test,
            skill_search: pl_studio_runtime::SkillSearchOptions {
                include_default_user_dir: false,
                additional_dirs: Vec::new(),
            },
            ..StudioRuntimeOptions::desktop()
        };
        let runtime = Arc::new(Box::pin(StudioRuntime::initialize(options)).await?);

        let mut workspaces = Vec::with_capacity(num_workspaces);
        for idx in 0..num_workspaces {
            let dir: PathBuf = temp.path().join(format!("ws-{idx}"));
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("README.md"), format!("workspace {idx}\n"))?;
            workspaces.push(runtime.open_project(&dir).await?);
        }

        Ok(Self {
            _temp: temp,
            server,
            runtime,
            workspaces,
        })
    }

    async fn create_session(
        &self,
        workspace_idx: usize,
        title: &str,
        prompt: &str,
        input_id: &str,
    ) -> Result<String> {
        let ws = &self.workspaces[workspace_idx % self.workspaces.len()];
        let resp = Box::pin(self.runtime.create_thread_command(
            ws.id.clone(),
            CreateThreadRequest {
                title: Some(title.to_owned()),
                input: StudioPromptInput {
                    input_id: input_id.to_owned(),
                    text: prompt.to_owned(),
                    attachments: Vec::new(),
                },
                mode: pl_studio_runtime::mode::ThreadModeId::auto().to_string(),
                route: NewThreadModelRoute {
                    account_id: BENCH_ACCOUNT.into(),
                    model_id: BENCH_MODEL.into(),
                    effort: None,
                },
                service_tier: None,
                delegation_mode: Some(DelegationMode::Profile),
                delegation_preference: None,
                workspace_mode: ThreadWorkspaceMode::Local,
            },
            None,
        ))
        .await?;
        Ok(resp.thread.id)
    }

    async fn submit_followup(&self, thread_id: &str, prompt: &str, input_id: &str) -> Result<()> {
        let meta = self.runtime.thread_session_meta(thread_id).await?;
        let revision = meta
            .model_route
            .context("thread missing model_route")?
            .revision;
        self.runtime
            .sessions()
            .submit_prompt_command(
                thread_id.to_owned(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        input_id: input_id.to_owned(),
                        text: prompt.to_owned(),
                        attachments: Vec::new(),
                    },
                    expected_model_route_revision: revision,
                },
            )
            .await?;
        Ok(())
    }

    async fn shutdown(self) -> Result<Duration> {
        let started = Instant::now();
        let report = self.runtime.shutdown_runtime().await;
        let elapsed = started.elapsed();
        self.server.shutdown().await;
        report.context("runtime shutdown_runtime failed")?;
        Ok(elapsed)
    }
}

struct TurnMetrics {
    ttft: Duration,
    latency: Duration,
    feed_events: usize,
}

async fn wait_turn_via_feed(
    feed: &pl_studio_runtime::timeline::ConversationFeed,
    input_id: &str,
    started: Instant,
    deadline: Duration,
) -> Result<TurnMetrics> {
    let mut ttft: Option<Duration> = None;
    let mut events = 0usize;
    tokio::time::timeout(deadline, async {
        loop {
            let meta = feed.session_meta_snapshot();
            if let Some(turn) = meta.last_turn.as_ref()
                && turn.input_id.as_deref() == Some(input_id)
                && turn.state.is_terminal()
            {
                ensure!(
                    matches!(turn.state, TurnState::Completed(_)),
                    "input {input_id} ended in non-completed state: {:?}",
                    turn.state
                );
                return Ok::<_, anyhow::Error>(TurnMetrics {
                    ttft: ttft.unwrap_or_else(|| started.elapsed()),
                    latency: started.elapsed(),
                    feed_events: events,
                });
            }
            let Some(ev) = feed.next_event().await else {
                anyhow::bail!("ConversationFeed closed before input {input_id} completed");
            };
            events += 1;
            if ttft.is_none() {
                match &ev {
                    ConversationEvent::LiveStatus(live)
                        if !matches!(live.phase, LiveStatusPhase::Idle) =>
                    {
                        ttft = Some(started.elapsed());
                    }
                    ConversationEvent::Timeline(_) => {
                        ttft = Some(started.elapsed());
                    }
                    _ => {}
                }
            }
        }
    })
    .await
    .with_context(|| format!("timed out waiting for input {input_id}"))?
}

fn percentile_ms(samples: &[Duration], pct: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = samples.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual multi-session fake-server performance benchmark; not in CI"]
async fn perf_multi_session_concurrent_throughput() -> Result<()> {
    const SESSIONS: usize = 12;
    const WORKSPACES: usize = 4;

    let cluster = Arc::new(BenchCluster::start(WORKSPACES, Duration::from_millis(2)).await?);
    let wall_start = Instant::now();

    let mut handles = Vec::with_capacity(SESSIONS);
    for idx in 0..SESSIONS {
        let cluster = Arc::clone(&cluster);
        handles.push(tokio::spawn(async move {
            let input_1 = format!("input-s{idx}-t1");
            let t1_start = Instant::now();
            let thread_id = cluster
                .create_session(
                    idx % WORKSPACES,
                    &format!("Bench Session {idx}"),
                    &format!("[bench:tool] session {idx} step 1"),
                    &input_1,
                )
                .await?;
            let feed = cluster
                .runtime
                .open_conversation_feed(&thread_id, 64)
                .await?;
            let m1 = wait_turn_via_feed(&feed, &input_1, t1_start, Duration::from_secs(60)).await?;

            // Exercise non-destructive session_meta_snapshot read while ConversationFeed stays open.
            let snap = cluster.runtime.thread_session_meta(&thread_id).await?;
            ensure!(snap.thread_id == thread_id);

            let input_2 = format!("input-s{idx}-t2");
            let t2_start = Instant::now();
            cluster
                .submit_followup(&thread_id, &format!("session {idx} followup"), &input_2)
                .await?;
            let m2 = wait_turn_via_feed(&feed, &input_2, t2_start, Duration::from_secs(60)).await?;

            feed.close().await;
            Ok::<_, anyhow::Error>((m1, m2))
        }));
    }

    let mut latencies = Vec::with_capacity(SESSIONS * 2);
    let mut ttfts = Vec::with_capacity(SESSIONS * 2);
    let mut total_events = 0usize;
    for handle in handles {
        let (m1, m2) = handle.await??;
        latencies.push(m1.latency);
        latencies.push(m2.latency);
        ttfts.push(m1.ttft);
        ttfts.push(m2.ttft);
        total_events += m1.feed_events + m2.feed_events;
    }

    let wall = wall_start.elapsed();
    let max_in_flight = cluster.server.state.max_in_flight.load(Ordering::Acquire);
    let total_http = cluster.server.state.total_requests.load(Ordering::Acquire);
    let cluster = Arc::try_unwrap(cluster)
        .map_err(|_| anyhow::anyhow!("bench cluster still has references"))?;
    let pending_before_shutdown = cluster
        .runtime
        .persistence_queue_snapshot()
        .pending_operations;
    let shutdown_elapsed = cluster.shutdown().await?;

    let turns = (SESSIONS * 2) as f64;
    println!("\n=== [Bench 1] Multi-Session Concurrent Throughput ===");
    println!(
        "Sessions: {SESSIONS} across {WORKSPACES} workspaces (2 turns/session, Turn 1 = 2-step Lua tool)"
    );
    println!(
        "Wall time: {:.1} ms | Throughput: {:.2} turns/s | HTTP requests: {total_http} | Max in-flight HTTP: {max_in_flight}",
        wall.as_secs_f64() * 1000.0,
        turns / wall.as_secs_f64()
    );
    println!(
        "Turn latency ms: P50={:.1} P95={:.1} P99={:.1} Max={:.1}",
        percentile_ms(&latencies, 0.50),
        percentile_ms(&latencies, 0.95),
        percentile_ms(&latencies, 0.99),
        percentile_ms(&latencies, 1.0),
    );
    println!(
        "Feed TTFT ms:    P50={:.1} P95={:.1} P99={:.1} | Feed events: {total_events}",
        percentile_ms(&ttfts, 0.50),
        percentile_ms(&ttfts, 0.95),
        percentile_ms(&ttfts, 0.99),
    );
    println!(
        "Pending persistence before shutdown: {pending_before_shutdown} | Clean shutdown: {:.1} ms",
        shutdown_elapsed.as_secs_f64() * 1000.0
    );

    ensure!(
        max_in_flight >= 4,
        "expected true multi-session concurrency on fake server, got max_in_flight={max_in_flight}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual multi-session fake-server performance benchmark; not in CI"]
async fn perf_noisy_neighbor_isolation() -> Result<()> {
    let cluster = Arc::new(BenchCluster::start(2, Duration::from_millis(2)).await?);

    // 1) Measure clean baseline (both cold create and resident follow-up) on workspace 1 (ws_b).
    let base_input = "input-baseline-b";
    let base_start = Instant::now();
    let base_thread = cluster
        .create_session(1, "Baseline B", "clean baseline", base_input)
        .await?;
    let base_feed = cluster
        .runtime
        .open_conversation_feed(&base_thread, 32)
        .await?;
    let baseline_create =
        wait_turn_via_feed(&base_feed, base_input, base_start, Duration::from_secs(30)).await?;
    let base_followup_start = Instant::now();
    cluster
        .submit_followup(
            &base_thread,
            "clean resident followup",
            "input-baseline-b-2",
        )
        .await?;
    let baseline_followup = wait_turn_via_feed(
        &base_feed,
        "input-baseline-b-2",
        base_followup_start,
        Duration::from_secs(30),
    )
    .await?;
    base_feed.close().await;

    // 2) Stall Session A on workspace 0 (ws_a) indefinitely on the fake server.
    let stall_marker = "[bench:stall:session-a]";
    let stall_gate = cluster.server.state.register_stall(stall_marker);
    let stalled_thread = cluster
        .create_session(0, "Stalled A", stall_marker, "input-stall-a")
        .await?;
    let stalled_feed = cluster
        .runtime
        .open_conversation_feed(&stalled_thread, 32)
        .await?;
    tokio::time::timeout(Duration::from_secs(15), stall_gate.wait_reached())
        .await
        .context("stalled session A never reached fake server gate")?;

    // Start a concurrent write/rename storm on ws_a (noisy neighbor metadata pressure).
    let stop_storm = CancellationToken::new();
    let storm_cluster = Arc::clone(&cluster);
    let storm_cancel = stop_storm.clone();
    let storm_thread = stalled_thread.clone();
    let storm_task = tokio::spawn(async move {
        let mut iter = 0u64;
        while !storm_cancel.is_cancelled() {
            iter += 1;
            let _ = storm_cluster
                .runtime
                .rename_thread(
                    format!("op-storm-{iter}"),
                    storm_thread.clone(),
                    format!("Storm Title {iter}"),
                )
                .await;
            let _ = storm_cluster
                .runtime
                .thread_session_meta(&storm_thread)
                .await;
            tokio::task::yield_now().await;
        }
        iter
    });

    // 3) Run 4 sessions (B1..B4) x 3 turns concurrently on workspace 1 while A is stalled + storming.
    let mut b_handles = Vec::new();
    for b in 0..4usize {
        let cluster = Arc::clone(&cluster);
        b_handles.push(tokio::spawn(async move {
            let input_0 = format!("input-b{b}-0");
            let t0 = Instant::now();
            let tid = cluster
                .create_session(
                    1,
                    &format!("Neighbor B{b}"),
                    &format!("hello b{b}"),
                    &input_0,
                )
                .await?;
            let feed = cluster.runtime.open_conversation_feed(&tid, 32).await?;
            let create_dur = wait_turn_via_feed(&feed, &input_0, t0, Duration::from_secs(30))
                .await?
                .latency;
            let mut followup_durs = Vec::new();
            for step in 1..3usize {
                let inp = format!("input-b{b}-{step}");
                let ts = Instant::now();
                cluster
                    .submit_followup(&tid, &format!("followup b{b} step {step}"), &inp)
                    .await?;
                followup_durs.push(
                    wait_turn_via_feed(&feed, &inp, ts, Duration::from_secs(30))
                        .await?
                        .latency,
                );
            }
            feed.close().await;
            Ok::<_, anyhow::Error>((create_dur, followup_durs))
        }));
    }

    let mut create_latencies = Vec::new();
    let mut followup_latencies = Vec::new();
    for h in b_handles {
        let (create_dur, followups) = h.await??;
        create_latencies.push(create_dur);
        followup_latencies.extend(followups);
    }

    // Confirm Session A is STILL stalled while all B1..B4 turns completed!
    ensure!(
        !stall_gate.release.is_cancelled(),
        "Session A gate should still be held when B1..B4 finish"
    );

    stop_storm.cancel();
    let storm_iters = storm_task.await?;
    stall_gate.release();
    let _ = wait_turn_via_feed(
        &stalled_feed,
        "input-stall-a",
        Instant::now(),
        Duration::from_secs(15),
    )
    .await?;
    stalled_feed.close().await;

    let cluster = Arc::try_unwrap(cluster)
        .map_err(|_| anyhow::anyhow!("bench cluster still has references"))?;
    let shutdown_elapsed = cluster.shutdown().await?;

    let base_create_ms = baseline_create.latency.as_secs_f64() * 1000.0;
    let base_followup_ms = baseline_followup.latency.as_secs_f64() * 1000.0;
    let noisy_followup_p50 = percentile_ms(&followup_latencies, 0.50);
    let noisy_followup_p95 = percentile_ms(&followup_latencies, 0.95);
    let noisy_create_p95 = percentile_ms(&create_latencies, 0.95);
    println!("\n=== [Bench 2] Noisy Neighbor Isolation ===");
    println!(
        "Resident turn ms: baseline={base_followup_ms:.1} | noisy B1..B4 (8 turns during A stall + {storm_iters} ws_a renames): P50={noisy_followup_p50:.1} P95={noisy_followup_p95:.1} (ratio={:.2}x)",
        noisy_followup_p95 / base_followup_ms.max(1.0),
    );
    println!(
        "Cold create ms:   baseline={base_create_ms:.1} | 4 concurrent creates under rename storm P95={noisy_create_p95:.1} | Clean shutdown: {:.1} ms",
        shutdown_elapsed.as_secs_f64() * 1000.0
    );
    ensure!(
        noisy_followup_p95 < (base_followup_ms * 3.0).max(250.0),
        "resident turn P95 ({noisy_followup_p95:.1}ms) degraded excessively vs baseline ({base_followup_ms:.1}ms)"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual multi-session fake-server performance benchmark; not in CI"]
async fn perf_session_churn_and_subscription_cleanup() -> Result<()> {
    const TOTAL_SESSIONS: usize = 32;
    const CONCURRENCY: usize = 8;
    const WORKSPACES: usize = 4;

    let cluster = Arc::new(BenchCluster::start(WORKSPACES, Duration::ZERO).await?);
    let started = Instant::now();
    let sem = Arc::new(tokio::sync::Semaphore::new(CONCURRENCY));

    let mut handles = Vec::with_capacity(TOTAL_SESSIONS);
    for idx in 0..TOTAL_SESSIONS {
        let cluster = Arc::clone(&cluster);
        let sem = Arc::clone(&sem);
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await?;
            let inp = format!("input-churn-{idx}");
            let t0 = Instant::now();
            let tid = cluster
                .create_session(idx % WORKSPACES, &format!("Churn {idx}"), "quick", &inp)
                .await?;
            let feed = cluster.runtime.open_conversation_feed(&tid, 32).await?;
            let metrics = wait_turn_via_feed(&feed, &inp, t0, Duration::from_secs(30)).await?;
            feed.close().await;

            if idx % 2 == 0 {
                cluster
                    .runtime
                    .archive_thread(format!("op-arch-{idx}"), tid)
                    .await?;
            } else {
                cluster
                    .runtime
                    .delete_thread(format!("op-del-{idx}"), tid)
                    .await?;
            }
            Ok::<_, anyhow::Error>(metrics.latency)
        }));
    }

    let mut latencies = Vec::with_capacity(TOTAL_SESSIONS);
    for h in handles {
        latencies.push(h.await??);
    }
    let elapsed = started.elapsed();

    let cluster = Arc::try_unwrap(cluster)
        .map_err(|_| anyhow::anyhow!("bench cluster still has references"))?;
    let shutdown_elapsed = cluster.shutdown().await?;

    println!("\n=== [Bench 3] Session Churn & Subscription Cleanup ===");
    println!(
        "Churned {TOTAL_SESSIONS} sessions (16 archived, 16 permanently deleted) in {:.1} ms ({:.2} sessions/s)",
        elapsed.as_secs_f64() * 1000.0,
        TOTAL_SESSIONS as f64 / elapsed.as_secs_f64()
    );
    println!(
        "Turn latency ms: P50={:.1} P95={:.1} Max={:.1} | Clean shutdown: {:.1} ms",
        percentile_ms(&latencies, 0.50),
        percentile_ms(&latencies, 0.95),
        percentile_ms(&latencies, 1.0),
        shutdown_elapsed.as_secs_f64() * 1000.0
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual multi-session fake-server performance benchmark; not in CI"]
async fn perf_hot_shutdown_under_multi_session_load() -> Result<()> {
    const HOT_STALLED: usize = 4;
    const HOT_STREAMING: usize = 4;

    let cluster = Arc::new(BenchCluster::start(4, Duration::from_millis(50)).await?);

    let mut gates = Vec::new();
    let mut feeds = Vec::new();
    for idx in 0..HOT_STALLED {
        let marker = format!("[bench:hot-stall:{idx}]");
        let gate = cluster.server.state.register_stall(&marker);
        let tid = cluster
            .create_session(
                idx,
                &format!("Hot Stall {idx}"),
                &marker,
                &format!("in-hs-{idx}"),
            )
            .await?;
        feeds.push(cluster.runtime.open_conversation_feed(&tid, 32).await?);
        gates.push(gate);
    }
    for gate in &gates {
        tokio::time::timeout(Duration::from_secs(15), gate.wait_reached())
            .await
            .context("hot stalled session did not reach fake server")?;
    }

    for idx in 0..HOT_STREAMING {
        let tid = cluster
            .create_session(
                idx,
                &format!("Hot Stream {idx}"),
                "streaming load during hot shutdown",
                &format!("in-stream-{idx}"),
            )
            .await?;
        feeds.push(cluster.runtime.open_conversation_feed(&tid, 32).await?);
    }

    // Close UI feeds and immediately invoke hot shutdown while all 8 sessions are mid-flight.
    let feed_close_start = Instant::now();
    futures::future::join_all(feeds.into_iter().map(|f| async move { f.close().await })).await;
    let feed_close_elapsed = feed_close_start.elapsed();

    let cluster = Arc::try_unwrap(cluster)
        .map_err(|_| anyhow::anyhow!("bench cluster still has references"))?;
    let shutdown_elapsed = cluster.shutdown().await?;

    println!("\n=== [Bench 4] Hot Shutdown Under Multi-Session Load ===");
    println!(
        "8 active sessions (4 stalled mid-SSE + 4 actively streaming): feed close={:.1} ms | runtime shutdown={:.1} ms",
        feed_close_elapsed.as_secs_f64() * 1000.0,
        shutdown_elapsed.as_secs_f64() * 1000.0
    );
    ensure!(
        shutdown_elapsed < Duration::from_secs(10),
        "hot shutdown under multi-session load took too long: {shutdown_elapsed:?}"
    );
    Ok(())
}
