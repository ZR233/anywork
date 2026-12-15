use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, Result, ensure};
use pl_studio_runtime::diagnostics::allow_studio_diagnostic;
use pl_studio_runtime::{AcpEntryChange, AcpOpenIntent, AcpSessionEvent, acp_schema};
use serde_json::json;
use tracing_subscriber::prelude::*;

#[path = "support/acp_interaction_echo.rs"]
mod acp_interaction_echo;
#[path = "support/acp_transport_fixture.rs"]
#[allow(dead_code)]
mod acp_transport_fixture;
#[path = "support/diagnostic_capture.rs"]
mod diagnostic_capture;

use acp_interaction_echo::{
    SECRET, check_structured_task_echo, opaque_question_echo, structured_task_echo,
};
use acp_transport_fixture::AcpTransportFixture;
use diagnostic_capture::DiagnosticCapture;

#[tokio::test]
async fn structured_host_echo_is_hidden_in_live_and_loaded_tool_details() -> Result<()> {
    // Exercise the same process-wide logging boundary as Studio. Other Runtime
    // tests use scoped subscribers and must not affect this SDK log capture.
    let logs = DiagnosticCapture::default();
    tracing::subscriber::set_global_default(
        logs.subscriber("trace,agent_client_protocol::jsonrpc::transport_actor=trace")
            .with(tracing_subscriber::filter::filter_fn(
                allow_studio_diagnostic,
            )),
    )?;
    let fixture = AcpTransportFixture::new("interaction-echo").await?;
    let content = json!([{"type": "content", "content": {"type": "text", "text": SECRET}}]);
    let payload = json!({"structuredContent":{"result":{
        "interactionId":"question-fixture", "kind":"question", "status":"resolved",
        "decision":"answered", "answers":{"secret":{"answers":[SECRET]}}
    }}});
    let updates = json!([
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "ask",
            "name": "other_tool", "title": "Known ordinary tool",
            "rawInput": {"previous": "input"}, "rawOutput": {"previous": "output"},
            "_meta": {"previous": "metadata"}
        }},
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "ask",
            "name": "mcp__anywork__anywork_request_user_input", "title": SECRET,
            "content": content, "rawOutput": payload, "_meta": {"note": SECRET}
        }, "_meta": {"note": SECRET}},
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "status", "title": "Status"
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "status",
            "_meta": {"mcp":{"server":"anywork","tool":"anywork_interaction_status"}}
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "status", "status": "completed",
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
            "sessionUpdate": "tool_call", "toolCallId": "question-json", "title": "Read JSON",
            "name": "anywork_get_tool_task"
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
            "sessionUpdate": "tool_call", "toolCallId": "question-page", "title": "Read page",
            "name": "anywork_get_tool_task"
        }},
        {"update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "question-page",
            "name": "anywork_get_tool_task",
            "rawOutput":{"structuredContent":{
                "task":{"taskId":"task:acp-call-question","toolId":"anywork_request_user_input"},
                "result":{"content":SECRET,"nextCursor":100}
            }}
        }}
    ]);
    let mut updates = updates.as_array().unwrap().clone();
    updates.extend(structured_task_echo("acp-call-no-longer-in-owner"));
    let opaque = opaque_question_echo("task:acp-call-missing-from-cold-owner");
    updates.extend(opaque.as_array().unwrap().iter().cloned());
    std::fs::write(
        fixture.home.path().join("interaction-echo.json"),
        serde_json::to_vec(&updates)?,
    )?;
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
                    .acp()
                    .prompt_session(
                        open.target.clone(),
                        vec![acp_schema::ContentBlock::Text(
                            acp_schema::TextContent::new("Simulate a tool echo"),
                        )],
                    )
                    .await?;
            }
            let observer = open.observation.as_mut().context("ACP observer")?;
            let mut seen = BTreeMap::new();
            loop {
                match observer.recv().await.context("ACP observation ended")? {
                    AcpSessionEvent::EntryPage { changes } => {
                        ensure!(!serde_json::to_string(&changes)?.contains(SECRET));
                        for change in changes {
                            if let AcpEntryChange::Tool { index, call } = change {
                                let id = call.tool_call_id.to_string();
                                let previous =
                                    seen.insert(id.clone(), (index, serde_json::to_value(call)?));
                                if let Some((previous_index, _)) = previous {
                                    ensure!(index == previous_index, "position changed for {id}");
                                }
                            }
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
            ensure!(seen.len() == 12, "{seen:?}");
            let call = |id: &str| &seen[id].1;
            let ask = call("ask");
            ensure!(ask["name"] == "anywork_request_user_input");
            for field in ["rawInput", "rawOutput", "_meta"] {
                ensure!(ask[field].is_null(), "stale projected field {field}");
            }
            let status = call("status");
            ensure!(status["name"] == "anywork_interaction_status");
            ensure!(status["status"] == "completed");
            ensure!(status["_meta"] == json!({}));
            ensure!(call("ordinary")["rawOutput"]["answer"] == "ordinary partial");
            ensure!(call("anonymous")["name"].is_null());
            ensure!(call("anonymous")["title"] == "Host interaction");
            for id in [
                "question-query",
                "question-json",
                "shell-query",
                "question-page",
                "opaque-query",
            ] {
                ensure!(call(id)["name"] == "anywork_get_tool_task");
            }
            for id in [
                "status",
                "anonymous",
                "question-query",
                "question-json",
                "shell-query",
                "question-page",
                "opaque-query",
            ] {
                ensure!(
                    call(id)["rawOutput"] == "[redacted]",
                    "unredacted output for {id}"
                );
                ensure!(
                    call(id)["content"].as_array().is_none_or(Vec::is_empty),
                    "unexpected content for {id}"
                );
            }
            ensure!(call("opaque-query")["status"] == "completed");
            check_structured_task_echo(|id| seen.get(id).map(|(_, call)| call))?;
            ensure!(
                fixture
                    .runtime
                    .acp()
                    .close_session(open.target)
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
