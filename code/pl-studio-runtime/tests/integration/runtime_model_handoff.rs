//! A committed Native root route takes effect when the waiting Program returns in the same Turn.
use crate::support;

use anyhow::{Context, Result, ensure};
use pl_model::model::ModelTransportProfile;
use pl_provider_fixture::{Protocol, Step};
use pl_studio_runtime::{
    CommandEffectPoint, InteractionContent, InteractionResolution, InteractionStatus,
    SetThreadModelRouteRequest, ThreadActivityTaskKind, ThreadActivityToolState,
    ThreadWorkspaceMode, TurnState, UserInputAnswer, UserInputResolution,
    timeline::ConversationEvent,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use support::{Environment, prompt_step, text_reply, tool_reply};

const OLD_INPUT: &str = "Ask for the code and continue when the tool returns.";
const PROGRAM_CALL: &str = "source-held-program";
const ANSWER: &str = "released-after-route-commit";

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

fn verify_program_completion(input: &[Value], task_id: &str) -> Result<()> {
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
        terminal["kind"] == "program" && terminal["status"] == "succeeded",
        "unexpected source Program terminal event: {terminal}"
    );
    Ok(())
}

#[tokio::test]
async fn active_root_route_save_continues_the_same_turn_after_tool_completion() -> Result<()> {
    let env = Environment::with_transport(
        vec![prompt_step(
            OLD_INPUT,
            0,
            tool_reply(
                "run_code",
                PROGRAM_CALL,
                json!({"input": "--! wake_ms=-1\nreturn tools.request_user_input{questions={{id='q1',header='Probe',question='Code?'}}}"}),
            ),
        )],
        vec![Step::delivery(
            Protocol::ResponsesHttp,
            "task_completed",
            0,
            text_reply("Target accepted the tool output.", "target-response"),
        )],
        ModelTransportProfile::responses_http(),
    )
    .await?;
    let result = tokio::time::timeout(support::integration_test_deadline()?, async {
        let started = env.start(ThreadWorkspaceMode::Local, OLD_INPUT).await?;
        let id = &started.thread.id;
        let feed = env.runtime.open_conversation_feed(id, 64).await?;
        let source_input = format!("input-{OLD_INPUT}");
        let (held, task_id, question) = loop {
            let meta = feed.session_meta_snapshot();
            if let Some(turn) = meta.active_turn.as_ref()
                && turn.input_id.as_deref() == Some(&source_input)
                && let Some(question) = meta
                    .interactions
                    .iter()
                    .find(|item| {
                        item.status() == InteractionStatus::Pending
                            && item.scope.turn_id == turn.id
                            && matches!(&item.content, InteractionContent::UserInput(_))
                    })
                    .cloned()
                && let Some(activity) = meta.activity.as_ref()
                && let Some(task_id) = activity.tools.active.iter().find_map(|tool| {
                    (tool.kind == ThreadActivityTaskKind::Program
                        && tool.state == ThreadActivityToolState::Running
                        && tool.origin_turn_id.as_deref() == Some(turn.id.as_str()))
                    .then(|| tool.task_id.clone())
                    .flatten()
                })
            {
                break (meta, task_id, question);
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
        ensure!(saved.receipt.effect == CommandEffectPoint::NextModelRequest);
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

        ensure!(env.root_provider.recorded().len() == 1);
        ensure!(env.child_provider.recorded().is_empty());
        env.runtime
            .resolve_interaction(
                "release-source-program".into(),
                id.clone(),
                question.revision,
                question.interaction_id,
                InteractionResolution::UserInput(UserInputResolution {
                    answers: HashMap::from([(
                        "q1".into(),
                        UserInputAnswer {
                            answers: vec![ANSWER.into()],
                        },
                    )]),
                }),
            )
            .await?;

        let target = support::completed_prompt(&env.runtime, id, OLD_INPUT).await?;
        ensure!(
            target.id == source_turn.id && matches!(target.state, TurnState::Completed(_)),
            "original Turn did not complete on the target: {:?}",
            target.state
        );
        let target_requests = env.child_provider.recorded();
        ensure!(target_requests.len() == 1 && target_requests[0].accepted);
        let target_input = &target_requests[0].body["input"];
        let target_items = target_input.as_array().context("target Responses input")?;
        verify_source_program_receipt(target_items, &task_id)?;
        verify_program_completion(target_items, &task_id)?;
        ensure!(
            target_input.to_string().contains(OLD_INPUT),
            "original user message missing"
        );
        ensure!(
            target_input.to_string().contains(ANSWER),
            "tool result missing"
        );
        let source = env.root_provider.recorded();
        ensure!(
            source.len() == 1 && source[0].accepted,
            "source received an extra inference or handoff summary request"
        );
        Ok(())
    })
    .await
    .context("active model handoff integration watchdog")
    .and_then(std::convert::identity);
    env.finish(result).await
}
