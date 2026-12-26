use anyhow::{Context, Result};
use pl_provider_fixture::{Protocol, Reply, ReplyStage, Step};
use pl_studio_session::prompt_input::REFERENCE_INPUT_GUIDANCE;
use serde_json::{Value, json};

use crate::{
    CreateThreadRequest, NewThreadModelRoute, SessionReference, StudioPromptInput,
    ThreadWorkspaceMode, runtime_test_support as support,
};

use super::TOOL_IDS;

fn request(input: &str, text: &str, references: Vec<SessionReference>) -> CreateThreadRequest {
    CreateThreadRequest {
        title: Some(input.into()),
        input: StudioPromptInput {
            input_id: format!("input-{input}"),
            text: text.into(),
            attachments: Vec::new(),
            session_references: references,
        },
        mode: crate::mode::ThreadModeId::auto().to_string(),
        route: NewThreadModelRoute {
            account_id: "root-fixture".into(),
            model_id: support::MODEL.into(),
            effort: None,
        },
        service_tier: None,
        delegation_mode: None,
        delegation_preference: None,
        workspace_mode: ThreadWorkspaceMode::Local,
    }
}

const SOURCE: &str = "source";
const ORIGINAL: &str = "中文批准编号甲";
const LATE: &str = "后来才写入的编号乙";
const TARGET: &str = "references-only";
const READ_CALL: &str = "read-at-cut";
const SEARCH_CALL: &str = "search-before-cut";
const FORGED_CALL: &str = "forged-cursor";
const API_CALL: &str = "discover-without-grant";
const STALE_CALL: &str = "read-with-old-turn-cursor";
const FRESH: &str = "fresh reference";

struct Source {
    id: String,
    workspace_id: String,
}

impl Source {
    fn reference(&self) -> SessionReference {
        SessionReference {
            thread_id: self.id.clone(),
            title: "client cannot choose title".into(),
            workspace_id: "client cannot choose project".into(),
        }
    }
}

#[tokio::test]
async fn native_reference_reads_cold_cross_project_history_at_the_accepted_cut() -> Result<()> {
    // Exceed History's inline text threshold as well as one read window.
    let long_answer = format!("seed answer {}", "长正文".repeat(4300));
    let mut env = Box::pin(support::Environment::new(
        vec![support::prompt_step(
            ORIGINAL,
            0,
            support::text_reply(&long_answer, "source-first"),
        )],
        vec![],
    ))
    .await
    .context("initialize isolated cross-project fixture")?;
    let result = exercise_reference_lifecycle(&mut env, &long_answer).await;
    env.finish(result).await
}

async fn exercise_reference_lifecycle(
    env: &mut support::Environment,
    long_answer: &str,
) -> Result<()> {
    let source = seed_cold_source(env)
        .await
        .context("seed the cross-project source and reopen Studio")?;
    let (destination, copied_text, first_request) = drive_reference_at_cut(env, &source).await?;

    let stale_cursor = verify_cut_results(env, &source, &destination, long_answer)
        .await
        .context("verify the model and History saw only the cold, bounded source")?;
    verify_copy_without_grant(env, &source, &destination, &copied_text, first_request)
        .await
        .context("verify equivalent first-input replay and copied text without authorization")?;
    let (fresh, accepted_cursor) =
        submit_fresh_reference(env, &source, &destination, &stale_cursor)
            .await
            .context("verify cross-Turn cursor rejection and immediate replay")?;
    evict_recent_input(env, &destination, &fresh.input.input_id)
        .await
        .context("age the reference out of the recent input ledger")?;
    Box::pin(env.restart())
        .await
        .context("restart before attempting cold input-ID reuse")?;
    verify_cold_replay(env, &destination, fresh, accepted_cursor)
        .await
        .context("verify cold replay rejects changed references and preserves the receipt")?;
    verify_source_invalidation(env, &destination, &source.id)
        .await
        .context("verify replacement and archive reject the old source")?;
    Ok(())
}

async fn drive_reference_at_cut(
    env: &mut support::Environment,
    source: &Source,
) -> Result<(String, String, CreateThreadRequest)> {
    let gate = ReplyStage::new();
    let copied_text = install_cut_script(env, &gate, &source.id)?;
    // This is a reference-only send with deliberately forged display metadata
    // and a duplicate selection of the same source.
    let first_request = request(TARGET, "", vec![source.reference(), source.reference()]);
    let destination = create_fixture_root(env, &env.project.id, first_request.clone())
        .await
        .context("admit the reference-only destination input")?;
    wait_for_cut_gate(env, &destination, &gate).await?;
    let late = append_after_cut_and_evict(env, &source.id).await;
    gate.release();
    late.context("append after the accepted cut and make the source cold again")?;
    Ok((destination, copied_text, first_request))
}

