use futures::{SinkExt, StreamExt};
use pl_provider_fixture::{
    FixtureServer, Protocol, Reply, Step, gui_tool_scroll_script, responses_text,
};
use serde_json::json;

#[tokio::test]
async fn responses_rejects_non_json_output_for_schema_declared_functions() {
    for additional_tools in [false, true] {
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "schema test",
            0,
            Reply::Sse(responses_text("accepted", "answer", "fixture-model")),
        )])
        .await
        .unwrap();
        let declaration = json!({"type":"function","name":"lookup","parameters":{"type":"object"},"output_schema":{"type":"object"}});
        let mut body = json!({
            "stream": true,
            "input": [
                {"type":"message", "role":"user", "content":"schema test"},
                {"type":"function_call", "name":"lookup", "call_id":"call-1", "arguments":"{}"},
                {"type":"function_call_output", "call_id":"call-1", "output":"not JSON"}
            ]
        });
        if additional_tools {
            body["input"].as_array_mut().unwrap().insert(
                0,
                json!({
                    "type":"additional_tools", "role":"developer", "tools":[declaration]
                }),
            );
        } else {
            body["tools"] = json!([declaration]);
        }
        let client = reqwest::Client::new();
        let url = format!("{}/responses", fixture.base_url());
        let rejected = client.post(&url).json(&body).send().await.unwrap();
        assert_eq!(rejected.status(), reqwest::StatusCode::BAD_REQUEST);
        let error: serde_json::Value = rejected.json().await.unwrap();
        assert_eq!(error["error"]["code"], "invalid_value");
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains("expected a JSON string")
        );

        // A Program caller does not waive the string-output schema contract.
        body["input"].as_array_mut().unwrap().last_mut().unwrap()["caller"] =
            json!({"type":"program", "id":"program-1"});
        let rejected = client.post(&url).json(&body).send().await.unwrap();
        assert_eq!(rejected.status(), reqwest::StatusCode::BAD_REQUEST);

        let items = body["input"].as_array_mut().unwrap();
        items.last_mut().unwrap()["output"] = json!("{\"content\":\"valid\"}");
        let accepted = client.post(&url).json(&body).send().await.unwrap();
        assert_eq!(accepted.status(), reqwest::StatusCode::OK);
        let report = fixture.shutdown().await.unwrap();
        assert_eq!(report.requests.len(), 3);
        assert!(!report.requests[0].accepted);
        assert!(!report.requests[1].accepted);
        assert!(report.requests[2].accepted);
        assert_eq!(report.consumed_steps, 1);
    }
}

#[tokio::test]
async fn responses_accepts_content_arrays_alongside_schema_declared_program_values() {
    for additional_tools in [false, true] {
        let fixture = FixtureServer::start(vec![Step::tool_output(
            Protocol::ResponsesHttp,
            "direct-call",
            "not JSON\nsecond block",
            0,
            Reply::Sse(responses_text("accepted", "answer", "fixture-model")),
        )])
        .await
        .unwrap();
        let declaration = json!({"type":"function","name":"lookup","parameters":{"type":"object"},"output_schema":{"type":"object"}});
        let mut body = json!({
            "stream": true,
            "input": [
                {"type":"function_call", "name":"lookup", "call_id":"direct-call", "arguments":"{}"},
                {"type":"function_call_output", "call_id":"direct-call", "output":[
                    {"type":"input_text", "text":"not JSON"},
                    {"type":"input_text", "text":"second block"},
                    {"type":"input_image", "image_url":"https://example.invalid/image.png", "detail":"auto"},
                    {"type":"input_file", "file_id":"file-synthetic"}
                ]},
                {"type":"function_call", "name":"lookup", "call_id":"program-call", "arguments":"{}", "caller":{"type":"program","id":"program-1"}},
                {"type":"function_call_output", "call_id":"program-call", "output":"{\"count\":7}", "caller":{"type":"program","id":"program-1"}}
            ]
        });
        if additional_tools {
            body["input"].as_array_mut().unwrap().insert(
                0,
                json!({
                    "type":"additional_tools", "role":"developer", "tools":[declaration]
                }),
            );
        } else {
            body["tools"] = json!([declaration]);
        }
        assert_eq!(
            pl_provider_fixture::observed_tool_output(&body, "direct-call").as_deref(),
            Some("not JSON\nsecond block")
        );
        assert_eq!(
            pl_provider_fixture::observed_tool_output(&body, "program-call").as_deref(),
            Some("{\"count\":7}")
        );
        let response = reqwest::Client::new()
            .post(format!("{}/responses", fixture.base_url()))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let report = fixture.shutdown().await.unwrap();
        assert_eq!(report.consumed_steps, 1);
        assert_eq!(report.requests.len(), 1);
        assert!(report.requests[0].accepted);
        assert_eq!(report.requests[0].body, body);
    }
}

