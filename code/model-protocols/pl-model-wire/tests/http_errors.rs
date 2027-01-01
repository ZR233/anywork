use std::time::Duration;

use pl_model_wire::transport::checked;
use pl_protocol::{ProviderFailureKind, PureError, RetryDisposition};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn pre_header_remote_h2_failures_are_classified_without_leaking_request_data() {
    use pl_model_wire::provider_error::reqwest_error_to_pure;
    use pl_protocol::ProviderFailureStage;

    #[derive(Clone, Copy)]
    enum ServerFailure {
        Reset(h2::Reason),
        GoAway,
    }

    // Static RFC 9113 §6.8 response: abrupt_shutdown cannot choose last_stream_id or debug data.
    const GOAWAY_INTERNAL_ERROR: &[u8; 29] = b"\x00\x00\x14\x07\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x02debug-marker";

    for (server_failure, expected_event, expected_reason, expected_kind, retryable) in [
        (
            ServerFailure::Reset(h2::Reason::REFUSED_STREAM),
            "remote_rst_stream",
            "REFUSED_STREAM",
            ProviderFailureKind::Transport,
            true,
        ),
        (
            ServerFailure::Reset(h2::Reason::CANCEL),
            "remote_rst_stream",
            "CANCEL",
            ProviderFailureKind::Transport,
            true,
        ),
        (
            ServerFailure::GoAway,
            "remote_goaway",
            "INTERNAL_ERROR",
            ProviderFailureKind::Transport,
            true,
        ),
        (
            ServerFailure::Reset(h2::Reason::INADEQUATE_SECURITY),
            "remote_rst_stream",
            "INADEQUATE_SECURITY",
            ProviderFailureKind::Unknown,
            false,
        ),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/secret-url-marker",
            listener.local_addr().unwrap()
        );
        let client = reqwest::Client::builder()
            .http2_prior_knowledge()
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()
            .unwrap();
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut connection = h2::server::handshake(&mut socket).await.unwrap();
            let (request, mut respond) = connection.accept().await.unwrap().unwrap();
            match server_failure {
                ServerFailure::Reset(reason) => {
                    respond.send_reset(reason);
                    std::future::poll_fn(|cx| connection.poll_closed(cx)).await
                }
                ServerFailure::GoAway => {
                    drop(request);
                    drop(respond);
                    drop(connection);
                    socket.write_all(GOAWAY_INTERNAL_ERROR).await.unwrap();
                    std::future::pending::<Result<(), h2::Error>>().await
                }
            }
        };
        let request = client
            .get(&url)
            .header("authorization", "sk-sensitive-request-marker")
            .send();
        let error = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                biased;
                result = request => result.unwrap_err(),
                result = server => panic!("H2 server exited before client result: {result:?}"),
            }
        })
        .await
        .unwrap();
        let error = reqwest_error_to_pure(error);

        let PureError::Provider(failure) = error else {
            panic!("expected a typed provider failure: {error}");
        };
        assert_eq!(failure.context.stage, ProviderFailureStage::Request);
        assert_eq!(failure.kind, expected_kind);
        assert_eq!(failure.retry.is_retryable(), retryable);
        assert!(
            failure.message.contains(&format!("h2={expected_event}"))
                && failure
                    .message
                    .contains(&format!("reason={expected_reason}")),
            "H2 case {expected_event}/{expected_reason} failed: {}",
            failure.message,
        );
        assert!(!failure.message.contains("secret-url-marker"));
        assert!(!failure.message.contains("sk-sensitive-request-marker"));
        assert!(!failure.message.contains("debug-marker"));
        assert!(
            failure
                .sources()
                .any(|source| source.is::<reqwest::Error>())
        );
    }
}

