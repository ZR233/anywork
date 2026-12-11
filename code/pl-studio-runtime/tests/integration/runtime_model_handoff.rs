//! Native root route changes through the same CAS and submission used by the composer.
use crate::support;

use anyhow::{Context, Result, ensure};
use pl_model::model::ModelTransportProfile;
use pl_provider_fixture::ReplyStage;
use pl_studio_runtime::{
    CommandEffectPoint, SetThreadModelRouteRequest, StopThreadRequest, StudioPromptInput,
    SubmitPromptRequest, ThreadActivityTaskKind, ThreadActivityToolState, ThreadWorkspaceMode,
    TurnCancellationCause, TurnState, timeline::ConversationEvent,
};
use serde_json::{Value, json};
use support::{Environment, prompt_step, reached, text_reply, tool_reply};

const OLD_INPUT: &str = "Keep the source-only program pending until I stop the turn.";
const NEW_INPUT: &str = "Continue with the newly selected model.";
const PROGRAM_CALL: &str = "source-only-held-program";
const SUMMARY: &str =
    "Portable handoff: the source program was cancelled; continue the user's work.";

fn verify_source_program_receipt(input: &[Value], task_id: &str) -> Result<()> {
    let call = input
        .iter()
        .position(|item| {
            item["type"] == "function_call"
                && item["name"] == "run_code"
                && item["call_id"] == PROGRAM_CALL
        })
        .context("original source Program call missing")?;
    let mut receipts = input[call + 1..]
        .iter()
        .filter(|item| item["type"] == "function_call_output" && item["call_id"] == PROGRAM_CALL);
    let output = receipts
        .next()
        .context("source Program acknowledgement missing")?;
    let text = pl_provider_fixture::responses_output_text(&output["output"])
        .context("source Program acknowledgement text")?;
    let receipt = serde_json::from_str::<Value>(&text)?;
    ensure!(
        receipt["id"] == task_id && receipt["status"] == "running" && receipts.next().is_none(),
        "unexpected source Program acknowledgement: {receipt}"
    );
    Ok(())
}

fn verify_program_cancellation(input: &[Value], task_id: &str) -> Result<()> {
    let mut terminals = input.iter().filter_map(|item| {
        let header = item["content"].as_array()?.first()?;
        if item["role"] != "user" || header["type"] != "input_text" {
            return None;
        }
        let event = serde_json::from_str::<Value>(header["text"].as_str()?).ok()?;
        (event["event"] == "task_completed" && event["id"] == task_id).then_some(event)
    });
    let terminal = terminals
        .next()
        .with_context(|| format!("Program terminal event for {task_id} missing"))?;
    ensure!(terminals.next().is_none(), "source Program settled twice");
    ensure!(
        terminal["kind"] == "program"
            && matches!(terminal["status"].as_str(), Some("failed" | "cancelled")),
        "unexpected source Program terminal event: {terminal}"
    );
    Ok(())
}

