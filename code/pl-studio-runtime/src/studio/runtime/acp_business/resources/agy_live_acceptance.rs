//! Opt-in 真机同步观测验收：外部驱动真实 `agy acp --stdio`，本入口只做实时观测与核对。
//!
//! 该入口只在显式选中时运行（`ANYWORK_AGY_LIVE_ACCEPTANCE=1`），并始终使用自己的隔离临时
//! 统计库，不读写产品数据。**缺前置必须失败**：环境变量、库目录、控制目录或新鲜会话任何
//! 一项不满足都直接报错，绝不静默跳过。
//!
//! 时序由外部驱动掌握：驱动先在隔离项目里 `session/new` 拿到真实 sessionId，再启动本测试；
//! 本测试确认会话库为空、feed 已建立、生产测量 worker 已启动后写 `ready.json`；驱动随后按
//! 「提交 start → 等确认 → 发 prompt → 收到真实响应 → 提交 finish」推进两轮，最后提交真实
//! ACP usage 与 `done.json`。
//!
//! 环境变量：
//! - `ANYWORK_AGY_LIVE_ACCEPTANCE=1`：显式选中
//! - `ANYWORK_AGY_LIVE_CONVERSATIONS`：会话库目录（`<uuid>.db` 所在目录）
//! - `ANYWORK_AGY_LIVE_CONVERSATION`：本次新建会话的 session uuid（必须等于库文件名）
//! - `ANYWORK_AGY_LIVE_CONTROL`：临时控制目录（命令与确认文件）
//! - 可选 `ANYWORK_AGY_LIVE_ARCHIVE`：`cli`（默认）或 `standalone`
//! - 可选 `ANYWORK_AGY_LIVE_TIMEOUT_SECS`：整体上限（默认 600）
//! - 可选 `ANYWORK_AGY_LIVE_MAX_LATENCY_MS`：逐条「首次可读 → 订阅可见」上限
//!
//! 控制协议（驱动侧必须原子落盘：写临时文件后 rename）：
//! - `ready.json`：本测试就绪
//! - `start-<seq>.json` `{"sequence","startedAtMillis","text"}` → 确认 `start-<seq>.json.ack`
//! - `finish-<seq>.json` `{"sequence","finishedAtMillis"}` → 确认 `finish-<seq>.json.ack`
//! - `usage.json` `{"turns":[<ACP usage>...]}` → 确认 `usage.json.ack`
//! - `done.json`：本轮结束；全部核对与清理完成后才写 `done.json.ack`
//!
//! 运行：`cargo test -p pl-studio-runtime agy_live_acceptance -- --ignored --nocapture`

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use pl_acp::session::{
    PromptCompleted, PromptOutcome, PromptStarted, PromptTextFingerprint, PromptTextFingerprints,
    StatisticsObservation, SuccessfulPromptWindow,
};
use pl_studio_statistics::ledger::calls::AcpCostSessionOrigin;
use pl_studio_statistics::{Evidence, HistoryQuery, ObservationUnit, Source, UsageCounters};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::super::agy_telemetry;
use super::statistics::run_id;
use super::statistics::test_support::{Harness, MODEL, harness, run};
use super::throughput::measure;
use crate::studio::runtime::acp_launch::AntigravityArchive;

/// 独立只读观察 `gen_metadata` 首次可见的间隔。
const READABLE_POLL: Duration = Duration::from_millis(20);
/// 终态后索引连续稳定多少次才收束。
const SETTLE_READS: u32 = 3;
const HISTORY_LIMIT: u32 = 128;

#[derive(serde::Deserialize)]
struct StartCommand {
    sequence: u64,
    #[serde(rename = "startedAtMillis")]
    started_at_millis: u64,
    text: String,
}

#[derive(serde::Deserialize)]
struct FinishCommand {
    sequence: u64,
    #[serde(rename = "finishedAtMillis")]
    finished_at_millis: u64,
}

#[derive(serde::Deserialize)]
struct UsageReport {
    turns: Vec<AcpUsage>,
}

/// 对端 `session/prompt` 报告的真实 usage；`inputTokens` 是未缓存输入，thought 含于输出。
#[derive(Debug, Clone, Copy, serde::Deserialize)]
struct AcpUsage {
    #[serde(rename = "inputTokens")]
    input_tokens: u64,
    #[serde(rename = "outputTokens")]
    output_tokens: u64,
    #[serde(rename = "totalTokens")]
    total_tokens: u64,
    #[serde(default, rename = "thoughtTokens")]
    thought_tokens: Option<u64>,
    #[serde(default, rename = "cachedReadTokens")]
    cached_read_tokens: Option<u64>,
    #[serde(default, rename = "cachedWriteTokens")]
    cached_write_tokens: Option<u64>,
}

