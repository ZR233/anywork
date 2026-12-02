use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::json;

use crate::acp_transport_fixture::AcpTransportFixture;
use crate::diagnostics::tests::DiagnosticCapture;
use crate::{AcpOpenIntent, AcpSessionEvent, acp_schema};

const SECRET: &str = "synthetic-interaction-echo-f978f0";

#[test]
fn old_unidentified_partial_cannot_expose_an_evicted_receipt() {
    use pl_acp::session::{ObservedToolCall, RunId};

    let mut project = super::project_tool_calls(None);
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
            "rawOutput":{"task":{"taskId":"task:acp-call-shell","toolId":"anywork_exec_command"},"result":{"content":"command output"}}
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
            ensure!(seen.len() == 15, "{seen:?}");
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
            ensure!(seen[13]["update"]["rawOutput"]["result"]["content"] == "command output");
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