#[tokio::test]
async fn active_root_route_save_then_stop_and_submit_hands_off_the_cancelled_program() -> Result<()>
{
    let summary_stage = ReplyStage::new();
    let env = Environment::with_transport(
        vec![
            prompt_step(
                OLD_INPUT,
                0,
                tool_reply(
                    "run_code",
                    PROGRAM_CALL,
                    json!({"input": format!("--! wake_ms=-1\n{}", "sleep(300000)")}),
                ),
            ),
            prompt_step(
                "请根据以上完整上下文生成压缩摘要。",
                1,
                summary_stage.gated(
                    vec![json!({"type":"response.created","response":{
                        "id":"source-summary","model":support::MODEL
                    }})],
                    pl_provider_fixture::responses_text(SUMMARY, "source-summary", support::MODEL)
                        .into_iter()
                        .skip(1)
                        .collect(),
                ),
            ),
        ],
        vec![prompt_step(
            NEW_INPUT,
            0,
            text_reply(
                "Target accepted the new input and portable summary.",
                "target-turn",
            ),
        )],
        ModelTransportProfile::responses_http(),
    )
    .await?;
    let result = tokio::time::timeout(support::integration_test_deadline()?, async {
        let started = env.start(ThreadWorkspaceMode::Local, OLD_INPUT).await?;
        let id = &started.thread.id;
        let feed = env.runtime.open_conversation_feed(id, 64).await?;
        let source_input = format!("input-{OLD_INPUT}");
        let (held, task_id) = loop {
            let meta = feed.session_meta_snapshot();
            if let Some(turn) = meta.active_turn.as_ref()
                && turn.input_id.as_deref() == Some(&source_input)
                && let Some(activity) = meta.activity.as_ref()
                && let Some(task_id) = activity.tools.active.iter().find_map(|tool| {
                    (tool.kind == ThreadActivityTaskKind::Program
                        && tool.state == ThreadActivityToolState::Running
                        && tool.origin_turn_id.as_deref() == Some(turn.id.as_str()))
                    .then(|| tool.task_id.clone())
                    .flatten()
                })
            {
                break (meta, task_id);
            }
            ensure!(
                feed.next_event().await.is_some(),
                "ConversationFeed closed before the source Program started"
            );
        };
        let source_turn = held.active_turn.as_ref().context("source Turn is active")?;
        let revision = held.model_route.as_ref().context("source route")?.revision;
        let saved = env
            .runtime
            .save_thread_model_route(
                id,
                SetThreadModelRouteRequest {
                    operation_id: "save-target-during-source-program".into(),
                    expected_model_route_revision: revision,
                    account_id: "child-fixture".into(),
                    model_id: support::MODEL.into(),
                    effort: None,
                    service_tier: None,
                },
            )
            .await?;
        ensure!(
            env.child_provider.recorded().is_empty(),
            "saving a route sent a target request"
        );
        let route_key = format!("thread-route:{id}");
        let saved_revision = saved
            .receipt
            .targets
            .iter()
            .find(|target| target.resource_key == route_key)
            .context("route save receipt has no Thread route target")?
            .revision;
        ensure!(saved_revision > revision);
        ensure!(saved.receipt.effect == CommandEffectPoint::NextTurn);
        ensure!(saved.runtime.thread_id == *id);

        // Match the composer's authority: the save receipt acknowledges the command,
        // and the same session feed publishes the committed selector independently.
        let selected = loop {
            match feed.next_event().await {
                Some(ConversationEvent::SessionMeta(meta)) => {
                    if let Some(route) = meta.model_route
                        && route.revision >= saved_revision
                    {
                        break route;
                    }
                }
                Some(_) => {}
                None => anyhow::bail!("ConversationFeed closed before the saved route appeared"),
            }
        };
        feed.close().await;
        ensure!(selected.revision == saved_revision && selected.account_id == "child-fixture");

        // Composer input is delivered into an active Turn. Stop the observed execution
        // explicitly so the next input starts a new Turn and carries the terminal notification.
        let execution = held
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.execution.as_ref())
            .context("original execution")?;
        let stopped = env
            .runtime
            .sessions()
            .stop_thread(
                id.clone(),
                StopThreadRequest {
                    operation_id: "stop-source-program-for-handoff".into(),
                    expected_execution_id: execution.id().to_owned(),
                },
            )
            .await?;
        ensure!(stopped.stopped, "source execution did not accept the stop");
        let old = support::completed_prompt(&env.runtime, id, OLD_INPUT).await?;
        ensure!(
            old.id == source_turn.id
                && matches!(&old.state, TurnState::Cancelled(state)
                    if *state.cause() == TurnCancellationCause::UserRequested),
            "explicit stop did not cancel the original Turn as user-requested: {:?}",
            old.state
        );

        let accepted = env
            .runtime
            .sessions()
            .submit_prompt_command(
                id.clone(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        input_id: format!("input-{NEW_INPUT}"),
                        text: NEW_INPUT.into(),
                        attachments: Vec::new(),
                    },
                    expected_model_route_revision: selected.revision,
                },
            )
            .await
            .context("new input rejected after source cancellation")?;
        ensure!(accepted.thread_id == *id && accepted.input_id == format!("input-{NEW_INPUT}"));
        tokio::select! {
            result = reached(&summary_stage) => result?,
            terminal = support::completed_prompt(&env.runtime, id, NEW_INPUT) => {
                anyhow::bail!("new Turn ended before source summarization: {:?}", terminal?.state);
            }
        }
        ensure!(
            env.child_provider.recorded().is_empty(),
            "target ran before the source summary finished"
        );
        let source = env.root_provider.recorded();
        ensure!(source.len() == 2 && source.iter().all(|request| request.accepted));
        let summary_input = &source[1].body;
        ensure!(summary_input["input"].to_string().contains(OLD_INPUT));
        verify_source_program_receipt(
            summary_input["input"]
                .as_array()
                .context("source Responses input")?,
            &task_id,
        )?;
        ensure!(
            !summary_input["input"].to_string().contains(NEW_INPUT),
            "new input leaked into old-context summary"
        );
        summary_stage.release();

        let target = support::completed_prompt(&env.runtime, id, NEW_INPUT).await?;
        ensure!(
            target.id != source_turn.id && matches!(target.state, TurnState::Completed(_)),
            "new Turn failed: {:?}",
            target.state
        );
        let target_requests = env.child_provider.recorded();
        ensure!(target_requests.len() == 1 && target_requests[0].accepted);
        let target_input = &target_requests[0].body["input"];
        ensure!(
            target_input.to_string().contains(SUMMARY),
            "target lost the portable summary"
        );
        ensure!(
            target_input.to_string().contains(NEW_INPUT),
            "target lost the new user input"
        );
        let target_items = target_input.as_array().context("target Responses input")?;
        // The summary reads committed source history. The queued task notification arrives
        // through the target's regular Inbox consumption after that summary.
        verify_program_cancellation(target_items, &task_id)?;
        ensure!(
            !target_input.to_string().contains(OLD_INPUT),
            "target replayed old user history instead of its summary"
        );
        ensure!(
            target_items.iter().all(|item| {
                !matches!(
                    item["type"].as_str(),
                    Some("function_call" | "function_call_output")
                )
            }),
            "target replayed old tool calls/results"
        );
        ensure!(
            env.root_provider.recorded().len() == 2,
            "new input was sent back to A"
        );
        Ok(())
    })
    .await
    .context("active model handoff integration watchdog")
    .and_then(std::convert::identity);
    summary_stage.release();
    env.finish(result).await
}
