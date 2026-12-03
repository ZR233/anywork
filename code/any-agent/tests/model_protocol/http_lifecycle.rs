use pl_model::completion::{CompletionRequest, Message, MessageContent, MessageRole};
use pl_model::model::{ModelDefinition, ModelTransportProfile};
use pl_model::runtime::{ModelInvocationContext, ModelRuntime, ModelSession};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn request() -> CompletionRequest {
    CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text("continue"),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build()
}

fn runtime(base: String, native: bool) -> ModelRuntime {
    let mut endpoint = pl_model::protocol::providers::openai::compatible_endpoint("fixture", base);
    endpoint.service_capabilities.remote_compaction = native;
    runtime_with_endpoint(endpoint)
}

fn runtime_with_endpoint(endpoint: pl_model::protocol::ProtocolEndpoint) -> ModelRuntime {
    let mut model = ModelDefinition::compatible("http-model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    model.extra.capabilities.web_search = true;
    pl_model::runtime::new_with_account_id("fixture", endpoint, model).unwrap()
}

#[tokio::test]
async fn retry_publishes_each_api_call_without_waiting_for_a_consumer() {
    use any_agent::model::{ApiCallEvent, Model};
    use any_agent::thread::ApiCallEventSink;

    #[derive(Debug)]
    struct Sink(tokio::sync::mpsc::Sender<ApiCallEvent>);
    impl ApiCallEventSink for Sink {
        fn publish(&self, event: ApiCallEvent) {
            self.0
                .try_send(event)
                .expect("two unconsumed call events fit");
        }
    }

    let failed = json!({
        "type":"response.failed", "response":{"id":"failed", "status":"failed",
            "usage":{"input_tokens":11,"output_tokens":3,"total_tokens":14},
            "error":{"code":"upstream_error","message":"transient","retry_after_ms":1}},
    });
    let mut recovered = responses_text("recovered", "success", "http-model");
    recovered.last_mut().unwrap()["response"]["usage"] =
        json!({"input_tokens":5,"output_tokens":3,"total_tokens":8});
    let fixture = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "continue",
            0,
            Reply::Sse(vec![failed]),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "continue",
            1,
            Reply::Sse(recovered),
        ),
    ])
    .await
    .unwrap();
    let runtime = runtime(fixture.base_url(), false);
    let model = pl_model::runtime::ThreadModel::new(runtime.clone(), None);
    let owner = crate::support::start("api-calls".into(), model.open_session().await.unwrap())
        .await
        .unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(2);
    owner.install_api_call_sink(Arc::new(Sink(sender)));
    let port = owner.begin_auxiliary_model_call(None).await.unwrap();
    let session = ModelSession::default();
    let context = ModelInvocationContext::new(session.clone()).with_call_port("title", port);
    let response =
        tokio::time::timeout(Duration::from_secs(5), runtime.complete(request(), context))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(response.content.as_deref(), Some("recovered"));
    let mut ids = Vec::new();
    for (generation, tokens) in [(0, 14), (1, 8)] {
        let event = receiver.try_recv().unwrap();
        let receipt = pl_model::runtime::model_sub_attempt_receipt(&event).unwrap();
        assert_eq!(receipt.generation, generation);
        assert_eq!(receipt.billing.accounting.usage.total_tokens, Some(tokens));
        ids.push(receipt.billing.inference_id);
    }
    assert_ne!(ids[0], ids[1]);
    session.close().await.unwrap();
    owner.close().await.unwrap();
    assert_eq!(fixture.finish().await.unwrap().len(), 2);
}

#[tokio::test]
async fn context_compaction_resumes_the_original_retry_budget() {
    use any_agent::context::{ContextContent, ContextRecord, ContextSource};
    use any_agent::model::{CancellationToken, Model};
    use any_agent::thread::{
        ContextReplacementReason, ModelStepLimit, ReplaceContext, ThreadError, TurnInput,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
        },
    };

    #[derive(Debug)]
    struct RemoveOldInput;
    impl ContextPreparationHook for RemoveOldInput {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            if !request.force_compaction {
                return ContextPreparation::Unchanged;
            }
            let records = request
                .committed_context
                .records
                .iter()
                .filter(|record| record.turn_id.is_some())
                .cloned()
                .collect();
            ContextPreparation::Prepared {
                inputs: Default::default(),
                instruction_binding: None,
                rejected_mutations: Vec::new(),
                replacement: Some(ReplaceContext {
                    expected_revision: request.committed_context.revision,
                    reason: ContextReplacementReason::Compaction,
                    records,
                }),
                facts: request.current_facts.to_vec(),
                mutations: Vec::new(),
                excluded_tool_ids: Vec::new(),
            }
        }
    }

    let fixture = FixtureServer::start((0..6).map(|index| {
        let code = if index == 4 { "context_length_exceeded" } else { "rate_limit_exceeded" };
        Step::prompt(Protocol::ResponsesHttp, "continue", index, Reply::Sse(vec![json!({
            "type": "error", "error": {"code": code, "message": code, "retry_after_ms": 0},
        })]))
    }).collect()).await.unwrap();
    let route = runtime(fixture.base_url(), false);
    let assembled = ModelRuntime::bind_with_files(
        route.account_id(),
        route.endpoint().clone(),
        route.model().clone(),
        &pl_model_openai_wire::OPENAI_WIRE_CODEC,
        pl_model_openai::adapter::ADAPTER.error_policy,
        pl_model_openai::adapter::ADAPTER.files,
    )
    .unwrap();
    let model = pl_model::runtime::ThreadModel::new(assembled, None);
    let thread =
        crate::support::start("context-budget".into(), model.open_session().await.unwrap())
            .await
            .unwrap();
    thread
        .replace_context(ReplaceContext {
            expected_revision: 0,
            reason: ContextReplacementReason::Rebuild,
            records: vec![ContextRecord {
                tool_data: Default::default(),
                id: "old-input".into(),
                turn_id: None,
                source: ContextSource::User,
                content: vec![ContextContent::Text {
                    text: "old context ".repeat(200).into(),
                }],
                tool_calls: Vec::new(),
            }],
        })
        .await
        .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(RemoveOldInput)))
        .await
        .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        thread.run_turn(TurnInput {
            turn_id: "context-turn".into(),
            attempt_prefix: "context-attempt".into(),
            content: vec![ContextContent::Text {
                text: "continue".into(),
            }],
            max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
            cancellation: CancellationToken::new(),
        }),
    )
    .await
    .unwrap()
    .unwrap_err();
    let ThreadError::Model(error) = result else {
        panic!("unexpected result: {result:?}");
    };
    let receipt = pl_model::runtime::model_failure_receipt(&error)
        .unwrap()
        .unwrap();
    assert_eq!(
        receipt.recovery_stop,
        Some(pl_model::runtime::ModelRecoveryStopReason::BudgetExhausted)
    );
    assert_eq!(receipt.retry_count, Some(5));
    assert_eq!(fixture.finish().await.unwrap().len(), 6);
    thread.close().await.unwrap();
}