#[tokio::test]
async fn pre_header_timeouts_include_both_reqwest_and_the_outer_deadline() {
    use pl_model_wire::provider_error::is_timeout_failure;
    use pl_model_wire::transport::sse_frames;
    use pl_protocol::ProviderFailureStage;

    for reqwest_deadline in [Some(Duration::from_millis(250)), None] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let mut builder = reqwest::Client::builder();
        if let Some(deadline) = reqwest_deadline {
            builder = builder.read_timeout(deadline);
        }
        let client = builder.build().unwrap();
        let request_timeout = Duration::from_secs(1);
        let opening = sse_frames(client.get(url), request_timeout, None);
        tokio::pin!(opening);
        let _socket = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                result = listener.accept() => result.unwrap().0,
                _ = &mut opening => panic!("request completed before reaching the server"),
            }
        })
        .await
        .unwrap();
        tokio::time::pause();
        tokio::time::advance(
            reqwest_deadline.unwrap_or(request_timeout) + Duration::from_millis(1),
        )
        .await;
        let result = tokio::time::timeout(Duration::from_secs(1), opening)
            .await
            .unwrap();
        tokio::time::resume();
        let Err(PureError::Provider(failure)) = result else {
            panic!("expected a typed provider failure");
        };
        assert_eq!(failure.kind, ProviderFailureKind::Transport);
        assert_eq!(failure.context.stage, ProviderFailureStage::Request);
        assert!(is_timeout_failure(&failure));
        assert!(!failure.message.contains("connect=true"));
        assert_eq!(
            failure
                .sources()
                .any(|source| source.is::<reqwest::Error>()),
            reqwest_deadline.is_some()
        );
        assert_eq!(
            failure
                .sources()
                .any(|source| source.is::<tokio::time::error::Elapsed>()),
            reqwest_deadline.is_none()
        );
    }
}

#[tokio::test]
async fn sse_body_idle_timeout_is_classified_as_stream_timeout() {
    use futures::StreamExt;
    use pl_model_wire::provider_error::is_timeout_failure;
    use pl_model_wire::transport::sse_frames;
    use pl_protocol::ProviderFailureStage;

    for reqwest_protection in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let client = reqwest::Client::builder();
        let client = if reqwest_protection {
            client.read_timeout(Duration::from_secs(15))
        } else {
            client
        };
        let client = client.build().unwrap();
        let send_headers = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(socket.read_u8().await.unwrap());
                assert!(headers.len() <= 4096);
            }
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 100\r\n\r\n").await.unwrap();
            socket
        };
        let (mut stream, _socket) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                sse_frames(client.get(url), Duration::from_secs(15), None),
                send_headers
            )
        })
        .await
        .map(|(stream, socket)| (stream.unwrap(), socket))
        .unwrap();
        tokio::time::pause();
        let next = stream.next();
        tokio::pin!(next);
        assert!(futures::poll!(&mut next).is_pending());
        tokio::time::advance(Duration::from_secs(16)).await;
        let item = tokio::time::timeout(Duration::from_secs(1), next)
            .await
            .unwrap();
        tokio::time::resume();
        let Some(Err(PureError::Provider(failure))) = item else {
            panic!("expected a typed body read failure");
        };
        assert_eq!(failure.kind, ProviderFailureKind::Transport);
        assert_eq!(failure.context.stage, ProviderFailureStage::Stream);
        assert!(is_timeout_failure(&failure));
    }
}

#[tokio::test]
async fn stalled_authentication_error_body_preserves_status_and_retry_policy() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/responses", listener.local_addr().unwrap());
    let (release, wait) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(socket.read_u8().await.unwrap());
            assert!(headers.len() <= 4096);
        }
        socket
            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 100\r\n\r\n{\"error\":")
            .await
            .unwrap();
        wait.await.unwrap();
    });
    let response = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .get(url)
        .send()
        .await
        .unwrap();

    tokio::time::pause();
    let result = checked(response);
    tokio::pin!(result);
    assert!(futures::poll!(&mut result).is_pending());
    tokio::time::advance(Duration::from_secs(14)).await;
    assert!(futures::poll!(&mut result).is_pending());
    tokio::time::advance(Duration::from_secs(2)).await;
    let error = result.await.unwrap_err();
    tokio::time::resume();
    release.send(()).unwrap();
    server.await.unwrap();

    let mut source = std::error::Error::source(&error);
    assert!(
        std::iter::from_fn(|| {
            let cause = source?;
            source = cause.source();
            Some(cause)
        })
        .any(|cause| cause.is::<tokio::time::error::Elapsed>())
    );

    let PureError::Provider(failure) = error else {
        panic!("expected a classified provider error, got {error}");
    };
    assert_eq!(failure.http_status, Some(401));
    assert_eq!(failure.kind, ProviderFailureKind::Authentication);
    assert_eq!(failure.retry, RetryDisposition::Permanent);
    assert!(
        failure
            .message
            .contains("error response body read deadline exceeded"),
        "{}",
        failure.message
    );
}

