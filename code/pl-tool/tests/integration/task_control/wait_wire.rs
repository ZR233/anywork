use super::{WaitPlanScenario, check_wait_plan, wait_plan_calls};
use pl_core::model::ModelFactory;
use pl_model::{
    model::{ModelDefinition, ModelTransportProfile, bundled_model_definition},
    protocol::providers::{gemini::gemini_api_endpoint, openai::compatible_endpoint},
    runtime::{ThreadModel, new_with_account_id},
};
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_output_text, responses_text,
    responses_tool_calls,
};
use serde_json::{Value, json};

#[tokio::test]
async fn responses_http_pairs_interrupted_batch_in_provider_order() {
    check_responses(
        Protocol::ResponsesHttp,
        ModelTransportProfile::responses_http(),
    )
    .await;
}

#[tokio::test]
async fn responses_websocket_pairs_interrupted_batch_in_continuation_suffix() {
    check_responses(
        Protocol::ResponsesWebSocket,
        ModelTransportProfile::responses_websocket(),
    )
    .await;
}

async fn check_responses(protocol: Protocol, transport: ModelTransportProfile) {
    let (scenario, final_input) = match protocol {
        Protocol::ResponsesHttp => (WaitPlanScenario::CancelPreparation, "include a summary"),
        Protocol::ResponsesWebSocket => (WaitPlanScenario::Waiting, "use only B"),
        _ => unreachable!("Responses fixture"),
    };
    let calls = wait_plan_calls().map(|(id, tool, arguments)| RealtimeToolCall {
        item_id: id,
        call_id: id,
        name: tool,
        arguments: arguments.to_string(),
    });
    let wrap = |events| match protocol {
        Protocol::ResponsesHttp => Reply::Sse(events),
        Protocol::ResponsesWebSocket => Reply::WebSocket(events),
        _ => unreachable!("Responses fixture"),
    };
    let mut steps = vec![Step::prompt(
        protocol,
        "start the batch",
        0,
        wrap(responses_tool_calls(
            "preceding-batch",
            "fixture-model",
            &calls,
        )),
    )];
    if protocol == Protocol::ResponsesHttp {
        steps.push(Step::prompt(
            protocol,
            final_input,
            1,
            Reply::HttpErrorWithRetryAfter {
                status: 429,
                code: "rate_limit_exceeded".into(),
                message: "retry the redirected request".into(),
                retry_after_ms: 0,
            },
        ));
    }
    steps.push(Step::prompt(
        protocol,
        final_input,
        steps.len(),
        wrap(responses_text("verified", "redirected", "fixture-model")),
    ));
    let fixture = FixtureServer::start(steps).await.unwrap();
    let mut model = ModelDefinition::compatible("fixture-model");
    model.extra.binding.set_transport(transport);
    let runtime = new_with_account_id(
        "fixture",
        compatible_endpoint("fixture", fixture.base_url()),
        model,
    )
    .unwrap();
    let session = ModelFactory::new(ThreadModel::new(runtime, None).with_in_memory_settlement())
        .open_session()
        .await
        .unwrap();
    check_wait_plan(scenario, Some(session)).await;

    let recorded = fixture.finish().await.unwrap();
    let body = &recorded[1].body;
    let input = body["input"].as_array().unwrap();
    let outputs = if protocol == Protocol::ResponsesWebSocket {
        assert_eq!(body["previous_response_id"], "preceding-batch");
        assert!(recorded[0].body.get("previous_response_id").is_none());
        assert_eq!(input[0]["type"], "function_call_output");
        input
    } else {
        assert!(body.get("previous_response_id").is_none());
        assert_eq!(
            recorded[2].body["input"], body["input"],
            "retry must use the same committed context"
        );
        let text = serde_json::to_string(input).unwrap();
        assert!(text.find("use only B").unwrap() < text.find("include a summary").unwrap());
        let first = input
            .iter()
            .position(|item| item["type"] == "function_call")
            .unwrap();
        for (item, call) in input[first..first + 4].iter().zip(&calls) {
            assert_eq!(item["type"], "function_call");
            assert_eq!(item["call_id"], call.call_id);
            assert_eq!(item["name"], call.name);
        }
        &input[first + 4..]
    };
    for (item, call) in outputs[..4].iter().zip(&calls) {
        assert_eq!(item["type"], "function_call_output");
        assert_eq!(item["call_id"], call.call_id);
    }
    let receipts: [_; 4] =
        std::array::from_fn(|i| responses_output_text(&outputs[i]["output"]).unwrap());
    assert_receipts(receipts.each_ref().map(AsRef::as_ref));
    assert!(
        outputs[4..]
            .iter()
            .all(|item| item["type"] != "function_call_output")
    );
    assert_redirect(&outputs[4..]);
}

