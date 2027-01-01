mod websocket;

use super::chatgpt_tests::fixture_for;
use crate::completion::{CompletionRequest, Message, MessageContent, MessageRole};
use crate::runtime::{
    ModelInvocationContext, ModelRuntime, ModelTurnClient, ModelTurnOptions, ModelTurnRequest,
    TextSummaryRequest,
};
use pl_model_wire::authorization::EndpointAuthorization;
use pl_model_wire::protocol::chatgpt::RESOURCE;
use pl_protocol::PureError;
use pl_protocol::credential::{BearerCredential, TokenFuture};
use reqwest::Url;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct FixtureCredential;

impl BearerCredential for FixtureCredential {
    fn registration_id(&self) -> &str {
        "wire-generation"
    }

    fn workspace_id(&self) -> Option<&str> {
        None
    }

    fn token<'a>(&'a self, resource: &'a str) -> TokenFuture<'a> {
        assert_eq!(resource, RESOURCE);
        Box::pin(std::future::ready(Ok("synthetic-access".into())))
    }
}

fn wire_fixture(subscription: bool, listener: &TcpListener) -> (tempfile::TempDir, ModelRuntime) {
    let (dir, mut runtime) = fixture_for(subscription);
    assert_eq!(runtime.endpoint.base_url, RESOURCE);
    runtime.error_policy = pl_model_openai::adapter::ADAPTER.error_policy;
    runtime.http_fixture_origin =
        Some(Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap());
    if subscription {
        // These fixtures exercise the explicitly selected HTTP path.
        runtime.model.spec.binding.default_connection_mode = crate::protocol::ConnectionMode::Http;
        runtime.endpoint.authorization = Some(EndpointAuthorization::new(FixtureCredential));
    }
    (dir, runtime)
}

#[tokio::test]
async fn request_observer_reports_quota_and_success_without_non_quota_or_unsent_noise() {
    use crate::runtime::{ModelInvocationGuard, ModelRequestObserver};
    use pl_protocol::{ProviderFailure, ProviderFailureKind};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Recorder {
        begins: AtomicUsize,
        successes: AtomicUsize,
        failures: Mutex<Vec<ProviderFailure>>,
    }

    struct Guard(Arc<Recorder>);

    impl ModelInvocationGuard for Guard {
        fn record_failure<'a>(
            &'a self,
            failure: &'a ProviderFailure,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            self.0.failures.lock().unwrap().push(failure.clone());
            Box::pin(std::future::ready(()))
        }

        fn record_success(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            self.0.successes.fetch_add(1, Ordering::SeqCst);
            Box::pin(std::future::ready(()))
        }
    }

    struct SharedObserver(Arc<Recorder>);

    impl ModelRequestObserver for SharedObserver {
        fn begin(&self) -> Option<Box<dyn ModelInvocationGuard>> {
            self.0.begins.fetch_add(1, Ordering::SeqCst);
            Some(Box::new(Guard(self.0.clone())))
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, base_runtime) = wire_fixture(true, &listener);

    // 1. Unsent request_admission rejection must not invoke begin/success/failure.
    let unsent = Arc::new(Recorder::default());
    let rejected = base_runtime
        .clone()
        .with_request_observer(Arc::new(SharedObserver(unsent.clone())))
        .with_request_admission(Arc::new(|| Err(PureError::ConfigError("blocked".into()))));
    assert!(
        rejected
            .complete(prompt(), ModelInvocationContext::default())
            .await
            .is_err()
    );
    assert_eq!(unsent.begins.load(Ordering::SeqCst), 0);
    assert_eq!(unsent.successes.load(Ordering::SeqCst), 0);
    assert!(unsent.failures.lock().unwrap().is_empty());

    // 2. HTTP 429 insufficient_quota records the structured Quota failure untouched.
    let http_quota = Arc::new(Recorder::default());
    let runtime = base_runtime
        .clone()
        .with_request_observer(Arc::new(SharedObserver(http_quota.clone())));
    let (result, _) = tokio::join!(
        runtime.complete(prompt(), ModelInvocationContext::default()),
        reply(
            &listener,
            "429 Too Many Requests",
            Some("application/json"),
            r#"{"error":{"code":"insufficient_quota","message":"quota exhausted"}}"#,
        ),
    );
    let error = result.unwrap_err();
    assert_eq!(
        error.source.provider_failure_ref().map(|f| f.kind),
        Some(ProviderFailureKind::Quota)
    );
    assert_eq!(http_quota.begins.load(Ordering::SeqCst), 1);
    assert_eq!(http_quota.successes.load(Ordering::SeqCst), 0);
    {
        let failures = http_quota.failures.lock().unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].code.as_deref(), Some("insufficient_quota"));
        assert_eq!(failures[0].reported_wait_ms, Some(1));
    }

    // 3. SSE response.failed with usage_limit_reached records the Quota failure.
    let sse_quota = Arc::new(Recorder::default());
    let runtime = base_runtime
        .clone()
        .with_request_observer(Arc::new(SharedObserver(sse_quota.clone())));
    let sse_body = format!(
        "data: {}\n\n",
        serde_json::json!({
            "type": "response.failed",
            "response": {
                "id": "resp-quota",
                "error": {
                    "code": "usage_limit_reached",
                    "message": "usage limit reached"
                }
            }
        })
    );
    let (result, _) = tokio::join!(
        runtime.complete(prompt(), ModelInvocationContext::default()),
        reply(&listener, "200 OK", Some("text/event-stream"), &sse_body),
    );
    let error = result.unwrap_err();
    assert_eq!(
        error.source.provider_failure_ref().map(|f| f.kind),
        Some(ProviderFailureKind::Quota)
    );
    assert_eq!(sse_quota.begins.load(Ordering::SeqCst), 1);
    assert_eq!(sse_quota.successes.load(Ordering::SeqCst), 0);
    {
        let failures = sse_quota.failures.lock().unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].code.as_deref(), Some("usage_limit_reached"));
    }

    // 4. Non-quota 429 rate_limit_exceeded followed by 200 OK records zero failures and one success.
    let rate_limit_then_ok = Arc::new(Recorder::default());
    let runtime =
        base_runtime.with_request_observer(Arc::new(SharedObserver(rate_limit_then_ok.clone())));
    let (result, _) = tokio::join!(
        runtime.complete(prompt(), ModelInvocationContext::default()),
        async {
            reply(
                &listener,
                "429 Too Many Requests",
                Some("application/json"),
                r#"{"error":{"code":"rate_limit_exceeded","message":"slow down"}}"#,
            )
            .await;
            record(&listener, false).await;
        },
    );
    assert!(result.is_ok());
    assert_eq!(rate_limit_then_ok.begins.load(Ordering::SeqCst), 1);
    assert_eq!(rate_limit_then_ok.successes.load(Ordering::SeqCst), 1);
    assert!(rate_limit_then_ok.failures.lock().unwrap().is_empty());
}

