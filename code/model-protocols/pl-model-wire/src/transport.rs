//! Network execution only. The invocation owner decides whether an operation can be retried.
mod diagnostics;
mod sse_limit;
pub use diagnostics::RequestDiagnostics;

use crate::wire_codec::SsePolicy;
use futures::{StreamExt, stream::BoxStream};
use pl_protocol::{ProviderFailure, ProviderFailureKind as Kind, ProviderFailureStage};
use pl_protocol::{PureError, Result};
use reqwest::header::{CONTENT_TYPE, HeaderMap};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const ERROR_BODY_LIMIT: usize = 16_384;
pub const DEFAULT_RESPONSE_IDLE_TIMEOUT_SECS: u64 = 300;
pub const HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(DEFAULT_RESPONSE_IDLE_TIMEOUT_SECS);

pub use super::provider_error::reqwest_error_to_pure;
use super::provider_error::{
    ClassifiedProviderError, ErrorObservedAt, ErrorPolicyBinding, ObservedRetry,
    ProviderErrorContext, ProviderErrorEntry, decode_provider_failure, redact_secret_like_values,
    request_id, reqwest_body_error_to_pure, transport_failure,
};

pub use pl_model_types::headers;

pub async fn checked(response: reqwest::Response) -> Result<reqwest::Response> {
    check_response(response, None, ProviderFailureStage::Request, None).await
}

pub async fn check_response(
    response: reqwest::Response,
    binding: Option<ErrorPolicyBinding<'_>>,
    stage: ProviderFailureStage,
    diagnostics: Option<&RequestDiagnostics>,
) -> Result<reqwest::Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    Err(read_response_error(
        response,
        binding,
        stage,
        diagnostics,
        ErrorObservedAt::now(),
    )
    .await
    .failure
    .into())
}

/// Failure facts from reading an unsuccessful HTTP response once.
///
/// Body completeness is a transport observation, not permission to replay a submission.
/// Upload implementations combine it with their endpoint's rejection contract.
#[derive(Debug)]
pub struct HttpResponseFailure {
    pub failure: ProviderFailure,
    pub body_complete: bool,
}

/// Reads and classifies an unsuccessful HTTP response, retaining body-read completeness.
/// The caller captures `headers_received` as soon as the response arrives.
pub async fn read_response_error(
    response: reqwest::Response,
    binding: Option<ErrorPolicyBinding<'_>>,
    stage: ProviderFailureStage,
    diagnostics: Option<&RequestDiagnostics>,
    headers_received: ErrorObservedAt,
) -> HttpResponseFailure {
    read_response_error_with_observation(
        response,
        binding,
        stage,
        diagnostics,
        headers_received,
        |_| (),
    )
    .await
    .0
}

/// Inspects a bounded, complete error receipt without retaining its unredacted payload in
/// diagnostics. Incomplete bodies never yield an observation.
pub async fn read_response_error_with_observation<T>(
    response: reqwest::Response,
    binding: Option<ErrorPolicyBinding<'_>>,
    stage: ProviderFailureStage,
    diagnostics: Option<&RequestDiagnostics>,
    headers_received: ErrorObservedAt,
    observe: impl FnOnce(&[u8]) -> T,
) -> (HttpResponseFailure, Option<T>) {
    read_error_body(
        response,
        binding,
        stage,
        diagnostics,
        headers_received,
        observe,
        Vec::new(),
    )
    .await
}

