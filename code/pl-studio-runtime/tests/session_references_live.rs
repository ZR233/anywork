#![cfg(feature = "live-tests")]

//! Explicit, paid end-to-end probe for Native session references.
//!
//! The test uses the project's DeepSeek provider template and the process-only
//! `DEEPSEEK_API_KEY`; all Studio state and conversation content are synthetic.
//! It never reads user config or credentials, or prints prompts, model output, or keys.
//! Run only with:
//! `ANYWORK_LIVE_REFERENCES=1`
//! `DEEPSEEK_API_KEY=<DeepSeek API key>`
//! `cargo test --locked -p pl-studio-runtime --features live-tests --test session_references_live -- --ignored --exact deepseek_flash_reads_only_explicit_reference --nocapture`

#[expect(
    dead_code,
    reason = "reuse the project's integration watchdog and public test helpers"
)]
mod support;

use std::num::NonZeroU32;

use anyhow::{Context, Result, ensure};
use pl_studio_runtime::{
    CreateThreadRequest, NewThreadModelRoute, SessionReference, StudioConfig,
    StudioConfigurationSource, StudioHostKind, StudioPromptInput, StudioRuntime,
    StudioRuntimeOptions, ThreadWorkspaceMode,
    history::{
        HISTORY_PROTOCOL_VERSION, HistoryDemand, HistoryEventKind, HistoryEventsQuery,
        decode_event_envelope,
    },
    mode::ThreadModeId,
};
use serde_json::Value;

const MODEL_ID: &str = "deepseek-flash";
const INPUT_ID: &str = "session-reference-live-probe";
const ACCOUNT_ID: &str = "deepseek-session-reference-live";

#[tokio::test]
#[ignore = "paid DeepSeek Flash end-to-end probe; requires explicit account and opt-in"]
async fn deepseek_flash_reads_only_explicit_reference() -> Result<()> {
    ensure!(
        std::env::var("ANYWORK_LIVE_REFERENCES").as_deref() == Ok("1"),
        "set ANYWORK_LIVE_REFERENCES=1 to authorize paid requests"
    );
    ensure!(
        std::env::var_os("DEEPSEEK_API_KEY").is_some_and(|key| !key.is_empty()),
        "set DEEPSEEK_API_KEY for the explicit paid probe"
    );
    let config = isolated_config()?;
    let temp = tempfile::tempdir()?;
    let project_a_path = temp.path().join("project-a");
    let project_c_path = temp.path().join("project-c");
    let project_b_path = temp.path().join("project-b");
    std::fs::create_dir_all(&project_a_path)?;
    std::fs::create_dir_all(&project_c_path)?;
    std::fs::create_dir_all(&project_b_path)?;

    let shared_title = "发布评审".to_owned();
    let deadline = support::integration_test_deadline()?;
    let runtime = Box::pin(StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(temp.path().join("home")),
        host: StudioHostKind::Test,
        configuration: StudioConfigurationSource::Transient(Box::new(config)),
        skill_search: pl_studio_runtime::SkillSearchOptions {
            include_default_user_dir: false,
            additional_dirs: Vec::new(),
        },
        disable_subagents: true,
        run_budget: Some(pl_studio_runtime::RunBudget::new(NonZeroU32::new(18), None)),
        ..StudioRuntimeOptions::desktop()
    }))
    .await
    .context("initialize isolated Studio runtime")?;

    let result = tokio::time::timeout(
        deadline,
        exercise(
            &runtime,
            &project_a_path,
            &project_c_path,
            &project_b_path,
            &shared_title,
        ),
    )
    .await
    .context("live session-reference probe watchdog elapsed")
    .and_then(std::convert::identity);
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    ensure!(shutdown.is_ok(), "isolated Studio shutdown failed");
    Ok(())
}