#[tokio::test]
async fn official_http_does_not_replay_an_ambiguous_post() {
    for subscription in [true, false] {
        for (status, body, expected_status) in [
            ("503 Service Unavailable", "", 503),
            (
                "503 Service Unavailable",
                r#"{"error":{"code":"server_error"}}"#,
                503,
            ),
            ("502 Bad Gateway", "", 502),
            ("408 Request Timeout", "", 408),
            (
                "499 Client Closed Request",
                r#"{"error":{"code":"request_timeout"}}"#,
                499,
            ),
            ("504 Gateway Timeout", "", 504),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (_temp, mut runtime) = wire_fixture(subscription, &listener);
            runtime.model.spec.binding.default_connection_mode =
                crate::protocol::ConnectionMode::Http;
            if !subscription {
                runtime.endpoint.bearer_token = Some("api-key-fixture".into());
            }
            let mut report = super::InvocationReport::default();
            let failure = no_second_post(
                &listener,
                runtime.complete_with_report(
                    prompt(),
                    ModelInvocationContext::default(),
                    &mut report,
                ),
                status,
                Some("application/json"),
                body,
            )
            .await
            .unwrap_err();
            assert_eq!(failure.settlements.len(), 1);
            assert_eq!(
                failure.source.provider_failure_ref().unwrap().http_status,
                Some(expected_status)
            );
            assert_eq!(
                report.stop,
                Some(crate::runtime::ModelRecoveryStopReason::SideEffects)
            );
        }
    }
}

#[tokio::test]
async fn compatible_gateway_http_keeps_retrying_a_retryable_server_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = wire_fixture(false, &listener);
    runtime.endpoint.base_url = "https://gateway.fixture.invalid/v1".into();
    runtime.model.spec.binding.default_connection_mode = crate::protocol::ConnectionMode::Http;
    runtime.endpoint.bearer_token = Some("api-key-fixture".into());
    let (result, first_request, second_request) = tokio::time::timeout(
        Duration::from_secs(5),
        async {
            let (result, (first_request, second_request)) = tokio::join!(
                runtime.complete(prompt(), ModelInvocationContext::default()),
                async {
                    let first = reply(
                        &listener,
                        "503 Service Unavailable",
                        Some("application/json"),
                        r#"{"error":{"code":"server_error","message":"retryable gateway failure"}}"#,
                    )
                    .await;
                    let second = record(&listener, false).await;
                    (first, second)
                }
            );
            (result, first_request, second_request)
        },
    )
    .await
    .expect("compatible gateway retry did not finish");
    assert_eq!(result.unwrap().content.as_deref(), Some("fixture output"));
    assert!(first_request.starts_with("POST /v1/responses HTTP/1.1\r\n"));
    assert!(second_request.starts_with("POST /v1/responses HTTP/1.1\r\n"));
}

#[tokio::test]
async fn official_api_key_does_not_use_subscription_only_refusal_codes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = wire_fixture(false, &listener);
    runtime.model.spec.binding.default_connection_mode = crate::protocol::ConnectionMode::Http;
    runtime.endpoint.bearer_token = Some("api-key-fixture".into());
    let mut report = super::InvocationReport::default();
    let failure = no_second_post(
        &listener,
        runtime.complete_with_report(prompt(), ModelInvocationContext::default(), &mut report),
        "503 Service Unavailable",
        Some("application/json"),
        r#"{"error":{"code":"subscription_sharing_usage_unavailable"}}"#,
    )
    .await
    .unwrap_err();
    assert_eq!(failure.settlements.len(), 1);
    assert_eq!(
        failure.source.provider_failure_ref().unwrap().http_status,
        Some(503)
    );
    assert_eq!(
        report.stop,
        Some(crate::runtime::ModelRecoveryStopReason::SideEffects)
    );
}

