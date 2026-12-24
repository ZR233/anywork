#![cfg(feature = "live-tests")]

//! Paid Native Studio probe for inserting a user input into a running Turn (issue #961).
//!
//! Authorization and selection; credentials are never read into the harness output:
//! * `ANYWORK_LIVE_STEER=1` authorizes the paid requests.
//! * `ANYWORK_LIVE_LUNA_ACCOUNT_ID` selects one installed API-key account.
//! * `ANYWORK_LIVE_LUNA_MODEL_ID` must be `gpt-6-luna`.
//!
//! Only the selected account is hydrated into a transient isolated Studio, and the installed
//! configuration is read without recovery. Output carries identifiers, durations, counts and
//! truncated answer previews only; no configuration, credential or full model answer is printed.
//!
//! Example:
//! `cargo test --locked -p pl-studio-runtime --features live-tests --test live_steer_during_streaming -- --ignored --exact insert_during_streaming_answer_continues_the_same_turn --nocapture`

#[expect(
    dead_code,
    reason = "reuse the shared terminal Turn read and public event material reader"
)]
mod support;

use std::{
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use pl_model::config::{AccountAuthenticationMethod, AccountCapabilitySelection, ModelRouteConfig};
use pl_studio_config::{
    credential::SystemCredentialStore,
    credential_commit::{CredentialDocument, recovery_required},
    current_document::store::read_current_main,
    ports::AgentDefinitionCatalog,
};
use pl_studio_runtime::{
    AccountId, AgentKey, ConfigStore, CreateThreadRequest, HistoryQuery, NewThreadModelRoute,
    ObservationUnit, RunBudget, SkillSearchOptions, Source, StudioConfig,
    StudioConfigurationSource, StudioHostKind, StudioPaths, StudioPromptInput, StudioRuntime,
    StudioRuntimeOptions, SubmitPromptRequest, ThreadTextChannel, ThreadWorkspaceMode, Turn,
    TurnState, WebSearchMode,
    config::BuiltinAgentIds,
    history::{
        EVENT_SCHEMA, HISTORY_PROTOCOL_VERSION, HistoryBusinessRowHead, HistoryDemand,
        HistoryEventKind, HistoryEventsQuery, HistorySource, decode_event_envelope,
    },
    mode::ThreadModeId,
    timeline::{ConversationEvent, ConversationFeed, LiveStatusPhase, WorkGroupMember},
};
use pl_studio_statistics::Outcome;
use pl_tool::workspace::ToolCapabilityConfig;

const LUNA_MODEL: &str = "gpt-6-luna";
const BOOTSTRAP_INPUT: &str = "live-steer-bootstrap";
const FIRST_INPUT: &str = "live-steer-first";
const SECOND_INPUT: &str = "live-steer-second";
const MARKER: &str = "INSERT-OK";
const BOOTSTRAP_PROMPT: &str = "Reply with exactly one word: READY. Do not call any tools.";
const STREAM_PROMPT: &str = "Print the numbers 1 through 80, one number per line, as plain \
     text. Do not call any tools and do not add any commentary.";
const INSERT_PROMPT: &str = "Additional instruction from the user: once you finish, append one \
     final line that contains exactly INSERT-OK.";
const TOOL_PROMPT: &str = "Call the run_code tool exactly once with this Lua program:\n\
     sleep(8000)\nreturn 'waited'\n\
     Do not call any other tool and never call tools in parallel. After the tool returns, \
     summarize what happened in one short sentence.";
const TOOL_INSERT_PROMPT: &str = "Additional instruction from the user: your final answer must \
     contain the exact token INSERT-OK.";
/// Bootstrap plus the steps of one inserted Turn. Every request may still spend the runtime's
/// bounded retry allowance, so the ceiling counts physical attempts, not domain requests.
const MAX_REQUESTS: u32 = 4;
const MAX_PHYSICAL_ATTEMPTS_PER_REQUEST: u32 = 6;
/// The probe waits for the Turn to become idle with this ceiling, as required by the scenario.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a scenario waits for streaming text or a running tool before changing branch.
const OBSERVE_WINDOW: Duration = Duration::from_secs(90);
/// Committed attempt rows are written independently of History; allow them to settle.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(30);
/// `completed_at` is recorded in whole seconds, so sequential attempts can appear to overlap by
/// up to one second; one second plus slack is therefore not evidence of concurrency.
const CONCURRENCY_TOLERANCE_MS: i64 = 1_500;

#[tokio::test]
#[ignore = "paid insertion probe; requires ANYWORK_LIVE_STEER=1 and a selected gpt-6-luna account"]
async fn insert_during_streaming_answer_continues_the_same_turn() -> Result<()> {
    let live = Live::start().await?;
    let result = streaming_scenario(&live).await;
    live.finish(result).await
}

#[tokio::test]
#[ignore = "paid insertion probe; requires ANYWORK_LIVE_STEER=1 and a selected gpt-6-luna account"]
async fn insert_while_a_tool_runs_is_delivered_in_the_next_step_of_the_same_turn() -> Result<()> {
    let live = Live::start().await?;
    let result = tool_scenario(&live).await;
    live.finish(result).await
}

fn luna_route() -> Result<NewThreadModelRoute> {
    ensure!(
        std::env::var("ANYWORK_LIVE_STEER").as_deref() == Ok("1"),
        "set ANYWORK_LIVE_STEER=1 to authorize paid requests"
    );
    let get = |field: &str| {
        let name = format!("ANYWORK_LIVE_LUNA_{field}_ID");
        std::env::var(&name)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .with_context(|| format!("set {name}"))
    };
    let model_id = get("MODEL")?;
    ensure!(model_id == LUNA_MODEL, "LUNA must select {LUNA_MODEL}");
    Ok(NewThreadModelRoute {
        account_id: get("ACCOUNT")?,
        model_id,
        effort: None,
    })
}

fn isolated_config(route: &NewThreadModelRoute) -> Result<StudioConfig> {
    // ConfigStore::load may replay a credential transaction. Read the current document
    // without recovery, then hydrate only the selected account using the normal guards.
    // Never propagate config, provider, tool or response payloads to the test harness.
    let paths = StudioPaths::resolve(None)
        .ok()
        .context("resolve Studio home")?
        .config_paths();
    ConfigStore::check_schema_journal(&paths)
        .ok()
        .context("pending config migration")?;
    let installed = read_current_main(paths.config_file(), false, true)
        .ok()
        .flatten()
        .context("read current installed config")?
        .into_desired_config(|| BuiltinAgentIds.child_ids())
        .ok()
        .context("validate installed config")?;
    let mut config = StudioConfig::default_config()?;
    config.models.accounts.clear();
    let id = AccountId::new(&route.account_id)
        .ok()
        .context("invalid account ID")?;
    let model = &route.model_id;
    installed
        .models
        .validate_model_selection(&id, model)
        .ok()
        .with_context(|| format!("check installed account and enabled model for {model}"))?;
    let mut selected = installed
        .models
        .accounts
        .get(&id)
        .context("missing account")?
        .clone();
    // A ChatGPT login may refresh and persist OAuth tokens even during inference.
    ensure!(
        selected.authentication == AccountAuthenticationMethod::ApiKey,
        "{model} requires an API-key account; OAuth refresh could modify credentials"
    );
    let mut services = selected
        .service_capabilities()
        .ok()
        .context("read account capabilities")?;
    services.image_generation = None;
    selected.capabilities = AccountCapabilitySelection::Explicit(services);
    config.models.accounts.insert(id, selected);
    config.mode_model_routes.insert(
        ThreadModeId::auto(),
        ModelRouteConfig {
            account_id: AccountId::new(&route.account_id)
                .ok()
                .context("initial account")?,
            model_id: route.model_id.clone(),
            effort: None,
        },
    );
    // The program tool stays available; every host-side capability that could reach the machine
    // or ask the user for a decision is disabled so the probe observes only model output.
    config.runtime.tool_capabilities = ToolCapabilityConfig {
        exec: false,
        workspace_files: false,
        skills: false,
        mcp: false,
        lsp: false,
        ask_user: false,
        git: false,
    };
    config.web_search.mode = WebSearchMode::Disabled;
    config.deepseek_web_search.enabled = false;
    config.deepseek_web_search.fetch_enabled = false;
    CredentialDocument::new(
        paths.config_dir().to_owned(),
        false,
        Arc::new(SystemCredentialStore::default()),
        Arc::new(BuiltinAgentIds),
        |_| Err(recovery_required()),
    )
    .hydrate_credentials(&mut config)
    .ok()
    .context("read selected credentials without recovery")?;
    ensure!(
        config
            .models
            .accounts
            .values()
            .all(|account| account.resolved_bearer_token().is_some()),
        "missing credential for the selected account"
    );
    Ok(config)
}

/// One isolated Studio, its temporary project and the ceiling of the paid attempts it may make.
struct Live {
    _temp: tempfile::TempDir,
    runtime: StudioRuntime,
    budget: RunBudget,
    route: NewThreadModelRoute,
    project_id: String,
}

impl Live {
    async fn start() -> Result<Self> {
        let route = luna_route()?;
        let config = isolated_config(&route)?;
        let temp = tempfile::tempdir()?;
        let project = temp.path().join("project");
        std::fs::create_dir(&project)?;
        let budget = RunBudget::new(
            NonZeroU32::new(MAX_REQUESTS.saturating_mul(MAX_PHYSICAL_ATTEMPTS_PER_REQUEST)),
            None,
        );
        let runtime = Box::pin(StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(temp.path().join("home")),
            host: StudioHostKind::Test,
            configuration: StudioConfigurationSource::Transient(Box::new(config)),
            skill_search: SkillSearchOptions {
                include_default_user_dir: false,
                additional_dirs: Vec::new(),
            },
            disable_subagents: true,
            run_budget: Some(budget.clone()),
            ..StudioRuntimeOptions::desktop()
        }))
        .await
        .ok()
        .context("initialize isolated Studio")?;
        let opened = runtime
            .open_project(&project)
            .await
            .ok()
            .context("open temporary project")?;
        Ok(Self {
            _temp: temp,
            runtime,
            budget,
            route,
            project_id: opened.id,
        })
    }

    /// Creates the Thread and starts its bootstrap Turn, so both probes insert into a Turn that
    /// an explicit submitPrompt started rather than into the Thread's first input.
    async fn create_thread(&self, input_id: &str, text: &str) -> Result<String> {
        let created = Box::pin(self.runtime.create_thread_command(
            self.project_id.clone(),
            CreateThreadRequest {
                title: Some("Native insertion probe".into()),
                input: StudioPromptInput {
                    input_id: input_id.into(),
                    text: text.to_owned(),
                    attachments: Vec::new(),
                },
                mode: ThreadModeId::auto().to_string(),
                route: self.route.clone(),
                service_tier: None,
                delegation_mode: None,
                delegation_preference: None,
                workspace_mode: ThreadWorkspaceMode::Local,
            },
            None,
        ))
        .await
        .ok()
        .context("create Native root")?;
        Ok(created.thread.id)
    }

    /// Releases the Thread and the runtime even when the scenario failed.
    async fn finish(self, result: Result<()>) -> Result<()> {
        let exceeded = self.budget.exceeded();
        let shutdown = self.runtime.shutdown_runtime().await;
        match result {
            Err(error) => Err(error.context(format!(
                "budget_exceeded={exceeded:?}; shutdown_ok={}",
                shutdown.is_ok()
            ))),
            Ok(()) => {
                ensure!(shutdown.is_ok(), "Studio shutdown failed");
                ensure!(
                    exceeded.is_none(),
                    "unexpected additional request: {exceeded:?}"
                );
                Ok(())
            }
        }
    }
}

