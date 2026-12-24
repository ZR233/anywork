//! Exercise the same stop and empty Continue commands as the composer.
use super::*;
use pl_studio_runtime::{ContinueThreadRequest, StopThreadRequest};

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn resume_after_reasoning() -> Result<()> {
    run(Case::Thinking).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn resume_after_text() -> Result<()> {
    run(Case::Text).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn resume_before_tool() -> Result<()> {
    run(Case::BeforeTool).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn resume_during_tool() -> Result<()> {
    run(Case::DuringTool).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn resume_after_tool() -> Result<()> {
    run(Case::AfterTool).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn resume_after_restart() -> Result<()> {
    run(Case::Restart).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn resume_twice() -> Result<()> {
    run(Case::Twice).await
}

#[tokio::test]
#[ignore = "paid GPT-6 Luna probe"]
async fn replace_task_after_stop() -> Result<()> {
    run(Case::Replace).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Thinking,
    Text,
    BeforeTool,
    DuringTool,
    AfterTool,
    Restart,
    Twice,
    Replace,
}

async fn run(case: Case) -> Result<()> {
    let mut live = Live::start().await?;
    let result = scenario(&mut live, case).await;
    live.finish(result).await
}

async fn scenario(live: &mut Live, case: Case) -> Result<()> {
    let (id, mut feed) = bootstrap(live).await?;
    let task = match case {
        Case::Thinking => THINK_PROMPT,
        Case::BeforeTool | Case::DuringTool | Case::AfterTool => TOOL_PROMPT,
        _ => STREAM_PROMPT,
    };
    let prompt = format!("{task} End the answer with a separate line containing {MARKER}.");
    submit(&live.runtime, &id, FIRST_INPUT, &prompt).await?;
    let first = stop_at(&live.runtime, &id, &feed, case).await?;
    let stopped = wait_idle(&feed, FIRST_INPUT).await?;
    ensure!(
        matches!(stopped.state, TurnState::Cancelled(_)),
        "original turn was not stopped"
    );
    if case == Case::Restart {
        feed.close().await;
        live.runtime.shutdown_runtime().await?;
        let config = isolated_config(&live.route).await?;
        live.runtime = Live::initialize(&live.temp, config, &live.budget).await?;
        feed = live.runtime.open_conversation_feed(&id, 64).await?;
    }
    let runtime = &live.runtime;
    let terminal = if case == Case::Replace {
        submit(
            runtime,
            &id,
            SECOND_INPUT,
            "Discard the previous task. Reply only with NEW-TASK-OK.",
        )
        .await?;
        wait_idle(&feed, SECOND_INPUT).await?
    } else {
        if case == Case::Twice {
            let intermediate = resume(runtime, &id, "first-resume").await?;
            stop_when_running(runtime, &id, &feed, &intermediate).await?;
            ensure!(
                matches!(
                    wait_terminal(&feed, &intermediate).await?.state,
                    TurnState::Cancelled(_)
                ),
                "second stop failed"
            );
        }
        let resumed = resume(runtime, &id, "continue-original").await?;
        wait_terminal(&feed, &resumed).await?
    };
    ensure!(
        matches!(terminal.state, TurnState::Completed(_)),
        "final turn did not complete"
    );
    feed.close().await;
    runtime.synchronize_thread_observation(&id).await?;
    let facts = read_history(runtime, &id).await?;
    check_result(&facts, case, &first)?;
    println!(
        "scenario={case:?} original={} successor={} tools={} cancelled_tools={}",
        short(&stopped.id),
        short(&terminal.id),
        facts.tool_started.len(),
        facts.tool_cancelled.len()
    );
    Ok(())
}

async fn stop_at(
    runtime: &StudioRuntime,
    id: &str,
    feed: &ConversationFeed,
    case: Case,
) -> Result<String> {
    let phase = match case {
        Case::Thinking => ThreadActivityKind::Thinking,
        Case::BeforeTool | Case::DuringTool | Case::AfterTool | Case::Twice => {
            ThreadActivityKind::WaitingApi
        }
        _ => ThreadActivityKind::Responding,
    };
    let first = wait_for_attempt(feed, phase, None).await?;
    if matches!(case, Case::DuringTool | Case::AfterTool) {
        ensure!(
            wait_for_running_tool(feed, FIRST_INPUT, OBSERVE_WINDOW).await? == "run_code",
            "wrong tool"
        );
        if case == Case::AfterTool {
            wait_for_attempt(feed, ThreadActivityKind::WaitingApi, Some(&first)).await?;
        }
    }
    stop(runtime, id, feed, "stop-original").await?;
    Ok(first)
}

async fn stop_when_running(
    runtime: &StudioRuntime,
    id: &str,
    feed: &ConversationFeed,
    turn: &str,
) -> Result<()> {
    tokio::time::timeout(OBSERVE_WINDOW, async {
        loop {
            if feed
                .session_meta_snapshot()
                .activity
                .is_some_and(|a| a.turn_id.as_deref() == Some(turn) && a.attempt_id.is_some())
            {
                return stop(runtime, id, feed, "stop-again").await;
            }
            next_event_or_bail(feed).await?;
        }
    })
    .await
    .context("second execution never started")?
}

fn check_result(facts: &HistoryFacts, case: Case, first: &str) -> Result<()> {
    let inputs = if case == Case::Replace { 3 } else { 2 };
    ensure!(
        facts.accepted.len() == inputs && facts.consumed.len() == inputs,
        "unexpected user input count"
    );
    let answer = &facts.final_texts.last().context("missing answer")?.1;
    if case == Case::Replace {
        ensure!(
            answer.trim() == "NEW-TASK-OK",
            "previous task not superseded"
        );
        return Ok(());
    }
    check_final_answer(facts, facts.consumed[1].seq)?;
    match case {
        Case::Thinking => ensure!(answer.len() > 100, "missing explanation"),
        Case::Text | Case::Restart | Case::Twice => {
            if case != Case::Twice {
                ensure!(
                    facts.interrupted_texts == [first],
                    "missing interrupted text"
                );
            }
            ensure!(
                answer.lines().any(|line| line.trim() == "80"),
                "list unfinished"
            );
        }
        Case::BeforeTool | Case::AfterTool => {
            let ([(_, call, turn)], [(_, completed)]) = (
                facts.tool_started.as_slice(),
                facts.tool_completed.as_slice(),
            ) else {
                bail!("expected one successful invocation");
            };
            ensure!(
                call == completed
                    && (turn == &facts.consumed[1].turn_id) == (case == Case::AfterTool),
                "tool invocation crossed the stop boundary"
            );
        }
        Case::DuringTool => {
            let original = &facts.consumed[1].turn_id;
            ensure!(
                facts.tool_cancelled.len() == 1
                    && facts.tool_started.iter().any(|(_, call, turn)| {
                        turn == original && call == &facts.tool_cancelled[0]
                    }),
                "original tool not cancelled"
            );
        }
        Case::Replace => unreachable!(),
    }
    Ok(())
}

async fn stop(runtime: &StudioRuntime, id: &str, feed: &ConversationFeed, op: &str) -> Result<()> {
    let execution = feed
        .session_meta_snapshot()
        .activity
        .and_then(|a| a.execution_id)
        .context("execution to stop")?;
    let response = runtime
        .sessions()
        .stop_thread(
            id.into(),
            StopThreadRequest {
                operation_id: op.into(),
                expected_execution_id: execution,
            },
        )
        .await?;
    ensure!(response.stopped, "stop rejected");
    Ok(())
}

async fn resume(runtime: &StudioRuntime, id: &str, op: &str) -> Result<String> {
    let snapshot = runtime.thread_snapshot(id).await?;
    let request = ContinueThreadRequest {
        operation_id: op.into(),
        expected_continuation_token: snapshot
            .runtime
            .context("thread runtime")?
            .continuation
            .context("continuation")?
            .id()
            .into(),
        expected_model_route_revision: snapshot.model_route.context("model route")?.revision,
    };
    let receipt = runtime
        .sessions()
        .continue_thread(id.into(), request)
        .await?;
    runtime
        .sessions()
        .read_continuation_operation(id.into(), receipt.input_id, receipt.continuation_id)
        .await?
        .turn_id
        .context("new turn identity")
}

async fn wait_terminal(feed: &ConversationFeed, id: &str) -> Result<Turn> {
    tokio::time::timeout(IDLE_TIMEOUT, async {
        loop {
            if let Some(turn) = feed.session_meta_snapshot().last_turn
                && turn.id == id
                && turn.state.is_terminal()
            {
                return Ok(turn);
            }
            next_event_or_bail(feed).await?;
        }
    })
    .await
    .context("resumed turn timed out")?
}
