use crate::protocol::error_body;
use crate::{
    AppState, INVALID_FUNCTION_OUTPUT, MatchError, RecordedRequest, Reply, SseEnd, gated_sse_reply,
    match_step, model_catalog, paced_body_reply, paced_events_reply, paced_sse_reply,
    reject_diagnostic, segmented_sse_reply, sse_reply,
};
use anyhow::Result;
use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

pub(crate) async fn handle(
    State(state): State<AppState>,
    request: axum::extract::Request,
) -> Response {
    let path = canonical_script_path(request.uri().path());
    let method = request.method().to_string();
    let body = match receive(&state, request, &path).await {
        Ok(body) => body,
        Err(error) => return reject(&state, &method, &path, error),
    };
    respond(&state, &method, &path, &body)
}

async fn receive(
    state: &AppState,
    mut request: axum::extract::Request,
    path: &str,
) -> Result<Value, Violation> {
    if path.starts_with("/v1/models/")
        && (request.uri().query() != Some("alt=sse")
            || !request.headers().contains_key("x-goog-api-key")
            || request.headers().contains_key("authorization"))
    {
        return Err(Violation::GeminiHeaders);
    }
    use axum::extract::{DefaultBodyLimit, FromRequest};
    let get = request.method() == "GET";
    DefaultBodyLimit::max(state.request_body_limit).apply(&mut request);
    let bytes = Bytes::from_request(request, &()).await.map_err(|err| {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Violation::PayloadTooLarge
        } else {
            Violation::BodyRead
        }
    })?;
    if get && bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|_| Violation::InvalidJson)
}

pub(super) fn respond(state: &AppState, method: &str, path: &str, body: &Value) -> Response {
    match match_step(state, method, path, body) {
        Ok(Reply::RawHttp(reply)) => reply.into_response(state.stopping.clone()),
        Ok(Reply::Sse(events)) => sse_reply(
            events,
            if path.starts_with("/v1/models/") {
                SseEnd::Eof
            } else {
                SseEnd::Done
            },
            state.stopping.clone(),
        ),
        Ok(Reply::PacedEvents {
            initial_delay_ms,
            step_millis,
            events,
        }) => paced_events_reply(
            initial_delay_ms,
            step_millis,
            events,
            state.stopping.clone(),
        ),
        Ok(Reply::PacedSse {
            events,
            tokens_per_second,
        }) => paced_sse_reply(
            events,
            tokens_per_second,
            state.stopping.clone(),
            state.stress.clone(),
        ),
        Ok(Reply::PacedBody {
            events,
            tokens_per_second,
            initial_delay_ms,
            pad,
        }) => paced_body_reply(
            events,
            tokens_per_second,
            initial_delay_ms,
            pad,
            state.stopping.clone(),
            state.stress.clone(),
        ),
        Ok(Reply::HangingSse(events)) => sse_reply(events, SseEnd::Hang, state.stopping.clone()),
        Ok(Reply::GatedSse {
            before,
            reached,
            release,
            after,
        }) => gated_sse_reply(before, after, reached, release, state.stopping.clone()),
        Ok(Reply::SegmentedSse { segments, gates }) => {
            segmented_sse_reply(segments, gates, state.stopping.clone())
        }
        Ok(Reply::HttpError {
            status,
            code,
            message,
        }) => (
            StatusCode::from_u16(status).expect("validated HTTP status"),
            Json(error_body(&code, &message)),
        )
            .into_response(),
        Ok(Reply::HttpErrorWithRetryAfter {
            status,
            code,
            message,
            retry_after_ms,
        }) => (
            StatusCode::from_u16(status).expect("validated HTTP status"),
            [("retry-after-ms", retry_after_ms.to_string())],
            Json(error_body(&code, &message)),
        )
            .into_response(),
        Ok(Reply::Json(body)) => Json(body).into_response(),
        Ok(Reply::JsonStatus { status, body }) => (
            StatusCode::from_u16(status).expect("valid fixture HTTP status"),
            Json(body),
        )
            .into_response(),
        Err(MatchError::InvalidFunctionOutput) => (
            StatusCode::BAD_REQUEST,
            Json(error_body("invalid_value", INVALID_FUNCTION_OUTPUT)),
        )
            .into_response(),
        Ok(Reply::WebSocket(_) | Reply::WebSocketScript(_) | Reply::WebSocketHandshake { .. })
        | Err(MatchError::Unexpected) => (
            StatusCode::BAD_REQUEST,
            Json(error_body("fixture_mismatch", "unexpected request")),
        )
            .into_response(),
    }
}

pub(crate) async fn unexpected_route(
    State(state): State<AppState>,
    request: axum::extract::Request,
) -> Response {
    reject(
        &state,
        request.method().as_str(),
        request.uri().path(),
        Violation::Route,
    )
}

#[derive(Clone, Copy)]
pub(super) enum Violation {
    BodyRead,
    PayloadTooLarge,
    GeminiHeaders,
    InvalidJson,
    Multipart,
    Route,
    Upgrade,
    Frame,
    OutOfOrder,
}

// Never retain the unparsed body, query string, authentication or extractor error.
pub(super) fn reject(state: &AppState, method: &str, path: &str, violation: Violation) -> Response {
    let (status, category) = match violation {
        Violation::BodyRead => (StatusCode::BAD_REQUEST, "body_read_failed"),
        Violation::PayloadTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
        Violation::GeminiHeaders => (StatusCode::BAD_REQUEST, "invalid_gemini_headers_or_query"),
        Violation::InvalidJson => (StatusCode::BAD_REQUEST, "invalid_json"),
        Violation::Multipart => (StatusCode::BAD_REQUEST, "invalid_multipart"),
        Violation::Route => (StatusCode::NOT_FOUND, "route_mismatch"),
        Violation::Upgrade => (StatusCode::BAD_REQUEST, "invalid_websocket_upgrade"),
        Violation::OutOfOrder => (StatusCode::BAD_REQUEST, "request_before_release"),
        Violation::Frame => (StatusCode::BAD_REQUEST, "invalid_websocket_frame"),
    };
    let mut script = state.script.lock().expect("fixture state poisoned");
    let mut diagnostic = reject_diagnostic(&script, method, path, &Value::Null);
    diagnostic.category = category.into();
    script.requests.push(RecordedRequest {
        method: method.into(),
        path: path.into(),
        body: Value::Null,
        accepted: false,
        diagnostic: Some(diagnostic),
    });
    (status, Json(json!({"error":{"code":category}}))).into_response()
}

/// Strips a catalog provider suffix so prefixed inference routes reuse `handle`.
fn canonical_script_path(path: &str) -> String {
    for suffix in model_catalog::PROVIDER_SUFFIXES {
        let prefix = format!("/v1/{suffix}/");
        if let Some(rest) = path.strip_prefix(&prefix) {
            return format!("/v1/{rest}");
        }
    }
    path.to_owned()
}