#[tokio::test]
async fn websocket_continuation_validates_string_and_array_outputs_from_previous_response() {
    use pl_provider_fixture::RealtimeToolCall;
    use tokio_tungstenite::tungstenite::Message;

    // A rejected request closes the fixture connection. Give each case its own
    // response history and verify continuation within that live connection.
    for output in [
        json!("not JSON"),
        json!([{"type":"input_text","text":"not JSON"}]),
    ] {
        let accepted = output.is_array();
        let call = RealtimeToolCall {
            item_id: "ws-item",
            call_id: "ws-call",
            name: "lookup",
            arguments: "{}".into(),
        };
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "ws schema",
                0,
                Reply::WebSocket(pl_provider_fixture::responses_tool_calls(
                    "ws-source",
                    "fixture-model",
                    &[call],
                )),
            ),
            Step::tool_output(
                Protocol::ResponsesWebSocket,
                "ws-call",
                "not JSON",
                1,
                Reply::WebSocket(responses_text("accepted", "ws-done", "fixture-model")),
            ),
        ])
        .await
        .unwrap();
        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("{}/responses", fixture.ws_url()))
                .await
                .unwrap();
        let tools = json!([{"type":"function","name":"lookup","parameters":{"type":"object"},"output_schema":{"type":"object"}}]);
        socket
            .send(Message::Text(
                json!({
                    "type":"response.create", "stream":true,
                    "input":[{"type":"message","role":"user","content":"ws schema"}],
                    "tools":tools
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        loop {
            let event: serde_json::Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            if event["type"] == "response.completed" {
                break;
            }
        }
        socket
            .send(Message::Text(
                json!({
                    "type":"response.create", "stream":true, "previous_response_id":"ws-source",
                    "input":[{"type":"function_call_output","call_id":"ws-call","output":output}],
                    "tools":tools
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        loop {
            let event: serde_json::Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            if !accepted {
                assert_eq!(event["type"], "error");
                assert_eq!(event["status"], 400);
                assert_eq!(event["error"]["code"], "invalid_value");
                assert!(
                    event["error"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("expected a JSON string")
                );
                break;
            }
            assert_ne!(event["type"], "error");
            if event["type"] == "response.completed" {
                break;
            }
        }
        let report = fixture.shutdown().await.unwrap();
        assert_eq!(report.requests.len(), 2);
        assert!(report.requests[0].accepted);
        assert_eq!(report.requests[1].accepted, accepted);
        assert_eq!(report.consumed_steps, if accepted { 2 } else { 1 });
    }
}

#[tokio::test]
async fn lua_program_receipts_wait_for_their_own_terminal_output() {
    for (status, content_array) in [
        ("Succeeded", false),
        ("Failed", false),
        ("Succeeded", true),
        ("Failed", true),
    ] {
        let fixture = FixtureServer::start(vec![Step::tool_output(
            Protocol::ResponsesHttp,
            "parent",
            "terminal marker",
            0,
            Reply::Sse(responses_text("terminal accepted", "done", "fixture-model")),
        )])
        .await
        .unwrap();
        let client = reqwest::Client::new();
        let url = format!("{}/responses", fixture.base_url());
        let mut body = json!({"stream":true,"input":[
            {"type":"function_call","name":"run_code","call_id":"parent","arguments":"{}"},
            {"type":"function_call_output","call_id":"parent","output":
                json!({"taskId":"task:parent","toolName":"run_code","status":"running"}).to_string()}
        ]});
        if content_array {
            let receipt = body["input"][1]["output"].take();
            body["input"][1]["output"] = json!([{"type":"input_text","text":receipt}]);
        }
        let waiting = client.post(&url).json(&body).send().await.unwrap();
        assert!(waiting.status().is_success());
        let waiting = waiting.text().await.unwrap();
        assert!(waiting.contains("task:parent") && !waiting.contains("terminal accepted"));
        body["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"user","content":
            "Task task:other for tool run_code finished: Succeeded.\nterminal marker"}));
        let unrelated = client.post(&url).json(&body).send().await.unwrap();
        assert!(unrelated.status().is_success());
        assert!(
            !unrelated
                .text()
                .await
                .unwrap()
                .contains("terminal accepted")
        );
        body["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"user","content":
            format!("Task task:parent for tool run_code finished: {status}.\nwrong output")}));
        let wrong = client.post(&url).json(&body).send().await.unwrap();
        assert_eq!(wrong.status(), reqwest::StatusCode::BAD_REQUEST);
        body["input"].as_array_mut().unwrap().last_mut().unwrap()["content"] = json!(format!(
            "Task task:parent for tool run_code finished: {status}.\nterminal marker"
        ));
        assert_eq!(
            pl_provider_fixture::observed_tool_output(&body, "parent").as_deref(),
            Some("terminal marker")
        );
        let complete = client.post(&url).json(&body).send().await.unwrap();
        assert!(complete.status().is_success());
        assert!(complete.text().await.unwrap().contains("terminal accepted"));
        let report = fixture.shutdown().await.unwrap();
        assert_eq!(report.consumed_steps, 1);
        assert_eq!(
            report
                .requests
                .iter()
                .filter(|request| request.accepted)
                .count(),
            3
        );
    }
}

#[tokio::test]
async fn chat_lua_running_receipt_returns_a_chat_wait_call() {
    let fixture = FixtureServer::start(vec![Step::tool_output(
        Protocol::Chat,
        "parent",
        "terminal marker",
        0,
        Reply::Sse(Vec::new()),
    )])
    .await
    .unwrap();
    let body = json!({"stream":true,"messages":[
        {"role":"assistant","tool_calls":[{"id":"parent","type":"function","function":{"name":"run_code","arguments":"{}"}}]},
        {"role":"tool","tool_call_id":"parent","content":
            json!({"taskId":"task:parent","toolName":"run_code","status":"running"}).to_string()}
    ]});
    let reply = reqwest::Client::new()
        .post(format!("{}/chat/completions", fixture.base_url()))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert!(reply.status().is_success());
    let wire = reply.text().await.unwrap();
    let first = wire
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap();
    let event: serde_json::Value = serde_json::from_str(first).unwrap();
    let call = &event["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(call["function"]["name"], "wait");
    let arguments: serde_json::Value =
        serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(arguments["taskIds"], json!(["task:parent"]));
    let report = fixture.shutdown().await.unwrap();
    assert_eq!(report.consumed_steps, 0);
    assert!(report.requests[0].accepted);
}

#[tokio::test]
async fn tool_scroll_requires_terminal_results_for_both_exact_calls() {
    let fixture = FixtureServer::start(gui_tool_scroll_script(false, false))
        .await
        .unwrap();
    let client = reqwest::Client::new();
    let url = format!("{}/responses", fixture.base_url());
    let post = |input| {
        client
            .post(&url)
            .json(&json!({"stream": true, "input": input}))
    };
    let prompt = json!({"role":"user","content":"Tool scroll short"});
    let calls = post(json!([prompt])).send().await.unwrap();
    assert_eq!(calls.status(), reqwest::StatusCode::OK);
    let calls = calls.text().await.unwrap();
    assert!(calls.contains("\"call_id\":\"scroll-call-short\""));
    assert!(calls.contains("\"call_id\":\"scroll-call-read-second\""));
    let initial_steps = fixture.live_status().consumed_steps;

    let short = json!({"type":"function_call_output","call_id":"scroll-call-short","output":[
        {"type":"input_text","text":"Command task:attempt:short exited with code 0."},
        {"type":"input_text","text":"stdout:\nfirst read\n"}
    ]});
    let second = json!({"type":"function_call_output","call_id":"scroll-call-read-second","output":[
        {"type":"input_text","text":"Command task:attempt:second exited with code -1."},
        {"type":"input_text","text":"stdout:\nsecond read\n"}
    ]});
    let mut wrong_id = second.clone();
    wrong_id["call_id"] = json!("scroll-call-read-second-other");
    let mut missing_id = second.clone();
    missing_id.as_object_mut().unwrap().remove("call_id");
    for (case, item) in [
        ("missing call ID", missing_id),
        ("wrong call ID", wrong_id),
        (
            "missing task ID in status line",
            json!({"type":"function_call_output","call_id":"scroll-call-read-second",
                "output":"Command exited with code 0.\nstdout:\nsecond read\n"}),
        ),
        (
            "empty task ID in status line",
            json!({"type":"function_call_output","call_id":"scroll-call-read-second",
                "output":"Command task: exited with code 0."}),
        ),
        (
            "status line inside stdout",
            json!({"type":"function_call_output","call_id":"scroll-call-read-second",
                "output":"stdout:\nCommand task:attempt:second exited with code 0."}),
        ),
        (
            "non-numeric exit code",
            json!({"type":"function_call_output","call_id":"scroll-call-read-second",
                "output":"Command task:attempt:second exited with code zero."}),
        ),
    ] {
        let reply = post(json!([prompt, short, item])).send().await.unwrap();
        assert_eq!(reply.status(), reqwest::StatusCode::BAD_REQUEST, "{case}");
    }
    assert_eq!(fixture.live_status().consumed_steps, initial_steps);

    // A legacy foreground result can accompany a running sibling. Only that
    // sibling's receipt supplies the task ID for wait, even after another wakes it.
    let running = json!({"type":"function_call_output","call_id":"scroll-call-read-second",
        "output":"{\"taskId\":\"task:attempt:second\",\"toolName\":\"exec_command\",\"status\":\"running\"}"});
    let running_call = json!({"type":"function_call","call_id":"scroll-call-read-second",
        "name":"exec_command","arguments":"{}"});
    let other_delivery = json!({"role":"user","content":
        "Task task:attempt:other for tool exec_command finished: Succeeded."});
    for legacy in [
        "{\"exitCode\":0}",
        "result:\n{\"state\":{\"kind\":\"final\",\"data\":{\"result\":{\"kind\":\"failed\"}}}}",
    ] {
        let finished =
            json!({"type":"function_call_output","call_id":"scroll-call-short","output":legacy});
        let reply = post(json!([
            prompt,
            finished,
            running_call,
            running,
            other_delivery
        ]))
        .send()
        .await
        .unwrap();
        assert_eq!(reply.status(), reqwest::StatusCode::OK);
        let wire = reply.text().await.unwrap();
        let wait = wire
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|data| serde_json::from_str::<serde_json::Value>(data).ok())
            .find(|event| {
                event["type"] == "response.output_item.done" && event["item"]["name"] == "wait"
            })
            .unwrap();
        let arguments: serde_json::Value =
            serde_json::from_str(wait["item"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(arguments["taskIds"], json!(["task:attempt:second"]));
        assert_eq!(fixture.live_status().consumed_steps, initial_steps);
    }

    let reply = post(json!([prompt, short, second])).send().await.unwrap();
    let status = reply.status();
    let wire = reply.text().await.unwrap();
    assert_eq!(
        status,
        reqwest::StatusCode::OK,
        "two foreground results: {wire}"
    );
    assert!(wire.contains("Tool scroll short following paragraph 0."));
    assert_eq!(
        fixture.shutdown().await.unwrap().consumed_steps,
        initial_steps + 1
    );
}