async fn read_error_body<T>(
    response: reqwest::Response,
    binding: Option<ErrorPolicyBinding<'_>>,
    stage: ProviderFailureStage,
    diagnostics: Option<&RequestDiagnostics>,
    headers_received: ErrorObservedAt,
    observe: impl FnOnce(&[u8]) -> T,
    mut body: Vec<u8>,
) -> (HttpResponseFailure, Option<T>) {
    let status = response.status().as_u16();
    let headers = response.headers().clone();

    let mut stream = response.bytes_stream();
    let mut body_failure = None;
    let mut body_complete = false;
    let mut payload_received = headers_received;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    while body.len() < ERROR_BODY_LIMIT {
        let chunk = match tokio::time::timeout_at(deadline, stream.next()).await {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(Some(Err(error))) => {
                body_failure = Some(reqwest_body_error_to_pure(error));
                break;
            }
            Ok(None) => {
                body_complete = true;
                break;
            }
            Err(error) => {
                body_failure = Some(
                    transport_failure(stage, "error response body read deadline exceeded")
                        .with_source(error)
                        .into(),
                );
                break;
            }
        };
        payload_received = ErrorObservedAt::now();
        let remaining = ERROR_BODY_LIMIT - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
    }
    let redact = |input: &str| match diagnostics {
        Some(diagnostics) => diagnostics.redact_text(input),
        None => redact_secret_like_values(input),
    };
    let context = ProviderErrorContext {
        stage,
        request_id: request_id(&headers),
        http_status: Some(status),
        observed_at: payload_received,
        header_retry: ObservedRetry::from_headers(&headers, headers_received),
        redact: &redact,
    };
    let observation = body_complete.then(|| observe(&body));
    let mut failure = response_failure(binding, &body, &context);
    // Failed HTTP status and headers are still useful when reading the error body failed.
    if let Some(body_failure) = body_failure {
        failure
            .message
            .push_str(&format!("; {}", redact(&body_failure.to_string())));
        failure = failure.with_source(body_failure);
    }
    (
        HttpResponseFailure {
            failure,
            body_complete,
        },
        observation,
    )
}

/// Classifies a buffered failed HTTP response or a successful non-streaming response
/// at a streaming endpoint. `context.http_status` is the actual HTTP status.
pub fn response_failure(
    binding: Option<ErrorPolicyBinding<'_>>,
    body: &[u8],
    context: &ProviderErrorContext<'_>,
) -> ProviderFailure {
    let payload = binding.and_then(|_| serde_json::from_slice::<serde_json::Value>(body).ok());
    if let Some(binding) = binding
        && let Some(failure) = decode_provider_failure(
            binding.policy,
            binding.input(
                ProviderErrorEntry::HttpResponse,
                context.http_status,
                payload.as_ref(),
            ),
            context,
        )
    {
        return failure;
    }
    let classified = match context.http_status {
        Some(status @ 200..=299) => ClassifiedProviderError::new(
            Kind::Protocol,
            false,
            format!(
                "provider returned a non-SSE response (HTTP {status}); expected text/event-stream"
            ),
        ),
        status => ClassifiedProviderError::from_http_status(status),
    };
    classified.into_failure(context)
}

#[derive(Clone)]
pub struct RawSseFrame {
    pub data: String,
    pub event_name: Option<String>,
    pub request_id: Option<String>,
    pub diagnostics: Arc<RequestDiagnostics>,
    pub observed_at: ErrorObservedAt,
    pub header_retry: ObservedRetry,
}

impl RawSseFrame {
    pub fn decode(
        &self,
        decoder: &mut dyn crate::wire_codec::WireStreamDecoder,
        binding: ErrorPolicyBinding<'_>,
    ) -> Result<crate::wire_codec::DecodedSseFrame> {
        let redact = |text: &str| self.diagnostics.redact_text(text);
        decoder.decode_frame(
            &self.data,
            &super::provider_error::StreamFrameContext {
                policy: binding.policy,
                entry: ProviderErrorEntry::Sse,
                event_name: self.event_name.as_deref(),
                wire_api: binding.wire_api,
                endpoint: binding.endpoint,
                failure: ProviderErrorContext {
                    stage: ProviderFailureStage::Stream,
                    request_id: self.request_id.as_deref(),
                    http_status: None,
                    observed_at: self.observed_at,
                    header_retry: self.header_retry,
                    redact: &redact,
                },
            },
        )
    }
}