// These production commands own substantial nested futures. Keep them out of
// each fixture phase's inline poll frame, without spawning or changing admission.
async fn create_fixture_root(
    env: &support::Environment,
    project: &str,
    input: CreateThreadRequest,
) -> Result<String> {
    Ok(Box::pin(
        env.runtime
            .create_thread_command(project.to_owned(), input, None),
    )
    .await?
    .thread
    .id)
}

async fn submit_fixture_input(
    env: &support::Environment,
    destination: &str,
    input: crate::SubmitPromptRequest,
) -> Result<crate::StudioSubmitPromptResponse> {
    let sessions = env.runtime.sessions();
    Box::pin(sessions.submit_prompt_command(destination.to_owned(), input)).await
}

async fn seed_cold_source(env: &mut support::Environment) -> Result<Source> {
    let other = env._temp.path().join("other");
    std::fs::create_dir(&other)?;
    let workspace_id = env.runtime.open_project(&other).await?.id;
    let id = create_fixture_root(env, &workspace_id, request(SOURCE, ORIGINAL, Vec::new()))
        .await
        .context("create the selected source root")?;
    support::completed(env, &id, SOURCE)
        .await
        .context("persist the original source Turn")?;
    Box::pin(env.restart()).await?;
    Ok(Source { id, workspace_id })
}

fn install_cut_script(
    env: &mut support::Environment,
    gate: &ReplyStage,
    source: &str,
) -> Result<String> {
    let Reply::Sse(mut frames) = support::program_reply(
        "read_referenced_messages",
        READ_CALL,
        json!({"threadId": source}),
    ) else {
        anyhow::bail!("fixture program did not produce SSE");
    };
    let first_frame = frames.remove(0);
    let copied_text = format!("copy-only {source}");
    env.root_provider.extend_script(vec![
        support::prompt_step(
            REFERENCE_INPUT_GUIDANCE,
            1,
            gate.gated(vec![first_frame], frames),
        ),
        support::prompt_step(LATE, 2, support::text_reply("late answer", "source-late")),
        Step::tool_output(
            Protocol::ResponsesHttp,
            READ_CALL,
            "seed answer",
            3,
            support::program_reply(
                "search_referenced_messages",
                SEARCH_CALL,
                json!({"query": "批准编号"}),
            ),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            SEARCH_CALL,
            ORIGINAL,
            4,
            support::program_error_reply(
                "read_referenced_messages",
                FORGED_CALL,
                json!({"threadId": source, "cursor": "not-an-issued-cursor"}),
            ),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            FORGED_CALL,
            "invalid or expired",
            5,
            support::text_reply("used the original source", "target-first"),
        ),
        support::prompt_step(
            &copied_text,
            6,
            support::tool_reply("api", API_CALL, json!({"ids": TOOL_IDS})),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            API_CALL,
            "unavailableIds",
            7,
            support::text_reply("no authorized sources", "target-later"),
        ),
    ]);
    Ok(copied_text)
}

async fn wait_for_cut_gate(
    env: &support::Environment,
    destination: &str,
    gate: &ReplyStage,
) -> Result<()> {
    tokio::select! {
        biased;
        reached = support::reached(gate) => reached?,
        terminal = support::completed_prompt(&env.runtime, destination, TARGET) => {
            let terminal = terminal.context("observe terminal result before the provider gate")?;
            anyhow::bail!("reference-only Turn settled before the provider gate: {:?}", terminal.state);
        }
    }
    Ok(())
}

async fn append_after_cut_and_evict(env: &support::Environment, source: &str) -> Result<()> {
    Box::pin(support::submit(env, source, LATE))
        .await
        .context("settle the later source input")?;
    let session = env
        .runtime
        .session_reads()
        .session_of(source)
        .context("source owner")?;
    let thread = session.thread(source).context("source Thread")?;
    thread
        .flush()
        .await
        .context("flush the later source input")?;
    env.runtime
        .thread_observations
        .synchronize(Some(source))
        .await
        .context("persist the later source history before evicting execution")?;
    assert!(
        session.evict_idle(source).await?,
        "source should be cold before the destination can read it"
    );
    Ok(())
}

