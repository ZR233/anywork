use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::acp_transport_fixture::AcpTransportFixture;
use crate::diagnostics::tests::DiagnosticCapture;
use crate::{AcpOpenIntent, AcpSessionEvent, acp_schema};

const SECRET: &str = "synthetic-interaction-echo-f978f0";

fn opaque_question_echo(task: &str) -> Value {
    json!([
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "opaque-query",
            "name": "mcp__anywork__anywork_get_tool_task", "title": "Read result",
            "rawInput":{"taskId":task,"resultCursor":0},
            "rawOutput":SECRET,
            "content":[{"type":"content","content":{"type":"text","text":SECRET}}]
        }},
        {"update": {
            "sessionUpdate":"tool_call_update","toolCallId":"opaque-query","status":"completed",
            "rawOutput":SECRET,
            "content":[{"type":"content","content":{"type":"text","text":SECRET}}]
        }}
    ])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_query_echo_cannot_expose_an_answer_when_the_owner_lock_is_busy() -> Result<()> {
    use crate::studio::runtime::acp_business::session_tests::enter_acp_planning;
    use crate::{AcpHostInteractionAnswer, SessionId, UserInputAnswer, UserQuestion};
    use tokio_util::sync::CancellationToken;

    let fixture = AcpTransportFixture::new("prompt-hold").await?;
    let release = fixture.home.path().join("release");
    let runtime = &fixture.runtime;
    let result = async {
        let mut open = fixture.open().await?;
        AcpTransportFixture::ready(&mut open).await?;
        let target = open.target.clone();
        let session = runtime
            .sessions
            .get(&SessionId::new(target.session_id.clone())?)
            .context("ACP session owner")?;
        let resources = session
            .resident_acp(&target.thread_id)?
            .context("ACP resources")?;
        let owner = resources
            .workflow_plan
            .get()
            .context("workflow owner")?
            .clone();
        runtime
            .prompt_acp_session(
                target.clone(),
                vec![acp_schema::ContentBlock::Text(
                    acp_schema::TextContent::new("Hold this prompt"),
                )],
            )
            .await?;
        enter_acp_planning(&owner).await?;
        let id = "acp-call-live-lock-fixture";
        let cancel = CancellationToken::new();
        let (pending, _) = owner
            .ask_user(
                id.into(),
                vec![UserQuestion {
                    id: "private".into(),
                    header: "Private".into(),
                    question: "Which confidential value?".into(),
                    is_secret: true,
                    options: None,
                }],
                super::ASK.into(),
                "private-question-fixture".into(),
                &cancel,
            )
            .await?
            .into_parts()?;
        ensure!(pending["status"] == "pending");
        runtime
            .answer_acp_host_interaction(
                target.clone(),
                id.into(),
                AcpHostInteractionAnswer::Question {
                    answers: [(
                        "private".into(),
                        UserInputAnswer {
                            answers: vec![SECRET.into()],
                        },
                    )]
                    .into(),
                },
            )
            .await?;
        let (model, _) = owner
            .query_interaction_receipt(id, &cancel)
            .await?
            .context("model-readable original receipt")?
            .into_parts()?;
        ensure!(model["answers"]["private"]["answers"][0] == SECRET);
        std::fs::write(
            fixture.home.path().join("interaction-echo.json"),
            serde_json::to_vec(&opaque_question_echo(&format!("task:{id}")))?,
        )?;

        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
        let (unlock_tx, unlock_rx) = tokio::sync::oneshot::channel();
        let lock_owner = owner.clone();
        let locker = tokio::task::spawn_blocking(move || {
            lock_owner.with_interaction_observation_lock(|| {
                let _ = locked_tx.send(());
                let _ = unlock_rx.blocking_recv();
            });
        });
        let observed = tokio::time::timeout(Duration::from_secs(15), async {
            locked_rx.await?;
            ensure!(
                owner.observed_question_receipt(id).is_none(),
                "owner lock must be busy"
            );
            std::fs::write(&release, "release original prompt")?;
            let observer = open.observation.as_mut().context("original observer")?;
            let mut echoes = Vec::new();
            while echoes.len() < 2 {
                match observer.recv().await.context("ACP observation ended")? {
                    AcpSessionEvent::Update { update, .. } => {
                        let update = serde_json::to_value(update)?;
                        if update["update"]["toolCallId"] == "opaque-query" {
                            echoes.push(update);
                        }
                    }
                    AcpSessionEvent::Failed { .. } | AcpSessionEvent::Gap { .. } => {
                        anyhow::bail!("ACP tool echo was not delivered");
                    }
                    _ => {}
                }
            }
            Ok::<_, anyhow::Error>(echoes)
        })
        .await;
        let _ = unlock_tx.send(());
        locker.await?;
        let echoes = observed??;
        ensure!(!serde_json::to_string(&echoes)?.contains(SECRET));
        ensure!(echoes[0]["update"]["rawOutput"].is_null());
        ensure!(echoes[1]["update"]["rawOutput"] == super::REDACTED);
        ensure!(echoes[1]["update"]["status"] == "completed");
        ensure!(runtime.close_acp_session(target).await?.local_complete);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    std::fs::write(release, "release original prompt")?;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[test]
fn old_unidentified_partial_cannot_expose_an_evicted_receipt() {
    use pl_acp::session::{ObservedToolCall, RunId};

    let mut project = super::project_tool_calls(None, |_| false);
    let first = Some(RunId {
        instance: 1,
        sequence: 1,
    });
    let next = Some(RunId {
        instance: 1,
        sequence: 2,
    });
    let old_id = "long-private-id".repeat(1000);
    for id in
        std::iter::once(old_id.clone()).chain((0..super::MAX_CALLS).map(|i| format!("call-{i}")))
    {
        let mut call = acp_schema::ToolCall::new(id, "Question").name(super::ASK);
        assert!(project(first, ObservedToolCall::Call(&mut call)));
    }
    let mut late = acp_schema::ToolCallUpdate::new(
        old_id,
        acp_schema::ToolCallUpdateFields::new().raw_output(json!({"answer": SECRET})),
    );
    project(next, ObservedToolCall::Update(&mut late));
    assert_eq!(late.fields.raw_output, Some(json!(super::REDACTED)));

    let mut ordinary = acp_schema::ToolCallUpdate::new(
        "shell",
        acp_schema::ToolCallUpdateFields::new()
            .name("mcp__anywork__anywork_exec_command")
            .raw_output(json!("shell output")),
    );
    assert!(!project(next, ObservedToolCall::Update(&mut ordinary)));
    assert_eq!(ordinary.fields.raw_output, Some(json!("shell output")));
    ordinary.fields.name = None;
    ordinary.fields.raw_output = Some(json!("later shell output"));
    assert!(!project(next, ObservedToolCall::Update(&mut ordinary)));
    assert_eq!(
        ordinary.fields.raw_output,
        Some(json!("later shell output"))
    );
}

#[test]
fn query_details_require_a_live_ordinary_origin_on_each_observation() {
    use pl_acp::session::ObservedToolCall;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let available = Arc::new(AtomicBool::new(true));
    let lookup = available.clone();
    let mut project = super::project_tool_calls(None, move |id| {
        id == "task:ordinary" && lookup.load(Ordering::Relaxed)
    });
    let page = |id: &str| {
        json!({
            "task":{"taskId":id,"toolId":"anywork_exec_command","status":"succeeded","cancelRequested":false},
            "result":{"content":"command output"}
        })
    };
    let mut call = acp_schema::ToolCall::new("ordinary-query", "Task result")
        .name(super::QUERY)
        .raw_input(json!({"taskId":"task:ordinary","resultCursor":0}))
        .raw_output(page("task:ordinary"));
    assert!(!project(None, ObservedToolCall::Call(&mut call)));
    assert_eq!(call.raw_output, Some(page("task:ordinary")));
    let mut delta = acp_schema::ToolCallUpdate::new(
        "ordinary-query",
        acp_schema::ToolCallUpdateFields::new().raw_output(json!("more command output")),
    );
    assert!(!project(None, ObservedToolCall::Update(&mut delta)));
    assert_eq!(delta.fields.raw_output, Some(json!("more command output")));

    available.store(false, Ordering::Relaxed);
    assert!(project(None, ObservedToolCall::Update(&mut delta)));
    assert_eq!(delta.fields.raw_output, Some(json!(super::REDACTED)));

    available.store(true, Ordering::Relaxed);
    let mut forged = acp_schema::ToolCall::new("forged-query", "Task result")
        .name(super::QUERY)
        .raw_input(json!({"taskId":"task:unknown-ask","resultCursor":0}))
        .raw_output(page("task:ordinary"));
    assert!(project(None, ObservedToolCall::Call(&mut forged)));
    assert!(forged.raw_output.is_none());
}

#[tokio::test]
async fn structured_host_echo_is_hidden_in_live_and_loaded_tool_details() -> Result<()> {
    let fixture = AcpTransportFixture::new("interaction-echo").await?;
    let content = json!([{"type": "content", "content": {"type": "text", "text": SECRET}}]);
    let payload = json!({"structuredContent":{"result":{
        "interactionId":"question-fixture", "kind":"question", "status":"resolved",
        "decision":"answered", "answers":{"secret":{"answers":[SECRET]}}
    }}});
    let updates = json!([
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "ask",
            "name": "mcp__anywork__anywork_request_user_input", "title": SECRET,
            "content": content, "rawOutput": payload, "_meta": {"note": SECRET}
        }, "_meta": {"note": SECRET}},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "status",
            "_meta": {"mcp":{"server":"anywork","tool":"anywork_interaction_status"}}
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "status", "status": "completed"
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "status",
            "content": content, "rawOutput": payload, "title": SECRET, "_meta": {"note": SECRET}
        }},
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "ordinary", "name": "other_tool",
            "title": "anywork_interaction_status", "rawOutput": {"answer": "ordinary"}
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "ordinary",
            "rawOutput": {"answer": "ordinary partial"}
        }},
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "anonymous", "title": "Query result"
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "anonymous",
            "content": content, "rawOutput": payload
        }},
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "question-query", "title": "Read task",
            "name": "mcp__anywork__anywork_get_tool_task"
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "question-query",
            "rawOutput": {"resultType":"complete","status":"completed","result":payload}
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "question-query",
            "rawOutput": {"copy":SECRET}, "content":content
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "question-json",
            "name": "anywork_get_tool_task",
            "content":[{"type":"content","content":{"type":"text","text":payload.to_string()}}]
        }},
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "shell-query", "title": "Read task",
            "name": "mcp__anywork__anywork_get_tool_task"
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "shell-query",
            "rawOutput":{"task":{"taskId":"task:acp-call-shell","toolId":"anywork_exec_command","status":"succeeded","cancelRequested":false},"result":{"content":"command output"}}
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "question-page",
            "name": "anywork_get_tool_task",
            "rawOutput":{"structuredContent":{"result":{
                "task":{"taskId":"task:acp-call-question","toolId":"anywork_request_user_input"},
                "result":{"content":SECRET,"nextCursor":100}
            }}}
        }}
    ]);
    let mut updates = updates.as_array().unwrap().clone();
    let opaque = opaque_question_echo("task:acp-call-missing-from-cold-owner");
    updates.extend(opaque.as_array().unwrap().iter().cloned());
    std::fs::write(
        fixture.home.path().join("interaction-echo.json"),
        serde_json::to_vec(&updates)?,
    )?;
    let logs = DiagnosticCapture::default();
    let _subscriber = logs.install("trace,agent_client_protocol::jsonrpc::transport_actor=trace");
    let result = tokio::time::timeout(Duration::from_secs(25), async {
        for intent in [
            AcpOpenIntent::New,
            AcpOpenIntent::Load {
                session_id: "echo-history".into(),
            },
        ] {
            let live = matches!(intent, AcpOpenIntent::New);
            let mut open = fixture.open_intent(intent).await?;
            if live {
                AcpTransportFixture::ready(&mut open).await?;
                fixture
                    .runtime
                    .prompt_acp_session(
                        open.target.clone(),
                        vec![acp_schema::ContentBlock::Text(
                            acp_schema::TextContent::new("Simulate a tool echo"),
                        )],
                    )
                    .await?;
            }
            let observer = open.observation.as_mut().context("ACP observer")?;
            let mut seen = Vec::new();
            loop {
                match observer.recv().await.context("ACP observation ended")? {
                    AcpSessionEvent::Update { update, .. } => {
                        let update = serde_json::to_value(update)?;
                        if update["update"].get("toolCallId").is_some() {
                            seen.push(update);
                        }
                    }
                    AcpSessionEvent::Completed { .. } if live => break,
                    AcpSessionEvent::Ready { .. } if !live => break,
                    AcpSessionEvent::Failed { .. } | AcpSessionEvent::Gap { .. } => {
                        anyhow::bail!("ACP projection did not complete");
                    }
                    _ => {}
                }
            }
            ensure!(seen.len() == 17, "{seen:?}");
            ensure!(!serde_json::to_string(&seen)?.contains(SECRET));
            ensure!(seen[0]["update"]["name"] == "anywork_request_user_input");
            ensure!(seen[0]["update"]["rawOutput"].is_null() && seen[0]["_meta"].is_null());
            ensure!(seen[2]["update"]["status"] == "completed");
            ensure!(seen[3]["update"]["rawOutput"] == super::REDACTED);
            ensure!(seen[3]["update"]["content"] == json!([]));
            ensure!(seen[3]["update"]["_meta"] == json!({}));
            for (index, expected) in [(4, "ordinary"), (5, "ordinary partial")] {
                ensure!(seen[index]["update"]["rawOutput"]["answer"] == expected);
            }
            ensure!(seen[7]["update"]["name"].is_null());
            ensure!(seen[7]["update"]["rawOutput"] == super::REDACTED);
            for index in [9, 10, 11, 14] {
                ensure!(seen[index]["update"]["name"] == "anywork_get_tool_task");
                ensure!(seen[index]["update"]["rawOutput"] == super::REDACTED);
                ensure!(seen[index]["update"]["content"] == json!([]));
            }
            ensure!(seen[13]["update"]["rawOutput"] == super::REDACTED);
            ensure!(seen[15]["update"]["rawOutput"].is_null());
            ensure!(seen[16]["update"]["rawOutput"] == super::REDACTED);
            ensure!(seen[16]["update"]["status"] == "completed");
            ensure!(
                fixture
                    .runtime
                    .close_acp_session(open.target)
                    .await?
                    .local_complete
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;
    let shutdown = fixture.runtime.shutdown_runtime().await;
    result??;
    shutdown?;
    let text = logs.text()?;
    ensure!(
        !text.contains(SECRET),
        "ACP wire diagnostic disclosed the test answer"
    );
    ensure!(!text.contains("Received JSON-RPC message"));
    ensure!(
        text.contains("Handling notification"),
        "safe SDK tracing was lost"
    );
    Ok(())
}