pub async fn sse_frames(
    request: reqwest::RequestBuilder,
    request_timeout: Duration,
    binding: Option<ErrorPolicyBinding<'_>>,
) -> Result<BoxStream<'static, Result<RawSseFrame>>> {
    let policy = binding
        .map(|b| SsePolicy::for_wire(b.wire_api, b.endpoint))
        .unwrap_or_default();
    let (response, diagnostics) = send_stream_request(request, request_timeout).await?;
    let headers_received = ErrorObservedAt::now();
    let (response, prefix) = validate_stream_response(
        response,
        request_timeout,
        policy,
        binding,
        &diagnostics,
        headers_received,
    )
    .await?;
    Ok(frame_response(
        response,
        prefix,
        policy,
        diagnostics,
        headers_received,
    ))
}

async fn send_stream_request(
    request: reqwest::RequestBuilder,
    request_timeout: Duration,
) -> Result<(reqwest::Response, Arc<RequestDiagnostics>)> {
    // Inspect the built request once using reqwest's sensitive-header flags. This context
    // belongs only to this send/stream and is never logged, cached globally or Debug-derived.
    let (client, request) = request.build_split();
    let request = request.map_err(reqwest_error_to_pure)?;
    let diagnostics = Arc::new(RequestDiagnostics::from_headers(request.headers()));
    let response = tokio::time::timeout(request_timeout, client.execute(request))
        .await
        .map_err(|error| {
            transport_failure(
                ProviderFailureStage::Request,
                "HTTP request header deadline exceeded",
            )
            .with_source(error)
        })?
        .map_err(reqwest_error_to_pure)?;

    Ok((response, diagnostics))
}

async fn validate_stream_response(
    mut response: reqwest::Response,
    request_timeout: Duration,
    policy: SsePolicy,
    binding: Option<ErrorPolicyBinding<'_>>,
    diagnostics: &RequestDiagnostics,
    headers_received: ErrorObservedAt,
) -> Result<(reqwest::Response, Option<hyper::body::Bytes>)> {
    let is_sse = match response.headers().get(CONTENT_TYPE) {
        Some(value) => value
            .to_str()
            .ok()
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/event-stream")),
        None => false,
    };

    // A possible prefix still goes through the normal frame limits and decoder.
    let prefix = if !is_sse
        && policy.probe_unlabelled_body
        && response.status() == reqwest::StatusCode::OK
    {
        tokio::time::timeout(request_timeout, response.chunk())
            .await
            .map_err(|error| {
                transport_failure(
                    ProviderFailureStage::Stream,
                    "HTTP first chunk deadline exceeded",
                )
                .with_source(error)
            })?
            .map_err(reqwest_body_error_to_pure)?
    } else {
        None
    };
    let possible_event = prefix.as_deref().is_some_and(|bytes| {
        // The first network chunk may end inside a field name or UTF-8 BOM.
        let fields: &[&[u8]] = &[
            b":",
            b"data:",
            b"event:",
            b"id:",
            b"retry:",
            b"\xef\xbb\xbf",
            b"\r",
            b"\n",
        ];
        fields
            .iter()
            .any(|field| bytes.starts_with(field) || field.starts_with(bytes))
    });
    if !response.status().is_success() || (!is_sse && !possible_event) {
        return Err(read_error_body(
            response,
            binding,
            ProviderFailureStage::Request,
            Some(diagnostics),
            headers_received,
            |_| (),
            prefix.map_or_else(Vec::new, |chunk| {
                chunk[..chunk.len().min(ERROR_BODY_LIMIT)].to_vec()
            }),
        )
        .await
        .0
        .failure
        .into());
    }

    Ok((response, prefix))
}