async fn verify_cut_results(
    env: &support::Environment,
    source: &Source,
    destination: &str,
    long_answer: &str,
) -> Result<String> {
    let turn = support::completed_prompt(&env.runtime, destination, TARGET).await?;
    assert!(
        matches!(turn.state, crate::TurnState::Completed(_)),
        "unexpected reference-only outcome: {:?}",
        turn.state
    );
    let stale_cursor = {
        let read = support::receipt(&env.root_provider, READ_CALL)?;
        assert_eq!(read["reference"]["title"], SOURCE);
        assert_eq!(
            read["reference"]["workspaceId"],
            source.workspace_id.as_str()
        );
        let prefix = read["messages"][0]["text"]
            .as_str()
            .context("first long body window")?;
        assert!(long_answer.starts_with(prefix) && prefix.starts_with("seed answer"));
        assert!(prefix.len() <= 16 * 1024 && prefix.len() < long_answer.len());
        assert_eq!(read["messages"][0]["messageComplete"], false);
        assert!(!read.to_string().contains(LATE));
        read["cursor"]
            .as_str()
            .context("a page before the seed answer")?
            .to_owned()
    };
    let search = support::receipt(&env.root_provider, SEARCH_CALL)?;
    assert_eq!(
        search["matches"]
            .as_array()
            .context("keyword matches")?
            .len(),
        1
    );
    assert_eq!(search["matches"][0]["snippet"], ORIGINAL);
    let saved_search = saved_search_result(&env.runtime, destination, &turn.id).await?;
    assert_eq!(
        saved_search, search,
        "the independently committed nested result must be the one returned to the model"
    );
    assert!(
        env.runtime
            .session_reads()
            .session_of(&source.id)
            .and_then(|session| session.thread(&source.id))
            .is_none(),
        "a cold history read materialized the source execution owner"
    );

    Ok(stale_cursor)
}

async fn verify_copy_without_grant(
    env: &support::Environment,
    source: &Source,
    destination: &str,
    copied_text: &str,
    first_request: CreateThreadRequest,
) -> Result<()> {
    let mut retry = first_request;
    retry.input.session_references = vec![SessionReference {
        title: "renamed locally".into(),
        ..source.reference()
    }];
    let repeated = create_fixture_root(env, &env.project.id, retry)
        .await
        .context("replay first input with equivalent selection")?;
    assert_eq!(repeated, destination);
    Box::pin(support::submit(env, destination, copied_text))
        .await
        .context("submit copied source ID as plain text")?;
    let discovery = support::receipt(&env.root_provider, API_CALL)?;
    for tool in TOOL_IDS {
        assert!(
            discovery["unavailableIds"]
                .as_array()
                .context("unavailable tools")?
                .iter()
                .any(|id| id == tool)
        );
    }
    Ok(())
}

async fn submit_fresh_reference(
    env: &mut support::Environment,
    source: &Source,
    destination: &str,
    stale_cursor: &str,
) -> Result<(crate::SubmitPromptRequest, u64)> {
    // Responses retains the body and reference guidance as separate input text
    // parts. The strict prompt matcher selects the first (the real user body).
    env.root_provider.extend_script(vec![
        support::prompt_step(
            FRESH,
            8,
            support::program_error_reply(
                "read_referenced_messages",
                STALE_CALL,
                json!({"threadId": source.id, "cursor": stale_cursor}),
            ),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            STALE_CALL,
            "invalid or expired",
            9,
            support::text_reply("old cursor rejected", "stale-cursor-denied"),
        ),
    ]);
    let revision = env
        .runtime
        .thread_snapshot(destination)
        .await?
        .model_route
        .context("Native route")?
        .revision;
    let fresh = crate::SubmitPromptRequest {
        input: StudioPromptInput {
            input_id: format!("input-{FRESH}"),
            text: FRESH.into(),
            attachments: Vec::new(),
            session_references: vec![source.reference()],
        },
        expected_model_route_revision: revision,
    };
    let accepted = submit_fixture_input(env, destination, fresh.clone())
        .await
        .context("submit a fresh reference with an old-Turn cursor")?;
    support::completed(env, destination, FRESH)
        .await
        .context("settle the fresh reference Turn")?;
    let repeated = submit_fixture_input(env, destination, fresh.clone())
        .await
        .context("replay the just-accepted reference input")?;
    assert_eq!(accepted.cursor, repeated.cursor);
    Ok((fresh, accepted.cursor))
}

