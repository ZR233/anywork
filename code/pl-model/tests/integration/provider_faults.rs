//! Production client contracts exercised against declarative regression cases.

use std::time::Duration;

use pl_model::{
    completion::{
        AssistantReplay, CompletionFailure, CompletionRequest, CompletionResponse, Message,
        MessageContent, MessageRole,
    },
    model::{CatalogModel, ModelTransportProfile},
    protocol::providers::openai,
    runtime::{
        ModelInvocationContext, ModelRuntime, ModelSession, model_recovery_decision,
        new_with_account_id,
    },
};
use pl_model_types::model::ModelRecoveryPhase;
use pl_protocol::{ProviderFailureKind, ProviderFailureStage, ProviderRecovery, RetryDisposition};
use pl_provider_fixture::{FixtureServer, fault::Scenario};
use tokio::time::timeout;

const MODEL: &str = "recovery-model";
const CASE_DEADLINE: Duration = Duration::from_secs(10);

#[tokio::test]
async fn broken_sse_transport_retries_and_complete_malformed_data_stops() {
    let fixture = start(include_bytes!(
        "../../../pl-provider-fixture/fixtures/regressions/chat-stream-broken-and-malformed.json"
    ))
    .await;
    let mut model = CatalogModel::compatible(MODEL);
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::chat_completions_http());
    let runtime = new_with_account_id(
        "fixture",
        openai::compatible_endpoint("fixture", fixture.base_url()),
        model,
    )
    .unwrap();
    let failure = complete(
        &runtime,
        request("distinguish stream faults"),
        &ModelSession::default(),
    )
    .await
    .unwrap_err();
    let provider = failure.source.provider_failure_ref().unwrap();
    assert_eq!(provider.kind, ProviderFailureKind::Protocol);
    assert_eq!(provider.retry, RetryDisposition::Permanent);

    let progress = failure.partial_progress.unwrap();
    let observation = progress.observation();
    assert_eq!(
        observation.recovery.as_ref().unwrap().phase,
        ModelRecoveryPhase::Failed
    );
    let [warning] = observation.failed.as_slice() else {
        panic!("expected the disconnected attempt to remain visible");
    };
    let abandoned: String = warning.parts.iter().map(|part| part.text()).collect();
    assert_eq!(abandoned, "partial");
    let decision = model_recovery_decision(warning.recovery.as_ref().unwrap()).unwrap();
    assert_eq!(decision.retry, 1);
    assert_eq!(decision.failure_kind, ProviderFailureKind::Transport);
    let disconnected = decision.provider_failure.unwrap();
    assert_eq!(disconnected.context.stage, ProviderFailureStage::Stream);
    assert_eq!(
        disconnected.context.request_id.as_deref(),
        Some("fixture-interrupted-stream")
    );

    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body, records[1].body);
}

#[tokio::test]
async fn expired_websocket_continuation_replays_full_frozen_history() {
    let fixture = start(include_bytes!(
        "../../../pl-provider-fixture/fixtures/regressions/responses-expired-continuation.json"
    ))
    .await;
    let mut model = CatalogModel::compatible(MODEL);
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_websocket());
    let runtime =
        new_with_account_id("fixture", openai::endpoint(Some(fixture.base_url())), model).unwrap();
    let session = ModelSession::default();
    let first = complete(&runtime, request("first"), &session)
        .await
        .unwrap();
    let mut next = request("first");
    next.append_response(&first).unwrap();
    next.input.extend(request("second").input);
    let response = complete(&runtime, next, &session).await.unwrap();
    session.close().await.unwrap();

    assert_eq!(response.content.as_deref(), Some("two"));
    assert_eq!(response.orchestration.continuation_invalid, 1);
    let [warning] = response.observation.failed.as_slice() else {
        panic!("expected the expired continuation warning");
    };
    let decision = model_recovery_decision(warning.recovery.as_ref().unwrap()).unwrap();
    assert_eq!(decision.recovery, ProviderRecovery::FullContext);
    assert_eq!(
        decision.provider_failure.unwrap().code.as_deref(),
        Some("previous_response_not_found")
    );

    let records = fixture.finish().await.unwrap();
    let continuation = &records[1].body;
    let replay = &records[2].body;
    assert_eq!(continuation["previous_response_id"], "ws-first");
    assert_eq!(continuation["input"].as_array().unwrap().len(), 1);
    assert!(replay.get("previous_response_id").is_none());
    assert_eq!(replay["input"].as_array().unwrap().len(), 3);
    let AssistantReplay::Responses { output } = first.replay.unwrap() else {
        panic!("Responses completion must retain native replay");
    };
    assert_eq!(replay["input"][0], records[0].body["input"][0]);
    assert_eq!(replay["input"][1], output[0]);
    assert_eq!(replay["input"][2], continuation["input"][0]);
}

async fn start(case: &[u8]) -> FixtureServer {
    let scenario = Scenario::from_json(case).expect("parse regression fixture");
    FixtureServer::start(scenario.into_steps()).await.unwrap()
}

async fn complete(
    runtime: &ModelRuntime,
    request: CompletionRequest,
    session: &ModelSession,
) -> Result<CompletionResponse, CompletionFailure> {
    timeout(
        CASE_DEADLINE,
        runtime.complete(request, ModelInvocationContext::new(session.clone())),
    )
    .await
    .expect("fault case terminates")
}

fn request(prompt: &str) -> CompletionRequest {
    CompletionRequest::builder()
        .messages(vec![Message {
            presentation: Default::default(),
            role: MessageRole::User,
            content: MessageContent::text(prompt),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build()
}