#[tokio::test]
async fn siwc_http_retries_both_explicit_subscription_service_refusals() {
    for code in [
        "subscription_sharing_usage_unavailable",
        "subscription_sharing_user_unavailable",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, runtime) = wire_fixture(true, &listener);
        let body = format!(r#"{{"error":{{"code":"{code}"}}}}"#);
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                runtime.complete(prompt(), ModelInvocationContext::default()),
                async {
                    reply(
                        &listener,
                        "503 Service Unavailable",
                        Some("application/json"),
                        &body,
                    )
                    .await;
                    record(&listener, false).await;
                }
            )
            .0
        })
        .await
        .expect("confirmed refusal must retry")
        .unwrap();
        assert_eq!(result.settlements.len(), 2);
        assert_eq!(result.content.as_deref(), Some("fixture output"));
    }
}

#[tokio::test]
async fn official_http_only_a_first_frame_context_rejection_opens_the_compaction_path() {
    use crate::completion::CompletionTraceContext;
    use crate::runtime::ModelRecoveryStopReason::{ContextCompactionRequired, SideEffects};
    use pl_model_types::model::ModelStreamSender;
    use pl_protocol::ProviderFailureKind;
    use serde_json::json;

    let rejection =
        json!({"type":"error","error":{"code":"context_length_exceeded","message":"too large"}});
    let created =
        json!({"type":"response.created","response":{"id":"started","model":"fixture-model"}});
    let with_usage = json!({"type":"error","error":{"code":"context_length_exceeded"},
        "usage":{"input_tokens":8,"output_tokens":1,"total_tokens":9}});
    let mut with_output =
        pl_provider_fixture::responses_text("accepted text", "started", "fixture-model");
    assert_eq!(with_output.pop().unwrap()["type"], "response.completed");
    let interrupted = with_output.clone();
    with_output.push(rejection.clone());

    for subscription in [true, false] {
        for (case, events, expected_stop) in [
            (
                "first frame",
                vec![rejection.clone()],
                ContextCompactionRequired,
            ),
            (
                "after acceptance",
                vec![created.clone(), rejection.clone()],
                SideEffects,
            ),
            (
                "after ignored frame",
                vec![json!({"type":"fixture.ignored"}), rejection.clone()],
                SideEffects,
            ),
            (
                "failure frame with usage",
                vec![with_usage.clone()],
                SideEffects,
            ),
            ("after output", with_output.clone(), SideEffects),
            ("interrupted after output", interrupted.clone(), SideEffects),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (_temp, mut runtime) = wire_fixture(subscription, &listener);
            runtime.model.spec.binding.default_connection_mode =
                crate::protocol::ConnectionMode::Http;
            if !subscription {
                runtime.endpoint.bearer_token = Some("api-key-fixture".into());
            }
            let context = ModelInvocationContext::default()
                .with_trace_metadata(CompletionTraceContext {
                    session_id: "siwc-http-thread".into(),
                    turn_id: "siwc-http-turn".into(),
                    inference_id: "siwc-http-attempt".into(),
                })
                .with_stream(Some(
                    ModelStreamSender::detached(128 * 1024).with_member_observer(
                        AcceptMembers,
                        None,
                        None,
                    ),
                ));
            let body: String = events
                .into_iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect();
            let mut report = super::InvocationReport::default();
            let failure = no_second_post(
                &listener,
                runtime.complete_with_report(prompt(), context, &mut report),
                "200 OK",
                Some("text/event-stream"),
                &body,
            )
            .await
            .unwrap_err();

            assert_eq!(report.stop, Some(expected_stop), "{case}");
            assert_eq!(
                report.recovery.is_some(),
                expected_stop == ContextCompactionRequired,
                "{case}"
            );
            assert_eq!(failure.settlements.len(), 1, "{case}");
            if case != "interrupted after output" {
                assert_eq!(
                    failure.source.provider_failure_ref().unwrap().kind,
                    ProviderFailureKind::ContextLimit,
                    "{case}"
                );
            }
            if case == "failure frame with usage" {
                assert_eq!(failure.accounting.usage.total_tokens, Some(9));
            }
        }
    }
}

async fn no_second_post<F: Future>(
    listener: &TcpListener,
    call: F,
    status: &str,
    mime: Option<&str>,
    body: &str,
) -> F::Output {
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = call => result,
            () = async {
                let post = reply(listener, status, mime, body).await;
                assert!(post.starts_with("POST /v1/responses HTTP/1.1\r\n"));
                listener.accept().await.unwrap();
            } => panic!("a submitted POST was unexpectedly replayed"),
        }
    })
    .await
    .expect("controlled HTTP exchange did not finish")
}

#[derive(Debug)]
struct AcceptMembers;

impl pl_model_types::model::ModelMemberObserver for AcceptMembers {
    fn admit<'a>(
        &'a self,
        _observation: pl_model_types::model::ModelMemberObservation,
        _cancellation: Option<&'a pl_model_types::model::CancellationToken>,
    ) -> futures::future::BoxFuture<'a, Result<(), pl_model_types::model::ModelMemberError>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

fn prompt() -> CompletionRequest {
    CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text("fixture prompt"),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build()
}

async fn record(listener: &TcpListener, retry: bool) -> String {
    record_with_prefix(listener, retry, "").await
}

async fn record_with_prefix(listener: &TcpListener, retry: bool, prefix: &str) -> String {
    let (status, content_type, body) = if retry {
        (
            "503 Service Unavailable",
            "application/json",
            r#"{"error":{"message":"busy","code":"subscription_sharing_usage_unavailable"}}"#
                .to_owned(),
        )
    } else {
        (
            "200 OK",
            "text/event-stream",
            prefix.to_owned()
                + &pl_provider_fixture::responses_text(
                    "fixture output",
                    "response-1",
                    "fixture-model",
                )
                .into_iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<Vec<_>>()
                .concat(),
        )
    };
    reply(listener, status, Some(content_type), &body).await
}