/// Submits one input and returns its accepted receipt cursor plus the time the submission took.
async fn submit(
    runtime: &StudioRuntime,
    id: &str,
    input_id: &str,
    text: &str,
) -> Result<(u64, Duration)> {
    let revision = runtime
        .thread_snapshot(id)
        .await
        .ok()
        .context("read thread snapshot")?
        .model_route
        .context("frozen model route")?
        .revision;
    let started = Instant::now();
    let receipt = runtime
        .sessions()
        .submit_prompt_command(
            id.to_owned(),
            SubmitPromptRequest {
                input: StudioPromptInput {
                    input_id: input_id.into(),
                    text: text.to_owned(),
                    attachments: Vec::new(),
                },
                expected_model_route_revision: revision,
            },
        )
        .await
        .ok()
        .context("submit prompt")?;
    let elapsed = started.elapsed();
    ensure!(
        receipt.thread_id == id && receipt.input_id == input_id,
        "submitPrompt acknowledged a different input"
    );
    Ok((receipt.cursor, elapsed))
}

fn turn_terminal(feed: &ConversationFeed, input_id: &str) -> Option<Turn> {
    feed.session_meta_snapshot()
        .last_turn
        .filter(|turn| turn.state.is_terminal() && turn.input_id.as_deref() == Some(input_id))
}