fn frame_response(
    response: reqwest::Response,
    prefix: Option<hyper::body::Bytes>,
    policy: SsePolicy,
    diagnostics: Arc<RequestDiagnostics>,
    headers_received: ErrorObservedAt,
) -> BoxStream<'static, Result<RawSseFrame>> {
    let request_id = request_id(response.headers()).map(|id| diagnostics.redact_text(id));
    let header_retry = ObservedRetry::from_headers(response.headers(), headers_received);
    // The framer can retain a chunk across polls when it contains multiple events.
    // All those frames inherit the time that chunk was read from the HTTP body.
    let chunk_received = Arc::new(Mutex::new(headers_received));
    let body = observed_body(
        response,
        prefix,
        diagnostics.clone(),
        request_id.clone(),
        chunk_received.clone(),
    );
    let stream = sse_stream::SseByteStream::new(sse_limit::bounded(body, request_id.clone()));
    stream
        .take_while(move |event| {
            futures::future::ready(!event.as_ref().is_ok_and(|event| policy.ends_stream(event)))
        })
        .filter_map(move |event| {
            let diagnostics = diagnostics.clone();
            let request_id = request_id.clone();
            let observed_at = *chunk_received.lock().expect("SSE receive clock");
            async move {
                match event {
                    Ok(event) if policy.skip_marker(&event) => None,
                    Ok(event)
                        if SsePolicy::is_failure_event(event.event.as_deref())
                            && event
                                .data
                                .as_deref()
                                .is_none_or(|data| data.trim().is_empty()) =>
                    {
                        Some(Err(sse_protocol_error(
                            "SSE failure event is missing data",
                            request_id,
                        )))
                    }
                    Ok(event)
                        if event
                            .data
                            .as_deref()
                            .is_none_or(|data| data.trim().is_empty()) =>
                    {
                        None
                    }
                    Ok(event) => Some(Ok(RawSseFrame {
                        data: event.data.expect("data checked above"),
                        event_name: event.event,
                        request_id,
                        diagnostics,
                        observed_at,
                        header_retry,
                    })),
                    Err(sse_stream::Error::Body(error)) => Some(Err(error
                        .downcast::<PureError>()
                        .map(|error| *error)
                        .unwrap_or_else(|_| sse_protocol_error("invalid SSE body", request_id)))),
                    Err(error) => {
                        Some(Err(sse_protocol_failure("invalid SSE framing", request_id)
                            .with_source(error)
                            .into()))
                    }
                }
            }
        })
        .boxed()
}

fn observed_body(
    response: reqwest::Response,
    prefix: Option<hyper::body::Bytes>,
    transport_diagnostics: Arc<RequestDiagnostics>,
    body_request_id: Option<String>,
    record_chunk_time: Arc<Mutex<ErrorObservedAt>>,
) -> impl futures::Stream<Item = Result<hyper::body::Bytes>> + Send + 'static {
    let version = response.version();
    let status = response.status().as_u16();
    let started = std::time::Instant::now();
    let mut received_bytes = 0_u64;
    let chunks = futures::stream::iter(prefix.into_iter().map(Ok)).chain(response.bytes_stream());
    chunks.map(move |chunk| match chunk {
        Ok(chunk) => {
            *record_chunk_time.lock().expect("SSE receive clock") = ErrorObservedAt::now();
            received_bytes = received_bytes.saturating_add(chunk.len() as u64);
            Ok(chunk)
        }
        Err(error) => {
            let timed_out = error.is_timeout();
            let mut error = reqwest_body_error_to_pure(error);
            if let PureError::Provider(failure) = &mut error {
                failure.context.stage = pl_protocol::ProviderFailureStage::Stream;
                failure.context.request_id = body_request_id.clone();
                // A successful response status is diagnostic context, not the cause of
                // a locally expired stream deadline. Keep the status for other body failures.
                failure.http_status = (!timed_out).then_some(status);
                failure.message.push_str(&format!(
                    "; version={version:?}; received_bytes={received_bytes}; read_elapsed_ms={}; request_id={}",
                    started.elapsed().as_millis(),
                    body_request_id.as_deref().unwrap_or("unknown"),
                ));
            }
            transport_diagnostics.redact_error(&mut error);
            Err(error)
        }
    })
}

fn sse_protocol_error(message: &str, request_id: Option<String>) -> PureError {
    sse_protocol_failure(message, request_id).into()
}

fn sse_protocol_failure(message: &str, request_id: Option<String>) -> ProviderFailure {
    let mut failure =
        super::provider_error::protocol_failure(ProviderFailureStage::Stream, message);
    failure.context.request_id = request_id;
    failure.code = Some("invalid_response".to_owned());
    failure
}
