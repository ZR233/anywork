#![cfg(feature = "live-tests")]

//! Paid Native Studio probe. Select only installed API-key accounts; never pass secrets here.
//! `ANYWORK_LIVE_SWITCH=1`, plus `ANYWORK_LIVE_<SLOT>_ACCOUNT_ID` and
//! `ANYWORK_LIVE_<SLOT>_MODEL_ID` for the slots in the chosen scenario:
//! LUNA=gpt-6-luna, DEEPSEEK=deepseek-flash, MINIMAX=MiniMax-M3.1-Flash.
//! Example (after setting the variables):
//! `cargo test --locked -p pl-studio-runtime --features live-tests --test live_model_switch -- --ignored --exact luna_to_deepseek --nocapture`
//! For the entire matrix omit `--exact luna_to_deepseek` and use `--test-threads=1`.

#[expect(
    dead_code,
    reason = "reuse integration deadlines and public History reads"
)]
mod support;

use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU32,
    path::Path,
    sync::Arc,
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
    AccountId, AgentKey, AgentStatisticsFrame, AgentStatisticsObservation, ChatTerminalOutcome,
    CommandDisposition, CommandEffectPoint, ConfigStore, CreateThreadRequest, Evidence,
    HistoryQuery, InteractionContent, InteractionPurpose, InteractionResolution, InteractionStatus,
    NewThreadModelRoute, ObservationUnit, RunBudget, SetThreadModelRouteRequest,
    SkillSearchOptions, Source, StudioConfig, StudioConfigurationSource, StudioHostKind,
    StudioPaths, StudioPromptInput, StudioRuntime, StudioRuntimeOptions, ThreadTextChannel,
    ThreadWorkspaceMode, TurnState, UserInputAnswer, UserInputResolution, WebSearchMode,
    config::BuiltinAgentIds,
    history::{
        HISTORY_PROTOCOL_VERSION, HistoryDemand, HistoryEntityState, HistoryEventKind,
        HistoryEventsQuery, decode_event_envelope,
    },
    mode::ThreadModeId,
    timeline::ConversationFeed,
};
use pl_studio_statistics::Outcome;
use pl_tool::workspace::ToolCapabilityConfig;

const INPUT: &str = "switch-probe";
type Slot = (&'static str, &'static str);
const LUNA: Slot = ("LUNA", "gpt-6-luna");
const DEEPSEEK: Slot = ("DEEPSEEK", "deepseek-flash");
const MINIMAX: Slot = ("MINIMAX", "MiniMax-M3.1-Flash");

macro_rules! scenario {
    ($name:ident, $($slot:ident),+) => {
        #[tokio::test]
        #[ignore = "paid model-switch probe; requires ANYWORK_LIVE_SWITCH=1 and selected accounts"]
        async fn $name() -> Result<()> {
            run(&[$($slot),+]).await
        }
    };
}

scenario!(luna_to_deepseek, LUNA, DEEPSEEK);
scenario!(deepseek_to_luna, DEEPSEEK, LUNA);
scenario!(luna_to_minimax, LUNA, MINIMAX);
scenario!(minimax_to_luna, MINIMAX, LUNA);
scenario!(deepseek_to_minimax, DEEPSEEK, MINIMAX);
scenario!(minimax_to_deepseek, MINIMAX, DEEPSEEK);
scenario!(
    luna_to_deepseek_to_minimax_to_luna,
    LUNA,
    DEEPSEEK,
    MINIMAX,
    LUNA
);

fn route((slot, authorized): Slot) -> Result<NewThreadModelRoute> {
    let get = |field: &str| {
        let name = format!("ANYWORK_LIVE_{slot}_{field}_ID");
        std::env::var(&name)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .with_context(|| format!("set {name}"))
    };
    let model_id = get("MODEL")?;
    ensure!(model_id == authorized, "{slot} must select {authorized}");
    Ok(NewThreadModelRoute {
        account_id: get("ACCOUNT")?,
        model_id,
        effort: None,
    })
}