async fn next_event_or_bail(feed: &ConversationFeed) -> Result<()> {
    match feed.next_event().await {
        Some(ConversationEvent::ResyncRequired { reason }) => {
            bail!("ConversationFeed required resync: {reason}")
        }
        Some(_) => Ok(()),
        None => bail!("ConversationFeed ended before the probe finished"),
    }
}

/// Waits for the Turn that owns `input_id` to reach a terminal state through the live snapshot.
async fn wait_idle(
    feed: &ConversationFeed,
    input_id: &str,
    mut observe: impl FnMut(&ConversationFeed),
) -> Result<Turn> {
    tokio::time::timeout(IDLE_TIMEOUT, async {
        loop {
            observe(feed);
            if let Some(turn) = turn_terminal(feed, input_id) {
                return Ok::<_, anyhow::Error>(turn);
            }
            next_event_or_bail(feed).await?;
        }
    })
    .await
    .context("the Turn did not become idle within the probe window")?
}

/// Returns a preview of the first visible streamed text, or `None` when the Turn ended or the
/// window elapsed before any content became observable.
async fn wait_for_streaming_text(
    feed: &ConversationFeed,
    input_id: &str,
    window: Duration,
) -> Result<Option<String>> {
    let observed = tokio::time::timeout(window, async {
        loop {
            let phase = feed.live_status_snapshot().phase;
            if let LiveStatusPhase::StreamingText { text, .. } = &phase
                && !text.is_empty()
            {
                return Ok::<_, anyhow::Error>(Some(preview(text)));
            }
            if turn_terminal(feed, input_id).is_some() {
                return Ok(None);
            }
            next_event_or_bail(feed).await?;
        }
    })
    .await;
    match observed {
        Ok(result) => result,
        Err(_) => Ok(None),
    }
}

