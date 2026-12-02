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

fn program_call(call: &str, task: &str) -> [serde_json::Value; 2] {
    [
        json!({"type":"function_call","name":"run_code","call_id":call,"arguments":"{}"}),
        json!({"type":"function_call_output","call_id":call,"output":json!({"id":task,"status":"running"}).to_string()}),
    ]
}

fn completion(
    task: &str,
    kind: &str,
    status: &str,
    preview: &str,
    output: &str,
) -> serde_json::Value {
    json!({"role":"user","content":[
        {"type":"input_text","text":json!({"event":"task_completed","id":task,"kind":kind,"status":status,"resultRef":task,"preview":preview}).to_string()},
        {"type":"input_text","text":output}
    ]})
}

#[tokio::test]
async fn native_tool_output_requires_the_exact_successful_program_payload() {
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
    let [call, receipt] = program_call("parent", "opaque-attempt-9");
    let done = completion(
        "opaque-attempt-9",
        "program",
        "succeeded",
        "summary",
        "terminal marker",
    );
    let unrelated = completion(
        "other",
        "program",
        "succeeded",
        "summary",
        "terminal marker",
    );
    let mut wrong_ref = done.clone();
    wrong_ref["content"][0]["text"] = done["content"][0]["text"]
        .as_str()
        .unwrap()
        .replace(
            "\"resultRef\":\"opaque-attempt-9\"",
            "\"resultRef\":\"other\"",
        )
        .into();
    for (case, input) in [
        ("only receipt", json!([call, receipt])),
        ("missing receipt", json!([call, done])),
        ("before receipt", json!([call, done, receipt])),
        ("unrelated task", json!([call, receipt, unrelated])),
        (
            "header in second part",
            json!([call, receipt, {"role":"user","content":[{"type":"input_text","text":"user prompt"},done["content"][0],done["content"][1]]}]),
        ),
        (
            "ordinary user text",
            json!([call, receipt, {"role":"user","content":"terminal marker"}]),
        ),
        (
            "failed result",
            json!([
                call,
                receipt,
                completion(
                    "opaque-attempt-9",
                    "program",
                    "failed",
                    "summary",
                    "terminal marker"
                )
            ]),
        ),
        (
            "wrong kind",
            json!([
                call,
                receipt,
                completion(
                    "opaque-attempt-9",
                    "process",
                    "succeeded",
                    "summary",
                    "terminal marker"
                )
            ]),
        ),
        ("wrong result reference", json!([call, receipt, wrong_ref])),
        ("receipt repeated", json!([call, receipt, receipt, done])),
        (
            "later unrelated prompt",
            json!([call, receipt, done, {"role":"user","content":"new request"}]),
        ),
        ("duplicate completion", json!([call, receipt, done, done])),
        (
            "preview only",
            json!([
                call,
                receipt,
                completion(
                    "opaque-attempt-9",
                    "program",
                    "succeeded",
                    "terminal marker",
                    "wrong output"
                )
            ]),
        ),
    ] {
        let body = json!({"stream":true, "input":input});
        let response = client.post(&url).json(&body).send().await.unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "{case}"
        );
    }
    let mut receipt = receipt;
    receipt["output"] = json!([{"type":"input_text","text":receipt["output"]}]);
    let body = json!({"stream":true,"input":[call, receipt, done]});
    assert_eq!(
        pl_provider_fixture::observed_tool_output(&body, "parent").as_deref(),
        Some("terminal marker")
    );
    let response = client.post(&url).json(&body).send().await.unwrap();
    assert!(response.status().is_success());
    assert!(response.text().await.unwrap().contains("terminal accepted"));
    assert_eq!(fixture.shutdown().await.unwrap().consumed_steps, 1);
}

#[test]
fn chat_native_program_reads_the_payload_after_the_header_line() {
    let event = completion(
        "real-attempt",
        "program",
        "succeeded",
        "summary",
        "first line\nsecond line",
    );
    let body = json!({"stream":true,"messages":[
        {"role":"assistant","tool_calls":[{"id":"parent","type":"function","function":{"name":"run_code","arguments":"{}"}}]},
        {"role":"tool","tool_call_id":"parent","content":json!({"id":"real-attempt","status":"running"}).to_string()},
        {"role":"user","content":format!("{}\n{}",event["content"][0]["text"].as_str().unwrap(),event["content"][1]["text"].as_str().unwrap())}
    ]});
    assert_eq!(
        pl_provider_fixture::observed_tool_output(&body, "parent").as_deref(),
        Some("first line\nsecond line")
    );
}