/// 一轮真实 prompt 的冻结边界与终态时刻。
struct Round {
    started_at: SystemTime,
    text: PromptTextFingerprints,
    terminal_at: Option<Instant>,
}

/// 一条生成明细首次对订阅可见时的事实。
struct Detail {
    record_id: String,
    run_id: String,
    usage: UsageCounters,
    first_visible: Instant,
}

fn fingerprint(text: &str) -> PromptTextFingerprint {
    PromptTextFingerprint {
        bytes: text.len(),
        sha256: Sha256::digest(text.as_bytes()).into(),
    }
}

fn fingerprints(text: &str) -> PromptTextFingerprints {
    PromptTextFingerprints {
        last_user_text: fingerprint(text.trim()),
        space_joined_text: Some(fingerprint(text)),
    }
}

fn millis(value: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(value)
}

fn generation_index(record_id: &str) -> Option<i64> {
    record_id.rsplit(':').next()?.parse::<i64>().ok()
}

fn write_atomic(path: &Path, body: &str) -> Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".partial");
    let temp = PathBuf::from(temp);
    std::fs::write(&temp, body).with_context(|| format!("write {temp:?}"))?;
    std::fs::rename(&temp, path).with_context(|| format!("rename {temp:?} to {path:?}"))?;
    Ok(())
}