enum ToolWait {
    Running { name: String },
    TurnEnded,
}

fn running_tool(feed: &ConversationFeed) -> Option<String> {
    let phase = feed.live_status_snapshot().phase;
    let LiveStatusPhase::Working { items, .. } = phase else {
        return None;
    };
    items.iter().find_map(|member| match member {
        WorkGroupMember::ToolCall {
            tool_name,
            finished_at_ms,
            ..
        } if finished_at_ms.is_none() => Some(tool_name.clone()),
        _ => None,
    })
}

async fn wait_for_running_tool(
    feed: &ConversationFeed,
    input_id: &str,
    window: Duration,
) -> Result<ToolWait> {
    tokio::time::timeout(window, async {
        loop {
            if let Some(name) = running_tool(feed) {
                return Ok::<_, anyhow::Error>(ToolWait::Running { name });
            }
            if turn_terminal(feed, input_id).is_some() {
                return Ok(ToolWait::TurnEnded);
            }
            next_event_or_bail(feed).await?;
        }
    })
    .await
    .context("no tool activity became observable within the probe window")?
}

#[derive(Debug, Clone)]
struct ConsumedInput {
    seq: u64,
    input_id: String,
    turn_id: String,
    attempt_id: String,
    injected_mid_turn: bool,
}

#[derive(Debug, Default)]
struct HistoryFacts {
    accepted: Vec<(u64, String)>,
    consumed: Vec<ConsumedInput>,
    final_texts: Vec<(u64, String)>,
    tool_events: Vec<(u64, String, Option<String>)>,
    turns: Vec<(String, Option<String>)>,
}