#[tokio::test]
async fn stream_requires_event_stream_content_type() {
    use futures::TryStreamExt;
    use pl_model_wire::transport::sse_frames;

    for (status, content_type, expected) in [
        (
            200,
            "Content-Type: text/event-stream; charset=utf-8\r\n",
            true,
        ),
        (200, "Content-Type: application/json\r\n", false),
        (200, "", false),
        (401, "", false),
        (504, "", false),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(socket.read_u8().await.unwrap());
                assert!(headers.len() <= 4096);
            }
            let body = "data: {\"type\":\"response.completed\"}\n\n";
            let response = format!(
                "HTTP/1.1 {status} Fixture\r\n{content_type}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let result = sse_frames(
            reqwest::Client::new().get(url),
            Duration::from_secs(1),
            None,
        )
        .await;
        match result {
            Ok(mut stream) => {
                assert!(
                    expected,
                    "unexpected SSE admission for {status} {content_type:?}"
                );
                assert!(stream.try_next().await.unwrap().is_some());
            }
            Err(error) => {
                assert!(!expected, "unexpected SSE rejection: {error}");
                match (status, error) {
                    (200, PureError::Provider(failure)) => {
                        assert_eq!(failure.kind, ProviderFailureKind::Protocol);
                        assert!(failure.message.contains("expected text/event-stream"));
                    }
                    (401, PureError::Provider(failure)) => {
                        assert_eq!(failure.kind, ProviderFailureKind::Authentication);
                    }
                    (504, PureError::Provider(failure)) => {
                        assert_eq!(failure.kind, ProviderFailureKind::ServiceBusy);
                        assert!(failure.retry.is_retryable());
                    }
                    (status, error) => panic!("unexpected HTTP {status} failure: {error}"),
                }
            }
        }
        server.await.unwrap();
    }
}

