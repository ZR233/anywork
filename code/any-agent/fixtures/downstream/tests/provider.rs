use any_agent::{Agent, AgentState, ModelTarget, TurnOutcome, TurnState};
use any_agent_consumer::Add;
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_text, responses_tool_calls,
};
use serde_json::{Value, json};
use std::time::Duration;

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
    assert!(
        request.get("tools").is_none_or(|value| value == &json!([])),
        "unexpected tools: {request}",
    );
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
async fn blank_agent_finishes_plain_text_and_continues_after_commentary_only() {
    let mut commentary = responses_text("checking", "commentary", MODEL);
    commentary[1]["item"]["phase"] = json!("commentary");
    commentary[3]["item"]["phase"] = json!("commentary");
    commentary[4]["response"]["output"][0]["phase"] = json!("commentary");
    let fixture = FixtureServer::start(vec![
        Step::prompt(PROTOCOL, "first", 0, text("one", "ordinary")),
        Step::prompt(PROTOCOL, "second", 1, Reply::Sse(commentary)),
        Step::prompt(PROTOCOL, "second", 2, text("two", "continued")),
    ])
    .await
    .unwrap();
    let agent = Agent::builder(target(&fixture)).build().await.unwrap();
    let first = wait(agent.prompt("first")).await.unwrap().unwrap();
    assert_eq!(first.text, "one");
    assert_eq!(first.model_steps, 1);
    assert_eq!(first.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(first.billing.len(), 1);
    let second = wait(agent.prompt("second")).await.unwrap().unwrap();
    assert_eq!(second.text, "two");
    assert_eq!(second.model_steps, 2);
    assert_eq!(second.state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(second.billing.len(), 2);
    assert_ne!(
        second.billing[0].inference_id,
        second.billing[1].inference_id
    );
    agent.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_eq!(requests.len(), 3);
    for request in requests {
        assert_blank(&request.body);
    }
}

#[tokio::test]
async fn opt_in_tool_result_survives_close_and_restore_without_reexecution() {
    let calls = [RealtimeToolCall {
        item_id: "add-item",
        call_id: "add-call",
        name: "add",
        arguments: r#"{"left":12,"right":30}"#.into(),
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
    let agent = Agent::builder(target(&fixture))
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
    let restored = Agent::restore(state, target(&fixture)).await.unwrap();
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
    assert_eq!(requests[0].body["tools"].as_array().unwrap().len(), 1);
    assert_eq!(requests[0].body["tools"][0]["name"], "add");
    assert_blank(&requests[2].body);
    assert!(
        requests[2].body["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["type"] == "function_call_output"
                    && item["call_id"] == "add-call"
                    && item["output"].to_string().contains("42")
            }),
        "restored request did not replay the recorded result: {}",
        requests[2].body,
    );
}

fn wait<F: std::future::IntoFuture>(future: F) -> tokio::time::Timeout<F::IntoFuture> {
    tokio::time::timeout(Duration::from_secs(10), future)
}