async fn read_history(runtime: &StudioRuntime, id: &str) -> Result<HistoryFacts> {
    let reader = runtime
        .sessions()
        .open_history_reader(id, HISTORY_PROTOCOL_VERSION)
        .await
        .ok()
        .context("open History")?;
    let demand = HistoryDemand {
        max_rows: 256,
        max_bytes: 1024 * 1024,
    };
    let mut facts = HistoryFacts::default();
    let mut cursor = None;
    loop {
        let page = reader
            .events_page(HistoryEventsQuery::AllEvents, None, cursor.clone(), demand)
            .await
            .ok()
            .context("read History events")?;
        for event in page.entries {
            match event.kind {
                HistoryEventKind::InputAccepted => {
                    if let Some(HistorySource::Input { input_id }) = event.source.clone() {
                        facts.accepted.push((event.seq, input_id));
                    }
                }
                HistoryEventKind::InputConsumed => {
                    let payload: serde_json::Value = serde_json::from_str(&event.payload_json)
                        .ok()
                        .context("decode input_consumed payload")?;
                    facts.consumed.push(ConsumedInput {
                        seq: event.seq,
                        input_id: payload["inputId"].as_str().unwrap_or_default().to_owned(),
                        turn_id: payload["turnId"].as_str().unwrap_or_default().to_owned(),
                        attempt_id: payload["attemptId"].as_str().unwrap_or_default().to_owned(),
                        injected_mid_turn: payload["injectedMidTurn"].as_bool().unwrap_or(false),
                    });
                }
                HistoryEventKind::ToolCalled | HistoryEventKind::ToolCompleted => {
                    facts.tool_events.push((
                        event.seq,
                        event.kind.as_str().to_owned(),
                        event.tool_name.clone(),
                    ));
                }
                HistoryEventKind::TextCompleted
                    if event.original.is_some() && event.payload_schema == EVENT_SCHEMA =>
                {
                    let envelope = decode_event_envelope(&event).ok().context("decode text")?;
                    if envelope.meta.text_channel == Some(ThreadTextChannel::Final) {
                        let material = envelope
                            .fields
                            .get("text")
                            .context("final text material field")?;
                        let bytes = support::public_event_material(runtime, id, material)
                            .await
                            .ok()
                            .flatten()
                            .context("final text material")?;
                        facts.final_texts.push((
                            event.seq,
                            String::from_utf8(bytes)
                                .ok()
                                .context("final text is not UTF-8")?,
                        ));
                    }
                }
                _ => {}
            }
        }
        match page.next {
            Some(next) => {
                ensure!(
                    cursor.as_ref() != Some(&next),
                    "History event cursor did not advance"
                );
                cursor = Some(next);
            }
            None => break,
        }
    }
    let mut cursor = None;
    loop {
        let page = reader
            .turns_page(None, cursor.clone(), demand)
            .await
            .ok()
            .context("read History turns")?;
        for entry in page.entries {
            if let HistoryBusinessRowHead::Turn(head) = entry.head {
                facts.turns.push((head.turn_id, head.input_id));
            }
        }
        match page.next {
            Some(next) => {
                ensure!(
                    cursor.as_ref() != Some(&next),
                    "History Turn cursor did not advance"
                );
                cursor = Some(next);
            }
            None => break,
        }
    }
    reader.close().await;
    facts.accepted.sort_by_key(|entry| entry.0);
    facts.consumed.sort_by_key(|entry| entry.seq);
    facts.final_texts.sort_by_key(|entry| entry.0);
    facts.tool_events.sort_by_key(|entry| entry.0);
    Ok(facts)
}