#[test]
fn http_retry_headers_keep_the_largest_constraint_at_the_original_observation() {
    use pl_model_wire::provider_error::{
        ClassifiedProviderError, ErrorObservedAt, ObservedRetry, ProviderErrorContext, RetryHint,
    };
    use pl_model_wire::transport::response_failure;
    use pl_protocol::ProviderFailureStage;
    use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};

    let received = ErrorObservedAt {
        wall: httpdate::parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT").unwrap(),
        monotonic: std::time::Instant::now(),
    };
    for (seconds_or_date, millis, expected) in [
        (
            "Sun, 06 Nov 1994 08:50:22 GMT",
            "125",
            RetryDisposition::Retryable {
                retry_after_ms: Some(45_000),
            },
        ),
        (
            "2",
            "45001",
            RetryDisposition::Retryable {
                retry_after_ms: Some(45_001),
            },
        ),
        (
            "Sun, 06 Nov 1994 08:49:36 GMT",
            "0",
            RetryDisposition::Retryable {
                retry_after_ms: Some(0),
            },
        ),
        (
            "184467440737095516160",
            "2",
            RetryDisposition::WaitUnrepresentable,
        ),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static(seconds_or_date));
        headers.insert("retry-after-ms", HeaderValue::from_static(millis));
        let context = ProviderErrorContext {
            stage: ProviderFailureStage::Request,
            request_id: Some("req-later"),
            http_status: Some(503),
            observed_at: ErrorObservedAt {
                wall: received.wall + Duration::from_secs(5),
                monotonic: received.monotonic + Duration::from_secs(5),
            },
            header_retry: ObservedRetry::from_headers(&headers, received),
            redact: &str::to_owned,
        };
        let failure = response_failure(None, b"<html>temporary gateway failure</html>", &context);
        assert_eq!(failure.retry, expected, "{seconds_or_date} and {millis}");
        assert_eq!(failure.observed_at_unix_ms, Some(784_111_777_000));
        let deadline = expected
            .retry_after_ms()
            .map(|ms| received.monotonic + Duration::from_millis(ms));
        assert_eq!(failure.retry_deadline(), deadline);
        let error = PureError::from(failure.clone());
        assert_eq!(
            error.provider_failure_ref().unwrap().retry_deadline(),
            deadline
        );
        let persisted = serde_json::to_string(&failure).unwrap();
        let decoded: pl_protocol::ProviderFailure = serde_json::from_str(&persisted).unwrap();
        assert_eq!(decoded, failure);
        assert_eq!(decoded.retry_deadline(), None);
    }

    // A 42s body hint received 5s later wins over a 45s header hint.
    let body_received = ErrorObservedAt {
        wall: received.wall + Duration::from_secs(5),
        monotonic: received.monotonic + Duration::from_secs(5),
    };
    let mut error = ClassifiedProviderError::from_http_status(Some(503));
    error.retry_hint = RetryHint::from_millis("42000");
    let failure = error.into_failure(&ProviderErrorContext {
        stage: ProviderFailureStage::Request,
        request_id: Some("req-later"),
        http_status: Some(503),
        observed_at: body_received,
        header_retry: RetryHint::from_millis("45000").observed(received),
        redact: &str::to_owned,
    });
    assert_eq!(failure.observed_at_unix_ms, Some(784_111_782_000));
    assert_eq!(failure.retry.retry_after_ms(), Some(42_000));
    assert_eq!(
        failure.retry_deadline(),
        Some(received.monotonic + Duration::from_secs(47))
    );
}

#[tokio::test]
async fn unlabelled_responses_first_chunk_uses_the_supplied_deadline() {
    use pl_model_wire::protocol::chatgpt::{ChatGptAvailability, ChatGptSubscription};
    use pl_model_wire::protocol::{ProtocolEndpoint, ProtocolId, WireApi};
    use pl_model_wire::provider_error::{
        ClassifiedProviderError, ErrorDecodeError, ErrorPolicyBinding, ProviderErrorInput,
        ProviderErrorPolicy, is_timeout_failure,
    };
    use pl_model_wire::transport::sse_frames;
    use pl_protocol::ProviderFailureStage;

    #[derive(Debug)]
    struct NoEnvelope;
    impl ProviderErrorPolicy for NoEnvelope {
        fn decode_error(
            &self,
            _: ProviderErrorInput<'_>,
        ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
            Ok(None)
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/responses", listener.local_addr().unwrap());
    let mut endpoint = ProtocolEndpoint::new(ProtocolId::from_static("fixture"), "fixture", &url);
    endpoint.service_capabilities.chatgpt_subscription = Some(ChatGptSubscription::new(
        "registration".into(),
        "generation".into(),
        ChatGptAvailability::default(),
        false,
    ));
    let deadline = Duration::from_millis(250);
    let opening = sse_frames(
        reqwest::Client::new().get(url.as_str()),
        deadline,
        Some(ErrorPolicyBinding {
            wire_api: WireApi::Responses,
            endpoint: Some(&endpoint),
            policy: &NoEnvelope,
        }),
    );
    tokio::pin!(opening);
    let _socket = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            socket = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") {
                    headers.push(socket.read_u8().await.unwrap());
                    assert!(headers.len() <= 4096);
                }
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n").await.unwrap();
                socket
            } => socket,
            _ = &mut opening => panic!("completed before headers were sent"),
        }
    })
    .await
    .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), opening)
        .await
        .expect("the configured first-chunk timeout should finish this request");
    let Err(PureError::Provider(failure)) = result else {
        panic!("expected a provider failure while probing the response body");
    };
    assert_eq!(failure.context.stage, ProviderFailureStage::Stream);
    assert!(failure.message.contains("first chunk deadline"));
    assert!(is_timeout_failure(&failure));
}