async fn reply(listener: &TcpListener, status: &str, mime: Option<&str>, body: &str) -> String {
    let content_type = mime
        .map(|value| format!("Content-Type: {value}\r\n"))
        .unwrap_or_default();
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = BufReader::new(socket);
    let mut request = String::new();
    while !request.ends_with("\r\n\r\n") {
        assert_ne!(socket.read_line(&mut request).await.unwrap(), 0);
    }
    let content_length = request
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut payload = vec![0; content_length];
    socket.read_exact(&mut payload).await.unwrap();
    request.push_str(std::str::from_utf8(&payload).unwrap());
    let response = format!(
        "HTTP/1.1 {status}\r\n{content_type}Content-Length: {}\r\n\
         Connection: close\r\nRetry-After-Ms: 1\r\n\r\n{body}",
        body.len()
    );
    socket
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .unwrap();
    request
}

fn assert_subscription_wire(request: &str) -> Option<(String, uuid::Uuid)> {
    let (headers, body) = request.split_once("\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    let key = body["prompt_cache_key"].as_str();
    let mut lines = headers.lines();
    assert_eq!(lines.next(), Some("POST /v1/responses HTTP/1.1"));
    let fields: Vec<_> = lines.filter_map(|line| line.split_once(": ")).collect();
    for (name, expected) in [
        ("authorization", "Bearer synthetic-access"),
        ("accept", "text/event-stream"),
        ("content-type", "application/json"),
    ] {
        let values: Vec<_> = fields
            .iter()
            .filter_map(|(key, value)| (*key == name).then_some(*value))
            .collect();
        assert_eq!(values, [expected], "{name}");
    }
    let values = |header: &str| {
        fields
            .iter()
            .filter_map(|(name, value)| (*name == header).then_some(*value))
            .collect::<Vec<_>>()
    };
    assert_eq!(values("session-id"), key.as_slice());
    let request_ids = values("x-client-request-id");
    assert_eq!(request_ids.len(), usize::from(key.is_some()));
    assert!(fields.iter().all(|(name, _)| matches!(
        *name,
        "session-id"
            | "x-client-request-id"
            | "authorization"
            | "accept"
            | "content-type"
            | "host"
            | "content-length"
            | "accept-encoding"
    )));
    key.map(|key| {
        (
            key.to_owned(),
            uuid::Uuid::parse_str(request_ids[0]).unwrap(),
        )
    })
}

#[tokio::test]
async fn siwc_responses_headers_are_canonical_for_completion_retry_title_and_summary() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = wire_fixture(true, &listener);
    let calls = async {
        let response = runtime
            .complete(
                prompt(),
                ModelInvocationContext::default().with_prompt_cache_scope(
                    crate::runtime::PromptCacheScope::conversation(
                        crate::runtime::CacheScopeId::for_thread("fixture-thread"),
                    ),
                ),
            )
            .await
            .unwrap();
        assert_eq!(response.content.as_deref(), Some("fixture output"));

        let title = ModelTurnClient::new(runtime.clone())
            .complete_text(
                &prompt().input,
                ModelTurnRequest::new()
                    .with_tool_choice("none")
                    .with_parallel_tool_calls(false),
                ModelTurnOptions::default().with_prompt_cache_scope(
                    crate::runtime::PromptCacheScope::auxiliary("fixture-thread", "title"),
                ),
            )
            .await
            .unwrap();
        assert_eq!(title, "fixture output");

        let summary = runtime
            .summarize(
                TextSummaryRequest {
                    instructions: "summarize",
                    prefix: prompt(),
                    requirement: "keep the facts",
                    max_output_tokens: None,
                    empty_summary_error: "missing summary",
                },
                ModelInvocationContext::default(),
            )
            .await
            .unwrap();
        assert_eq!(summary.text, "fixture output");
    };
    let server = async {
        // First completion gets a retryable failure; both attempts must be clean.
        let first = assert_subscription_wire(&record(&listener, true).await).unwrap();
        let retry = assert_subscription_wire(&record(&listener, false).await).unwrap();
        let title = assert_subscription_wire(&record(&listener, false).await).unwrap();
        assert_eq!(first.0, retry.0);
        assert_ne!(first.0, title.0);
        assert_ne!(first.1, retry.1);
        assert_ne!(retry.1, title.1);
        assert!(!first.0.contains("fixture-thread"));
        assert_eq!(
            assert_subscription_wire(&record(&listener, false).await),
            None
        );
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(calls, server);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn siwc_runtime_rejects_account_and_model_headers_on_frozen_routes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = wire_fixture(true, &listener);
    for names in [
        &["User-Agent", "uSeR-aGeNt"][..],
        &["AuThOrIzAtIoN", "authorization"],
        &["User_Agent"],
        &["Session-Id"],
        &["X-Client-Request-Id"],
        &["X-CoDeX-Future"],
        &["X-OpenAI-Internal-Future"],
    ] {
        let headers = names
            .iter()
            .map(|&name| (name.to_owned(), "untrusted".to_owned()))
            .collect();
        let mut account = runtime.clone();
        account.endpoint.http_headers = Some(headers);
        let failure = tokio::select! {
            result = account.complete(prompt(), ModelInvocationContext::default()) =>
                result.unwrap_err(),
            _ = listener.accept() => panic!("account header {names:?} reached the server"),
        };
        assert!(
            matches!(*failure.source, PureError::ConfigError(_)),
            "{names:?}"
        );

        let mut model = runtime.clone();
        model.model.spec.binding.request.headers = account.endpoint.http_headers.unwrap();
        let failure = tokio::select! {
            result = model.summarize(
                TextSummaryRequest {
                    instructions: "summarize",
                    prefix: prompt(),
                    requirement: "keep the facts",
                    max_output_tokens: None,
                    empty_summary_error: "missing summary",
                },
                ModelInvocationContext::default(),
            ) => result.unwrap_err(),
            _ = listener.accept() => panic!("model header {names:?} reached the server"),
        };
        assert!(
            matches!(*failure.source, PureError::ConfigError(_)),
            "{names:?}"
        );
    }
}

#[tokio::test]
async fn official_api_key_responses_still_sends_legal_account_and_model_headers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = wire_fixture(false, &listener);
    // Only the fixture transport destination is rewritten, not the official route.
    runtime.http_client = reqwest::Client::builder().no_proxy().build().unwrap();
    runtime.endpoint.bearer_token = Some("api-key-fixture".into());
    runtime.endpoint.http_headers = Some(
        [
            ("User-Agent".into(), "custom-api-key-client".into()),
            ("OpenAI-Project".into(), "project-fixture".into()),
        ]
        .into(),
    );
    runtime.model.spec.binding.request.headers =
        [("X-Client-Request-Id".into(), "model-fixture".into())].into();
    let (response, headers) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            runtime.complete(
                prompt(),
                ModelInvocationContext::default().with_prompt_cache_scope(
                    crate::runtime::PromptCacheScope::auxiliary("fixture-thread", "title"),
                )
            ),
            record(&listener, false),
        )
    })
    .await
    .unwrap();
    assert_eq!(response.unwrap().content.as_deref(), Some("fixture output"));
    let (_, body) = headers.split_once("\r\n\r\n").unwrap();
    let body: serde_json::Value = serde_json::from_str(body).unwrap();
    let key = body["prompt_cache_key"].as_str().unwrap();
    assert!(headers.contains(&format!("\r\nsession-id: {key}\r\n")));
    assert_eq!(headers.matches("\r\nx-client-request-id:").count(), 1);
    assert!(headers.starts_with("POST /v1/responses HTTP/1.1\r\n"));
    assert!(headers.contains("\r\nauthorization: Bearer api-key-fixture\r\n"));
    assert!(headers.contains("\r\nuser-agent: custom-api-key-client\r\n"));
    assert!(headers.contains("\r\nopenai-project: project-fixture\r\n"));
    assert!(headers.contains("\r\nx-client-request-id: model-fixture\r\n"));
}