fn isolated_config() -> Result<StudioConfig> {
    // Use the official in-process provider template. The token remains in the
    // process environment and is never copied into config, test output, or files.
    let mut account = pl_model::config::AccountConfig::deepseek_template();
    account.bearer_token_env = Some("DEEPSEEK_API_KEY".to_owned());
    let account_id = pl_studio_runtime::AccountId::new(ACCOUNT_ID)
        .ok()
        .context("construct the isolated DeepSeek account identity")?;
    let mut config = StudioConfig::default_config()?;
    config.models.accounts.clear();
    config.models.accounts.insert(account_id.clone(), account);
    config.mode_model_routes.insert(
        ThreadModeId::auto(),
        pl_model::config::ModelRouteConfig {
            account_id,
            model_id: MODEL_ID.to_owned(),
            effort: None,
        },
    );
    config.runtime.tool_capabilities = pl_tool::workspace::ToolCapabilityConfig {
        exec: false,
        workspace_files: false,
        skills: false,
        mcp: false,
        lsp: false,
        ask_user: false,
        git: false,
    };
    config.web_search.mode = pl_studio_runtime::WebSearchMode::Disabled;
    config.deepseek_web_search.enabled = false;
    config.deepseek_web_search.fetch_enabled = false;
    Ok(config)
}

async fn exercise(
    runtime: &StudioRuntime,
    project_a_path: &std::path::Path,
    project_c_path: &std::path::Path,
    project_b_path: &std::path::Path,
    title: &str,
) -> Result<()> {
    let project_a = runtime
        .open_project(project_a_path)
        .await
        .context("open A project")?
        .id;
    let project_c = runtime
        .open_project(project_c_path)
        .await
        .context("open C project")?
        .id;
    let project_b = runtime
        .open_project(project_b_path)
        .await
        .context("open B project")?
        .id;
    let route = NewThreadModelRoute {
        account_id: ACCOUNT_ID.to_owned(),
        model_id: MODEL_ID.to_owned(),
        effort: None,
    };
    let fact_a = format!("amber-orbit-{}", uuid::Uuid::now_v7().simple());
    let fact_c = format!("violet-harbor-{}", uuid::Uuid::now_v7().simple());
    ensure!(fact_a != fact_c, "source facts must be independent");
    let input_a = format!("source-a-{}", uuid::Uuid::now_v7().simple());
    let input_c = format!("source-c-{}", uuid::Uuid::now_v7().simple());
    let a = seed_source(
        runtime,
        &project_a,
        title,
        &input_a,
        &format!("这是一条合成的发布评审记录。确认的发布代号为 {fact_a} 。请只回复「已记录」。"),
        &route,
    )
    .await
    .context("seed original source A")?;
    let c = seed_source(
        runtime,
        &project_c,
        title,
        &input_c,
        &format!("这是一条合成的发布评审记录。确认的发布代号为 {fact_c} 。请只回复「已记录」。"),
        &route,
    )
    .await
    .context("seed unreferenced same-title source C")?;
    ensure!(a.0 != c.0, "source roots must be distinct");
    ensure!(a.1 == c.1, "negative source must have the same title");

    let reference = SessionReference {
        thread_id: a.0.clone(),
        title: a.1.clone(),
        workspace_id: project_a,
    };
    let b = create_root(
        runtime,
        project_b,
        "Synthetic question",
        INPUT_ID,
        "在我引用的会话里，用户最后确认的发布代号是什么？请用会话引用工具检索「发布代号」并核对用户原文。最终只输出完整代号，不加标点、引号或 Markdown。不要猜测或查看其他会话。",
        vec![reference],
        &route,
    )
    .await.context("admit B with only source A selected")?;
    let tool = verify_completed_turn(runtime, &b.0, INPUT_ID, &a.0, &fact_a, &fact_c)
        .await
        .context("verify B's host-tool evidence and final answer")?;
    println!(
        "DeepSeek Flash Native reference probe passed; host-verified successful tool: {tool}; exact A result and answer verified; same-title C absent."
    );
    Ok(())
}

