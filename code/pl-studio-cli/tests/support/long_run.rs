//! A finite synthetic workload over the installed CLI and the normal Responses
//! route. HTTP carries the replayed history, so the full stress case is opt-in.

use super::{Environment, PROMPT, RunningCommand, config_store};
use anyhow::{Context, Result, ensure};
use pl_model::{
    config::{AccountConfig, AccountId, ModelCatalogId},
    model::BillingPolicy,
    protocol::{ConnectionMode, providers::openai},
};
use pl_provider_fixture::{
    FixtureOptions, FixtureServer, Protocol, RealtimeToolCall, Reply, ReplyStage, Step,
    responses_text, responses_tool_calls, source_with_args,
};
use pl_studio_run_export::{
    CoverageStatus, EventBodyV4, EventV4, ExecutionOutcome, MemberSettlementStatus,
    PersistenceReceiptStatus, ResultV5, RunManifestV4, sha256_hex,
};
use pl_studio_runtime::{
    AgentBinding, AgentWorkspaceMode, ConfigPaths, NativeAgentConfig, NewThreadModelRoute,
    ReleaseState, ShutdownResourceDomain, StudioPendingPersistence, StudioRuntime,
    StudioRuntimeOptions, StudioShutdownOutcome, UserAgentProfile,
    config::{BuiltinAgentIds, save_user_agent_profile},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    num::NonZeroUsize,
    path::Path,
    time::Duration,
};

const MODEL: &str = "gpt-5.6-luna"; // The bundled catalog supplies a real standard tariff.
const HTTP: Protocol = Protocol::ResponsesHttp;
const FIXTURE_KEY: &str = "ANYWK_LONG_RUN_FIXTURE_KEY";
const TOOL_CALLS_PER_CONTINUATION: usize = 14;
const ROOT_FINAL: &str = "fixture root collected all child reports";

#[tokio::test]
async fn cli_many_agents_export_smoke() -> Result<()> {
    scenario(&[4, 5], 100, Duration::from_secs(90)).await
}

/// Run with `cargo test --locked -p pl-studio-cli --test exec cli_long_run_many_agents -- --ignored`.
#[tokio::test]
#[ignore = "full 2,312-inference stress case; run explicitly with the documented CLI test selector"]
async fn cli_long_run_many_agents() -> Result<()> {
    let mut child_steps = [209; 11];
    child_steps[10] = 208;
    assert_eq!(
        3 + child_steps.len() + child_steps.iter().sum::<usize>(),
        2_312
    );
    scenario(&child_steps, 30_000, Duration::from_secs(600)).await
}

struct ChildFixture {
    profile: String,
    prompt: String,
    answer: String,
    steps: usize,
    terminal: ReplyStage,
    server: FixtureServer,
}

impl ChildFixture {
    async fn start(index: usize, steps: usize) -> Result<Self> {
        let profile = format!("long_child_{index:02}");
        let prompt = format!("synthetic long-run child {index:02}");
        let answer = format!("synthetic child {index:02} finished");
        let terminal = ReplyStage::new();
        let mut responses = (0..steps - 1).map(|step| {
            let base = format!("child-{index:02}-step-{step:03}");
            let ids: Vec<_> = (0..TOOL_CALLS_PER_CONTINUATION)
                .map(|tool| format!("{base}-{tool:02}"))
                .collect();
            let calls: Vec<_> = ids
                .iter()
                .map(|id| RealtimeToolCall {
                    item_id: id,
                    call_id: id,
                    name: "api",
                    // Group matching is exact. Keyword ranking can match ordinary words
                    // in a synthetic name and inflate the replayed tool output.
                    arguments: r#"{"group":"__long_run_empty_group__"}"#.into(),
                })
                .collect();
            let reply = usage(responses_tool_calls(&base, MODEL, &calls));
            (
                ids.last().expect("at least one tool").clone(),
                Reply::Sse(reply),
            )
        });
        let (mut previous, first) = responses.next().context("first child continuation")?;
        let mut script = vec![Step::prompt(HTTP, &prompt, 0, first)];
        for (step, (call, reply)) in (1..).zip(responses) {
            script.push(Step::tool_output(
                HTTP,
                previous,
                r#""tools":[]"#,
                step,
                reply,
            ));
            previous = call;
        }
        script.push(Step::tool_output(
            HTTP,
            previous,
            r#""tools":[]"#,
            steps - 1,
            gated_text(&terminal, &answer, &format!("child-{index:02}-end")),
        ));
        let server = FixtureServer::start_with_options(
            script,
            FixtureOptions {
                omit_accepted_bodies: true,
                request_body_limit: NonZeroUsize::new(4 * 1024 * 1024),
                ..FixtureOptions::default()
            },
        )
        .await?;
        Ok(Self {
            profile,
            prompt,
            answer,
            steps,
            terminal,
            server,
        })
    }
}