#[tokio::test]
async fn siwc_waits_for_responses_terminal_after_unnamed_done_marker() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = wire_fixture(true, &listener);
    let (response, _) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            runtime.complete(prompt(), ModelInvocationContext::default()),
            record_with_prefix(&listener, false, ": keepalive\r\n\r\ndata: [DONE]\r\n\r\n"),
        )
    })
    .await
    .unwrap();
    assert_eq!(response.unwrap().content.as_deref(), Some("fixture output"));
}

#[tokio::test]
async fn only_siwc_accepts_framed_responses_without_event_stream_mime() {
    let body = ": keepalive\r\n\r\n".to_owned()
        + &pl_provider_fixture::responses_text("fixture output", "response-1", "fixture-model")
            .into_iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>();
    for (subscription, mime, payload, success) in [
        (true, None, body.as_str(), true),
        (true, Some("application/json"), body.as_str(), true),
        (false, None, body.as_str(), false),
        (true, None, "", false),
        (true, Some("text/html"), "<html>error</html>", false),
        (
            true,
            Some("application/json"),
            r#"{"error":{"message":"invalid request"}}"#,
            false,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, mut runtime) = wire_fixture(subscription, &listener);
        if !subscription {
            runtime.endpoint.bearer_token = Some("api-key-fixture".into());
        }
        let (response, _) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                runtime.complete(prompt(), ModelInvocationContext::default()),
                reply(&listener, "200 OK", mime, payload)
            )
        })
        .await
        .unwrap();
        if success {
            assert_eq!(response.unwrap().content.as_deref(), Some("fixture output"));
        } else {
            assert!(
                matches!(*response.unwrap_err().source, PureError::Provider(failure) if failure.http_status == Some(200))
            );
        }
    }
}