#[tokio::test]
async fn gemini_pairs_interrupted_batch_in_function_response_order() {
    use axum::{Json, Router, routing::post};
    use std::sync::{Arc, Mutex};
    use tokio::{net::TcpListener, sync::oneshot};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1beta", listener.local_addr().unwrap());
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let requests = recorded.clone();
    let calls = wait_plan_calls().map(
        |(id, tool, arguments)| json!({"functionCall":{"id":id,"name":tool,"args":arguments}}),
    );
    let model_calls = calls.clone();
    let app = Router::new().route(
        "/v1beta/models/gemini-4-hydrogen:streamGenerateContent",
        post(move |Json(body): Json<Value>| {
            let requests = requests.clone();
            let calls = model_calls.clone();
            async move {
                let mut requests = requests.lock().unwrap();
                let parts = if requests.is_empty() {
                    json!(calls)
                } else {
                    json!([{"text":"verified"}])
                };
                requests.push(body);
                let reply = json!({
                    "candidates":[{"content":{"role":"model","parts":parts},"finishReason":"STOP"}]
                });
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {reply}\n\n"),
                )
            }
        }),
    );
    let (stop, stopped) = oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    let model = bundled_model_definition("gemini")
        .unwrap()
        .models
        .into_iter()
        .find(|model| model.base.slug == "gemini-4-hydrogen")
        .unwrap();
    let mut endpoint = gemini_api_endpoint(Some(base_url));
    endpoint.bearer_token = Some("synthetic-key".into());
    let runtime = new_with_account_id("fixture", endpoint, model).unwrap();
    let session = ModelFactory::new(ThreadModel::new(runtime, None).with_in_memory_settlement())
        .open_session()
        .await
        .unwrap();
    check_wait_plan(WaitPlanScenario::Waiting, Some(session)).await;
    stop.send(()).unwrap();
    server.await.unwrap();

    let recorded = recorded.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    let contents = recorded[1]["contents"].as_array().unwrap();
    let batch = contents
        .iter()
        .position(|item| item["role"] == "model")
        .unwrap();
    assert_eq!(contents[batch]["parts"], json!(calls));
    let suffix = &contents[batch + 1..];
    let parts = suffix
        .iter()
        .flat_map(|message| message["parts"].as_array().unwrap())
        .collect::<Vec<_>>();
    for (part, (id, tool, _)) in parts[..4].iter().zip(wait_plan_calls()) {
        let item = &part["functionResponse"];
        assert_eq!(item["id"], id);
        assert_eq!(item["name"], tool);
    }
    assert_receipts(std::array::from_fn(|i| {
        parts[i]["functionResponse"]["response"]["result"]
            .as_str()
            .unwrap()
    }));
    assert!(
        parts[4..]
            .iter()
            .all(|part| part.get("functionResponse").is_none())
    );
    assert_redirect(suffix);
}

fn assert_receipts(receipts: [&str; 4]) {
    for receipt in &receipts[..2] {
        assert!(receipt.contains("scheduled"), "{receipt}");
    }
    assert!(
        receipts[2].contains("interrupted_by_input"),
        "{}",
        receipts[2]
    );
    assert!(receipts[3].contains("skipped"), "{}", receipts[3]);
    assert!(
        receipts[3].contains("interrupted_by_input"),
        "{}",
        receipts[3]
    );
}

fn assert_redirect(suffix: &[Value]) {
    let text = serde_json::to_string(suffix).unwrap();
    assert_eq!(text.matches("result-b").count(), 1, "{text}");
    assert!(!text.contains("result-a"), "{text}");
    assert!(
        text.find("result-b").unwrap() < text.find("use only B").unwrap(),
        "{text}"
    );
}