fn usage(mut frames: Vec<Value>) -> Vec<Value> {
    frames.last_mut().expect("response.completed")["response"]["usage"] = json!({
        "input_tokens": 11, "output_tokens": 4, "total_tokens": 15,
        "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 0},
        "output_tokens_details": {"reasoning_tokens": 0},
    });
    frames
}

fn gated_text(stage: &ReplyStage, answer: &str, id: &str) -> Reply {
    let mut frames = usage(responses_text(answer, id, MODEL));
    let rest = frames.split_off(1);
    stage.gated(frames, rest)
}

fn root_tool(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::Sse(usage(responses_tool_calls(
        id,
        MODEL,
        &[RealtimeToolCall {
            item_id: id,
            call_id: id,
            name,
            arguments: arguments.to_string(),
        }],
    )))
}

fn root_script(children: &[ChildFixture], stages: &[ReplyStage]) -> Vec<Step> {
    let jobs: Vec<_> = children
        .iter()
        .map(|child| json!({"profileId": child.profile, "taskSummary": child.prompt, "message": child.prompt}))
        .collect();
    let spawn = source_with_args(
        r#"
        local agents = {}
        for _, job in ipairs(args.jobs) do
            local receipt = tools.spawn_agent(job)
            assert(receipt.agentId, "real spawn receipt missing")
            agents[#agents + 1] = receipt.agentId
        end
        return {spawned = #agents}
        "#,
        &json!({"jobs": jobs}),
    );
    let mut script = vec![
        Step::prompt(
            HTTP,
            PROMPT,
            0,
            root_tool(
                "long-run-discover",
                "api",
                json!({"full":true,"ids":["spawn_agent"]}),
            ),
        ),
        Step::tool_output(
            HTTP,
            "long-run-discover",
            r#""id":"spawn_agent""#,
            1,
            root_tool(
                "long-run-spawn",
                "run_code",
                json!({"input": format!("--! wake_ms=-1\n{spawn}")}),
            ),
        ),
        Step::tool_output(
            HTTP,
            "long-run-spawn",
            format!(r#""spawned":{}"#, children.len()),
            2,
            gated_text(
                &stages[0],
                "fixture root awaiting child reports",
                "root-awaiting",
            ),
        ),
    ];
    for (index, child) in children.iter().enumerate() {
        let answer = if index + 1 == children.len() {
            ROOT_FINAL
        } else {
            "fixture root noted one report"
        };
        script.push(Step::agent_report(
            HTTP,
            &child.answer,
            3 + index,
            gated_text(
                &stages[index + 1],
                answer,
                &format!("root-report-{index:02}"),
            ),
        ));
    }
    script
}

fn setup(root: &FixtureServer, children: &[ChildFixture]) -> Result<Environment> {
    fn account(url: String) -> Result<AccountConfig> {
        let mut account = AccountConfig::from_bundled_catalog(
            openai::endpoint(Some(url)),
            ModelCatalogId::new("openai")?,
            Vec::new(),
        );
        account.set_model_enabled(MODEL, true)?;
        account.set_model_connection_mode(MODEL, ConnectionMode::Http)?;
        account.bearer_token_env = Some(FIXTURE_KEY.into());
        account.billing_policy = Some(BillingPolicy::NoCharge);
        Ok(account)
    }

    let env = Environment::new(&root.base_url())?;
    let paths = ConfigPaths::from_config_dir(&env.home);
    let store = config_store(paths.clone())?;
    let mut config = store.load()?;
    config
        .models
        .accounts
        .insert(env.account.clone(), account(root.base_url())?);
    for route in config
        .models
        .routes
        .values_mut()
        .chain(config.mode_model_routes.values_mut())
    {
        route.model_id = MODEL.into();
    }
    let child_accounts = children
        .iter()
        .map(|child| {
            let id = AccountId::new(child.profile.replace('_', "-"))?;
            config
                .models
                .accounts
                .insert(id.clone(), account(child.server.base_url())?);
            Ok(id)
        })
        .collect::<Result<Vec<_>>>()?;
    store.save(&config)?;
    for (child, id) in children.iter().zip(child_accounts) {
        save_user_agent_profile(
            &paths,
            &child.profile,
            &UserAgentProfile {
                enabled: true,
                display_name: child.profile.clone(),
                description: "synthetic long-run child workload".into(),
                when_to_use: "only for the CLI integration test".into(),
                binding: AgentBinding::Native(NativeAgentConfig {
                    route: Some(NewThreadModelRoute {
                        account_id: id.to_string(),
                        model_id: MODEL.into(),
                        effort: None,
                    }),
                    system_instructions: Some(
                        "Complete the assigned synthetic test workload.".into(),
                    ),
                }),
                workspace_mode: AgentWorkspaceMode::Directory,
            },
            &config,
            &Default::default(),
            &BuiltinAgentIds,
        )?;
    }
    Ok(env)
}

async fn scenario(child_steps: &[usize], minimum_events: u64, budget: Duration) -> Result<()> {
    let mut children = Vec::with_capacity(child_steps.len());
    for (index, &steps) in child_steps.iter().enumerate() {
        children.push(ChildFixture::start(index, steps).await?);
    }
    let root_stages: Vec<_> = (0..=children.len()).map(|_| ReplyStage::new()).collect();
    let root_steps = 3 + children.len();
    let root = FixtureServer::start_with_options(
        root_script(&children, &root_stages),
        FixtureOptions {
            omit_accepted_bodies: true,
            ..Default::default()
        },
    )
    .await?;
    let env = setup(&root, &children)?;
    let out = env.temporary.path().join("long-export");
    let mut command = env.command_for(env.account.as_str(), MODEL);
    command
        .arg("--output-dir")
        .arg(&out)
        .env(FIXTURE_KEY, "synthetic-cli-long-run-key")
        .env("RUST_LOG", "warn");
    let run = RunningCommand::spawn(&mut command)?.finish();
    tokio::pin!(run);
    let gates = async {
        root_stages[0].wait_reached().await;
        // Let the root really reach its waiting Turn while every child retains
        // one live model attempt. Release children one at a time; the next
        // root request must consume that child's true terminal report.
        root_stages[0].release();
        for child in &children {
            child.terminal.wait_reached().await;
        }
        for (index, child) in children.iter().enumerate() {
            child.terminal.release();
            root_stages[index + 1].wait_reached().await;
            root_stages[index + 1].release();
        }
    };
    let result = tokio::time::timeout(budget, async {
        tokio::select! { biased;
            () = gates => run.await,
            result = &mut run => result,
        }
    })
    .await
    .with_context(|| {
        format!(
            "CLI watchdog: root {:?}, children {:?}",
            root.live_status(),
            children
                .iter()
                .map(|child| child.server.live_status())
                .collect::<Vec<_>>(),
        )
    })??;
    ensure!(
        result.status.code() == Some(0),
        "CLI {}: root {:?}, children {:?}; stderr: {}",
        result.status,
        root.live_status(),
        children
            .iter()
            .map(|child| child.server.live_status())
            .collect::<Vec<_>>(),
        String::from_utf8_lossy(&result.stderr),
    );
    ensure!(
        String::from_utf8(result.stdout)?.contains(ROOT_FINAL),
        "root did not finish the last report"
    );
    assert_eq!(root.finish().await?.len(), root_steps);
    let mut expected = BTreeMap::from([(env.account.to_string(), root_steps as u64)]);
    for child in children {
        assert_eq!(
            child.server.finish().await?.len(),
            child.steps,
            "{}",
            child.profile
        );
        expected.insert(child.profile.replace('_', "-"), child.steps as u64);
    }
    let threads = verify_export(&out, &expected, minimum_events)?;
    let runtime =
        StudioRuntime::initialize(StudioRuntimeOptions::cli(Some(env.home.clone()))).await?;
    let read_back = async {
        for thread in threads {
            runtime
                .read_thread_agent_info(&thread)
                .await
                .with_context(|| {
                    format!("read committed member {thread} after reopening Studio Home")
                })?;
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let closed = runtime.shutdown_runtime().await;
    read_back?;
    closed?;
    Ok(())
}

fn verify_export(
    out: &Path,
    expected: &BTreeMap<String, u64>,
    minimum_events: u64,
) -> Result<Vec<String>> {
    let receipts_expected = expected.values().sum::<u64>();
    let result: ResultV5 = serde_json::from_slice(&fs::read(out.join("result.json"))?)?;
    assert_eq!(result.schema_version, 5);
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.execution_outcome, Some(ExecutionOutcome::Completed));
    assert!(result.execution_error.is_none());
    assert!(result.trace_complete && result.usage_complete && result.cost_complete);
    assert_eq!(result.settlement.status, CoverageStatus::Complete);
    assert_eq!(result.artifacts.status, CoverageStatus::Complete);
    assert!(!result.artifacts.required_persistence.is_empty());
    assert!(
        result
            .artifacts
            .required_persistence
            .iter()
            .all(|receipt| { receipt.status == PersistenceReceiptStatus::Committed })
    );
    assert!(
        result.artifacts.capture_error.is_none() && result.artifacts.coverage_reasons.is_empty()
    );
    assert_eq!(result.shutdown.outcome, StudioShutdownOutcome::Clean);
    assert_eq!(
        result.shutdown.persistence,
        StudioPendingPersistence::Drained
    );
    assert!(
        result
            .shutdown
            .resources
            .iter()
            .all(|report| report.release != ReleaseState::Retained)
    );
    assert!(
        result
            .shutdown
            .resources
            .iter()
            .any(
                |report| report.resource.domain == ShutdownResourceDomain::RunExport
                    && report.is_released()
            ),
        "no exporter writer/read-window release receipt"
    );

    let manifest_bytes = fs::read(out.join("run.json"))?;
    let manifest: RunManifestV4 = serde_json::from_slice(&manifest_bytes)?;
    assert_eq!(
        (
            manifest.schema_version,
            manifest.export_schema.events,
            manifest.export_schema.result
        ),
        (4, 4, 5)
    );
    assert_eq!(manifest.run_id, result.run_id);
    let raw = fs::read(out.join("events.jsonl"))?;
    assert_eq!(
        result.trace.events_sha256.as_deref(),
        Some(sha256_hex(&raw).as_str())
    );
    assert!(result.trace.sealed && raw.ends_with(b"\n"));
    let root = result.root_thread_id.as_deref().context("root thread ID")?;
    let mut registered = BTreeMap::new();
    let mut sealed = BTreeMap::new();
    let mut calls = BTreeMap::new();
    let mut calls_by_thread = BTreeMap::new();
    let mut inference_ids = BTreeSet::new();
    let mut last = 0;
    let mut run_sealed = false;
    for line in std::str::from_utf8(&raw)?.lines() {
        let event: EventV4 =
            serde_json::from_str(line).with_context(|| format!("export event {}", last + 1))?;
        assert!(!run_sealed, "events after runSealed");
        assert_eq!(event.schema_version, 4);
        assert_eq!(event.run_id, result.run_id);
        last += 1;
        assert_eq!(event.event_seq, last);
        if last == 1 {
            assert!(matches!(&event.body, EventBodyV4::RunStarted { .. }));
        }
        match event.body {
            EventBodyV4::RunStarted {
                manifest_sha256, ..
            } => {
                assert_eq!(last, 1);
                assert_eq!(manifest_sha256, sha256_hex(&manifest_bytes));
            }
            EventBodyV4::AgentRegistered {
                thread_id,
                parent_thread_id,
                spawn_tool_call_id,
                ..
            } => {
                if thread_id == root {
                    assert!(parent_thread_id.is_none() && spawn_tool_call_id.is_none());
                } else {
                    assert_eq!(parent_thread_id.as_deref(), Some(root));
                    assert!(
                        spawn_tool_call_id.is_some(),
                        "child has no native spawn identity"
                    );
                }
                assert!(registered.insert(thread_id, parent_thread_id).is_none());
            }
            EventBodyV4::InferenceFinished {
                status, billing, ..
            } => {
                let thread = event.thread_id.context("billing thread")?;
                assert!(registered.contains_key(&thread) && !sealed.contains_key(&thread));
                assert_eq!(status, "committed");
                assert!(
                    inference_ids.insert(billing.inference_id),
                    "duplicate inference receipt"
                );
                *calls.entry(billing.account_id).or_insert(0) += 1;
                *calls_by_thread.entry(thread).or_insert(0) += 1;
            }
            EventBodyV4::ThreadSealed {
                thread_id,
                through_effect_seq,
                history_cut,
                summary,
                aborted,
                error,
                ..
            } => {
                assert!(!aborted && error.is_none() && registered.contains_key(&thread_id));
                assert_eq!(summary.applied_sequence, through_effect_seq);
                assert_eq!(
                    Some(&summary.totals.inference_count),
                    calls_by_thread.get(&thread_id)
                );
                assert!(
                    sealed
                        .insert(thread_id, (through_effect_seq, history_cut))
                        .is_none()
                );
            }
            EventBodyV4::RunSealed {
                members,
                reconciled,
                trace_complete,
                usage_complete,
                cost_complete,
                ..
            } => {
                assert!(reconciled && trace_complete && usage_complete && cost_complete);
                assert_eq!(members.len(), registered.len());
                assert_eq!(members.len(), sealed.len());
                let mut unique_members = BTreeSet::new();
                for member in members {
                    assert!(member.sealed && !member.aborted);
                    let (sequence, cut) = sealed
                        .get(&member.thread_id)
                        .context("threadSealed for final member")?;
                    assert_eq!(member.through_effect_seq, *sequence);
                    assert_eq!(member.history_cut, *cut);
                    assert!(
                        unique_members.insert(member.thread_id),
                        "duplicate final cut"
                    );
                }
                run_sealed = true;
            }
            _ => {
                if let Some(thread) = event.thread_id {
                    assert!(registered.contains_key(&thread) && !sealed.contains_key(&thread));
                }
            }
        }
    }
    assert!(run_sealed, "no terminal runSealed");
    assert!(
        last >= minimum_events,
        "{last} actual events, expected at least {minimum_events}"
    );
    assert_eq!(result.trace.event_count, last);
    assert_eq!(result.trace.last_event_seq, Some(last));
    assert_eq!(&calls, expected);
    assert_eq!(registered.len(), expected.len());
    assert_eq!(inference_ids.len() as u64, receipts_expected);
    assert_eq!(result.settlement.members.len(), registered.len());
    let mut settled = BTreeSet::new();
    for member in &result.settlement.members {
        assert!(registered.contains_key(&member.thread_id));
        assert!(settled.insert(&member.thread_id));
        assert_eq!(member.status, MemberSettlementStatus::Settled);
        assert!(member.missing_obligations.is_empty());
    }
    let usage = result.usage.context("run usage")?;
    assert_eq!(usage.totals.inference_count, Some(receipts_expected));
    assert_eq!(usage.totals.total_tokens, Some(15 * receipts_expected));
    assert_eq!(usage.by_thread.len(), registered.len());
    assert_eq!(usage.costs.standard.unknown_calls, 0);
    assert_eq!(usage.costs.actual.zero_calls, receipts_expected);
    eprintln!(
        "verified CLI archive: {} members, {receipts_expected} inference receipts, {last} events",
        registered.len()
    );
    Ok(registered.into_keys().collect())
}