async fn seed_source(
    runtime: &StudioRuntime,
    project: &str,
    title: &str,
    input_id: &str,
    text: &str,
    route: &NewThreadModelRoute,
) -> Result<(String, String)> {
    let created = create_root(
        runtime,
        project.to_owned(),
        title,
        input_id,
        text,
        Vec::new(),
        route,
    )
    .await?;
    let turn = support::terminal(runtime, &created.0, Some(input_id)).await?;
    ensure!(
        matches!(turn.state, pl_studio_runtime::TurnState::Completed(_)),
        "source conversation did not complete"
    );
    Ok(created)
}

async fn create_root(
    runtime: &StudioRuntime,
    project_id: String,
    title: impl Into<String>,
    input_id: &str,
    text: &str,
    session_references: Vec<SessionReference>,
    route: &NewThreadModelRoute,
) -> Result<(String, String)> {
    // Match the deterministic fixture's boundary: keep the heavy Native
    // preparation future out of the paid probe and its watchdog's poll frames.
    let created = Box::pin(runtime.create_thread_command(
        project_id,
        CreateThreadRequest {
            title: Some(title.into()),
            input: StudioPromptInput {
                input_id: input_id.to_owned(),
                text: text.to_owned(),
                attachments: Vec::new(),
                session_references,
            },
            mode: ThreadModeId::auto().to_string(),
            route: route.clone(),
            service_tier: None,
            delegation_mode: None,
            delegation_preference: None,
            workspace_mode: ThreadWorkspaceMode::Local,
        },
        None,
    ))
    .await
    .map_err(|_| anyhow::anyhow!("create isolated Native root failed"))?;
    Ok((created.thread.id, created.thread.title))
}

async fn verify_completed_turn(
    runtime: &StudioRuntime,
    thread_id: &str,
    input_id: &str,
    selected_thread: &str,
    fact_a: &str,
    fact_c: &str,
) -> Result<&'static str> {
    let turn_id = {
        let turn = support::terminal(runtime, thread_id, Some(input_id)).await?;
        ensure!(
            matches!(turn.state, pl_studio_runtime::TurnState::Completed(_)),
            "B did not complete successfully"
        );
        turn.id
    };
    println!("reference-probe: question completed");
    let reader = runtime
        .sessions()
        .open_history_reader(thread_id, HISTORY_PROTOCOL_VERSION)
        .await
        .context("open B history")?;
    let result = reader
        .events_page(
            HistoryEventsQuery::Turn { turn_id },
            None,
            None,
            HistoryDemand {
                max_rows: 128,
                max_bytes: 1024 * 1024,
            },
        )
        .await;
    reader.close().await;
    let page = result.context("read bounded B turn history")?;
    ensure!(
        page.next.is_none(),
        "B history exceeded the bounded evidence page"
    );
    println!("reference-probe: history rows={}", page.entries.len());
    let mut answer = String::new();
    let mut evidence = None;
    // History pages are newest-first. Assemble the final assistant text in
    // delivery order, and inspect the host's original nested ToolCompleted
    // facts, not the Program's source or what it chose to print.
    for event in page.entries.into_iter().rev() {
        match event.kind {
            HistoryEventKind::CompactionStarted | HistoryEventKind::CompactionCompleted => {
                anyhow::bail!("unexpected history compaction in the short live probe")
            }
            HistoryEventKind::ToolCompleted if event.original.is_some() => {
                let tool = match event.tool_name.as_deref() {
                    Some("list_session_references") => "list_session_references",
                    Some("search_referenced_messages") => "search_referenced_messages",
                    Some("read_referenced_messages") => "read_referenced_messages",
                    _ => continue,
                };
                println!("reference-probe: host completion={tool}");
                let call_id = event
                    .call_id
                    .as_deref()
                    .context("reference call has no host identity")?;
                let envelope =
                    decode_event_envelope(&event).context("decode B reference completion")?;
                ensure!(
                    envelope
                        .meta
                        .tool
                        .as_ref()
                        .is_some_and(|meta| meta.call_id == call_id && meta.name == tool),
                    "reference completion identity differs from its host envelope"
                );
                if !matches!(
                    envelope.meta.state,
                    pl_studio_runtime::HistoryEntityState::KnownTerminal {
                        outcome: pl_studio_runtime::ChatTerminalOutcome::Completed
                    }
                ) {
                    continue;
                }
                let result = read_tool_data(runtime, thread_id, &envelope.fields).await?;
                let matched =
                    verified_reference_data(tool, &result, selected_thread, fact_a, fact_c)?;
                println!("reference-probe: tool={tool} selected_user_fact={matched}");
                if matched {
                    evidence = Some(tool);
                }
            }
            HistoryEventKind::TextCompleted if event.original.is_some() => {
                let envelope = decode_event_envelope(&event).context("decode final answer")?;
                if envelope.meta.text_channel == Some(pl_studio_runtime::ThreadTextChannel::Final)
                    && let Some(material) = envelope.fields.get("text")
                {
                    let bytes = support::public_event_material(runtime, thread_id, material)
                        .await?
                        .context("read final answer material")?;
                    answer.push_str(&String::from_utf8(bytes).context("decode final answer text")?);
                }
            }
            _ => {}
        }
    }
    println!(
        "reference-probe: final_present={} contains_selected={} exact_match={} contains_unselected={}",
        !answer.is_empty(),
        answer.contains(fact_a),
        answer.trim() == fact_a,
        answer.contains(fact_c)
    );
    let tool = evidence.context(
        "no successful host reference result contained the selected source's original user text",
    )?;
    ensure!(
        !answer.contains(fact_c),
        "B answer contained unreferenced C"
    );
    ensure!(
        answer.trim() == fact_a,
        "B final answer did not equal the selected source token"
    );
    Ok(tool)
}

