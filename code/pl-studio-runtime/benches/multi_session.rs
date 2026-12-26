#[expect(
    dead_code,
    reason = "reuses isolated config store helper from shared test support"
)]
#[path = "../tests/support/mod.rs"]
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
    model::{CatalogModel, ModelTransportProfile},
};
use pl_provider_fixture::protocol::responses as response_wire;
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
    let wants_burst = body.contains("[bench:burst") && !has_tool_output;
    let stall_gate = state.lookup_stall(&body);
    let chunk_delay = state.chunk_delay;
    let shutdown = state.shutdown.clone();

    let (tx, rx) = mpsc::channel::<Result<String, std::io::Error>>(32);
    tokio::spawn(async move {
        let _guard = guard;

        if let Some(gate) = stall_gate {
            let created = response_wire::created(&resp_id, Some(BENCH_MODEL));
            if tx.send(Ok(encode_sse(&created))).await.is_err() {
                return;
            }
            gate.mark_reached();
            tokio::select! {
                _ = gate.release.cancelled() => {}
                _ = shutdown.cancelled() => return,
                _ = tx.closed() => return,
            }
            let events: Vec<Value> = if wants_burst {
                let mut owned: Vec<String> = (0..220).map(|i| format!("b{i:03} ")).collect();
                owned.push("L".repeat(32 * 1024));
                let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
                responses_text_chunks(&refs, &resp_id, BENCH_MODEL)
            } else {
                responses_text_chunks(&["stalled-", "released"], &resp_id, BENCH_MODEL)
            };
            for event in events.into_iter().skip(1) {
                if wants_burst && !chunk_delay.is_zero() {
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
        } else if wants_burst {
            let mut owned: Vec<String> = (0..220).map(|i| format!("b{i:03} ")).collect();
            owned.push("L".repeat(32 * 1024));
            let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
            responses_text_chunks(&refs, &resp_id, BENCH_MODEL)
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
        let mut model = CatalogModel::compatible(BENCH_MODEL);
        model
            .spec
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        model.spec.capabilities.instruction_snapshot_overrides = true;
        model.spec.metadata.instructions = "Bench fake model".into();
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
                    session_references: Vec::new(),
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
                        session_references: Vec::new(),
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

async fn multi_session_concurrent_throughput() -> Result<()> {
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

async fn noisy_neighbor_isolation() -> Result<()> {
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

async fn session_churn_and_subscription_cleanup() -> Result<()> {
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

async fn hot_shutdown_under_multi_session_load() -> Result<()> {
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

fn clk_tck() -> f64 {
    static TICKS_PER_SEC: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *TICKS_PER_SEC.get_or_init(|| {
        let output = std::process::Command::new("getconf")
            .arg("CLK_TCK")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .and_then(|text| text.trim().parse::<f64>().ok())
            .filter(|ticks| *ticks > 0.0);
        output.expect("failed to query system CLK_TCK via `getconf CLK_TCK`")
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct ProcSnapshot {
    rss_kib: u64,
    hwm_kib: u64,
    threads: u64,
    cpu_ms: u64,
}

impl ProcSnapshot {
    fn read() -> Self {
        let mut snap = Self::default();
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    snap.rss_kib = parse_proc_u64(rest);
                } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                    snap.hwm_kib = parse_proc_u64(rest);
                } else if let Some(rest) = line.strip_prefix("Threads:") {
                    snap.threads = parse_proc_u64(rest);
                }
            }
        }
        if let Ok(stat) = std::fs::read_to_string("/proc/self/stat")
            && let Some(after_comm) = stat.rsplit_once(')').map(|(_, r)| r)
        {
            let fields: Vec<&str> = after_comm.split_whitespace().collect();
            // After ')': index 0=state, 11=utime, 12=stime in system CLK_TCK units.
            if let (Some(u), Some(s)) = (fields.get(11), fields.get(12)) {
                let ticks = u.parse::<f64>().unwrap_or(0.0) + s.parse::<f64>().unwrap_or(0.0);
                snap.cpu_ms = (ticks * 1000.0 / clk_tck()).round() as u64;
            }
        }
        snap
    }
}

fn parse_proc_u64(text: &str) -> u64 {
    text.split_whitespace()
        .next()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
}

async fn agent_key_for_thread(
    runtime: &StudioRuntime,
    thread_id: &str,
) -> Result<pl_studio_runtime::AgentKey> {
    let identity = runtime
        .sessions()
        .read_lease()
        .directory_member_identity(thread_id)
        .with_context(|| format!("missing directory member identity for {thread_id}"))?;
    Ok(pl_studio_runtime::AgentKey {
        session_id: identity.session_id,
        agent_id: identity.agent_id,
    })
}

fn live_host(runtime: &StudioRuntime, thread_id: &str) -> Result<any_agent::thread::AgentHost> {
    runtime
        .sessions()
        .table()
        .observed_threads()
        .into_iter()
        .find_map(|(id, host)| (id == thread_id).then_some(host))
        .with_context(|| format!("no live AgentHost observed for {thread_id}"))
}

struct HostTurnMetrics {
    command_to_step: Duration,
    ttft: Duration,
    total: Duration,
}

/// Event-driven wait directly on the Owner's internal `watch` (zero `pl-bus` subscription,
/// zero polling timer) so `0 observers` measures true zero-bus baseline cost identically to
/// `1 / 10 / 100` observers.
async fn wait_turn_via_host(
    runtime: &StudioRuntime,
    thread_id: &str,
    host: &any_agent::thread::AgentHost,
    input_id: &str,
    started: Instant,
    deadline: Duration,
) -> Result<HostTurnMetrics> {
    let mut watch = host.subscribe();
    let mut command_to_step: Option<Duration> = None;
    let mut ttft: Option<Duration> = None;
    let mut saw_active = false;
    tokio::time::timeout(deadline, async {
        while let Some(snap) = watch.next_shared().await {
            let matching_turn = snap
                .turns
                .iter()
                .rev()
                .find(|t| t.input_id.as_deref() == Some(input_id));
            if matching_turn.is_some() || snap.model_progress.is_some() {
                saw_active = true;
                if command_to_step.is_none() {
                    command_to_step = Some(started.elapsed());
                }
            }
            if ttft.is_none() && snap.model_progress.is_some() {
                ttft = Some(started.elapsed());
            }
            if let Some(turn) = matching_turn
                && let any_agent::thread::TurnState::Finished(outcome) = &turn.state
            {
                ensure!(
                    *outcome == any_agent::thread::TurnOutcome::Completed,
                    "input {input_id} ended in non-completed state: {:?}",
                    turn.state
                );
                let total = started.elapsed();
                return Ok::<_, anyhow::Error>(HostTurnMetrics {
                    command_to_step: command_to_step.unwrap_or(total),
                    ttft: ttft.unwrap_or(total),
                    total,
                });
            }
            // Completed turns are moved out of `snap.turns`; once idle, verify terminal state.
            if snap.turns.is_empty() && snap.execution.is_none() {
                let total = started.elapsed();
                let meta = runtime.thread_session_meta(thread_id).await?;
                if let Some(turn) = meta.last_turn.as_ref()
                    && turn.input_id.as_deref() == Some(input_id)
                    && turn.state.is_terminal()
                {
                    ensure!(
                        matches!(turn.state, TurnState::Completed(_)),
                        "input {input_id} ended in non-completed state: {:?}",
                        turn.state
                    );
                    return Ok::<_, anyhow::Error>(HostTurnMetrics {
                        command_to_step: command_to_step.unwrap_or(total),
                        ttft: ttft.unwrap_or(total),
                        total,
                    });
                }
                if saw_active {
                    loop {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        let meta = runtime.thread_session_meta(thread_id).await?;
                        if let Some(turn) = meta.last_turn.as_ref()
                            && turn.input_id.as_deref() == Some(input_id)
                            && turn.state.is_terminal()
                        {
                            ensure!(
                                matches!(turn.state, TurnState::Completed(_)),
                                "input {input_id} ended in non-completed state: {:?}",
                                turn.state
                            );
                            return Ok::<_, anyhow::Error>(HostTurnMetrics {
                                command_to_step: command_to_step.unwrap_or(total),
                                ttft: ttft.unwrap_or(total),
                                total,
                            });
                        }
                    }
                }
            }
        }
        anyhow::bail!("AgentHost snapshot watch closed before turn completed")
    })
    .await
    .with_context(|| format!("timed out waiting on AgentHost watch for {input_id}"))?
}

struct ObserverHandle {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<usize>,
}

async fn spawn_observer(
    runtime: Arc<StudioRuntime>,
    thread_id: String,
    agent_key: pl_studio_runtime::AgentKey,
    lane: usize,
) -> Result<ObserverHandle> {
    let cancel = CancellationToken::new();
    let child = cancel.clone();
    let task = match lane % 5 {
        0 => {
            let feed = runtime.open_conversation_feed(&thread_id, 32).await?;
            tokio::spawn(async move {
                let mut seen = 0usize;
                loop {
                    tokio::select! {
                        () = child.cancelled() => break,
                        ev = feed.next_event() => {
                            if ev.is_none() { break; }
                            seen += 1;
                        }
                    }
                }
                feed.close().await;
                seen
            })
        }
        1 => {
            let obs = runtime
                .statistics()
                .observe_agent_statistics(agent_key, child.clone())
                .await?;
            tokio::spawn(async move {
                let mut seen = 0usize;
                while let Ok(Some(_)) = obs.next().await {
                    seen += 1;
                }
                let _ = obs.close().await;
                seen
            })
        }
        2 => {
            let obs = runtime
                .statistics()
                .observe_token_speed(agent_key, child.clone())
                .await?;
            tokio::spawn(async move {
                let mut seen = 0usize;
                while let Ok(Some(_)) = obs.next().await {
                    seen += 1;
                }
                let _ = obs.close().await;
                seen
            })
        }
        3 => {
            let obs = runtime
                .statistics()
                .observe_session_costs(agent_key.session_id, child.clone());
            tokio::spawn(async move {
                let mut seen = 0usize;
                while let Ok(Some(_)) = obs.next().await {
                    seen += 1;
                }
                let _ = obs.close().await;
                seen
            })
        }
        _ => {
            let obs = runtime
                .statistics()
                .observe_model_performance(child.clone());
            tokio::spawn(async move {
                let mut seen = 0usize;
                while let Ok(Some(_)) = obs.next().await {
                    seen += 1;
                }
                let _ = obs.close().await;
                seen
            })
        }
    };
    Ok(ObserverHandle { cancel, task })
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct LedgerTotals {
    attempts: u64,
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    admission_gap_count: u64,
    live_gaps: usize,
}

async fn wait_for_exact_ledger(
    runtime: &StudioRuntime,
    keys: &[pl_studio_runtime::AgentKey],
    expected_per_agent: (u64, u64, u64, u64),
    deadline: Duration,
) -> Result<LedgerTotals> {
    let (exp_attempts, exp_in, exp_out, exp_reason) = expected_per_agent;
    tokio::time::timeout(deadline, async {
        loop {
            let mut total = LedgerTotals::default();
            let mut all_settled = true;
            for key in keys {
                let snap = runtime.statistics().query_agent(key.clone()).await?;
                ensure!(
                    !snap.health.statistics_gap,
                    "unexpected statistics_gap for {:?}",
                    key
                );
                let gap_sum: u64 = snap.health.admission_gaps.iter().map(|g| g.count).sum();
                ensure!(
                    gap_sum == 0,
                    "unexpected admission gaps ({gap_sum}) for {:?}: {:?}",
                    key,
                    snap.health.admission_gaps
                );
                let a = snap.totals.native_api_attempts.succeeded;
                let i = snap.totals.measured.input_tokens.known;
                let o = snap.totals.measured.output_tokens.known;
                let r = snap.totals.measured.reasoning_tokens.known;
                if a < exp_attempts || i < exp_in || o < exp_out || r < exp_reason {
                    all_settled = false;
                }
                total.attempts += a;
                total.input_tokens += i;
                total.output_tokens += o;
                total.reasoning_tokens += r;
                total.admission_gap_count += gap_sum;
                if snap.health.live_gap {
                    total.live_gaps += 1;
                }
            }
            if all_settled {
                for key in keys {
                    let snap = runtime.statistics().query_agent(key.clone()).await?;
                    ensure!(
                        snap.totals.native_api_attempts.succeeded == exp_attempts
                            && snap.totals.measured.input_tokens.known == exp_in
                            && snap.totals.measured.output_tokens.known == exp_out
                            && snap.totals.measured.reasoning_tokens.known == exp_reason,
                        "exact ledger mismatch for {:?}: got ({}, {}, {}, {}), expected {:?}",
                        key,
                        snap.totals.native_api_attempts.succeeded,
                        snap.totals.measured.input_tokens.known,
                        snap.totals.measured.output_tokens.known,
                        snap.totals.measured.reasoning_tokens.known,
                        expected_per_agent
                    );
                }
                return Ok::<_, anyhow::Error>(total);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("timed out waiting for exact ledger settlement")?
}

async fn sum_ledger_for_keys(
    runtime: &StudioRuntime,
    keys: &[pl_studio_runtime::AgentKey],
) -> Result<LedgerTotals> {
    let mut total = LedgerTotals::default();
    for key in keys {
        let snap = runtime.statistics().query_agent(key.clone()).await?;
        ensure!(
            !snap.health.statistics_gap,
            "unexpected statistics_gap for {:?}",
            key
        );
        let gap_sum: u64 = snap.health.admission_gaps.iter().map(|g| g.count).sum();
        total.attempts += snap.totals.native_api_attempts.succeeded;
        total.input_tokens += snap.totals.measured.input_tokens.known;
        total.output_tokens += snap.totals.measured.output_tokens.known;
        total.reasoning_tokens += snap.totals.measured.reasoning_tokens.known;
        total.admission_gap_count += gap_sum;
        if snap.health.live_gap {
            total.live_gaps += 1;
        }
    }
    Ok(total)
}

async fn observer_fanout_scaling() -> Result<()> {
    const SESSIONS: usize = 4;
    const TURNS: usize = 3;
    // Per agent: warmup [bench:tool] = 1 tool call (in=11, out=3, r=0) + 1 text reply (in=11, out=5, r=1),
    // plus TURNS (3) text replies (each in=11, out=5, r=1).
    const EXPECTED_PER_AGENT: (u64, u64, u64, u64) = (5, 55, 23, 4);
    let counts = [0usize, 1, 10, 100];

    let mut baseline_ledger: Option<LedgerTotals> = None;
    let mut baseline_requests: Option<u64> = None;

    println!(
        "\n=== [Bench 5] Observer Fan-out Scaling (0 / 1 / 10 / 100, clk_tck={}) ===",
        clk_tck()
    );
    for observer_count in counts {
        let cluster = Arc::new(BenchCluster::start(2, Duration::from_millis(2)).await?);
        let cpu_before = ProcSnapshot::read();

        let mut threads = Vec::with_capacity(SESSIONS);
        let mut keys = Vec::with_capacity(SESSIONS);
        let mut hosts = Vec::with_capacity(SESSIONS);
        for idx in 0..SESSIONS {
            let inp = format!("in-scale-{observer_count}-{idx}-0");
            let tid = cluster
                .create_session(
                    idx % 2,
                    &format!("Scale {observer_count}-{idx}"),
                    &format!("[bench:tool] warmup {idx}"),
                    &inp,
                )
                .await?;
            let host = live_host(&cluster.runtime, &tid)?;
            keys.push(agent_key_for_thread(&cluster.runtime, &tid).await?);
            threads.push(tid);
            hosts.push(host);
        }
        // Complete turn 0 before attaching steady-state observers so every tier measures the same 3 turns.
        for (idx, host) in hosts.iter().enumerate() {
            let inp = format!("in-scale-{observer_count}-{idx}-0");
            wait_turn_via_host(
                &cluster.runtime,
                &threads[idx],
                host,
                &inp,
                Instant::now(),
                Duration::from_secs(60),
            )
            .await?;
        }

        let mut observers = Vec::with_capacity(observer_count);
        for obs_idx in 0..observer_count {
            let target = obs_idx % SESSIONS;
            observers.push(
                spawn_observer(
                    Arc::clone(&cluster.runtime),
                    threads[target].clone(),
                    keys[target].clone(),
                    obs_idx,
                )
                .await?,
            );
        }

        let wall_start = Instant::now();
        let mut cmd_to_step = Vec::with_capacity(SESSIONS * TURNS);
        let mut ttfts = Vec::with_capacity(SESSIONS * TURNS);
        let mut turn_totals = Vec::with_capacity(SESSIONS * TURNS);
        for turn_idx in 1..=TURNS {
            let mut futs = Vec::with_capacity(SESSIONS);
            for (idx, tid) in threads.iter().enumerate() {
                let cluster = Arc::clone(&cluster);
                let tid = tid.clone();
                let host = hosts[idx].clone();
                let inp = format!("in-scale-{observer_count}-{idx}-{turn_idx}");
                futs.push(tokio::spawn(async move {
                    let started = Instant::now();
                    cluster
                        .submit_followup(&tid, &format!("scale turn {turn_idx}"), &inp)
                        .await?;
                    wait_turn_via_host(
                        &cluster.runtime,
                        &tid,
                        &host,
                        &inp,
                        started,
                        Duration::from_secs(60),
                    )
                    .await
                }));
            }
            for f in futs {
                let m = f.await??;
                cmd_to_step.push(m.command_to_step);
                ttfts.push(m.ttft);
                turn_totals.push(m.total);
            }
        }
        let wall_elapsed = wall_start.elapsed();
        let mut observer_events = 0usize;
        for obs in observers {
            obs.cancel.cancel();
            observer_events += obs.task.await?;
        }

        let api_requests = cluster.server.state.total_requests.load(Ordering::Relaxed);
        let ledger = wait_for_exact_ledger(
            &cluster.runtime,
            &keys,
            EXPECTED_PER_AGENT,
            Duration::from_secs(15),
        )
        .await?;
        let proc_after = ProcSnapshot::read();
        drop(hosts);
        let cluster = Arc::try_unwrap(cluster)
            .map_err(|_| anyhow::anyhow!("bench cluster still has references"))?;
        let shutdown_elapsed = cluster.shutdown().await?;

        if let Some(base) = baseline_ledger {
            ensure!(
                ledger.attempts == base.attempts
                    && ledger.input_tokens == base.input_tokens
                    && ledger.output_tokens == base.output_tokens
                    && ledger.reasoning_tokens == base.reasoning_tokens,
                "observer_count={observer_count} changed reliable ledger: got {ledger:?} vs base {base:?}"
            );
            ensure!(
                Some(api_requests) == baseline_requests,
                "observer_count={observer_count} changed API request count: got {api_requests} vs base {baseline_requests:?}"
            );
        } else {
            baseline_ledger = Some(ledger);
            baseline_requests = Some(api_requests);
        }

        println!(
            "observers={observer_count:3} | wall={:6.1}ms | turn p50={:5.1} p95={:5.1} p99={:5.1} max={:5.1}ms | cmd->step p50={:5.1} p95={:5.1} p99={:5.1}ms | ttft p50={:5.1} p95={:5.1} p99={:5.1}ms | api_req={api_requests} attempts={} in={} out={} reason={} | obs_ev={observer_events} gap_sum={} live_gap={} | cpu={}ms rss={:.1}MiB hwm={:.1}MiB | shutdown={:.1}ms",
            wall_elapsed.as_secs_f64() * 1000.0,
            percentile_ms(&turn_totals, 0.50),
            percentile_ms(&turn_totals, 0.95),
            percentile_ms(&turn_totals, 0.99),
            percentile_ms(&turn_totals, 1.0),
            percentile_ms(&cmd_to_step, 0.50),
            percentile_ms(&cmd_to_step, 0.95),
            percentile_ms(&cmd_to_step, 0.99),
            percentile_ms(&ttfts, 0.50),
            percentile_ms(&ttfts, 0.95),
            percentile_ms(&ttfts, 0.99),
            ledger.attempts,
            ledger.input_tokens,
            ledger.output_tokens,
            ledger.reasoning_tokens,
            ledger.admission_gap_count,
            ledger.live_gaps,
            proc_after.cpu_ms.saturating_sub(cpu_before.cpu_ms),
            proc_after.rss_kib as f64 / 1024.0,
            proc_after.hwm_kib as f64 / 1024.0,
            shutdown_elapsed.as_secs_f64() * 1000.0,
        );
    }
    Ok(())
}

async fn hundred_agents_slow_subscribers_and_burst() -> Result<()> {
    const AGENTS: usize = 100;
    const SETUP_BATCH: usize = 16;
    // Per agent: single barriered [bench:burst100] text reply (in=11, out=5, r=1).
    const EXPECTED_PER_AGENT: (u64, u64, u64, u64) = (1, 11, 5, 1);

    let cluster = Arc::new(BenchCluster::start(4, Duration::from_millis(10)).await?);
    let gate = cluster.server.state.register_stall("[bench:burst100]");
    let proc_start = ProcSnapshot::read();
    let wall_start = Instant::now();

    // Step 1: Create all 100 real StudioRuntime sessions directly into the barrier-gated
    // `[bench:burst100]` turn (bounded creation concurrency so DB setup is smooth).
    // Because every session stays actively in-flight at `response.created`, zero sessions are
    // idle-evicted by residency capacity before the burst releases.
    let mut threads = Vec::with_capacity(AGENTS);
    let mut keys = Vec::with_capacity(AGENTS);
    let mut hosts = Vec::with_capacity(AGENTS);
    let mut turn_futs = Vec::with_capacity(AGENTS);
    for batch_start in (0..AGENTS).step_by(SETUP_BATCH) {
        let batch_end = (batch_start + SETUP_BATCH).min(AGENTS);
        let mut init_futs = Vec::with_capacity(batch_end - batch_start);
        for idx in batch_start..batch_end {
            let cluster = Arc::clone(&cluster);
            init_futs.push(tokio::spawn(async move {
                let inp = format!("in-b100-burst-{idx}");
                let started = Instant::now();
                let tid = cluster
                    .create_session(
                        idx % 4,
                        &format!("Burst100 {idx}"),
                        &format!("[bench:burst100] agent {idx}"),
                        &inp,
                    )
                    .await?;
                let host = live_host(&cluster.runtime, &tid)?;
                let key = agent_key_for_thread(&cluster.runtime, &tid).await?;
                Ok::<_, anyhow::Error>((tid, key, host, inp, started))
            }));
        }
        for fut in init_futs {
            let (tid, key, host, inp, started) = fut.await??;
            let cluster_ref = Arc::clone(&cluster);
            let tid_clone = tid.clone();
            let host_clone = host.clone();
            turn_futs.push(tokio::spawn(async move {
                wait_turn_via_host(
                    &cluster_ref.runtime,
                    &tid_clone,
                    &host_clone,
                    &inp,
                    started,
                    Duration::from_secs(120),
                )
                .await
            }));
            threads.push(tid);
            keys.push(key);
            hosts.push(host);
        }
    }

    // Step 2: Wait until ALL 100 requests are simultaneously parked at the fake server barrier
    // (`response.created` sent, zero text deltas emitted yet).
    tokio::time::timeout(Duration::from_secs(45), async {
        while gate.reached_flag.load(Ordering::Acquire) < AGENTS {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("not all 100 burst requests reached the fake server barrier")?;
    let barrier_in_flight = cluster.server.state.in_flight.load(Ordering::Relaxed);

    // Step 3: Attach ALL observers BEFORE releasing the burst (25% paused/slow, 75% active fast consumers),
    // including direct THREAD_LIVE_EVENTS ring subscribers and API_LIVE_CHANGED Signal subscribers.
    let mut paused_live_subs = Vec::with_capacity(AGENTS / 4);
    let mut paused_api_subs = Vec::with_capacity(AGENTS / 4);
    let mut paused_feeds = Vec::with_capacity(AGENTS / 4);
    let mut paused_stats = Vec::with_capacity(AGENTS / 4);
    let fast_cancel = CancellationToken::new();
    let mut fast_tasks = Vec::new();
    let fast_lagged = Arc::new(AtomicU64::new(0));
    let fast_resync = Arc::new(AtomicU64::new(0));
    let fast_events = Arc::new(AtomicU64::new(0));
    let fast_api_signals = Arc::new(AtomicU64::new(0));

    for idx in 0..AGENTS {
        if idx.is_multiple_of(4) {
            paused_live_subs.push((idx, hosts[idx].subscribe_events()));
            paused_api_subs.push((idx, hosts[idx].subscribe_api_live_signal()?));
            paused_feeds.push(
                cluster
                    .runtime
                    .open_conversation_feed(&threads[idx], 16)
                    .await?,
            );
            paused_stats.push(
                cluster
                    .runtime
                    .statistics()
                    .observe_agent_statistics(keys[idx].clone(), CancellationToken::new())
                    .await?,
            );
        } else {
            let mut ev_sub = hosts[idx].subscribe_events();
            let mut api_sub = hosts[idx].subscribe_api_live_signal()?;
            let c1 = fast_cancel.clone();
            let c2 = fast_cancel.clone();
            let lagged = Arc::clone(&fast_lagged);
            let resync = Arc::clone(&fast_resync);
            let ev_cnt = Arc::clone(&fast_events);
            let api_cnt = Arc::clone(&fast_api_signals);
            fast_tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = c1.cancelled() => break,
                        res = ev_sub.receiver.recv() => match res {
                            Ok(batch) => {
                                ev_cnt.fetch_add(1, Ordering::Relaxed);
                                if batch.is_resync_required() {
                                    resync.fetch_add(1, Ordering::Relaxed);
                                    if !ev_sub.resync() { break; }
                                }
                            }
                            Err(pl_bus::RecvError::Lagged { .. }) => {
                                lagged.fetch_add(1, Ordering::Relaxed);
                                if !ev_sub.resync() { break; }
                            }
                            Err(pl_bus::RecvError::Closed) => break,
                        }
                    }
                }
            }));
            fast_tasks.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = c2.cancelled() => break,
                        res = api_sub.changed() => {
                            if res.is_err() { break; }
                            api_sub.mark_current();
                            api_cnt.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }));
        }
    }

    // Step 4: Release ALL 100 burst streams simultaneously!
    let bus_peak = cluster.runtime.bus_stats();
    let burst_release = Instant::now();
    gate.release();

    let mut turn_totals = Vec::with_capacity(AGENTS);
    let mut cmd_to_step = Vec::with_capacity(AGENTS);
    let mut ttfts = Vec::with_capacity(AGENTS);
    for fut in turn_futs {
        let m = fut.await??;
        turn_totals.push(m.total);
        cmd_to_step.push(m.command_to_step);
        ttfts.push(m.ttft);
    }
    let wall_elapsed = burst_release.elapsed();
    let _total_elapsed = wall_start.elapsed();

    // Step 5: Drain paused ring & API subscribers and verify real Lagged / ResyncRequired + cleared ApiLiveCut.
    let mut paused_lagged = 0u64;
    let mut paused_resync = 0u64;
    for (_idx, sub) in &mut paused_live_subs {
        loop {
            match sub.receiver.try_recv() {
                Ok(batch) => {
                    if batch.is_resync_required() {
                        paused_resync += 1;
                    }
                }
                Err(pl_bus::TryRecvError::Lagged { .. }) => {
                    paused_lagged += 1;
                    break;
                }
                Err(pl_bus::TryRecvError::Empty | pl_bus::TryRecvError::Closed) => break,
            }
        }
    }
    for (idx, _sub) in &paused_api_subs {
        ensure!(
            hosts[*idx].api_live_cut().sample.is_none(),
            "paused API_LIVE_CHANGED host {idx} retained stale active sample after completion"
        );
    }

    // Step 6: Verify exact committed ledger across all 100 Agents with sum(gap.count) == 0.
    let ledger = wait_for_exact_ledger(
        &cluster.runtime,
        &keys,
        EXPECTED_PER_AGENT,
        Duration::from_secs(30),
    )
    .await?;
    let peak_in_flight = cluster.server.state.max_in_flight.load(Ordering::Relaxed);
    ensure!(
        peak_in_flight >= AGENTS,
        "expected peak_in_flight >= {AGENTS}, got {peak_in_flight}"
    );

    // Step 7: Retire/close the 25 paused hosts while their subscriptions remain attached and verify
    // immediate Closed wakeup without disturbing sibling hosts.
    let retire_start = Instant::now();
    for (idx, _) in &paused_live_subs {
        hosts[*idx].close().await?;
    }
    for (_idx, sub) in &mut paused_live_subs {
        let closed = tokio::time::timeout(Duration::from_secs(2), sub.receiver.recv()).await?;
        ensure!(
            matches!(closed, Err(pl_bus::RecvError::Closed)),
            "retired paused live sub did not close immediately: {closed:?}"
        );
    }
    for (_idx, sub) in &mut paused_api_subs {
        let closed = tokio::time::timeout(Duration::from_secs(2), sub.changed()).await?;
        ensure!(
            closed.is_err(),
            "retired paused API signal did not close immediately"
        );
    }
    let retire_elapsed = retire_start.elapsed();

    fast_cancel.cancel();
    for t in fast_tasks {
        let _ = t.await;
    }
    for feed in paused_feeds {
        feed.close().await;
    }
    for stat in paused_stats {
        let _ = stat.close().await;
    }
    drop(paused_live_subs);
    drop(paused_api_subs);
    drop(hosts);

    let proc_end = ProcSnapshot::read();
    let cluster = Arc::try_unwrap(cluster)
        .map_err(|_| anyhow::anyhow!("bench cluster still has references"))?;
    let bus_pre_shutdown = cluster.runtime.bus_stats();
    let shutdown_elapsed = cluster.shutdown().await?;

    println!(
        "\n=== [Bench 6] 100 Active Agents + 25% Paused + Barriered Burst (clk_tck={}) ===",
        clk_tck()
    );
    println!(
        "barrier_in_flight={barrier_in_flight} peak_in_flight={peak_in_flight} | wall={:.1}ms | retire_25_hosts={:.1}ms | bus_peak=({},{},{}) bus_pre_shutdown=({},{},{})",
        wall_elapsed.as_secs_f64() * 1000.0,
        retire_elapsed.as_secs_f64() * 1000.0,
        bus_peak.families,
        bus_peak.channels,
        bus_peak.receivers,
        bus_pre_shutdown.families,
        bus_pre_shutdown.channels,
        bus_pre_shutdown.receivers,
    );
    println!(
        "turn p50={:5.1} p95={:5.1} p99={:5.1} max={:5.1}ms | cmd->step p50={:5.1} p95={:5.1} p99={:5.1}ms | ttft p50={:5.1} p95={:5.1} p99={:5.1}ms",
        percentile_ms(&turn_totals, 0.50),
        percentile_ms(&turn_totals, 0.95),
        percentile_ms(&turn_totals, 0.99),
        percentile_ms(&turn_totals, 1.0),
        percentile_ms(&cmd_to_step, 0.50),
        percentile_ms(&cmd_to_step, 0.95),
        percentile_ms(&cmd_to_step, 0.99),
        percentile_ms(&ttfts, 0.50),
        percentile_ms(&ttfts, 0.95),
        percentile_ms(&ttfts, 0.99),
    );
    println!(
        "ring: fast_ev={} fast_lag={} fast_resync={} fast_api_sig={} | paused_lag={} paused_resync={}",
        fast_events.load(Ordering::Relaxed),
        fast_lagged.load(Ordering::Relaxed),
        fast_resync.load(Ordering::Relaxed),
        fast_api_signals.load(Ordering::Relaxed),
        paused_lagged,
        paused_resync,
    );
    println!(
        "ledger: attempts={} in={} out={} reason={} gap_sum={} live_gap={} | cpu={}ms rss={:.1}MiB hwm={:.1}MiB threads={} | shutdown={:.1}ms",
        ledger.attempts,
        ledger.input_tokens,
        ledger.output_tokens,
        ledger.reasoning_tokens,
        ledger.admission_gap_count,
        ledger.live_gaps,
        proc_end.cpu_ms.saturating_sub(proc_start.cpu_ms),
        proc_end.rss_kib as f64 / 1024.0,
        proc_end.hwm_kib as f64 / 1024.0,
        proc_end.threads,
        shutdown_elapsed.as_secs_f64() * 1000.0,
    );
    ensure!(
        paused_resync
            + fast_resync.load(Ordering::Relaxed)
            + paused_lagged
            + fast_lagged.load(Ordering::Relaxed)
            > 0,
        "burst test did not actually trigger any Lagged or ResyncRequired event"
    );
    Ok(())
}

async fn three_minute_rss_soak() -> Result<()> {
    const POOL_SESSIONS: usize = 8;
    const SAMPLE_INTERVAL: Duration = Duration::from_secs(15);
    let duration_secs: u64 = std::env::var("ANYWORK_SOAK_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(180);
    let idle_secs = (duration_secs / 10).clamp(2, 15);
    let active_duration = Duration::from_secs(duration_secs.saturating_sub(idle_secs));

    let cluster = Arc::new(BenchCluster::start(2, Duration::from_millis(1)).await?);
    let mut threads = Vec::with_capacity(POOL_SESSIONS);
    let mut keys = Vec::with_capacity(POOL_SESSIONS);
    for idx in 0..POOL_SESSIONS {
        let inp = format!("in-soak-{idx}-0");
        let tid = cluster
            .create_session(idx % 2, &format!("Soak {idx}"), "soak warmup", &inp)
            .await?;
        let host = live_host(&cluster.runtime, &tid)?;
        keys.push(agent_key_for_thread(&cluster.runtime, &tid).await?);
        wait_turn_via_host(
            &cluster.runtime,
            &tid,
            &host,
            &inp,
            Instant::now(),
            Duration::from_secs(60),
        )
        .await?;
        threads.push(tid);
    }

    let workers = tokio::runtime::Handle::current().metrics().num_workers();
    println!(
        "\n=== [Bench 7] RSS Soak (idle={idle_secs}s + active={}s, {POOL_SESSIONS} sessions, workers={workers}, clk_tck={}) ===",
        active_duration.as_secs(),
        clk_tck()
    );

    // Phase A: Pure idle attach/drop churn (must trigger zero API calls).
    let api_before_idle = cluster.server.state.total_requests.load(Ordering::Relaxed);
    let idle_cpu_start = ProcSnapshot::read().cpu_ms;
    let idle_start = Instant::now();
    let mut idle_iters = 0u64;
    while idle_start.elapsed() < Duration::from_secs(idle_secs) {
        let idx = (idle_iters as usize) % POOL_SESSIONS;
        let mut obs = Vec::with_capacity(4);
        for lane in 0..4 {
            obs.push(
                spawn_observer(
                    Arc::clone(&cluster.runtime),
                    threads[idx].clone(),
                    keys[idx].clone(),
                    lane,
                )
                .await?,
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        for handle in obs {
            handle.cancel.cancel();
            let _ = handle.task.await?;
        }
        idle_iters += 1;
    }
    let idle_snap = ProcSnapshot::read();
    let api_after_idle = cluster.server.state.total_requests.load(Ordering::Relaxed);
    ensure!(
        api_after_idle == api_before_idle,
        "idle observer churn triggered unexpected API requests: {api_before_idle} -> {api_after_idle}"
    );
    println!(
        "soak idle phase: iters={idle_iters} extra_api_req=0 cpu_ms={} rss={:.1}MiB hwm={:.1}MiB",
        idle_snap.cpu_ms.saturating_sub(idle_cpu_start),
        idle_snap.rss_kib as f64 / 1024.0,
        idle_snap.hwm_kib as f64 / 1024.0,
    );

    // Phase B: Active bounded-pool burst/turn + subscribe/switch/close churn.
    let started = Instant::now();
    let mut next_sample = started;
    let mut iter = 0u64;
    let mut turn_seq = 1u64;
    let mut samples: Vec<(u64, ProcSnapshot, u64)> = Vec::new();
    let cpu_start = ProcSnapshot::read().cpu_ms;

    while started.elapsed() < active_duration {
        let idx = (iter as usize) % POOL_SESSIONS;
        let tid = threads[idx].clone();
        let key = keys[idx].clone();

        let mut obs = Vec::with_capacity(4);
        for lane in 0..4 {
            obs.push(
                spawn_observer(Arc::clone(&cluster.runtime), tid.clone(), key.clone(), lane)
                    .await?,
            );
        }
        if iter.is_multiple_of(4) {
            let inp = format!("in-soak-{idx}-{turn_seq}");
            turn_seq += 1;
            cluster.submit_followup(&tid, "soak turn", &inp).await?;
            let host = live_host(&cluster.runtime, &tid)?;
            wait_turn_via_host(
                &cluster.runtime,
                &tid,
                &host,
                &inp,
                Instant::now(),
                Duration::from_secs(60),
            )
            .await?;
        } else {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for handle in obs {
            handle.cancel.cancel();
            let _ = handle.task.await?;
        }
        iter += 1;

        if Instant::now() >= next_sample {
            let snap = ProcSnapshot::read();
            let bs = cluster.runtime.bus_stats();
            let elapsed_s = started.elapsed().as_secs();
            println!(
                "soak active t={elapsed_s:3}s iter={iter:4} turns={turn_seq:4} rss={:.1}MiB hwm={:.1}MiB threads={} cpu_ms={} bus=({},{},{})",
                snap.rss_kib as f64 / 1024.0,
                snap.hwm_kib as f64 / 1024.0,
                snap.threads,
                snap.cpu_ms.saturating_sub(cpu_start),
                bs.families,
                bs.channels,
                bs.receivers,
            );
            samples.push((elapsed_s, snap, iter));
            next_sample = Instant::now() + SAMPLE_INTERVAL;
        }
    }

    let final_snap = ProcSnapshot::read();
    let bus_final = cluster.runtime.bus_stats();
    let ledger = sum_ledger_for_keys(&cluster.runtime, &keys).await?;
    let cluster = Arc::try_unwrap(cluster)
        .map_err(|_| anyhow::anyhow!("bench cluster still has references"))?;
    let shutdown_elapsed = cluster.shutdown().await?;

    let warmup_rss = samples
        .iter()
        .find(|(t, _, _)| *t >= 30)
        .or_else(|| samples.first())
        .map(|(_, s, _)| s.rss_kib)
        .unwrap_or(final_snap.rss_kib);
    let rss_delta_mib = (final_snap.rss_kib as f64 - warmup_rss as f64) / 1024.0;
    println!(
        "soak summary: iters={iter} turns={turn_seq} attempts={} in={} out={} reason={} gap_sum={} live_gap={} | warmup_rss={:.1}MiB final_rss={:.1}MiB hwm={:.1}MiB delta={rss_delta_mib:+.1}MiB | bus=({},{},{}) | shutdown={:.1}ms",
        ledger.attempts,
        ledger.input_tokens,
        ledger.output_tokens,
        ledger.reasoning_tokens,
        ledger.admission_gap_count,
        ledger.live_gaps,
        warmup_rss as f64 / 1024.0,
        final_snap.rss_kib as f64 / 1024.0,
        final_snap.hwm_kib as f64 / 1024.0,
        bus_final.families,
        bus_final.channels,
        bus_final.receivers,
        shutdown_elapsed.as_secs_f64() * 1000.0,
    );
    ensure!(
        ledger.admission_gap_count == 0,
        "expected 0 admission gaps during RSS soak, got {}",
        ledger.admission_gap_count
    );
    Ok(())
}

fn main() -> Result<()> {
    let scenario = std::env::args().skip(1).find(|s| s != "--bench");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(8)
        .enable_all()
        .build()?;
    match scenario.as_deref() {
        Some("multi_session_concurrent_throughput") => {
            runtime.block_on(multi_session_concurrent_throughput())
        }
        Some("noisy_neighbor_isolation") => runtime.block_on(noisy_neighbor_isolation()),
        Some("session_churn_and_subscription_cleanup") => {
            runtime.block_on(session_churn_and_subscription_cleanup())
        }
        Some("hot_shutdown_under_multi_session_load") => {
            runtime.block_on(hot_shutdown_under_multi_session_load())
        }
        Some("observer_fanout_scaling") => runtime.block_on(observer_fanout_scaling()),
        Some("hundred_agents_slow_subscribers_and_burst") => {
            runtime.block_on(hundred_agents_slow_subscribers_and_burst())
        }
        Some("three_minute_rss_soak") => runtime.block_on(three_minute_rss_soak()),
        _ => anyhow::bail!(
            "select a scenario: multi_session_concurrent_throughput, noisy_neighbor_isolation, session_churn_and_subscription_cleanup, hot_shutdown_under_multi_session_load, observer_fanout_scaling, hundred_agents_slow_subscribers_and_burst, three_minute_rss_soak"
        ),
    }
}
