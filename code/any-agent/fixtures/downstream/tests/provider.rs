use any_agent::{AgentState, ModelTarget, TurnOutcome, TurnState};
use any_agent_consumer::Add;
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_output_text, responses_text,
    responses_tool_calls,
};
use serde_json::{Value, json};
use std::time::Duration;

#[path = "../../../tests/support/native_program.rs"]
mod native_program;

const MODEL: &str = "fixture";
const PROTOCOL: Protocol = Protocol::ResponsesHttp;

fn target(fixture: &FixtureServer) -> ModelTarget {
    ModelTarget::openai_with_base_url("fixture-key", MODEL, Some(fixture.base_url()))
}

fn text(text: &str, response_id: &str) -> Reply {
    Reply::Sse(responses_text(text, response_id, MODEL))
}

fn assert_blank(request: &Value) {
    assert!(
        request.get("instructions").is_none_or(|value| value == ""),
        "unexpected instructions: {request}",
    );
    native_program::assert_controls(request);
    assert!(
        request["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["role"] != "system" && item["role"] != "developer"),
        "unexpected system/developer input: {request}",
    );
}

#[tokio::test]
async fn blank_agent_finishes_plain_text_and_settles_with_no_pending_program() {
    let mut commentary = responses_text("checking", "commentary", MODEL);
    commentary[1]["item"]["phase"] = json!("commentary");
    commentary[3]["item"]["phase"] = json!("commentary");
    commentary[4]["response"]["output"][0]["phase"] = json!("commentary");
    let fixture = FixtureServer::start(vec![
        Step::prompt(PROTOCOL, "first", 0, text("one", "ordinary")),
        Step::prompt(PROTOCOL, "second", 1, Reply::Sse(commentary)),
    ])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .build()
        .await
        .unwrap();
    let first = wait(agent.prompt("first")).await.unwrap().unwrap();
    assert_eq!(first.text, "one");
    assert_eq!(first.model_steps, 1);
    assert_eq!(first.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(first.billing.len(), 1);
    let second = wait(agent.prompt("second")).await.unwrap().unwrap();
    assert_eq!(second.model_steps, 1);
    assert_eq!(second.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(second.billing.len(), 1);
    agent.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_blank(&request.body);
    }
}

#[tokio::test]
async fn opt_in_tool_result_survives_close_and_restore_without_reexecution() {
    let calls = [RealtimeToolCall {
        item_id: "add-item",
        call_id: "add-call",
        name: "run_code",
        arguments: r#"{"tool":"add","arguments":{"left":12,"right":30}}"#.into(),
    }];
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            PROTOCOL,
            "calculate",
            0,
            Reply::Sse(responses_tool_calls("function", MODEL, &calls)),
        ),
        Step::tool_output(PROTOCOL, "add-call", "42", 1, text("42", "result")),
        Step::prompt(PROTOCOL, "recall", 2, text("42", "restored")),
    ])
    .await
    .unwrap();
    let agent = native_program::builder(target(&fixture))
        .tool(Add)
        .build()
        .await
        .unwrap();
    let turn = wait(agent.prompt("calculate")).await.unwrap().unwrap();
    assert_eq!(turn.text, "42");
    assert_eq!(turn.model_steps, 2);
    agent.close().await.unwrap();
    let saved = serde_json::to_vec(&agent.export_state().await.unwrap()).unwrap();
    let state: AgentState = serde_json::from_slice(&saved).unwrap();
    let restored = native_program::builder(target(&fixture))
        .restore(state)
        .await
        .unwrap();
    let (cut, _) = restored.host().observe();
    assert!(matches!(
        cut.view.input_execution,
        any_agent::thread::input::InputExecution::Paused
    ));
    let turn = wait(restored.prompt("recall")).await.unwrap().unwrap();
    assert_eq!(turn.text, "42");
    assert_eq!(turn.model_steps, 1);
    assert_eq!(turn.billing.len(), 1);
    restored.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        native_program::assert_controls(&request.body);
    }
    for request in &requests[1..] {
        let input = request.body["input"].as_array().unwrap();
        let outputs: Vec<_> = input
            .iter()
            .filter(|item| item["type"] == "function_call_output" && item["call_id"] == "add-call")
            .collect();
        assert_eq!(outputs.len(), 1, "{}", request.body);
        let receipt: Value =
            serde_json::from_str(&responses_output_text(&outputs[0]["output"]).unwrap()).unwrap();
        let task_id = receipt["id"].as_str().unwrap();
        assert!(task_id.starts_with("task:") && task_id.ends_with(":add-call"));
        assert_eq!(receipt, json!({"id": task_id, "status": "running"}));
        let reports: Vec<_> = input
            .iter()
            .filter(|item| {
                item["role"] == "user"
                    && item["content"][0]["text"].as_str().is_some_and(|text| {
                        serde_json::from_str::<Value>(text).is_ok_and(|report| {
                            report
                                == json!({
                                    "event": "task_completed", "id": task_id, "kind": "program",
                                    "preview": "42", "resultRef": task_id, "status": "succeeded",
                                })
                        })
                    })
            })
            .collect();
        assert_eq!(reports.len(), 1, "{}", request.body);
        assert_eq!(reports[0]["content"][1]["text"], "42");
    }
}

fn wait<F: std::future::IntoFuture>(future: F) -> tokio::time::Timeout<F::IntoFuture> {
    tokio::time::timeout(Duration::from_secs(10), future)
}
