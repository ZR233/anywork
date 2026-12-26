use pl_model::completion::{CompletionRequest, Message, MessageContent, MessageRole};
use pl_model::model::{CatalogModel, ModelTransportProfile};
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
    let mut model = CatalogModel::compatible("http-model");
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    model.spec.capabilities.web_search = true;
    pl_model::runtime::new_with_account_id("fixture", endpoint, model).unwrap()
}

#[tokio::test]
async fn rate_limited_route_warns_the_thread_and_recovers() {
    use any_agent::context::ContextContent;
    use any_agent::model::{Model, ModelRecoveryPhase};
    use any_agent::thread::{AttemptOutcome, CoreLiveEvent, ModelStepLimit, TurnInput};
    use pl_protocol::ProviderFailureKind;
    use pl_provider_fixture::fault::Scenario;
    use tokio::time::{Instant, timeout};

    let scenario = Scenario::from_json(include_bytes!(
        "../../../pl-provider-fixture/fixtures/regressions/responses-route-rate-limit.json"
    ))
    .unwrap();
    let fixture = FixtureServer::start(scenario.into_steps()).await.unwrap();
    let model = pl_model::runtime::ThreadModel::new(runtime(fixture.base_url(), false), None);
    let owner = crate::support::start("recover-route".into(), model.open_session().await.unwrap())
        .await
        .unwrap();
    let mut live = owner.subscribe_events();
    let started = Instant::now();
    let run = owner.run_turn(TurnInput {
        turn_id: "route-turn".into(),
        attempt_prefix: "route-attempt".into(),
        content: vec![ContextContent::Text {
            text: "recover rate limited route".into(),
        }],
        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
        cancellation: Default::default(),
    });
    let watch = async {
        loop {
            let batch = live.receiver.recv().await.unwrap();
            if let Some(status) = batch.events.iter().find_map(|event| match event {
                CoreLiveEvent::ModelRecovery { status, .. }
                    if status.phase == ModelRecoveryPhase::Waiting =>
                {
                    Some(status.clone())
                }
                _ => None,
            }) {
                break status;
            }
        }
    };
    let (turn, warning) = timeout(Duration::from_secs(10), async { tokio::join!(run, watch) })
        .await
        .expect("the Thread publishes the recovery warning and completes");
    assert_eq!(turn.unwrap().model_steps, 1);
    assert_eq!(warning.message.as_deref(), Some("route busy"));
    assert_eq!(warning.retry, 1);
    assert!(started.elapsed() >= Duration::from_millis(600));

    let effects = owner.effects().await.unwrap();
    let committed = effects
        .iter()
        .find_map(|effect| match &effect.attempt.as_ref()?.outcome {
            AttemptOutcome::Committed(output) => Some(output),
            _ => None,
        })
        .expect("the recovered attempt committed");
    let response = pl_model::runtime::model_response_receipt(committed)
        .unwrap()
        .unwrap()
        .response;
    assert_eq!(response.content.as_deref(), Some("route recovered"));
    assert_eq!(response.orchestration.transport_attempts, 2);
    let [warning] = response.observation.failed.as_slice() else {
        panic!("the committed response should retain the failed route");
    };
    let decision =
        pl_model::runtime::model_recovery_decision(warning.recovery.as_ref().unwrap()).unwrap();
    assert_eq!(decision.failure_kind, ProviderFailureKind::RateLimit);
    let provider = decision.provider_failure.unwrap();
    assert_eq!(provider.code.as_deref(), Some("route_rate_limit_exceeded"));
    assert_eq!(
        provider.context.request_id.as_deref(),
        Some("fixture-route-429")
    );
    assert_eq!(provider.retry.retry_after_ms(), Some(600));
    assert_eq!(
        response.observation.recovery.unwrap().phase,
        ModelRecoveryPhase::Recovered
    );

    owner.close().await.unwrap();
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body, records[1].body);
}