#[tokio::test]
async fn siwc_native_compaction_uses_public_responses_and_replays_one_bound_checkpoint() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = wire_fixture(true, &listener);
    let checkpoint = concat!(
        "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"compaction\",\"encrypted_content\":\"checkpoint\"}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"compact-1\"}}\n\n"
    );
    let calls = async {
        let compacted = runtime
            .compaction()
            .unwrap()
            .checkpoint(prompt(), ModelInvocationContext::default())
            .await
            .unwrap();
        let mut next = prompt();
        next.input.insert(0, compacted.item);
        let origin = crate::completion::CheckpointOrigin {
            isolation: crate::runtime::binding_cache_namespace(
                runtime.account_id(),
                runtime.endpoint(),
            ),
            model_id: runtime.model().spec.metadata.model_id.clone(),
        };
        for foreign in [
            crate::completion::CheckpointOrigin {
                isolation: "other".into(),
                ..origin.clone()
            },
            crate::completion::CheckpointOrigin {
                model_id: "other".into(),
                ..origin.clone()
            },
        ] {
            next.checkpoint_origin = Some(foreign);
            assert!(runtime.prepare_request(next.clone()).is_err());
        }
        next.checkpoint_origin = Some(origin);
        let response = runtime
            .complete(next, ModelInvocationContext::default())
            .await
            .unwrap();
        assert_eq!(response.content.as_deref(), Some("fixture output"));
    };
    let server = async {
        let compact = reply(&listener, "200 OK", None, checkpoint).await;
        let replay = record(&listener, false).await;
        for request in [&compact, &replay] {
            assert_subscription_wire(request);
            let body: serde_json::Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(body["store"], false);
            assert_eq!(body["stream"], true);
            assert!(body.get("previous_response_id").is_none());
            let input = body["input"].as_array().unwrap();
            if request == &compact {
                assert_eq!(
                    input.last().unwrap(),
                    &serde_json::json!({"type":"compaction_trigger"})
                );
                assert_eq!(
                    input
                        .iter()
                        .filter(|i| i["type"] == "compaction_trigger")
                        .count(),
                    1
                );
                assert!(body.get("tool_choice").is_none());
            } else {
                assert_eq!(
                    input[0],
                    serde_json::json!({"type":"compaction","encrypted_content":"checkpoint"})
                );
                assert!(input.iter().all(|i| i["type"] != "compaction_trigger"));
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(calls, server);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn only_native_compaction_extends_the_configured_feature_header() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = wire_fixture(false, &listener);
    runtime.endpoint.bearer_token = Some("api-key-fixture".into());
    runtime.endpoint.http_headers =
        Some([("X-Codex-Beta-Features".into(), "provider_feature".into())].into());
    runtime
        .model
        .spec
        .binding
        .request
        .headers
        .insert("x-codex-beta-features".into(), "model_feature".into());
    let checkpoint = concat!(
        "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"compaction\",\"encrypted_content\":\"checkpoint\"}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"compact-1\"}}\n\n"
    );
    let calls = async {
        runtime
            .compaction()
            .unwrap()
            .checkpoint(prompt(), ModelInvocationContext::default())
            .await
            .unwrap();
        runtime
            .complete(prompt(), ModelInvocationContext::default())
            .await
            .unwrap();
    };
    let server = async {
        let compact = reply(&listener, "200 OK", Some("text/event-stream"), checkpoint).await;
        assert!(compact.contains(
            "x-codex-beta-features: provider_feature,model_feature,remote_compaction_v2\r\n"
        ));
        let ordinary = record(&listener, false).await;
        assert!(!ordinary.contains("remote_compaction_v2"));
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(calls, server);
    })
    .await
    .unwrap();
}

#[derive(Debug)]
struct SessionLocations;

impl pl_model_wire::files::LocationResolver for SessionLocations {
    fn availability(&self, _: &str) -> pl_model_wire::files::LocationAvailability {
        pl_model_wire::files::LocationAvailability {
            may_disclose: true,
            readable: true,
        }
    }

    fn resolve<'a>(
        &'a self,
        file: &'a pl_model_wire::files::attachment_delivery::FileFacts,
        _: pl_model_wire::files::CancellationToken,
    ) -> futures::future::BoxFuture<
        'a,
        Result<String, pl_model_wire::files::attachment_delivery::MethodFailure>,
    > {
        Box::pin(async move { Ok(format!("session/uploads/{}", file.source_id)) })
    }
}

#[tokio::test]
async fn subscription_audio_and_video_can_be_sent_as_text_locations() {
    use crate::completion::{AttachmentInput, AttachmentModality, AttachmentSource, ContentPart};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    use pl_model_wire::files::ProtocolFiles;
    let (_temp, mut runtime) = wire_fixture(true, &listener);
    // Exercise the endpoint guard even if a caller binds an unrestricted API profile.
    runtime
        .model
        .spec
        .capabilities
        .input
        .push(pl_model_wire::discovery::responses_audio_input());
    runtime
        .model
        .spec
        .binding
        .request
        .media
        .push(pl_model_wire::discovery::responses_audio_profile());
    runtime.files = std::sync::Arc::new(
        pl_model_openai_wire::files::OpenAiFiles::new()
            .bind(&runtime.endpoint, &runtime.model)
            .unwrap(),
    );
    let runtime = runtime.with_location_resolver(std::sync::Arc::new(SessionLocations));
    let mut request = prompt();
    for (id, modality, mime, source) in [
        (
            "voice.wav",
            AttachmentModality::File,
            "audio/wav",
            AttachmentSource::Bytes {
                bytes: b"audio".as_slice().into(),
            },
        ),
        (
            "movie.mp4",
            AttachmentModality::Video,
            "video/mp4",
            AttachmentSource::Location,
        ),
    ] {
        let message = Message {
            role: MessageRole::User,
            content: MessageContent::new(vec![ContentPart::Attachment {
                attachment_id: id.into(),
                modality,
                media_type: mime.into(),
                filename: Some(id.into()),
            }]),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        };
        request.input.push(message.into());
        request.attachments.push(AttachmentInput {
            attachment_id: id.into(),
            modality,
            media_type: mime.into(),
            filename: Some(id.into()),
            source,
        });
    }
    let request = runtime.prepare_request(request).unwrap();
    let (result, recorded) = tokio::join!(
        runtime.complete(request, ModelInvocationContext::default()),
        tokio::time::timeout(Duration::from_secs(5), record(&listener, false)),
    );
    result.unwrap();
    let recorded = recorded.unwrap();
    let body: serde_json::Value =
        serde_json::from_str(recorded.split_once("\r\n\r\n").unwrap().1).unwrap();
    let locations: Vec<_> = body["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .filter(|s| s.starts_with("session/"))
        .collect();
    assert_eq!(
        locations,
        ["session/uploads/voice.wav", "session/uploads/movie.mp4"]
    );
    assert!(!recorded.contains("input_audio") && !recorded.contains("input_video"));
}

#[tokio::test]
async fn chat_affinity_uses_scoped_headers_without_a_body_key() {
    use crate::model::ModelTransportProfile;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, mut runtime) = wire_fixture(false, &listener);
    runtime
        .model
        .spec
        .binding
        .set_transport(ModelTransportProfile::chat_completions_http());
    let mut protocol = serde_json::to_value(&runtime.model.spec.binding.request.protocol).unwrap();
    protocol["sendSessionAffinityHeaders"] = true.into();
    protocol["sessionAffinityFormat"] = "openai".into();
    runtime.model.spec.binding.request.protocol = serde_json::from_value(protocol).unwrap();
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let mut ids = Vec::new();
    for _ in 0..2 {
        let context = ModelInvocationContext::default().with_prompt_cache_scope(
            crate::runtime::PromptCacheScope::auxiliary("fixture-thread", "title"),
        );
        let (response, wire) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                runtime.complete(prompt(), context),
                reply(&listener, "200 OK", Some("text/event-stream"), body)
            )
        })
        .await
        .unwrap();
        assert_eq!(response.unwrap().content.as_deref(), Some("ok"));
        let (headers, body) = wire.split_once("\r\n\r\n").unwrap();
        assert!(!body.contains("prompt_cache_key"));
        assert!(!headers.contains("\r\nsession-id:"));
        let header = |prefix: &str| {
            headers
                .lines()
                .find_map(|line| line.strip_prefix(prefix))
                .unwrap()
                .to_owned()
        };
        let key = header("session_id: ");
        assert_eq!(key.len(), 64);
        assert_eq!(header("x-session-affinity: "), key);
        ids.push((key, header("x-client-request-id: ")));
    }
    assert_eq!(ids[0].0, ids[1].0);
    assert_ne!(ids[0].1, ids[1].1);
}