/// Both inputs must be accepted in order, consumed exactly once and consumed inside one Turn.
fn check_inputs(
    facts: &HistoryFacts,
    turn: &str,
    first: &str,
    second: &str,
) -> Result<(ConsumedInput, ConsumedInput)> {
    let accepted = |id: &str| {
        facts
            .accepted
            .iter()
            .find(|(_, input)| input == id)
            .map(|(seq, _)| *seq)
    };
    let first_accepted =
        accepted(first).with_context(|| format!("no accepted fact for {first}"))?;
    let second_accepted =
        accepted(second).with_context(|| format!("no accepted fact for {second}"))?;
    ensure!(
        first_accepted < second_accepted,
        "the inserted input must be accepted after the original one: {first_accepted} vs {second_accepted}"
    );
    let consumed = |id: &str| {
        facts
            .consumed
            .iter()
            .filter(|row| row.input_id == id)
            .cloned()
            .collect::<Vec<_>>()
    };
    let first_consumed = consumed(first);
    let second_consumed = consumed(second);
    ensure!(
        first_consumed.len() == 1,
        "the original input must be consumed exactly once, observed {}",
        first_consumed.len()
    );
    ensure!(
        second_consumed.len() == 1,
        "the inserted input must be consumed exactly once, observed {}",
        second_consumed.len()
    );
    let (original, inserted) = (first_consumed[0].clone(), second_consumed[0].clone());
    ensure!(
        original.turn_id == turn && inserted.turn_id == turn,
        "both inputs must be consumed inside Turn {turn}: {} and {}",
        original.turn_id,
        inserted.turn_id
    );
    ensure!(
        original.seq <= inserted.seq,
        "the original input must be consumed no later than the inserted one: {} vs {}",
        original.seq,
        inserted.seq
    );
    let owned_turns = facts
        .turns
        .iter()
        .filter(|(_, input)| input.as_deref() == Some(first) || input.as_deref() == Some(second))
        .count();
    ensure!(
        owned_turns == 1,
        "the two inputs must share exactly one Turn row, observed {owned_turns}"
    );
    Ok((original, inserted))
}

/// The last final answer must follow the consumed insertion and carry the requested marker.
fn check_final_answer(facts: &HistoryFacts, after_seq: u64) -> Result<()> {
    let (seq, text) = facts
        .final_texts
        .last()
        .cloned()
        .context("History has no final assistant text")?;
    ensure!(
        seq > after_seq,
        "the final answer must follow the consumed insertion: answer_seq={seq} consumed_seq={after_seq}"
    );
    ensure!(
        text.contains(MARKER),
        "the final answer must contain {MARKER}; observed a {}-byte answer starting with {:?}",
        text.len(),
        preview(&text)
    );
    Ok(())
}

#[derive(Debug, Clone)]
struct AttemptRow {
    record_id: String,
    outcome: Outcome,
    turn_id: Option<String>,
    completed_at: i64,
    response_millis: Option<u64>,
}