#[tokio::test]
async fn retry_publishes_each_api_call_without_waiting_for_a_consumer() {
    use any_agent::model::{ApiCallEvent, Model, ReceiptAdmissionError, ReceiptTicket};
    use any_agent::thread::ApiCallEventSink;

    #[derive(Debug)]
    struct Sink(tokio::sync::mpsc::Sender<ApiCallEvent>);
    impl ApiCallEventSink for Sink {
        fn try_admit_receipt(
            &self,
            event: ApiCallEvent,
        ) -> Result<ReceiptTicket, ReceiptAdmissionError> {
            let ticket = ReceiptTicket(event.generation as u64);
            self.0
                .try_send(event)
                .expect("two unconsumed call events fit");
            Ok(ticket)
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

pub(super) fn cancellable_request(
    prompts: &[&str],
    attempt: &str,
    cancellation: any_agent::model::CancellationToken,
) -> any_agent::model::ModelRequest {
    use any_agent::context::{ContextContent, ContextRecord, ContextSnapshot, ContextSource};
    use any_agent::model::{CacheScopeId, ModelRequest, ToolCallMode};

    ModelRequest {
        cache_scope_id: CacheScopeId::for_thread("request-cancellation"),
        thread_id: "request-cancellation".into(),
        turn_id: "same-turn".into(),
        attempt_id: attempt.into(),
        context: ContextSnapshot {
            revision: prompts.len() as u64,
            records: prompts
                .iter()
                .enumerate()
                .map(|(index, prompt)| ContextRecord {
                    tool_data: Default::default(),
                    id: format!("input-{index}"),
                    turn_id: Some("same-turn".into()),
                    source: ContextSource::User,
                    content: vec![ContextContent::Text {
                        text: (*prompt).into(),
                    }],
                    tool_calls: Vec::new(),
                })
                .collect::<Vec<_>>()
                .into(),
        },
        tools: Default::default(),
        tool_call_mode: ToolCallMode::Sequential,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation,
        stream: None,
    }
}

#[tokio::test]
async fn request_token_cancels_http_first_packet_and_backoff_without_old_retries() {
    use any_agent::model::{
        CancellationToken, ModelFactory, ModelFailureKind, ModelRecoveryPhase, ModelStreamSender,
    };
    use pl_provider_fixture::ReplyStage;
    use std::{future::Future, task::Poll};

    for backoff in [false, true] {
        let first_packet = ReplyStage::new();
        let old_reply = if backoff {
            Reply::HttpErrorWithRetryAfter {
                status: 429,
                code: "rate_limit_exceeded".into(),
                message: "wait before retry".into(),
                retry_after_ms: 30_000,
            }
        } else {
            first_packet.gated(
                vec![],
                responses_text("obsolete HTTP answer", "obsolete-http", "http-model"),
            )
        };
        let fixture = FixtureServer::start(vec![
            Step::prompt(Protocol::ResponsesHttp, "original request", 0, old_reply),
            Step::prompt(
                Protocol::ResponsesHttp,
                "replacement request",
                1,
                Reply::Sse(responses_text(
                    "fresh HTTP answer",
                    "fresh-http",
                    "http-model",
                )),
            ),
        ])
        .await
        .unwrap();
        let mut session = ModelFactory::new(pl_model::runtime::ThreadModel::new(
            runtime(fixture.base_url(), false),
            None,
        ))
        .open_session()
        .await
        .unwrap();
        let token = CancellationToken::new();
        let stream = ModelStreamSender::detached(1024 * 1024);
        let mut request = cancellable_request(&["original request"], "old-http", token.clone());
        request.stream = Some(stream.clone());
        let call = session.prepare(request).await.unwrap();
        let invocation = call.execute();
        tokio::pin!(invocation);
        tokio::time::timeout(Duration::from_secs(5), async {
            if backoff {
                // Poll the real call until it parks in retry backoff. No timer or scheduler
                // yield is used to guess whether the HTTP error has been processed.
                futures::future::poll_fn(|cx| {
                    if let Poll::Ready(result) = invocation.as_mut().poll(cx) {
                        panic!("HTTP call ended before backoff: {result:?}");
                    }
                    if stream.latest().observation().recovery.as_ref().is_some_and(
                        |recovery| recovery.phase == ModelRecoveryPhase::Waiting,
                    ) {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
            } else {
                tokio::select! {
                    result = &mut invocation => panic!("HTTP call ended before first packet: {result:?}"),
                    () = first_packet.wait_reached() => {},
                }
            }
        })
        .await
        .unwrap();
        assert!(stream.latest().parts().is_empty());
        tokio::time::pause();
        token.cancel();
        let error = tokio::time::timeout(Duration::from_secs(1), &mut invocation)
            .await
            .expect("request cancellation must not wait for the retry/first packet")
            .unwrap_err();
        assert_eq!(error.kind, ModelFailureKind::Cancelled);
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        assert_eq!(fixture.recorded().len(), 1, "old request must not retry");
        first_packet.release();

        let next = session
            .prepare(cancellable_request(
                &["original request", "replacement request"],
                "next-http",
                CancellationToken::new(),
            ))
            .await
            .unwrap()
            .execute()
            .await
            .unwrap();
        let receipt = pl_model::runtime::model_response_receipt(&next)
            .unwrap()
            .unwrap();
        assert_eq!(
            receipt.response.content.as_deref(),
            Some("fresh HTTP answer")
        );
        assert_eq!(receipt.response.orchestration.transport_attempts, 1);
        session.close().await.unwrap();
        let records = fixture.finish().await.unwrap();
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|record| record.accepted));
        assert_eq!(records[1].body["model"], "http-model");
        assert_eq!(records[1].body["stream"], true);
        assert!(records[1].body.get("previous_response_id").is_none());
        assert_eq!(
            records[1].body["input"],
            json!([
                {"type":"message","role":"developer","content":[{"type":"input_text","text":"Call at most one tool in each model response. Wait for its result before making another tool call."}]},
                {"type":"message","role":"user","content":[{"type":"input_text","text":"original request"}]},
                {"type":"message","role":"user","content":[{"type":"input_text","text":"replacement request"}]},
            ])
        );
    }
}