fn captured_body(request: &str) -> serde_json::Value {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

/// Sends one production request through the real encoder and returns its captured outbound body.
async fn captured_completion_body(
    runtime: &ModelRuntime,
    listener: &TcpListener,
    request: CompletionRequest,
) -> serde_json::Value {
    let (response, recorded) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            runtime.complete(request, ModelInvocationContext::default()),
            record(listener, false),
        )
    })
    .await
    .unwrap();
    assert_eq!(response.unwrap().content.as_deref(), Some("fixture output"));
    captured_body(&recorded)
}

/// One completed step: the frozen assistant output plus the tool result it produced.
fn multi_step_request(source_isolation: Option<String>, result_call_id: &str) -> CompletionRequest {
    use crate::completion::{
        ModelContextItem, ResponsesContextItem, ResponsesContextItemKind, ToolCallKind,
        ToolCallRecord, ToolResultRecord,
    };

    let mut request = prompt();
    request.tools = vec![crate::completion::tool_definition_to_spec(
        &pl_agent_tool::ToolDefinition::json(
            "lookup",
            "lookup",
            serde_json::json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        )
        .unwrap(),
        crate::completion::ToolCallPolicy::DirectOnly,
    )];
    let assistant = Message {
        role: MessageRole::Assistant,
        content: MessageContent::text(""),
        presentation: Default::default(),
        reasoning_content: None,
        tool_calls: Some(vec![ToolCallRecord {
            item_id: "item-lookup".into(),
            call_id: "call-lookup".into(),
            name: "lookup".into(),
            kind: ToolCallKind::Function,
            arguments: serde_json::json!({"q": "task"}),
            caller: None,
        }]),
        tool_result: None,
        metadata: Default::default(),
    };
    let result = Message {
        role: MessageRole::Tool,
        content: MessageContent::text("found"),
        presentation: Default::default(),
        reasoning_content: None,
        tool_calls: None,
        tool_result: Some(ToolResultRecord {
            data: None,
            item_id: "item-lookup".into(),
            call_id: result_call_id.into(),
            name: "lookup".into(),
            kind: ToolCallKind::Function,
        }),
        metadata: Default::default(),
    };
    let reasoning = ResponsesContextItem {
        kind: ResponsesContextItemKind::Reasoning,
        value: serde_json::json!({
            "type": "reasoning", "id": "rs-1", "encrypted_content": "opaque", "status": "completed"
        }),
    };
    let semantic: Vec<ModelContextItem> = vec![reasoning.into(), assistant.into()];
    request.input.extend(semantic.clone());
    request.input.push(result.into());
    request.replay_spans = vec![crate::completion::replay::ReplaySpan {
        start: 1,
        semantic,
        output: vec![
            serde_json::json!({
                "type": "reasoning", "id": "rs-1", "encrypted_content": "opaque", "status": "completed"
            }),
            serde_json::json!({
                "type": "function_call", "id": "item-lookup", "call_id": "call-lookup",
                "name": "lookup", "arguments": "{\"q\":\"task\"}", "status": "completed"
            }),
        ],
        source_isolation,
    }];
    request
}