/// 控制目录中尚未确认的命令文件名（按名字排序，`.json` 结尾）。
fn pending_commands(control: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in
        std::fs::read_dir(control).with_context(|| format!("read control directory {control:?}"))?
    {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".json") || name == "ready.json" {
            continue;
        }
        if control.join(format!("{name}.ack")).exists() {
            continue;
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// 独立并发只读观察：记录每条生成在 `gen_metadata` 中首次可读的时刻。
async fn poll_first_readable(
    database: PathBuf,
    seen: Arc<Mutex<BTreeMap<i64, Instant>>>,
    cancellation: CancellationToken,
) {
    let mut ticker = tokio::time::interval(READABLE_POLL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => break,
            _ = ticker.tick() => {}
        }
        if let Some(indices) = agy_telemetry::readable_generation_indices(&database).await {
            let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            for index in indices {
                seen.entry(index).or_insert(now);
            }
        }
    }
}

#[tokio::test]
#[ignore = "opt-in live acceptance: an external driver must run a fresh real agy acp session"]
async fn fresh_session_generations_reach_the_subscription_with_measured_latency() -> Result<()> {
    ensure!(
        std::env::var("ANYWORK_AGY_LIVE_ACCEPTANCE").as_deref() == Ok("1"),
        "this entry never skips: set ANYWORK_AGY_LIVE_ACCEPTANCE=1 and drive a fresh real agy acp session"
    );
    let conversations = PathBuf::from(
        std::env::var("ANYWORK_AGY_LIVE_CONVERSATIONS")
            .context("ANYWORK_AGY_LIVE_CONVERSATIONS is required")?,
    );
    let conversation = std::env::var("ANYWORK_AGY_LIVE_CONVERSATION")
        .context("ANYWORK_AGY_LIVE_CONVERSATION is required")?;
    let control = PathBuf::from(
        std::env::var("ANYWORK_AGY_LIVE_CONTROL")
            .context("ANYWORK_AGY_LIVE_CONTROL is required")?,
    );
    uuid::Uuid::parse_str(&conversation)
        .context("ANYWORK_AGY_LIVE_CONVERSATION must be the fresh session uuid")?;
    ensure!(
        conversations.is_dir(),
        "the conversations directory {conversations:?} does not exist"
    );
    ensure!(
        control.is_dir(),
        "the control directory {control:?} does not exist"
    );

    let archive = match std::env::var("ANYWORK_AGY_LIVE_ARCHIVE").as_deref() {
        Ok("standalone") => AntigravityArchive::Standalone,
        _ => AntigravityArchive::Cli,
    };
    let timeout = Duration::from_secs(
        std::env::var("ANYWORK_AGY_LIVE_TIMEOUT_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(600),
    );
    let max_latency = std::env::var("ANYWORK_AGY_LIVE_MAX_LATENCY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_millis);

    // 新鲜会话：库里不能已经有生成。
    let database = conversations.join(format!("{conversation}.db"));
    match agy_telemetry::readable_generation_indices(&database).await {
        Some(indices) => ensure!(
            indices.is_empty(),
            "the session archive already holds {} generations; a fresh session is required",
            indices.len()
        ),
        None => {
            eprintln!("note: {database:?} is not readable yet and counts as an empty fresh session")
        }
    }

    let deadline = Instant::now() + timeout;
    let harness = harness(AcpCostSessionOrigin::Fresh).await;
    let subscription = crate::studio::runtime::statistics::events::observe_agent_statistics(
        &harness.service,
        harness.agent.clone(),
        harness.cancellation.clone(),
        pl_lifecycle::CancellationToken::new(),
    )
    .await?;
    // 观察已建立：订阅必须先交付一帧基线。
    match tokio::time::timeout(Duration::from_secs(15), subscription.next()).await {
        Ok(Ok(Some(crate::AgentStatisticsFrame::Snapshot { .. }))) => {}
        Ok(Ok(Some(crate::AgentStatisticsFrame::Deleted { .. }))) => {
            bail!("the agent was deleted before the acceptance started")
        }
        _ => bail!("the statistics feed delivered no baseline snapshot"),
    }
    // 生产测量 worker。
    let worker = tokio::spawn(measure(
        database.clone(),
        archive,
        harness.statistics.clone(),
        harness.cancellation.clone(),
    ));
    ensure!(
        !worker.is_finished(),
        "the production measurement worker exited before the first prompt"
    );
    let poller_cancel = CancellationToken::new();
    let first_readable = Arc::new(Mutex::new(BTreeMap::<i64, Instant>::new()));
    let poller = tokio::spawn(poll_first_readable(
        database.clone(),
        Arc::clone(&first_readable),
        poller_cancel.clone(),
    ));
    write_atomic(&control.join("ready.json"), "{}")?;

    let mut rounds: BTreeMap<u64, Round> = BTreeMap::new();
    let mut usage: Option<Vec<AcpUsage>> = None;
    let mut visible: BTreeMap<i64, Detail> = BTreeMap::new();
    let mut frames = 0u64;
    let mut done = false;
    let mut last_indices: Option<Vec<i64>> = None;
    let mut stable_reads = 0u32;
    loop {
        ensure!(
            Instant::now() < deadline,
            "timed out after {timeout:?}: {} generations visible, done={done}",
            visible.len()
        );
        for name in pending_commands(&control)? {
            let body = std::fs::read_to_string(control.join(&name))
                .with_context(|| format!("read command {name}"))?;
            match name.as_str() {
                "usage.json" => {
                    usage = Some(serde_json::from_str::<UsageReport>(&body)?.turns);
                }
                "done.json" => done = true,
                other if other.starts_with("start-") => {
                    let command: StartCommand = serde_json::from_str(&body)?;
                    ensure!(
                        !rounds.contains_key(&command.sequence),
                        "start of round {} was submitted twice",
                        command.sequence
                    );
                    let text = fingerprints(&command.text);
                    let started_at = millis(command.started_at_millis);
                    harness.observe(StatisticsObservation::PromptStarted(PromptStarted {
                        run: run(command.sequence),
                        started_at,
                        text: Some(text),
                        model: Some(MODEL.into()),
                        effort: None,
                    }));
                    rounds.insert(
                        command.sequence,
                        Round {
                            started_at,
                            text,
                            terminal_at: None,
                        },
                    );
                }
                other if other.starts_with("finish-") => {
                    let command: FinishCommand = serde_json::from_str(&body)?;
                    let round = rounds.get_mut(&command.sequence).with_context(|| {
                        format!(
                            "finish of round {} arrived before its start",
                            command.sequence
                        )
                    })?;
                    let finished_at = millis(command.finished_at_millis);
                    harness.observe(StatisticsObservation::PromptCompleted(Box::new(
                        PromptCompleted {
                            run: run(command.sequence),
                            started_at: round.started_at,
                            text: Some(round.text),
                            completed_at: finished_at,
                            outcome: PromptOutcome::Succeeded,
                            model: Some(MODEL.into()),
                            effort: None,
                            successful_prompt_window: Some(SuccessfulPromptWindow {
                                started_at: round.started_at,
                                finished_at,
                                text: round.text,
                            }),
                            text_performance: None,
                            usage: None,
                            cost: None,
                        },
                    )));
                    round.terminal_at = Some(Instant::now());
                }
                _ => continue,
            }
            if name != "done.json" {
                write_atomic(&control.join(format!("{name}.ack")), "")?;
            }
        }

        // 另一条观察：只有订阅帧唤醒后才读历史；定时轮询不产生「首次可见」。
        let mut frame_arrived = false;
        match tokio::time::timeout(READABLE_POLL, subscription.next()).await {
            Ok(Ok(Some(event))) => {
                frames += 1;
                frame_arrived = true;
                if matches!(event, crate::AgentStatisticsFrame::Deleted { .. }) {
                    bail!("the agent was deleted during acceptance");
                }
            }
            Ok(Ok(None)) => bail!("the statistics feed closed during acceptance"),
            Ok(Err(error)) => bail!("the statistics feed failed: {error:?}"),
            Err(_) => {}
        }
        if frame_arrived {
            let page = harness
                .service
                .query_history(
                    harness.agent.clone(),
                    HistoryQuery {
                        cursor: None,
                        limit: HISTORY_LIMIT,
                        missing_only: false,
                        field: None,
                    },
                )
                .await?;
            let now = Instant::now();
            for item in &page.items {
                let observation = &item.observation;
                if observation.unit != ObservationUnit::AcpGeneration {
                    continue;
                }
                let Some(index) = generation_index(&observation.record_id) else {
                    continue;
                };
                visible.entry(index).or_insert_with(|| Detail {
                    record_id: observation.record_id.clone(),
                    run_id: observation.correlation.run_id.clone().unwrap_or_default(),
                    usage: observation.usage,
                    first_visible: now,
                });
            }
        }

        if done {
            let Some(indices) = agy_telemetry::readable_generation_indices(&database).await else {
                stable_reads = 0;
                last_indices = None;
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let all_visible = indices.iter().all(|index| visible.contains_key(index));
            if all_visible && last_indices.as_deref() == Some(indices.as_slice()) {
                stable_reads += 1;
            } else {
                stable_reads = 0;
            }
            last_indices = Some(indices);
            if stable_reads >= SETTLE_READS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    let first = first_readable
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let outcome = verify(
        &harness,
        &database,
        &visible,
        &first,
        &rounds,
        usage.as_deref(),
        max_latency,
        frames,
    )
    .await;

    // 清理并限时退出；`done.json.ack` 只在收束后写出。
    let _ = subscription.close().await;
    poller_cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(10), poller).await;
    harness.cancellation.cancel();
    let settled = tokio::time::timeout(Duration::from_secs(30), worker)
        .await
        .context("the measurement worker did not settle")
        .and_then(|joined| joined.context("the measurement worker panicked"));
    let closed = harness.close().await;
    write_atomic(&control.join("done.json.ack"), "")?;
    outcome?;
    settled?;
    closed
}

/// 终态核对：索引一一匹配、第二轮实时性、逐条延时与真实 ACP usage。
#[allow(clippy::too_many_arguments)]
async fn verify(
    harness: &Harness,
    database: &Path,
    visible: &BTreeMap<i64, Detail>,
    first_readable: &BTreeMap<i64, Instant>,
    rounds: &BTreeMap<u64, Round>,
    usage: Option<&[AcpUsage]>,
    max_latency: Option<Duration>,
    frames: u64,
) -> Result<()> {
    let final_indices = agy_telemetry::readable_generation_indices(database)
        .await
        .context("the session archive is unreadable at the end of the run")?;
    ensure!(
        !final_indices.is_empty(),
        "a fresh session must produce at least one generation"
    );

    let page = harness
        .service
        .query_history(
            harness.agent.clone(),
            HistoryQuery {
                cursor: None,
                limit: HISTORY_LIMIT,
                missing_only: false,
                field: None,
            },
        )
        .await?;
    let mut ledger: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    let mut terminal_order: Vec<String> = Vec::new();
    for item in &page.items {
        let observation = &item.observation;
        if observation.unit == ObservationUnit::AcpPrompt {
            terminal_order.push(observation.record_id.clone());
        }
        if observation.unit != ObservationUnit::AcpGeneration {
            continue;
        }
        ensure!(
            observation.source == Source::AgYLog && observation.evidence == Evidence::Measured,
            "generation {} must be a verified measurement",
            observation.record_id
        );
        let index = generation_index(&observation.record_id).with_context(|| {
            format!(
                "generation record {} carries no index",
                observation.record_id
            )
        })?;
        ledger
            .entry(index)
            .or_default()
            .push(observation.record_id.clone());
    }

    // 所有最终索引与账本明细一一匹配。
    let archived: BTreeSet<i64> = final_indices.iter().copied().collect();
    let ledgered: BTreeSet<i64> = ledger.keys().copied().collect();
    ensure!(
        archived == ledgered,
        "archive indices {archived:?} and ledger details {ledgered:?} must match one to one"
    );
    for (index, records) in &ledger {
        ensure!(
            records.len() == 1,
            "generation {index} has {} ledger rows",
            records.len()
        );
    }
    for index in &final_indices {
        ensure!(
            visible.contains_key(index),
            "generation {index} never reached the subscription"
        );
        ensure!(
            first_readable.contains_key(index),
            "the 20 ms observer never saw generation {index} in gen_metadata"
        );
    }

    // 逐条「首次可读 → 订阅可见」延时。
    let mut rows: Vec<(i64, &Detail, Duration)> = Vec::new();
    for index in &final_indices {
        let Some(detail) = visible.get(index) else {
            bail!("generation {index} never reached the subscription");
        };
        let elapsed = detail
            .first_visible
            .saturating_duration_since(first_readable[index]);
        if let Some(limit) = max_latency {
            ensure!(
                elapsed <= limit,
                "generation {index} took {elapsed:?} to reach the subscription, above {limit:?}"
            );
        }
        rows.push((*index, detail, elapsed));
    }

    // 两轮都到达终态；第二轮至少两条生成，且首条在终态之前可见。
    for sequence in [1u64, 2] {
        let round = rounds
            .get(&sequence)
            .with_context(|| format!("round {sequence} was never started"))?;
        ensure!(
            round.terminal_at.is_some(),
            "round {sequence} never reached its terminal"
        );
    }
    let second = run_id(run(2));
    let mut second_round: Vec<&Detail> = visible
        .values()
        .filter(|detail| detail.run_id == second)
        .collect();
    ensure!(
        second_round.len() >= 2,
        "the second round must hold at least two generations, got {}",
        second_round.len()
    );
    second_round.sort_by_key(|detail| detail.first_visible);
    let terminal_at = rounds[&2].terminal_at.context("round 2 has no terminal")?;
    ensure!(
        second_round[0].first_visible < terminal_at,
        "the first generation of the second round became visible only after its terminal"
    );

    // 真实 ACP usage：未缓存输入 + 缓存读 + 缓存写 + 输出 = 总量，thought 含于输出。
    let turns = usage.context("the driver never submitted usage.json")?;
    ensure!(!turns.is_empty(), "usage.json carried no turn");
    for (position, turn) in turns.iter().enumerate() {
        let read = turn.cached_read_tokens.unwrap_or(0);
        let write = turn.cached_write_tokens.unwrap_or(0);
        let sum = turn.input_tokens + read + write + turn.output_tokens;
        ensure!(
            sum == turn.total_tokens,
            "ACP usage of turn {position} does not close: uncached input {} + cached read {read} \
             + cached write {write} + output {} != total {}",
            turn.input_tokens,
            turn.output_tokens,
            turn.total_tokens
        );
        if let Some(thought) = turn.thought_tokens {
            ensure!(
                thought <= turn.output_tokens,
                "thought tokens must be part of the output"
            );
        }
    }
    // 每轮 usage 独立上报：严格两份，逐轮核对全部字段，不做全局累计。
    ensure!(
        turns.len() == 2,
        "usage.json must carry exactly two turns, got {}",
        turns.len()
    );
    ensure!(
        rounds.len() == 2,
        "exactly two real runs are required, got {}",
        rounds.len()
    );
    let mut attributed = 0usize;
    let mut round_report: Vec<String> = Vec::new();
    for (position, turn) in turns.iter().enumerate() {
        let sequence = position as u64 + 1;
        let run_key = run_id(run(sequence));
        let round = rounds
            .get(&sequence)
            .with_context(|| format!("round {sequence} was never started"))?;
        let terminal_at = round
            .terminal_at
            .with_context(|| format!("round {sequence} has no terminal"))?;
        let mut details: Vec<&Detail> = visible
            .values()
            .filter(|detail| detail.run_id == run_key)
            .collect();
        ensure!(
            !details.is_empty(),
            "round {sequence} produced no generation detail"
        );
        details.sort_by_key(|detail| detail.first_visible);
        let lead = terminal_at.saturating_duration_since(details[0].first_visible);
        attributed += details.len();

        let mut measured_input = 0u64;
        let mut measured_read = 0u64;
        let mut measured_write = 0u64;
        let mut measured_output = 0u64;
        let mut measured_reasoning = 0u64;
        for detail in &details {
            let record = &detail.record_id;
            measured_input += detail
                .usage
                .input_tokens
                .with_context(|| format!("generation {record} has no input tokens"))?;
            measured_read += detail
                .usage
                .cache_read_tokens
                .with_context(|| format!("generation {record} has no cache read tokens"))?;
            measured_write += detail
                .usage
                .cache_write_tokens
                .with_context(|| format!("generation {record} has no cache write tokens"))?;
            measured_output += detail
                .usage
                .output_tokens
                .with_context(|| format!("generation {record} has no output tokens"))?;
            measured_reasoning += detail
                .usage
                .reasoning_tokens
                .with_context(|| format!("generation {record} has no reasoning tokens"))?;
        }
        let cached = measured_read
            .checked_add(measured_write)
            .context("cache tokens overflow")?;
        let measured_uncached = measured_input
            .checked_sub(cached)
            .context("the archive input tokens are smaller than its cache tokens")?;
        let reported_read = turn.cached_read_tokens.unwrap_or(0);
        let reported_write = turn.cached_write_tokens.unwrap_or(0);
        ensure!(
            measured_uncached == turn.input_tokens,
            "round {sequence}: measured uncached input {measured_uncached} != ACP inputTokens {}",
            turn.input_tokens
        );
        ensure!(
            measured_read == reported_read,
            "round {sequence}: measured cached read {measured_read} != ACP cachedReadTokens \
             {reported_read}"
        );
        ensure!(
            measured_write == reported_write,
            "round {sequence}: measured cached write {measured_write} != ACP cachedWriteTokens \
             {reported_write}"
        );
        ensure!(
            measured_output == turn.output_tokens,
            "round {sequence}: measured output {measured_output} != ACP outputTokens {}",
            turn.output_tokens
        );
        ensure!(
            measured_uncached + cached + measured_output == turn.total_tokens,
            "round {sequence}: measured total {} != ACP totalTokens {}",
            measured_uncached + cached + measured_output,
            turn.total_tokens
        );
        if let Some(thought) = turn.thought_tokens {
            ensure!(
                measured_reasoning == thought,
                "round {sequence}: measured reasoning {measured_reasoning} != ACP thoughtTokens \
                 {thought}"
            );
            ensure!(
                thought <= measured_output,
                "round {sequence}: thought tokens must be part of the measured output"
            );
        }
        round_report.push(format!(
            "  round {sequence} (run {run_key}): {} generations, measured uncached input \
             {measured_uncached}, cached read {measured_read}, cached write {measured_write}, \
             output {measured_output}, reasoning {measured_reasoning}; ACP inputTokens {}, \
             cachedReadTokens {reported_read}, cachedWriteTokens {reported_write}, outputTokens \
             {}, totalTokens {}; first generation visible {lead:?} before the terminal",
            details.len(),
            turn.input_tokens,
            turn.output_tokens,
            turn.total_tokens
        ));
    }
    ensure!(
        attributed == final_indices.len(),
        "every archived generation must belong to one of the two runs: {attributed} of {}",
        final_indices.len()
    );

    let snapshot = harness.snapshot().await?;
    ensure!(
        !snapshot.health.measurement_unavailable,
        "归属或读取失败必须为零：新鲜会话应全部可归属"
    );
    ensure!(
        snapshot.totals.known_internal_api_calls.known as usize == final_indices.len(),
        "每条明细恰好一次内部调用"
    );

    eprintln!("live acceptance report:");
    eprintln!("  subscription frames: {frames}");
    eprintln!("  prompts (terminal order): {terminal_order:?}");
    eprintln!("  generations: {final_indices:?}");
    for line in &round_report {
        eprintln!("{line}");
    }
    for (index, detail, elapsed) in &rows {
        eprintln!(
            "  generation {index} ({}, run {}) first-readable → subscription-visible: {elapsed:?}",
            detail.record_id, detail.run_id
        );
    }
    Ok(())
}