async fn evict_recent_input(
    env: &support::Environment,
    destination: &str,
    input_id: &str,
) -> Result<()> {
    use any_agent::thread::input::{InputPurpose, ThreadInput};
    let owner = env
        .runtime
        .session_reads()
        .session_of(destination)
        .and_then(|session| session.thread(destination))
        .context("destination owner")?;
    owner.pause_execution().await?;
    for index in 0..65 {
        let plain = StudioPromptInput {
            input_id: format!("churn-{index}"),
            text: "ordinary input".into(),
            attachments: Vec::new(),
            session_references: Vec::new(),
        };
        let payload = pl_studio_session::prompt_input::PromptIdentity::freeze(
            &plain,
            crate::MessagePresentation::Visible,
        )
        .payload(&[])?;
        owner
            .submit_input(
                ThreadInput {
                    purpose: InputPurpose::Message,
                    id: plain.input_id.clone(),
                    payload,
                    context: Vec::new(),
                },
                None,
            )
            .await?;
        owner
            .discard_input(plain.input_id)
            .await
            .with_context(|| format!("discard ordinary input {index}"))?;
    }
    assert!(
        !owner
            .snapshot()
            .terminal_inputs
            .iter()
            .any(|entry| entry.id == input_id)
    );
    Ok(())
}

async fn verify_cold_replay(
    env: &support::Environment,
    destination: &str,
    fresh: crate::SubmitPromptRequest,
    accepted_cursor: u64,
) -> Result<()> {
    let mut removed = fresh.clone();
    removed.input.session_references.clear();
    let error = submit_fixture_input(env, destination, removed)
        .await
        .expect_err("a cold replay cannot remove the previously accepted reference");
    assert!(
        error.to_string().contains("input identity conflicts"),
        "{error:#}"
    );
    let mut added = fresh.clone();
    added.input.session_references.push(SessionReference {
        thread_id: destination.to_owned(),
        title: String::new(),
        workspace_id: String::new(),
    });
    let error = submit_fixture_input(env, destination, added)
        .await
        .expect_err("a cold replay cannot add a source");
    assert!(
        error.to_string().contains("input identity conflicts"),
        "{error:#}"
    );
    let cold_retry = submit_fixture_input(env, destination, fresh)
        .await
        .context("retry the original reference after restore")?;
    assert_eq!(cold_retry.cursor, accepted_cursor);
    Ok(())
}

async fn verify_source_invalidation(
    env: &support::Environment,
    destination: &str,
    source: &str,
) -> Result<()> {
    // The same cut verifier gates list, search and read. A still-eligible
    // directory row must not substitute a different History database.
    let owner = env
        .runtime
        .session_reads()
        .session_of(destination)
        .and_then(|session| session.thread(destination))
        .context("restored destination owner")?;
    let host = env
        .runtime
        .session_commands
        .thread_factory
        .reference_history()?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let source_ids = [source.to_owned()];
    {
        let mut cuts = host
            .freeze(destination, &owner.snapshot(), &source_ids, &cancel)
            .await?;
        let cut = cuts
            .first_mut()
            .context("accepted reference for the source")?;
        cut.database_id = "retired-database".to_owned();
        let error = host
            .verify_cuts(destination, &[cut], &cancel)
            .await
            .err()
            .context("a replaced database must not verify")?;
        assert!(error.to_string().contains("history changed"), "{error:#}");
    }
    Box::pin(
        env.runtime
            .archive_thread("archive-reference-source".into(), source.to_owned()),
    )
    .await
    .context("archive the source without opening it")?;
    let error = host
        .freeze(destination, &owner.snapshot(), &source_ids, &cancel)
        .await
        .expect_err("an archived source cannot be admitted");
    assert!(
        error
            .to_string()
            .contains("referenced session is unavailable"),
        "{error:#}"
    );
    Ok(())
}

async fn saved_search_result(
    runtime: &crate::StudioRuntime,
    thread: &str,
    turn: &str,
) -> Result<Value> {
    use crate::history::{
        HISTORY_PROTOCOL_VERSION, HistoryDemand, HistoryEventKind, HistoryEventsQuery,
        decode_event_envelope,
    };
    let reader = runtime
        .sessions()
        .open_history_reader(thread, HISTORY_PROTOCOL_VERSION)
        .await?;
    let page = reader
        .events_page(
            HistoryEventsQuery::Turn {
                turn_id: turn.to_owned(),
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
    let event = page?
        .entries
        .into_iter()
        .find(|event| {
            event.kind == HistoryEventKind::ToolCompleted
                && event.original.is_some()
                && event.tool_name.as_deref() == Some("search_referenced_messages")
        })
        .context("missing original nested search completion in History")?;
    let envelope = decode_event_envelope(&event)?;
    assert!(matches!(
        envelope.meta.state,
        crate::HistoryEntityState::KnownTerminal {
            outcome: crate::ChatTerminalOutcome::Completed,
        }
    ));
    envelope
        .fields
        .get("toolData")
        .cloned()
        .context("missing the short search result's typed data")
}