fn isolated_config(routes: &[NewThreadModelRoute]) -> Result<StudioConfig> {
    // ConfigStore::load may replay a credential transaction. Read the current document
    // without recovery, then hydrate only the selected accounts using the normal guards.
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
    for route in routes {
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
    }
    ensure!(
        config.models.accounts.len() == routes.len().min(3),
        "select a distinct account for each model"
    );
    config.mode_model_routes.insert(
        ThreadModeId::auto(),
        ModelRouteConfig {
            account_id: AccountId::new(&routes[0].account_id)
                .ok()
                .context("initial account")?,
            model_id: routes[0].model_id.clone(),
            effort: None,
        },
    );
    config.runtime.tool_capabilities = ToolCapabilityConfig {
        exec: false,
        workspace_files: false,
        skills: false,
        mcp: false,
        lsp: false,
        ask_user: true,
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
        "missing credential for a selected account"
    );
    Ok(config)
}

async fn run(slots: &[Slot]) -> Result<()> {
    ensure!(
        std::env::var("ANYWORK_LIVE_SWITCH").as_deref() == Ok("1"),
        "set ANYWORK_LIVE_SWITCH=1 to authorize paid requests"
    );
    let routes = slots
        .iter()
        .copied()
        .map(route)
        .collect::<Result<Vec<_>>>()?;
    let config = isolated_config(&routes)?;
    let temp = tempfile::tempdir()?;
    let project = temp.path().join("project");
    std::fs::create_dir(&project)?;
    let deadline = support::integration_test_deadline()?;
    // Providers may spend the runtime's bounded retry allowance before producing
    // an interaction. The live probe is explicitly authorized for the full matrix,
    // so its ceiling must not turn a recoverable retry into a budget failure.
    const MAX_PHYSICAL_ATTEMPTS_PER_REQUEST: u32 = 6;
    let budget = RunBudget::new(
        NonZeroU32::new(
            u32::try_from(routes.len())
                .expect("route count fits in u32")
                .saturating_mul(MAX_PHYSICAL_ATTEMPTS_PER_REQUEST),
        ),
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
    let result = tokio::time::timeout(deadline, exercise(&runtime, &project, &routes))
        .await
        .context("live switch watchdog elapsed")
        .and_then(std::convert::identity);
    let shutdown = runtime.shutdown_runtime().await;
    if let Err(error) = result {
        return Err(error.context(format!(
            "budget={:?}; shutdown_ok={}",
            budget.exceeded(),
            shutdown.is_ok()
        )));
    }
    ensure!(shutdown.is_ok(), "Studio shutdown failed");
    ensure!(budget.exceeded().is_none(), "unexpected additional request");
    Ok(())
}

async fn exercise(
    runtime: &StudioRuntime,
    project: &Path,
    routes: &[NewThreadModelRoute],
) -> Result<()> {
    let project = runtime
        .open_project(project)
        .await
        .ok()
        .context("open temporary project")?;
    let marker = format!("tag-{}", &uuid::Uuid::now_v7().simple().to_string()[24..]);
    let count = routes.len() - 1;
    let prompt = format!(
        "Synthetic tool test. Remember {marker}. Ask for exactly {count} codes, one per step, \
         starting with q1. Only call run_code, using this Lua for q1:\n\
         return tools.request_user_input{{questions={{{{id='q1',header='Probe',question='Code?'}}}}}}\n\
         Wait for each result. If more codes are needed, increment the id (q2, q3) and put the \
         previous returned code in the next question. Never repeat a call. After {count} answers, stop calling tools immediately. Do not use any other tools at any step. \
         Reply with just the original tag and all returned codes in order."
    );
    let created = Box::pin(runtime.create_thread_command(
        project.id,
        CreateThreadRequest {
            title: Some("Native model switch probe".into()),
            input: StudioPromptInput {
                session_references: Vec::new(),
                input_id: INPUT.into(),
                text: prompt,
                attachments: Vec::new(),
            },
            mode: ThreadModeId::auto().to_string(),
            route: routes[0].clone(),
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
    let id = &created.thread.id;
    let feed = runtime
        .open_conversation_feed(id, 64)
        .await
        .ok()
        .context("open feed")?;
    let identity = runtime
        .sessions()
        .read_lease()
        .directory_member_identity(id)
        .context("root identity")?;
    let statistics = runtime
        .statistics()
        .observe_agent_statistics(
            AgentKey {
                session_id: identity.session_id,
                agent_id: identity.agent_id,
            },
            pl_lifecycle::CancellationToken::new(),
        )
        .await
        .ok()
        .context("open statistics")?;
    let result = switch_at_questions(runtime, &feed, &statistics, routes, marker).await;
    let _ = statistics.close().await;
    feed.close().await;
    let (turn, expected) = result?;
    runtime
        .synchronize_thread_observation(id)
        .await
        .ok()
        .context("synchronize History")?;
    check_history(runtime, id, &turn, &expected).await
}

async fn switch_at_questions(
    runtime: &StudioRuntime,
    feed: &ConversationFeed,
    statistics: &AgentStatisticsObservation,
    routes: &[NewThreadModelRoute],
    marker: String,
) -> Result<(String, Vec<String>)> {
    let id = feed.thread_id();
    let mut calls = HashSet::new();
    let mut answered = HashSet::new();
    let mut expected = vec![marker];
    let mut original_turn = None;
    loop {
        let meta = feed.session_meta_snapshot();
        let step = answered.len();
        if let Some(turn) = meta.last_turn.filter(|turn| turn.state.is_terminal()) {
            if let TurnState::Failed(state) = &turn.state {
                let failure = state.failure();
                bail!(
                    "step {step}: {:?} failure, kind={:?} stage={:?} status={:?}",
                    failure.category,
                    failure.provider_kind,
                    failure.stage,
                    failure.http_status
                );
            }
            ensure!(
                matches!(turn.state, TurnState::Completed(_)),
                "step {step}: unsuccessful Turn"
            );
            ensure!(
                step + 1 == routes.len(),
                "only {step} tool results before final answer"
            );
            ensure!(
                original_turn.as_ref() == Some(&turn.id),
                "Turn changed after switch"
            );
            check_call(runtime, statistics, &turn.id, &routes[step], &mut calls).await?;
            return Ok((turn.id, expected));
        }
        let Some(pending) = meta.interactions.into_iter().find(|item| {
            item.status() == InteractionStatus::Pending && !answered.contains(&item.interaction_id)
        }) else {
            ensure!(
                feed.next_event().await.is_some(),
                "feed closed at step {step}"
            );
            continue;
        };
        let turn = meta.active_turn.context("question outside active Turn")?;
        let turn_id = original_turn.get_or_insert_with(|| turn.id.clone());
        ensure!(
            turn.input_id.as_deref() == Some(INPUT)
                && matches!(turn.state, TurnState::Running(_))
                && pending.scope.turn_id == turn.id
                && *turn_id == turn.id,
            "question outside original running Turn"
        );
        let InteractionContent::UserInput(input) = pending.content else {
            bail!("unexpected approval at step {step}");
        };
        let [question] = input.questions() else {
            bail!("expected one question per step")
        };
        ensure!(
            matches!(pending.scope.purpose, InteractionPurpose::General)
                && question.id == format!("q{}", step + 1)
                && (step == 0 || question.question.contains(&expected[step])),
            "step {step}: wrong question or missing preceding tool result"
        );
        let target = routes.get(step + 1).context("extra tool request")?;
        let source = &routes[step];
        let selected = meta.model_route.context("no observed route")?;
        ensure!(
            selected.account_id == source.account_id && selected.model_id == source.model_id,
            "step {step}: unexpected selected route"
        );
        check_call(runtime, statistics, &turn.id, source, &mut calls).await?;
        let saved = runtime
            .save_thread_model_route(
                id,
                SetThreadModelRouteRequest {
                    operation_id: format!("switch-{step}"),
                    expected_model_route_revision: selected.revision,
                    account_id: target.account_id.clone(),
                    model_id: target.model_id.clone(),
                    effort: None,
                    service_tier: None,
                },
            )
            .await
            .ok()
            .context("save route while awaiting the answer")?;
        ensure!(
            saved.receipt.disposition == CommandDisposition::Applied
                && saved.receipt.effect == CommandEffectPoint::NextModelRequest
                && saved
                    .receipt
                    .targets
                    .iter()
                    .any(|stamp| stamp.resource_key == format!("thread-route:{id}")
                        && stamp.revision > selected.revision),
            "route did not commit for the next request"
        );
        // The answer is generated only after the switch, never included in the prompt.
        let code = format!("code-{}", &uuid::Uuid::now_v7().simple().to_string()[24..]);
        answered.insert(pending.interaction_id.clone());
        runtime
            .resolve_interaction(
                format!("answer-{step}"),
                id.to_owned(),
                pending.revision,
                pending.interaction_id,
                InteractionResolution::UserInput(UserInputResolution {
                    answers: HashMap::from([(
                        question.id.clone(),
                        UserInputAnswer {
                            answers: vec![code.clone()],
                        },
                    )]),
                }),
            )
            .await
            .ok()
            .context("resume original question")?;
        expected.push(code);
    }
}

// Compare committed prefixes at each barrier, not wall-clock order or the selected route.
async fn check_call(
    runtime: &StudioRuntime,
    statistics: &AgentStatisticsObservation,
    turn: &str,
    route: &NewThreadModelRoute,
    seen: &mut HashSet<String>,
) -> Result<()> {
    let n = seen.len() + 1;
    // Calls and History are independent writers. Wait for a committed statistics
    // snapshot rather than assuming that the question also flushed the ledger.
    let totals = loop {
        let Some(AgentStatisticsFrame::Snapshot {
            value: snapshot, ..
        }) = statistics.next().await.ok().context("read statistics")?
        else {
            bail!("statistics closed before call {n}");
        };
        let counts = snapshot.totals.native_api_attempts;
        ensure!(
            counts.cancelled == 0 && counts.unknown == 0,
            "unexpected cancelled or unknown attempt at call {n}"
        );
        if counts.succeeded >= n as u64 {
            break snapshot.totals;
        }
    };
    let page = runtime
        .statistics()
        .query_agent_history(statistics.agent().clone(), HistoryQuery::default())
        .await
        .ok()
        .context("read committed calls")?;
    ensure!(
        page.next_cursor.is_none() && page.items.len() >= n,
        "expected at least {n} committed attempts, observed {}",
        page.items.len()
    );
    let usage = page.items.iter().map(|item| item.observation.usage);
    ensure!(
        totals.native_inference_calls.known == page.items.len() as u64
            && totals.measured.input_tokens.known
                == usage.clone().filter_map(|u| u.input_tokens).sum::<u64>()
            && totals.measured.output_tokens.known
                == usage.filter_map(|u| u.output_tokens).sum::<u64>(),
        "call {n}: usage totals differ from committed attempts"
    );
    let new = page
        .items
        .iter()
        .map(|item| &item.observation)
        .filter(|row| !seen.contains(&row.record_id))
        .collect::<Vec<_>>();
    ensure!(!new.is_empty(), "no new API attempt");
    for attempt in &new {
        ensure!(
            attempt.source == Source::NativeApi
                && attempt.unit == ObservationUnit::ApiAttempt
                && attempt.purpose.as_deref() == Some("turn")
                && attempt.correlation.turn_id.as_deref() == Some(turn),
            "call {n}: attempt is not part of the original Turn"
        );
    }
    let call = new
        .iter()
        .find(|attempt| attempt.outcome == Outcome::Succeeded)
        .copied()
        .context("no successful API attempt")?;
    ensure!(
        call.source == Source::NativeApi
            && call.unit == ObservationUnit::ApiAttempt
            && call.outcome == Outcome::Succeeded
            && call.purpose.as_deref() == Some("turn")
            && call.correlation.turn_id.as_deref() == Some(turn),
        "call {n}: expected a successful Native attempt for the original Turn"
    );
    let account_matches = call.account_id.as_deref() == Some(route.account_id.as_str());
    let model_matches = call.configured_model.as_deref() == Some(route.model_id.as_str());
    let sent_matches = call.sent_model.as_deref() == Some(route.model_id.as_str());
    ensure!(
        account_matches && model_matches && sent_matches,
        "call {n}: binding mismatch; account_ok={account_matches} model_ok={model_matches} sent_ok={sent_matches}"
    );
    let usage = call.usage;
    ensure!(
        call.evidence == Evidence::Measured
            && usage.input_tokens.is_some_and(|v| v > 0)
            && usage.output_tokens.is_some_and(|v| v > 0),
        "call {n}: missing measured usage"
    );
    seen.insert(call.record_id.clone());
    println!(
        "call={n} model={} input={:?} output={:?}",
        route.model_id, usage.input_tokens, usage.output_tokens
    );
    Ok(())
}

async fn check_history(
    runtime: &StudioRuntime,
    id: &str,
    turn: &str,
    expected: &[String],
) -> Result<()> {
    let reader = runtime
        .sessions()
        .open_history_reader(id, HISTORY_PROTOCOL_VERSION)
        .await
        .ok()
        .context("open History")?;
    let page = reader
        .events_page(
            HistoryEventsQuery::Turn {
                turn_id: turn.into(),
            },
            None,
            None,
            HistoryDemand {
                max_rows: 128,
                max_bytes: 1024 * 1024,
            },
        )
        .await;
    reader.close().await;
    let page = page.ok().context("read original Turn history")?;
    ensure!(page.next.is_none(), "probe exceeded bounded history page");
    let mut programs = HashSet::new();
    let mut questions = HashSet::new();
    let mut final_texts = Vec::new();
    for event in page.entries {
        match event.kind {
            HistoryEventKind::CompactionStarted | HistoryEventKind::CompactionCompleted => {
                bail!("unexpected source compaction")
            }
            HistoryEventKind::ToolCompleted => {
                let envelope = decode_event_envelope(&event)
                    .ok()
                    .context("decode tool result")?;
                ensure!(
                    matches!(
                        envelope.meta.state,
                        HistoryEntityState::KnownTerminal {
                            outcome: ChatTerminalOutcome::Completed
                        }
                    ),
                    "tool did not complete successfully"
                );
                let ids = match event.tool_name.as_deref() {
                    Some("run_code") => &mut programs,
                    Some("request_user_input") => &mut questions,
                    other => bail!(
                        "unrequested tool executed: name={other:?} call_id={:?}",
                        event.call_id
                    ),
                };
                ensure!(
                    ids.insert(event.call_id.context("tool call identity")?),
                    "tool completed twice"
                );
            }
            HistoryEventKind::TextCompleted if event.original.is_some() => {
                let envelope = decode_event_envelope(&event).ok().context("decode text")?;
                if envelope.meta.text_channel == Some(ThreadTextChannel::Final) {
                    let bytes =
                        support::public_event_material(runtime, id, &envelope.fields["text"])
                            .await
                            .ok()
                            .flatten()
                            .context("final text material")?;
                    final_texts.push(bytes);
                }
            }
            _ => {}
        }
    }
    let count = expected.len() - 1;
    ensure!(
        programs.len() == count && questions.len() == count,
        "expected {count} programs and questions, observed {} and {}",
        programs.len(),
        questions.len()
    );
    ensure!(!final_texts.is_empty(), "no final text");
    let answer = final_texts
        .iter()
        .map(|text| std::str::from_utf8(text))
        .collect::<Result<Vec<_>, _>>()?
        .join("\n\n");
    let mut rest = answer.as_str();
    for token in expected {
        (_, rest) = rest
            .split_once(token)
            .context("final answer lost the marker or ordered tool results")?;
    }
    println!("same Turn; {count} tool results; original marker and all answers retained");
    Ok(())
}