#[test]
fn undecodable_http_error_bodies_keep_the_status_decision_and_wait_hint() {
    use pl_model_wire::protocol::WireApi;
    use pl_model_wire::provider_error::{
        ClassifiedProviderError, ErrorDecodeError, ErrorObservedAt, ErrorPolicyBinding,
        ObservedRetry, ProviderErrorContext, ProviderErrorEntry, ProviderErrorInput,
        ProviderErrorPolicy, StreamFrameContext,
    };
    use pl_model_wire::transport::response_failure;
    use pl_protocol::ProviderFailureStage;
    use reqwest::header::{HeaderMap, HeaderValue};

    #[derive(Debug)]
    struct Undecodable;

    impl ProviderErrorPolicy for Undecodable {
        fn decode_error(
            &self,
            input: ProviderErrorInput<'_>,
        ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
            // The status-only retry stays with the policy; an unreadable body is structural.
            if input.payload.is_some() {
                Err(ErrorDecodeError::Structure("fixture envelope"))
            } else {
                Ok(None)
            }
        }
    }

    let observed_at = ErrorObservedAt::now();
    let mut headers = HeaderMap::new();
    headers.insert("retry-after", HeaderValue::from_static("30"));
    let policy = Undecodable;
    let binding = Some(ErrorPolicyBinding {
        policy: &policy,
        wire_api: WireApi::Responses,
        endpoint: None,
    });
    let http = |status| {
        response_failure(
            binding,
            br#"{"error":42}"#,
            &ProviderErrorContext {
                stage: ProviderFailureStage::Request,
                request_id: None,
                http_status: Some(status),
                observed_at,
                header_retry: ObservedRetry::from_headers(&headers, observed_at),
                redact: &str::to_owned,
            },
        )
    };

    let failed = http(503);
    assert_eq!(failed.kind, ProviderFailureKind::ServiceBusy);
    assert_eq!(
        failed.retry,
        RetryDisposition::Retryable {
            retry_after_ms: Some(30_000)
        }
    );
    assert_eq!(failed.http_status, Some(503));
    assert!(
        failed
            .sources()
            .any(|source| source.is::<ErrorDecodeError>())
    );

    // A successful response carries no HTTP failure evidence.
    let succeeded = http(200);
    assert_eq!(succeeded.kind, ProviderFailureKind::Protocol);
    assert_eq!(succeeded.retry, RetryDisposition::Permanent);

    // An established stream keeps reporting the structural failure.
    let streamed = StreamFrameContext {
        policy: &policy,
        entry: ProviderErrorEntry::Sse,
        event_name: Some("error"),
        wire_api: WireApi::Responses,
        endpoint: None,
        failure: ProviderErrorContext {
            stage: ProviderFailureStage::Stream,
            request_id: None,
            http_status: None,
            observed_at,
            header_retry: ObservedRetry::Absent,
            redact: &str::to_owned,
        },
    }
    .decode_failure(&serde_json::json!({"error": 42}))
    .expect("a malformed error frame must fail");
    assert_eq!(streamed.kind, ProviderFailureKind::Protocol);
    assert_eq!(streamed.retry, RetryDisposition::Permanent);
}

#[test]
fn redaction_keeps_provider_line_breaks_and_masks_keys() {
    use pl_model_wire::provider_error::redact_secret_like_values;

    assert_eq!(
        redact_secret_like_values("first line\nsecond line\nkey sk-abcdefghijklmnop"),
        "first line\nsecond line\nkey [REDACTED_API_KEY]"
    );
    // Repeated separators stay intact and never hide the token that follows them.
    assert_eq!(
        redact_secret_like_values("key  sk-abcdefghijklmnop\t sk_abcdefghijklmnop"),
        "key  [REDACTED_API_KEY]\t [REDACTED_API_KEY]"
    );
}