#[tokio::test]
async fn siwc_tool_controls_follow_declared_tools_and_explicit_selection() {
    let schema = serde_json::json!({"type": "object", "properties": {}});
    let function_tool = || {
        crate::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json("lookup", "lookup", schema.clone()).unwrap(),
            crate::completion::ToolCallPolicy::DirectOnly,
        )
    };
    let web_search_tool = || crate::completion::ToolSpec::WebSearch {
        options: crate::completion::HostedWebSearchOptions::OpenAi {
            external_web_access: false,
            indexed_web_access: None,
            filters: None,
            user_location: None,
            search_context_size: None,
            search_content_types: None,
        },
    };
    // (subscription, declared tools, explicit tool_choice, explicit parallel, expected wire)
    for (subscription, tools, tool_choice, parallel, expected_choice, expected_parallel) in [
        (true, Vec::new(), None, None, None, None),
        (true, Vec::new(), Some("none"), None, Some("none"), None),
        (true, Vec::new(), None, Some(true), None, Some(true)),
        (
            true,
            vec![function_tool()],
            None,
            None,
            Some("auto"),
            Some(false),
        ),
        (
            true,
            vec![web_search_tool()],
            None,
            None,
            Some("auto"),
            Some(false),
        ),
        (false, Vec::new(), None, None, Some("auto"), Some(false)),
    ] {
        let declares_tools = !tools.is_empty();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_temp, mut runtime) = wire_fixture(subscription, &listener);
        if !subscription {
            runtime.endpoint.bearer_token = Some("api-key-fixture".into());
        }
        if tools
            .iter()
            .any(|tool| matches!(tool, crate::completion::ToolSpec::WebSearch { .. }))
        {
            runtime.model.spec.capabilities.web_search = true;
            runtime
                .endpoint
                .service_capabilities
                .web_search
                .hosted_responses = true;
        }
        let mut request = prompt();
        request.tools = tools;
        if let Some(choice) = tool_choice {
            request.tool_choice = choice.to_owned();
        }
        if let Some(parallel) = parallel {
            request.parallel_tool_calls = parallel;
        }
        let body = captured_completion_body(&runtime, &listener, request).await;
        let input = body["input"].as_array().unwrap();
        assert_eq!(
            body.get("tools").is_some()
                || input.iter().any(|item| item["type"] == "additional_tools"),
            declares_tools,
            "{expected_choice:?}/{expected_parallel:?}"
        );
        assert_eq!(
            body.get("tool_choice").cloned(),
            expected_choice.map(serde_json::Value::from)
        );
        assert_eq!(
            body.get("parallel_tool_calls").cloned(),
            expected_parallel.map(serde_json::Value::from)
        );
    }
}

#[tokio::test]
async fn siwc_multi_step_history_pairs_calls_with_results_and_replays_bound_encrypted_reasoning() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = wire_fixture(true, &listener);
    let isolation =
        crate::runtime::binding_cache_namespace(runtime.account_id(), runtime.endpoint());
    let body = captured_completion_body(
        &runtime,
        &listener,
        multi_step_request(Some(isolation.clone()), "call-lookup"),
    )
    .await;
    let input = body["input"].as_array().unwrap();
    assert_eq!(input[0]["type"], "additional_tools");
    assert_eq!(input[1]["role"], "user");
    assert_eq!(input[2]["type"], "reasoning");
    assert_eq!(input[2]["encrypted_content"], "opaque");
    let calls: Vec<_> = input
        .iter()
        .filter(|item| item["type"] == "function_call")
        .collect();
    let outputs: Vec<_> = input
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(outputs.len(), 1);
    assert_eq!(calls[0]["call_id"], "call-lookup");
    assert_eq!(outputs[0]["call_id"], calls[0]["call_id"]);
    assert_eq!(
        outputs[0]["output"],
        serde_json::json!([{"type": "input_text", "text": "found"}])
    );

    // Provenance and pairing are enforced before any byte reaches the endpoint.
    for (label, request, config_error) in [
        (
            "foreign owner",
            multi_step_request(Some("other-account".into()), "call-lookup"),
            true,
        ),
        (
            "unknown provenance",
            multi_step_request(None, "call-lookup"),
            true,
        ),
        (
            "mismatched result",
            multi_step_request(Some(isolation), "call-other"),
            false,
        ),
    ] {
        let failure = tokio::select! {
            result = runtime.complete(request, ModelInvocationContext::default()) =>
                result.unwrap_err(),
            _ = listener.accept() => panic!("{label} request reached the server"),
        };
        if config_error {
            assert!(
                matches!(*failure.source, PureError::ConfigError(_)),
                "{label}"
            );
        }
    }
}

#[tokio::test]
async fn siwc_oversized_reasoning_chain_keeps_visible_history_without_replaying_opaque_items() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_temp, runtime) = wire_fixture(true, &listener);
    let isolation =
        crate::runtime::binding_cache_namespace(runtime.account_id(), runtime.endpoint());
    let mut request = multi_step_request(Some(isolation), "call-lookup");
    let span = &mut request.replay_spans[0];
    let call = span
        .output
        .iter()
        .find(|item| item["type"] == "function_call")
        .cloned()
        .unwrap();
    span.output = (0..=64)
        .map(|index| {
            serde_json::json!({
                "type": "reasoning",
                "id": format!("rs-{index}"),
                "summary": [],
                "encrypted_content": "opaque",
            })
        })
        .collect();
    span.output.push(call);
    let body = captured_completion_body(&runtime, &listener, request).await;
    let input = body["input"].as_array().unwrap();
    assert!(input.iter().all(|item| item["type"] != "reasoning"));
    assert_eq!(
        input
            .iter()
            .filter(|item| item["type"] == "function_call")
            .count(),
        1
    );
}