#[tokio::test]
async fn tool_scroll_answers_after_both_exact_process_results() {
    let fixture = FixtureServer::start(gui_tool_scroll_script(false, false))
        .await
        .unwrap();
    let client = reqwest::Client::new();
    let url = format!("{}/responses", fixture.base_url());
    let post = |input| {
        client
            .post(&url)
            .json(&json!({"stream":true,"input":input}))
            .send()
    };
    let prompt = json!({"role":"user","content":"Tool scroll short"});
    let wire = post(json!([prompt]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(wire.contains("scroll-call-short") && wire.contains("scroll-call-read-second"));
    let initial = fixture.live_status().consumed_steps;
    let [first_call, first_receipt] = program_call("scroll-call-short", "exact-first");
    let [second_call, second_receipt] = program_call("scroll-call-read-second", "exact-second");
    let result = r#"{"status":"exited","code":0}"#;
    let first = completion("exact-first", "program", "succeeded", "", result);
    let second = completion("exact-second", "program", "succeeded", "", result);
    let receipts = json!([
        prompt,
        first_call,
        first_receipt,
        second_call,
        second_receipt
    ]);
    let mut unrelated = receipts.clone();
    unrelated
        .as_array_mut()
        .unwrap()
        .push(completion("other", "program", "succeeded", "", result));
    for input in [receipts.clone(), unrelated] {
        assert_eq!(
            post(input).await.unwrap().status(),
            reqwest::StatusCode::BAD_REQUEST
        );
    }
    let mut partial = receipts.clone();
    partial.as_array_mut().unwrap().push(second);
    let wire = post(partial.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(wire.contains("response.completed"));
    assert!(!wire.contains("function_call") && !wire.contains("following paragraph"));
    assert_eq!(fixture.live_status().consumed_steps, initial);
    partial.as_array_mut().unwrap().push(first);
    let wire = post(partial)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(wire.contains("Tool scroll short following paragraph 0."));
    assert_eq!(
        fixture.shutdown().await.unwrap().consumed_steps,
        initial + 1
    );
}

#[tokio::test]
async fn websocket_program_continuation_binds_its_receipt_to_the_correlated_response() {
    use pl_provider_fixture::{RealtimeToolCall, ReplayExpectation, responses_tool_calls};

    let [call, receipt] = program_call("opaque-call", "opaque-task");
    let previous_response_id = "started";
    let protocol = Protocol::ResponsesWebSocket;
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            protocol,
            "Run once",
            0,
            Reply::WebSocket(responses_tool_calls(
                previous_response_id,
                "fixture-model",
                &[RealtimeToolCall {
                    item_id: "item",
                    call_id: "opaque-call",
                    name: "run_code",
                    arguments: "{}".into(),
                }],
            )),
        ),
        Step::tool_output(
            protocol,
            "opaque-call",
            "terminal marker",
            1,
            Reply::WebSocket(responses_text("accepted", "done", "fixture-model")),
        )
        .with_replay(ReplayExpectation {
            history: vec![call],
            previous_response_id: Some(previous_response_id.into()),
        }),
    ])
    .await
    .unwrap();
    let url = fixture.base_url().replace("http://", "ws://");
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("{url}/responses"))
        .await
        .unwrap();
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            json!({"stream":true,"input":[{"role":"user","content":"Run once"}]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    while let Some(frame) = socket.next().await {
        if frame
            .unwrap()
            .to_text()
            .unwrap()
            .contains("response.completed")
        {
            break;
        }
    }
    socket.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({"stream":true,"previous_response_id":previous_response_id,"input":[
            receipt, completion("opaque-task", "program", "succeeded", "summary", "terminal marker")
        ]}).to_string().into()
    )).await.unwrap();
    let mut frames = String::new();
    while let Some(frame) = socket.next().await {
        let frame = frame.unwrap();
        frames.push_str(frame.to_text().unwrap());
        if frames.contains("response.completed") || frames.contains("response.failed") {
            break;
        }
    }
    assert!(frames.contains("accepted"), "{frames}");
    socket.close(None).await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}
