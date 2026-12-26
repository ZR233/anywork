#![cfg(feature = "live-tests")]

//! Paid Native Studio probes for mid-turn input, explicit stop, and continuation.
//!
//! Authorization and selection; credentials are never read into the harness output:
//! * `ANYWORK_LIVE_STEER=1` authorizes the paid requests.
//! * `ANYWORK_LIVE_LUNA_ACCOUNT_ID` selects one enabled API-key or ChatGPT account.
//!   Subscription calls use normal session authentication, including token refresh.
//! * `ANYWORK_LIVE_LUNA_MODEL_ID` must be `gpt-6-luna`.
//!
//! Only the selected account is hydrated into a transient isolated Studio, and the installed
//! configuration is read without recovery. Output carries identifiers, durations, counts and
//! outcomes only. Configuration, credentials and model answers stay out of the output.
//!
//! Example:
//! `cargo test --locked -p pl-studio-runtime --features live-tests --test live_steer_during_streaming -- --ignored --exact insert_during_streaming_answer_continues_the_same_turn --nocapture`

#[expect(
    dead_code,
    reason = "reuse the shared terminal Turn read and public event material reader"
)]
mod support;

#[path = "live_steer_during_streaming/resume.rs"]
mod resume;

use std::{
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use pl_model::config::{AccountCapabilitySelection, AccountConfig, ModelRouteConfig};
use pl_studio_config::{
    credential::SystemCredentialStore,
    credential_commit::{CredentialDocument, recovery_required},
    ports::AgentDefinitionCatalog,
};
use pl_studio_protocol::prelude::ThreadActivityKind;
use pl_studio_runtime::{
    AccountId, AgentKey, ChatTerminalOutcome, ConfigStore, CreateThreadRequest, HistoryQuery,
    NewThreadModelRoute, ObservationUnit, RunBudget, SkillSearchOptions, Source, StudioConfig,
    StudioConfigurationSource, StudioHostKind, StudioPaths, StudioPromptInput, StudioRuntime,
    StudioRuntimeOptions, SubmitPromptRequest, ThreadTextChannel, ThreadWorkspaceMode, Turn,
    TurnState, WebSearchMode,
    config::BuiltinAgentIds,
    history::{
        EVENT_SCHEMA, HISTORY_PROTOCOL_VERSION, HistoryBusinessRowHead, HistoryDemand,
        HistoryEntityState, HistoryEventKind, HistoryEventsQuery, HistorySource,
        decode_event_envelope,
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
const THIRD_INPUT: &str = "live-steer-third";
const THINK_PROMPT: &str = "Solve this carefully without tools: how many arrangements of the numbers 1 through 12 have no adjacent numbers differing by one? Explain the recurrence and check the result.";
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
const TOOL_INSERT_PROMPT: &str = "Let the current program finish. Do not start, cancel, or poll \
     any tools. Include the exact token INSERT-OK in your final answer after its result arrives.";
/// Bootstrap plus the steps of one inserted Turn. Every request may still spend the runtime's
/// bounded retry allowance, so the ceiling counts physical attempts, not domain requests.
const MAX_REQUESTS: u32 = 5;
const MAX_PHYSICAL_ATTEMPTS_PER_REQUEST: u32 = 6;
/// The probe waits for the Turn to become idle with this ceiling, as required by the scenario.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a scenario waits for streaming text or a running tool before changing branch.
const OBSERVE_WINDOW: Duration = Duration::from_secs(90);
/// Committed attempt rows are written independently of History; allow them to settle.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(30);
/// The native billing timestamp is recorded in whole seconds, so sequential attempts can appear to overlap by
/// up to one second; one second plus slack is therefore not evidence of concurrency.
const CONCURRENCY_TOLERANCE_MS: i64 = 1_500;

#[tokio::test]
#[ignore = "paid insertion probe; requires ANYWORK_LIVE_STEER=1 and a selected gpt-6-luna account"]
async fn insert_during_streaming_answer_continues_the_same_turn() -> Result<()> {
    let live = Live::start().await?;
    let result = insertion_scenario(&live, Insertion::Text).await;
    live.finish(result).await
}

#[tokio::test]
#[ignore = "paid insertion probe; requires ANYWORK_LIVE_STEER=1 and a selected gpt-6-luna account"]
async fn insert_while_a_tool_runs_is_delivered_in_the_next_step_of_the_same_turn() -> Result<()> {
    let live = Live::start().await?;
    let result = tool_scenario(&live).await;
    live.finish(result).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Insertion {
    Immediate,
    Waiting,
    Thinking,
    Text,
    Repeat,
    Stop,
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn insert_as_soon_as_waiting_is_published() -> Result<()> {
    let live = Live::start().await?;
    let result = insertion_scenario(&live, Insertion::Immediate).await;
    live.finish(result).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn insert_while_waiting_for_response() -> Result<()> {
    let live = Live::start().await?;
    let result = insertion_scenario(&live, Insertion::Waiting).await;
    live.finish(result).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn insert_during_observed_reasoning() -> Result<()> {
    let live = Live::start().await?;
    let result = insertion_scenario(&live, Insertion::Thinking).await;
    live.finish(result).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn insert_again_during_replacement() -> Result<()> {
    let live = Live::start().await?;
    let result = insertion_scenario(&live, Insertion::Repeat).await;
    live.finish(result).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn stop_during_replacement() -> Result<()> {
    let live = Live::start().await?;
    let result = insertion_scenario(&live, Insertion::Stop).await;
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

async fn isolated_config(route: &NewThreadModelRoute) -> Result<StudioConfig> {
    let mut config = StudioConfig::default_config()?;
    config.models.accounts.clear();
    let id = AccountId::new(&route.account_id)
        .ok()
        .context("invalid account ID")?;
    let mut account = installed_account(&id)?;
    println!(
        "selected model={} authentication={:?}",
        route.model_id, account.authentication
    );
    prepare_account(&mut account).await?;
    config.models.accounts.insert(id.clone(), account);
    config
        .models
        .validate_model_selection(&id, &route.model_id)?;
    config.mode_model_routes.insert(
        ThreadModeId::auto(),
        ModelRouteConfig {
            account_id: id.clone(),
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
    Ok(config)
}

async fn prepare_account(account: &mut AccountConfig) -> Result<()> {
    let mut services = account
        .service_capabilities()
        .ok()
        .context("read account capabilities")?;
    services.image_generation = None;
    account.capabilities = AccountCapabilitySelection::Explicit(services);
    if account.uses_chatgpt_subscription() {
        // Transient hosts have no on-disk discovery cache. Stage this registration's
        // current inventory and let startup commit it after validating declarations.
        use pl_model::protocol::discovery::{ModelCatalogQuery, ModelCatalogQueryResult};
        let query = ModelCatalogQuery::for_account(account)
            .ok()
            .context("subscription catalog query")?;
        let ModelCatalogQueryResult::Updated {
            identity, models, ..
        } = query
            .execute(None)
            .await
            .ok()
            .context("subscription model discovery")?
        else {
            bail!("missing subscription inventory");
        };
        account.set_chatgpt_catalog_overlay(&identity, models)?;
    } else {
        ensure!(account.resolved_bearer_token().is_some(), "missing API key");
    }
    Ok(())
}

fn installed_account(id: &AccountId) -> Result<AccountConfig> {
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
    let path = paths.config_file();
    #[cfg(feature = "config-document-migration")]
    let document = pl_studio_migration::config::document_migration::load_main(
        path,
        &std::fs::read_to_string(path).context("read installed config")?,
    )
    .ok()
    .context("decode installed config in memory")?
    .document;
    #[cfg(not(feature = "config-document-migration"))]
    let document = pl_studio_config::current_document::store::read_current_main(path, false, true)
        .ok()
        .flatten()
        .context("read current installed config")?;
    let mut config = document
        .into_desired_config(|| BuiltinAgentIds.child_ids())
        .ok()
        .context("validate installed config")?;
    config.models.accounts.retain(|key, _| key == id);
    ensure!(
        config
            .models
            .accounts
            .get(id)
            .is_some_and(|account| account.enabled),
        "missing or disabled account"
    );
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
    config
        .models
        .accounts
        .remove(id)
        .context("missing selected account")
}

/// One isolated Studio, its temporary project and the ceiling of the paid attempts it may make.
struct Live {
    temp: tempfile::TempDir,
    runtime: StudioRuntime,
    budget: RunBudget,
    route: NewThreadModelRoute,
    project_id: String,
}

impl Live {
    async fn start() -> Result<Self> {
        let route = luna_route()?;
        let config = isolated_config(&route).await?;
        let temp = tempfile::tempdir()?;
        let project = temp.path().join("project");
        std::fs::create_dir(&project)?;
        let budget = RunBudget::new(
            NonZeroU32::new(MAX_REQUESTS.saturating_mul(MAX_PHYSICAL_ATTEMPTS_PER_REQUEST)),
            None,
        );
        let runtime = Self::initialize(&temp, config, &budget).await?;
        let opened = runtime
            .open_project(&project)
            .await
            .ok()
            .context("open temporary project")?;
        Ok(Self {
            temp,
            runtime,
            budget,
            route,
            project_id: opened.id,
        })
    }

    async fn initialize(
        temp: &tempfile::TempDir,
        config: StudioConfig,
        budget: &RunBudget,
    ) -> Result<StudioRuntime> {
        Box::pin(StudioRuntime::initialize(StudioRuntimeOptions {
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
        .context("initialize isolated Studio")
    }

    /// Creates the Thread and starts its bootstrap Turn, so all probes insert into a Turn that
    /// an explicit submitPrompt started rather than into the Thread's first input.
    async fn create_thread(&self, input_id: &str, text: &str) -> Result<String> {
        let created = Box::pin(self.runtime.create_thread_command(
            self.project_id.clone(),
            CreateThreadRequest {
                title: Some("Native insertion probe".into()),
                input: StudioPromptInput {
                    session_references: Vec::new(),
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

/// Measure time to a receipt for this specific input.
async fn submit(runtime: &StudioRuntime, id: &str, input_id: &str, text: &str) -> Result<Duration> {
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
                    session_references: Vec::new(),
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
    Ok(elapsed)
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
async fn wait_idle(feed: &ConversationFeed, input_id: &str) -> Result<Turn> {
    tokio::time::timeout(IDLE_TIMEOUT, async {
        loop {
            if let Some(turn) = turn_terminal(feed, input_id) {
                return Ok::<_, anyhow::Error>(turn);
            }
            next_event_or_bail(feed).await?;
        }
    })
    .await
    .context("the Turn did not become idle within the probe window")?
}

/// A receipt alone cannot distinguish an insertion during a request from one
/// that raced ahead of admission. Require the owner to identify the exact attempt.
async fn wait_for_attempt(
    feed: &ConversationFeed,
    phase: ThreadActivityKind,
    previous: Option<&str>,
) -> Result<String> {
    tokio::time::timeout(OBSERVE_WINDOW, async {
        loop {
            let meta = feed.session_meta_snapshot();
            if let Some(turn) = meta.active_turn
                && turn.input_id.as_deref() == Some(FIRST_INPUT)
                && let Some(activity) = meta.activity
                && activity.turn_id.as_ref() == Some(&turn.id)
                && activity.kind == phase
                && let Some(attempt) = activity.attempt_id
                && previous != Some(attempt.as_str())
                && (phase != ThreadActivityKind::Responding
                    || matches!(feed.live_status_snapshot().phase,
                        LiveStatusPhase::StreamingText { attempt_id, text, .. }
                            if attempt_id == attempt && !text.is_empty()))
            {
                println!(
                    "observed phase={} attempt={}",
                    phase.label(),
                    short(&attempt)
                );
                return Ok(attempt);
            }
            ensure!(
                turn_terminal(feed, FIRST_INPUT).is_none(),
                "Turn ended before observing {phase:?}"
            );
            next_event_or_bail(feed).await?;
        }
    })
    .await
    .with_context(|| format!("did not observe {phase:?}"))?
}

// WaitingApi can precede physical dispatch. Target the middle of the first-packet
// wait and verify the physical cancellation against the ledger after settlement.
async fn stay_in_flight(feed: &ConversationFeed, attempt: &str) -> Result<()> {
    tokio::time::sleep(Duration::from_millis(250)).await;
    ensure!(
        feed.session_meta_snapshot()
            .activity
            .is_some_and(|a| a.kind == ThreadActivityKind::WaitingApi
                && a.attempt_id.as_deref() == Some(attempt)),
        "request left the waiting phase before insertion"
    );
    Ok(())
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
) -> Result<String> {
    tokio::time::timeout(window, async {
        loop {
            if let Some(name) = running_tool(feed) {
                return Ok::<_, anyhow::Error>(name);
            }
            if turn_terminal(feed, input_id).is_some() {
                bail!("Turn ended before a running tool was observed");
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
    interrupted_texts: Vec<String>,
    tool_started: Vec<(u64, String, String)>,
    tool_completed: Vec<(u64, String)>,
    tool_cancelled: Vec<String>,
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
                    let call = event
                        .call_id
                        .clone()
                        .context("missing tool invocation id")?;
                    println!(
                        "tool seq={} kind={} tool={:?}",
                        event.seq,
                        event.kind.as_str(),
                        event.tool_name
                    );
                    if event.kind == HistoryEventKind::ToolCalled {
                        facts.tool_started.push((
                            event.seq,
                            call,
                            event.turn_id.context("tool turn")?,
                        ));
                    } else {
                        let state = decode_event_envelope(&event)
                            .ok()
                            .context("decode tool result")?
                            .meta
                            .state;
                        match state {
                            HistoryEntityState::KnownTerminal {
                                outcome: ChatTerminalOutcome::Completed,
                            } => facts.tool_completed.push((event.seq, call)),
                            HistoryEntityState::KnownTerminal {
                                outcome: ChatTerminalOutcome::Cancelled,
                            } => facts.tool_cancelled.push(call),
                            _ => bail!(
                                "tool {:?} did not complete successfully: {state:?}",
                                event.tool_name
                            ),
                        }
                    }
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
                        if matches!(
                            envelope.meta.state,
                            HistoryEntityState::KnownTerminal {
                                outcome: ChatTerminalOutcome::Cancelled
                            }
                        ) {
                            ensure!(!bytes.is_empty(), "empty interrupted text");
                            facts
                                .interrupted_texts
                                .push(event.attempt_id.context("missing interrupted attempt")?);
                            continue;
                        }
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
        "the final answer must contain {MARKER}; observed {} bytes",
        text.len()
    );
    Ok(())
}

#[derive(Debug, Clone)]
struct AttemptRow {
    record_id: String,
    outcome: Outcome,
    turn_id: Option<String>,
    started_at: i64,
    response_millis: Option<u64>,
}

/// Committed attempt rows of one Turn. Calls and History are independent writers, so the read
/// waits for the expected number of physical requests.
async fn turn_attempts(
    runtime: &StudioRuntime,
    id: &str,
    turn: &str,
    minimum: usize,
) -> Result<Vec<AttemptRow>> {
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
                    // Native billing receipts use BillingContext.started_at as recorded_at.
                    // The statistics read model exposes that field under completed_at.
                    started_at: observation.completed_at,
                    response_millis: observation.timing.response_millis,
                }
            })
            .filter(|row| row.turn_id.as_deref() == Some(turn))
            .collect::<Vec<_>>();
        if rows.len() >= minimum {
            return Ok(rows);
        }
        ensure!(
            Instant::now() < deadline,
            "expected {minimum} committed attempts, got {}",
            rows.len()
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// No two attempts of the Turn may overlap beyond the timestamp granularity of the ledger.
fn check_no_concurrent_requests(rows: &[AttemptRow]) -> Result<()> {
    let intervals = rows
        .iter()
        .filter_map(|row| {
            row.response_millis.map(|millis| {
                let start = row.started_at.saturating_mul(1000);
                (start, start.saturating_add(millis as i64))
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
            "attempt record={} outcome={:?} started_at={} response_ms={:?}",
            short(&row.record_id),
            row.outcome,
            row.started_at,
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

fn short(id: &str) -> String {
    id.chars()
        .rev()
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

async fn bootstrap(live: &Live) -> Result<(String, ConversationFeed)> {
    let runtime = &live.runtime;
    let id = live
        .create_thread(BOOTSTRAP_INPUT, BOOTSTRAP_PROMPT)
        .await?;
    let bootstrap = support::terminal(runtime, &id, Some(BOOTSTRAP_INPUT))
        .await
        .context("the bootstrap Turn did not settle")?;
    ensure!(
        matches!(bootstrap.state, TurnState::Completed(_)),
        "the bootstrap Turn did not complete"
    );
    let feed = runtime
        .open_conversation_feed(&id, 64)
        .await
        .ok()
        .context("open ConversationFeed")?;
    Ok((id, feed))
}

async fn insertion_scenario(live: &Live, scenario: Insertion) -> Result<()> {
    let runtime = &live.runtime;
    let (id, feed) = bootstrap(live).await?;
    let (phase, prompt) = match scenario {
        Insertion::Immediate | Insertion::Waiting | Insertion::Stop => {
            (ThreadActivityKind::WaitingApi, STREAM_PROMPT)
        }
        Insertion::Thinking => (ThreadActivityKind::Thinking, THINK_PROMPT),
        Insertion::Text | Insertion::Repeat => (ThreadActivityKind::Responding, STREAM_PROMPT),
    };
    let started = Instant::now();
    submit(runtime, &id, FIRST_INPUT, prompt).await?;
    let first = wait_for_attempt(&feed, phase, None).await?;
    if matches!(scenario, Insertion::Waiting | Insertion::Stop) {
        stay_in_flight(&feed, &first).await?;
    }
    let insertion = Instant::now();
    let extra = if matches!(scenario, Insertion::Repeat | Insertion::Stop) {
        "Continue the list up to 120 instead."
    } else if scenario == Insertion::Thinking {
        "Stop solving that problem. Reply only with INSERT-OK."
    } else {
        INSERT_PROMPT
    };
    let receipt = submit(runtime, &id, SECOND_INPUT, extra).await?;
    let second = wait_for_attempt(&feed, ThreadActivityKind::WaitingApi, Some(&first)).await?;
    println!(
        "scenario={scenario:?} receipt_ms={} next_request_observed_ms={}",
        receipt.as_millis(),
        insertion.elapsed().as_millis()
    );
    if matches!(scenario, Insertion::Repeat | Insertion::Stop) {
        stay_in_flight(&feed, &second).await?;
    }
    if scenario == Insertion::Repeat {
        submit(runtime, &id, THIRD_INPUT, INSERT_PROMPT).await?;
        wait_for_attempt(&feed, ThreadActivityKind::WaitingApi, Some(&second)).await?;
    } else if scenario == Insertion::Stop {
        let execution = feed
            .session_meta_snapshot()
            .activity
            .and_then(|activity| activity.execution_id)
            .context("missing execution for stop")?;
        runtime
            .sessions()
            .stop_thread(
                id.clone(),
                pl_studio_runtime::StopThreadRequest {
                    operation_id: "live-steer-stop".into(),
                    expected_execution_id: execution,
                },
            )
            .await?;
    }
    let terminal = wait_idle(&feed, FIRST_INPUT).await?;
    feed.close().await;
    runtime
        .synchronize_thread_observation(&id)
        .await
        .ok()
        .context("synchronize History")?;
    let facts = read_history(runtime, &id).await?;
    check_insertion(&facts, &terminal, scenario, &first, &second)?;
    let cancellations = check_interrupted_attempts(runtime, &id, &terminal.id, scenario).await?;
    println!(
        "scenario={scenario:?} total_ms={} turn={} cancellations={cancellations}",
        started.elapsed().as_millis(),
        short(&terminal.id)
    );
    Ok(())
}

fn check_insertion(
    facts: &HistoryFacts,
    terminal: &Turn,
    scenario: Insertion,
    first: &str,
    second: &str,
) -> Result<()> {
    ensure!(
        facts.tool_cancelled.is_empty(),
        "unexpected tool cancellation"
    );
    let (original, inserted) = check_inputs(facts, &terminal.id, FIRST_INPUT, SECOND_INPUT)?;
    ensure!(
        original.attempt_id == first && inserted.attempt_id == second && inserted.injected_mid_turn,
        "input consumption differs from observed attempts"
    );
    if matches!(scenario, Insertion::Text | Insertion::Repeat) {
        ensure!(
            facts.interrupted_texts == [first],
            "expected exactly one interrupted reply for the original attempt"
        );
    }
    if scenario == Insertion::Stop {
        ensure!(
            matches!(terminal.state, TurnState::Cancelled(_)),
            "explicit stop must cancel the Turn without another request"
        );
    } else {
        ensure!(
            matches!(terminal.state, TurnState::Completed(_)),
            "inserted Turn did not complete"
        );
        let last = if scenario == Insertion::Repeat {
            check_inputs(facts, &terminal.id, FIRST_INPUT, THIRD_INPUT)?.1
        } else {
            inserted
        };
        check_final_answer(facts, last.seq)?;
    }
    Ok(())
}

async fn check_interrupted_attempts(
    runtime: &StudioRuntime,
    id: &str,
    turn: &str,
    scenario: Insertion,
) -> Result<usize> {
    // Immediate insertion may precede transport dispatch, in which case there
    // is no physical request to bill. Input history still proves replacement.
    let minimum = match scenario {
        Insertion::Immediate => 1,
        Insertion::Repeat => 3,
        _ => 2,
    };
    let attempts = turn_attempts(runtime, id, turn, minimum).await?;
    check_no_concurrent_requests(&attempts)?;
    let cancellations = attempts
        .iter()
        .filter(|row| matches!(row.outcome, Outcome::Cancelled))
        .count();
    let required = match scenario {
        Insertion::Immediate => usize::from(attempts.len() > 1),
        Insertion::Repeat | Insertion::Stop => 2,
        _ => 1,
    };
    ensure!(
        attempts
            .iter()
            .filter(|row| row.outcome == Outcome::Succeeded)
            .count()
            == usize::from(scenario != Insertion::Stop),
        "unexpected number of successful requests"
    );
    ensure!(
        cancellations == required,
        "expected {required} interrupted requests, got {cancellations}"
    );
    ensure!(
        attempts.len() == required + usize::from(scenario != Insertion::Stop),
        "unexpected extra request"
    );
    Ok(cancellations)
}

async fn tool_scenario(live: &Live) -> Result<()> {
    let runtime = &live.runtime;
    let (id, feed) = bootstrap(live).await?;
    let started = Instant::now();
    let first_receipt = submit(runtime, &id, FIRST_INPUT, TOOL_PROMPT).await?;
    let tool_name = wait_for_running_tool(&feed, FIRST_INPUT, OBSERVE_WINDOW).await?;
    let insert_receipt = submit(runtime, &id, SECOND_INPUT, TOOL_INSERT_PROMPT).await?;
    let terminal = wait_idle(&feed, FIRST_INPUT).await?;
    ensure!(
        matches!(terminal.state, TurnState::Completed(_)),
        "the inserted Turn did not complete"
    );
    feed.close().await;
    runtime
        .synchronize_thread_observation(&id)
        .await
        .ok()
        .context("synchronize History")?;
    let facts = read_history(runtime, &id).await?;
    let ([(start, call, turn)], [(end, completed)]) = (
        facts.tool_started.as_slice(),
        facts.tool_completed.as_slice(),
    ) else {
        bail!("expected one tool invocation and one completion");
    };
    ensure!(
        tool_name == "run_code"
            && turn == &terminal.id
            && call == completed
            && facts
                .accepted
                .iter()
                .any(|(seq, input)| input == SECOND_INPUT && start < seq && seq < end),
        "insertion must occur inside the same run_code invocation"
    );
    let (original, inserted) = check_inputs(&facts, &terminal.id, FIRST_INPUT, SECOND_INPUT)?;
    ensure!(
        original.attempt_id != inserted.attempt_id && inserted.injected_mid_turn,
        "the inserted input must reach a later model step, not the step whose tool was running"
    );
    check_final_answer(&facts, inserted.seq)?;
    let attempts = turn_attempts(runtime, &id, &terminal.id, 2).await?;
    check_no_concurrent_requests(&attempts)?;
    ensure!(
        attempts.iter().all(|row| row.outcome == Outcome::Succeeded),
        "tool scenario contains a failed or interrupted request"
    );
    println!(
        "scenario=Tool tool={tool_name} first_receipt_ms={} insert_receipt_ms={} total_ms={} attempts={} start_seq={start} end_seq={end}",
        first_receipt.as_millis(),
        insert_receipt.as_millis(),
        started.elapsed().as_millis(),
        attempts.len()
    );
    Ok(())
}