fn verified_reference_data(
    tool_name: &str,
    result: &Value,
    selected_thread: &str,
    fact_a: &str,
    fact_c: &str,
) -> Result<bool> {
    ensure!(
        !result.to_string().contains(fact_c),
        "a successful reference tool result contained unreferenced C"
    );
    let require_source = |reference: &Value| -> Result<()> {
        ensure!(
            reference["threadId"].as_str() == Some(selected_thread),
            "the host result identifies a source other than selected A"
        );
        Ok(())
    };
    let original_user_text = |entry: &Value, field: &str| {
        entry["role"] == "user"
            && entry[field]
                .as_str()
                .is_some_and(|text| text.contains(fact_a))
    };
    match tool_name {
        "list_session_references" => {
            for reference in result["references"]
                .as_array()
                .context("list omitted its references array")?
            {
                require_source(reference)?;
            }
            Ok(false)
        }
        "search_referenced_messages" => {
            let mut found = false;
            for hit in result["matches"]
                .as_array()
                .context("search omitted its matches array")?
            {
                require_source(&hit["reference"])?;
                found |= original_user_text(hit, "snippet");
            }
            Ok(found)
        }
        "read_referenced_messages" => {
            require_source(&result["reference"])?;
            Ok(result["messages"]
                .as_array()
                .context("read omitted its messages array")?
                .iter()
                .any(|message| original_user_text(message, "text")))
        }
        _ => anyhow::bail!("unknown reference evidence tool"),
    }
}

async fn read_tool_data(
    runtime: &StudioRuntime,
    thread_id: &str,
    fields: &serde_json::Map<String, Value>,
) -> Result<Value> {
    // History publishes ToolOutput::json's canonical typed value in one of
    // these two slots; only the producer can issue the deferred resource.
    if let Some(data) = fields.get("toolData") {
        return Ok(data.clone());
    }
    let reference = fields
        .get("toolDataRef")
        .context("successful reference completion omitted its typed output")?;
    let bytes = support::public_event_material(runtime, thread_id, reference)
        .await?
        .context("read the original tool-data resource")?;
    serde_json::from_slice(&bytes).context("decode the original tool-data resource")
}