/// Committed attempt rows of one Turn. Calls and History are independent writers, so the read
/// waits until the ledger stops being empty.
async fn turn_attempts(runtime: &StudioRuntime, id: &str, turn: &str) -> Result<Vec<AttemptRow>> {
    let identity = runtime
        .sessions()
        .read_lease()
        .directory_member_identity(id)
        .context("root identity")?;
    let agent = AgentKey {
        session_id: identity.session_id,
        agent_id: identity.agent_id,
    };
    let deadline = Instant::now() + SETTLE_TIMEOUT;
    loop {
        let page = runtime
            .statistics()
            .query_agent_history(agent.clone(), HistoryQuery::default())
            .await
            .ok()
            .context("read committed attempts")?;
        ensure!(
            page.next_cursor.is_none(),
            "the attempt ledger exceeded one bounded page"
        );
        let rows = page
            .items
            .iter()
            .filter(|item| {
                item.observation.unit == ObservationUnit::ApiAttempt
                    && item.observation.source == Source::NativeApi
            })
            .map(|item| {
                let observation = &item.observation;
                AttemptRow {
                    record_id: observation.record_id.clone(),
                    outcome: observation.outcome,
                    turn_id: observation.correlation.turn_id.clone(),
                    completed_at: observation.completed_at,
                    response_millis: observation.timing.response_millis,
                }
            })
            .filter(|row| row.turn_id.as_deref() == Some(turn))
            .collect::<Vec<_>>();
        if !rows.is_empty() || Instant::now() >= deadline {
            return Ok(rows);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// No two attempts of the Turn may overlap beyond the timestamp granularity of the ledger.
fn check_no_concurrent_requests(rows: &[AttemptRow]) -> Result<()> {
    let intervals = rows
        .iter()
        .filter_map(|row| {
            row.response_millis.map(|millis| {
                let end = row.completed_at.saturating_mul(1000);
                (end.saturating_sub(millis as i64), end)
            })
        })
        .collect::<Vec<_>>();
    let mut worst = 0_i64;
    for (index, left) in intervals.iter().enumerate() {
        for right in intervals.iter().skip(index + 1) {
            worst = worst.max(left.1.min(right.1) - left.0.max(right.0));
        }
    }
    for row in rows {
        println!(
            "attempt record={} outcome={:?} completed_at={} response_ms={:?}",
            short(&row.record_id),
            row.outcome,
            row.completed_at,
            row.response_millis
        );
    }
    println!(
        "model attempts={} timed={} worst_overlap_ms={worst}",
        rows.len(),
        intervals.len()
    );
    ensure!(
        worst <= CONCURRENCY_TOLERANCE_MS,
        "two model attempts overlapped by {worst} ms, beyond the {CONCURRENCY_TOLERANCE_MS} ms timestamp granularity"
    );
    Ok(())
}

fn branch_of(rows: &[AttemptRow], streamed_before_insert: bool) -> &'static str {
    if rows
        .iter()
        .any(|row| matches!(row.outcome, Outcome::Cancelled))
    {
        if streamed_before_insert {
            "sampling_cancelled_after_observed_output"
        } else {
            "sampling_cancelled_before_observed_output"
        }
    } else if streamed_before_insert {
        "delivered_in_next_step_after_observed_output"
    } else {
        "delivered_without_observed_output"
    }
}

fn short(id: &str) -> String {
    id.chars()
        .rev()
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn preview(text: &str) -> String {
    let trimmed = text.trim();
    let mut out = trimmed.chars().take(60).collect::<String>();
    if trimmed.chars().count() > 60 {
        out.push('…');
    }
    out
}

async fn streaming_scenario(live: &Live) -> Result<()> {
    let runtime = &live.runtime;
    let id = live
        .create_thread(BOOTSTRAP_INPUT, BOOTSTRAP_PROMPT)
        .await?;
    let bootstrap = support::terminal(runtime, &id, Some(BOOTSTRAP_INPUT))
        .await
        .context("the bootstrap Turn did not settle")?;
    ensure!(
        matches!(bootstrap.state, TurnState::Completed(_)),
        "the bootstrap Turn did not complete: {:?}",
        bootstrap.state
    );
    let feed = runtime
        .open_conversation_feed(&id, 64)
        .await
        .ok()
        .context("open ConversationFeed")?;
    let started = Instant::now();
    let (_, first_receipt) = submit(runtime, &id, FIRST_INPUT, STREAM_PROMPT).await?;
    let streamed = wait_for_streaming_text(&feed, FIRST_INPUT, OBSERVE_WINDOW).await?;
    let (_, insert_receipt) = submit(runtime, &id, SECOND_INPUT, INSERT_PROMPT).await?;
    let terminal = wait_idle(&feed, FIRST_INPUT, |_| {}).await?;
    ensure!(
        matches!(terminal.state, TurnState::Completed(_)),
        "the inserted Turn did not complete: {:?}",
        terminal.state
    );
    feed.close().await;
    runtime
        .synchronize_thread_observation(&id)
        .await
        .ok()
        .context("synchronize History")?;
    let facts = read_history(runtime, &id).await?;
    let (original, inserted) = check_inputs(&facts, &terminal.id, FIRST_INPUT, SECOND_INPUT)?;
    check_final_answer(&facts, inserted.seq)?;
    let attempts = turn_attempts(runtime, &id, &terminal.id).await?;
    check_no_concurrent_requests(&attempts)?;
    println!(
        "scenario=A branch={} streamed_before_insert={} first_receipt_ms={} insert_receipt_ms={} \
         total_ms={} turn={} turn_rows={} tool_events={}",
        branch_of(&attempts, streamed.is_some()),
        streamed.is_some(),
        first_receipt.as_millis(),
        insert_receipt.as_millis(),
        started.elapsed().as_millis(),
        short(&terminal.id),
        facts.turns.len(),
        facts.tool_events.len()
    );
    println!(
        "consumed original=(seq={}, attempt={}) inserted=(seq={}, attempt={}, injected_mid_turn={})",
        original.seq,
        short(&original.attempt_id),
        inserted.seq,
        short(&inserted.attempt_id),
        inserted.injected_mid_turn
    );
    if let Some(observed) = &streamed {
        println!("streamed_text_preview={observed:?}");
    }
    for (seq, text) in &facts.final_texts {
        println!(
            "final_text seq={seq} bytes={} preview={:?}",
            text.len(),
            preview(text)
        );
    }
    Ok(())
}

async fn tool_scenario(live: &Live) -> Result<()> {
    let runtime = &live.runtime;
    let id = live
        .create_thread(BOOTSTRAP_INPUT, BOOTSTRAP_PROMPT)
        .await?;
    let bootstrap = support::terminal(runtime, &id, Some(BOOTSTRAP_INPUT))
        .await
        .context("the bootstrap Turn did not settle")?;
    ensure!(
        matches!(bootstrap.state, TurnState::Completed(_)),
        "the bootstrap Turn did not complete: {:?}",
        bootstrap.state
    );
    let feed = runtime
        .open_conversation_feed(&id, 64)
        .await
        .ok()
        .context("open ConversationFeed")?;
    let started = Instant::now();
    let (_, first_receipt) = submit(runtime, &id, FIRST_INPUT, TOOL_PROMPT).await?;
    let tool_name = match wait_for_running_tool(&feed, FIRST_INPUT, OBSERVE_WINDOW).await? {
        ToolWait::Running { name } => name,
        ToolWait::TurnEnded => {
            // The isolated Studio produced no observable long-running tool. Report the real
            // outcome and skip instead of fabricating an insertion the probe never performed.
            let turn = wait_idle(&feed, FIRST_INPUT, |_| {}).await?;
            feed.close().await;
            runtime
                .synchronize_thread_observation(&id)
                .await
                .ok()
                .context("synchronize History")?;
            let facts = read_history(runtime, &id).await?;
            println!(
                "SKIP scenario B: no running tool became observable in this isolated Studio, so \
                 no input was inserted while a tool ran; turn_state={:?} tool_events={:?}",
                turn.state, facts.tool_events
            );
            return Ok(());
        }
    };
    let tool_seen_at = Instant::now();
    let (_, insert_receipt) = submit(runtime, &id, SECOND_INPUT, TOOL_INSERT_PROMPT).await?;
    let mut tool_end_at: Option<Instant> = None;
    let terminal = wait_idle(&feed, FIRST_INPUT, |feed| {
        if tool_end_at.is_none() && running_tool(feed).is_none() {
            tool_end_at = Some(Instant::now());
        }
    })
    .await?;
    ensure!(
        matches!(terminal.state, TurnState::Completed(_)),
        "the inserted Turn did not complete: {:?}",
        terminal.state
    );
    feed.close().await;
    runtime
        .synchronize_thread_observation(&id)
        .await
        .ok()
        .context("synchronize History")?;
    let facts = read_history(runtime, &id).await?;
    ensure!(
        !facts.tool_events.is_empty(),
        "the probe observed a running tool but History recorded no tool event"
    );
    let (original, inserted) = check_inputs(&facts, &terminal.id, FIRST_INPUT, SECOND_INPUT)?;
    ensure!(
        original.attempt_id != inserted.attempt_id,
        "the inserted input must reach a later model step, not the step whose tool was running"
    );
    check_final_answer(&facts, inserted.seq)?;
    let attempts = turn_attempts(runtime, &id, &terminal.id).await?;
    check_no_concurrent_requests(&attempts)?;
    println!(
        "scenario=B tool={tool_name} first_receipt_ms={} insert_receipt_ms={} \
         tool_observed_window_ms={} total_ms={} turn={} turn_rows={} attempts={}",
        first_receipt.as_millis(),
        insert_receipt.as_millis(),
        tool_end_at.map_or_else(
            || tool_seen_at.elapsed().as_millis(),
            |end| end.duration_since(tool_seen_at).as_millis()
        ),
        started.elapsed().as_millis(),
        short(&terminal.id),
        facts.turns.len(),
        attempts.len()
    );
    println!(
        "consumed original=(seq={}, attempt={}) inserted=(seq={}, attempt={}, injected_mid_turn={})",
        original.seq,
        short(&original.attempt_id),
        inserted.seq,
        short(&inserted.attempt_id),
        inserted.injected_mid_turn
    );
    for (seq, kind, name) in &facts.tool_events {
        println!("tool_event seq={seq} kind={kind} name={name:?}");
    }
    for (seq, text) in &facts.final_texts {
        println!(
            "final_text seq={seq} bytes={} preview={:?}",
            text.len(),
            preview(text)
        );
    }
    Ok(())
}
