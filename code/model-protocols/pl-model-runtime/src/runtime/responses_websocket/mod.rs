use futures::stream::BoxStream;
use pl_model_wire::provider_error::{
    ErrorPolicyBinding, ProviderErrorEntry, ProviderErrorPolicy, transport_failure,
};
use pl_model_wire::transport::{RawSseFrame, RequestDiagnostics};
use pl_model_wire::wire_codec::{PreparedHttpRequest, WireStreamDecoder};
use pl_protocol::{ProviderFailureStage, ProviderRecovery, RetryDisposition};
use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
};

use codex_socket::tungstenite::Message;
use codex_socket::tungstenite::client::IntoClientRequest;
use codex_socket::tungstenite::http::header::AUTHORIZATION;
use codex_socket::tungstenite::http::{HeaderName, HeaderValue};
use futures::StreamExt;
use pl_protocol::{PureError, Result};
use serde_json::{Map, Value};
use tokio::sync::OwnedMutexGuard;
use tokio::time::timeout;

use crate::completion::{AssistantReplay, CompletionTraceContext};
use crate::protocol::{RESPONSES_WEBSOCKET_DIALECT, WireApi};
use crate::runtime::ModelSession;
use crate::runtime::invocation::AttemptDispatch;
use crate::runtime::openai::sent_model_from_wire_body;
use crate::runtime::openai::sse::SseStreamEvent;
use crate::runtime::session::{
    ActiveResponsesConnection, ResponsesContinuation, ResponsesWebSocketConnection,
    ResponsesWebSocketSession, SubscriptionConnectionAuth,
};
use crate::runtime::transport_policy::{
    RESPONSES_WEBSOCKET_CONNECT_TIMEOUT, RESPONSES_WEBSOCKET_SEND_TIMEOUT,
};
use crate::stream::event::ModelStreamEvent;
use crate::stream::replay::ReplayCollector;
use crate::stream::{CompletionEventStream, StreamErrorBinding, decode_wire_stream};

mod dialer;
pub(crate) mod error;
mod subscription;

use error::{
    close_error, connection_error, handshake_error, handshake_timeout_error, protocol_error,
};
#[derive(Debug)]
enum ResponsesStreamState {
    Open,
    Completed(Box<SseStreamEvent>),
    Failed { detail: String },
    Closed,
}

pub(super) struct StreamResponsesInput<'a> {
    pub api_base: String,
    pub upgrade_client: &'a reqwest::Client,
    pub proxy: Option<&'a hyper_util::client::proxy::matcher::Matcher>,
    #[cfg(test)]
    pub fixture_origin: Option<&'a reqwest::Url>,
    pub token: Option<String>,
    pub provider_headers: Option<&'a HashMap<String, String>>,
    pub model_headers: &'a HashMap<String, String>,
    pub affinity: super::cache_key::SessionAffinity,
    pub connection_key: u64,
    pub model_session: ModelSession,
    pub prepared: PreparedHttpRequest,
    pub trace: Option<CompletionTraceContext>,
    pub endpoint: &'a crate::protocol::ProtocolEndpoint,
    pub error_policy: &'static dyn ProviderErrorPolicy,
    pub decoder: Box<dyn WireStreamDecoder>,
    pub cancellation: tokio_util::sync::CancellationToken,
    pub dispatch: &'a AttemptDispatch,
    pub admission: Option<super::ModelRequestAdmission>,
    pub response_idle_timeout: Option<std::time::Duration>,
}

pub(super) struct OpenedResponsesStream {
    pub events: CompletionEventStream,
    pub sent_model: String,
}

pub(super) async fn stream_responses(
    input: StreamResponsesInput<'_>,
) -> Result<OpenedResponsesStream> {
    let mut request = handshake_request(&input)?;
    let StreamResponsesInput {
        #[cfg(test)]
        fixture_origin,
        affinity,
        connection_key,
        model_session,
        prepared,
        trace,
        endpoint,
        error_policy,
        decoder,
        cancellation,
        response_idle_timeout,
        dispatch,
        admission,
        ..
    } = input;
    let is_subscription = endpoint.chatgpt_subscription().is_some();
    let subscription_auth = endpoint
        .chatgpt_subscription()
        .cloned()
        .map(|subscription| SubscriptionConnectionAuth {
            subscription,
            authorization: request.headers()[AUTHORIZATION].clone(),
            credential_workspace: endpoint
                .authorization
                .as_ref()
                .and_then(|auth| auth.workspace_id())
                .map(str::to_owned),
        });
    affinity.apply(request.headers_mut())?;
    let connection_key = (connection_key, affinity);
    let diagnostics = Arc::new(RequestDiagnostics::from_headers(request.headers()));
    let initial_rejection = dispatch.subscription_rejection.clone();
    let visible_output = prepared.visible_output;
    let expected_sent_model = prepared.sent_model.clone();
    let admission = if let Some(subscription) = endpoint.chatgpt_subscription().cloned() {
        let web_search = prepared.uses_web_search();
        let model = prepared.sent_model;
        let validate: super::ModelRequestAdmission = Arc::new(move || {
            if let Some(admit) = &admission {
                admit()?;
            }
            subscription.validate_model(&model, web_search)
        });
        Some(validate)
    } else {
        admission
    };
    let mut body = prepared.body;
    normalize_websocket_request_body(&mut body, is_subscription);

    // Own invalidation before the first await that can publish/send a request.
    let mut state = WebSocketEventState {
        guard: model_session.lock_responses_websocket().await,
        received_text: false,
        state: ResponsesStreamState::Open,
        used_continuation: false,
        full_request: body,
        oversized: dispatch.oversized.clone(),
        model_session: model_session.clone(),
        replay: ReplayCollector::default(),
        diagnostics: diagnostics.clone(),
        is_subscription,
    };
    if !state
        .guard
        .can_reuse(&connection_key, subscription_auth.as_ref())
    {
        state.guard.invalidate();
        state.guard.reap_retired().await?;
        if cancellation.is_cancelled() {
            return Err(PureError::LlmError(
                "model invocation cancelled before WebSocket connect".into(),
            ));
        }
        if let Some(admit) = &admission {
            admit()?;
        }
        dispatch.submission.connecting();
        let socket = connect(
            request,
            #[cfg(test)]
            fixture_origin,
            ErrorPolicyBinding {
                policy: error_policy,
                wire_api: crate::protocol::WireApi::Responses,
                endpoint: Some(endpoint),
            },
            &diagnostics,
        )
        .await?;
        state.guard.active = Some(ActiveResponsesConnection {
            key: connection_key,
            subscription_auth,
            socket,
            continuation: None,
        });
    }

    dispatch.reasoning_included.store(
        active_connection(&mut state.guard)?
            .socket
            .reasoning_included,
        Ordering::Relaxed,
    );
    let (mut suffix, fallback_reason) =
        match incremental_request(&state.guard, &state.full_request, &mut state.oversized) {
            Ok(incremental) => (Some(incremental), None),
            Err(reason) => (None, Some(reason)),
        };
    let used_continuation = suffix.is_some();
    // The full body is already owned by the pending continuation. Serialize
    // it in place rather than duplicating an entire history on reconnect.
    let wire_body = suffix.as_mut().unwrap_or(&mut state.full_request);
    if used_continuation && !is_subscription {
        model_session.record_continuation_attempt();
    }
    state.used_continuation = used_continuation;
    let wire_input_items = wire_body
        .get("input")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let (previous_prefix_items, first_differing_index) = fallback_reason
        .and_then(IncrementalRequestFallbackReason::prefix_mismatch)
        .map_or((0, 0), |diagnostics| {
            (
                diagnostics.previous_prefix_items,
                diagnostics.first_differing_index,
            )
        });
    let request_mode = if used_continuation {
        "incremental"
    } else {
        "full"
    };
    let sent_model = sent_model_from_wire_body(wire_body)?;
    if sent_model != expected_sent_model {
        return Err(PureError::LlmError(format!(
            "Responses WebSocket request protocol error: final wire model changed from {expected_sent_model:?} to {sent_model:?}"
        )));
    }
    let request_text = response_create_text(wire_body)?;
    if active_connection(&mut state.guard)?
        .socket
        .max_message_bytes
        .is_some_and(|limit| request_text.len() > limit)
    {
        return Err(message_too_large());
    }
    super::wire_capture::capture_responses_websocket(request_mode, wire_body, trace.as_ref())
        .await?;
    let input = state.full_request.get("input");
    let input_items = input.and_then(Value::as_array).map_or(0, Vec::len);
    tracing::debug!(
        request_mode,
        fallback_reason = fallback_reason.map_or("none", IncrementalRequestFallbackReason::as_str),
        input_items,
        wire_input_items,
        context_bytes = input
            .and_then(|input| pl_model_types::context::encoded_json_bytes(input).ok())
            .unwrap_or(0),
        request_bytes = request_text.len(),
        previous_prefix_items,
        first_differing_index,
        "Responses WebSocket request prepared"
    );
    let idle = response_idle_timeout.unwrap_or(RESPONSES_WEBSOCKET_SEND_TIMEOUT);
    if let Err(error) = send_request(
        &mut state.guard,
        request_text,
        idle,
        cancellation,
        dispatch,
        admission,
        is_subscription,
    )
    .await
    {
        state.guard.invalidate();
        if is_subscription {
            // A timed-out send may have already reached the pump. Join it
            // before recovery reads the submission boundary.
            let _ = state.guard.reap_retired().await;
        }
        return Err(error);
    }
    let progress = crate::stream::progress::ProgressTimeout::start(Some(idle));
    if used_continuation && is_subscription {
        model_session.record_continuation_attempt();
    }

    let stream: BoxStream<'static, Result<RawSseFrame>> =
        futures::stream::unfold(state, |mut state| async move {
            match &state.state {
                ResponsesStreamState::Open => {}
                ResponsesStreamState::Completed(_) => {
                    if let Err(error) = state.finish_completed_response() {
                        let error = state.fail(error);
                        return Some((Err(error), state));
                    }
                    return None;
                }
                ResponsesStreamState::Failed { detail } => {
                    tracing::debug!(detail, "Responses WebSocket stream stopped");
                    return None;
                }
                ResponsesStreamState::Closed => return None,
            }
            let event = state.next_event().await;
            Some((event, state))
        })
        .boxed();
    let events = decode_wire_stream(
        decoder,
        stream,
        visible_output,
        false,
        trace,
        StreamErrorBinding {
            entry: ProviderErrorEntry::WebSocket,
            initial_rejection: initial_rejection.clone(),
            api: WireApi::Responses,
            endpoint: endpoint.clone(),
            policy: error_policy,
        },
        progress,
    )
    .map(move |mut event| {
        // Only this owner knows whether the physical request used a continuation.
        let failure = match &mut event {
            Ok(ModelStreamEvent::Failed { failure }) => Some(failure),
            Err(PureError::Provider(failure)) => Some(failure.as_mut()),
            _ => None,
        };
        if let Some(failure) = failure
            && failure.context.recovery == ProviderRecovery::FullContext
        {
            if used_continuation
                && initial_rejection
                    .as_ref()
                    .is_none_or(|proof| proof.load(Ordering::Acquire))
            {
                model_session.record_continuation_invalid();
            } else {
                failure.context.recovery = ProviderRecovery::None;
                failure.retry = RetryDisposition::Permanent;
            }
        }
        event
    })
    .boxed();
    Ok(OpenedResponsesStream { events, sent_model })
}

fn handshake_request<'a>(input: &StreamResponsesInput<'a>) -> Result<HandshakeRequest<'a>> {
    if input.endpoint.chatgpt_subscription().is_some() {
        let proxy = input.proxy.ok_or_else(|| {
            PureError::ConfigError("missing ChatGPT WebSocket upgrade client".into())
        })?;
        let request = subscription::handshake_request(
            input.upgrade_client,
            input.endpoint,
            input.token.as_deref(),
            input.model_headers,
        )?;
        Ok(HandshakeRequest::Subscription(proxy, request))
    } else {
        let (url, request) = standard_handshake_request(
            &input.api_base,
            input.token.as_deref(),
            input.provider_headers,
            input.model_headers,
        )?;
        Ok(HandshakeRequest::Standard(url, request))
    }
}

fn standard_handshake_request(
    api_base: &str,
    token: Option<&str>,
    provider_headers: Option<&HashMap<String, String>>,
    model_headers: &HashMap<String, String>,
) -> Result<(
    reqwest::Url,
    codex_socket::tungstenite::handshake::client::Request,
)> {
    let url = responses_websocket_url(api_base)?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|error| PureError::HttpError(error.to_string()))?;
    request.headers_mut().insert(
        HeaderName::from_static("openai-beta"),
        HeaderValue::from_static(RESPONSES_WEBSOCKET_DIALECT),
    );
    if let Some(token) = token {
        let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|error| PureError::HttpError(error.to_string()))?;
        value.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, value);
    }
    if let Some(headers) = provider_headers {
        insert_headers(request.headers_mut(), headers)?;
    }
    insert_headers(request.headers_mut(), model_headers)?;

    Ok((url, request))
}

fn responses_websocket_url(api_base: &str) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(api_base.trim_end_matches('/'))
        .map_err(|error| PureError::ConfigError(format!("invalid provider base URL: {error}")))?;
    let websocket_scheme = match url.scheme() {
        "https" => "wss",
        "http" => "ws",
        "wss" => "wss",
        "ws" => "ws",
        scheme => {
            return Err(PureError::ConfigError(format!(
                "unsupported provider URL scheme for WebSocket: {scheme}"
            )));
        }
    };
    url.set_scheme(websocket_scheme).map_err(|()| {
        PureError::ConfigError("failed to construct Responses WebSocket URL".to_string())
    })?;
    let path = format!("{}/responses", url.path().trim_end_matches('/'));
    url.set_path(&path);
    Ok(url)
}

fn insert_headers(
    target: &mut codex_socket::tungstenite::http::HeaderMap,
    headers: &HashMap<String, String>,
) -> Result<()> {
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| PureError::HttpError(error.to_string()))?;
        let mut value = HeaderValue::from_str(value)
            .map_err(|error| PureError::HttpError(error.to_string()))?;
        value.set_sensitive(true);
        target.insert(name, value);
    }
    Ok(())
}

enum HandshakeRequest<'a> {
    Standard(
        reqwest::Url,
        codex_socket::tungstenite::handshake::client::Request,
    ),
    Subscription(
        &'a hyper_util::client::proxy::matcher::Matcher,
        reqwest::Request,
    ),
}

impl HandshakeRequest<'_> {
    fn headers(&self) -> &reqwest::header::HeaderMap {
        match self {
            Self::Standard(_, request) => request.headers(),
            Self::Subscription(_, request) => request.headers(),
        }
    }

    fn headers_mut(&mut self) -> &mut reqwest::header::HeaderMap {
        match self {
            Self::Standard(_, request) => request.headers_mut(),
            Self::Subscription(_, request) => request.headers_mut(),
        }
    }
}

fn normalize_websocket_request_body(body: &mut Map<String, Value>, is_subscription: bool) {
    body.remove("previous_response_id");
    if is_subscription {
        body.remove("stream");
        body.remove("stream_id");
    }
    // WS continuation 只属于当前物理连接；供应商会拒绝把该响应持久化到服务端。
    body.insert("store".to_string(), Value::Bool(false));
    // Responses WebSocket v2 的 `response.create` schema 要求显式携带 tools；
    // HTTP Responses 接受省略空工具列表，但兼容 WS 代理可能直接关闭连接。
    body.entry("tools".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
}

async fn connect(
    request: HandshakeRequest<'_>,
    #[cfg(test)] fixture_origin: Option<&reqwest::Url>,
    error_policy: ErrorPolicyBinding<'_>,
    diagnostics: &RequestDiagnostics,
) -> Result<ResponsesWebSocketConnection> {
    match request {
        HandshakeRequest::Subscription(proxy, request) => {
            #[cfg(test)]
            let request = {
                let mut request = request;
                if let Some(mut origin) = fixture_origin.cloned() {
                    origin.set_path(request.url().path());
                    origin.set_query(request.url().query());
                    *request.url_mut() = origin;
                }
                request
            };
            subscription::connect(proxy, request, error_policy, diagnostics).await
        }
        HandshakeRequest::Standard(url, request) => {
            let (connection, response) = timeout(
                RESPONSES_WEBSOCKET_CONNECT_TIMEOUT,
                dialer::connect(request, &url),
            )
            .await
            .map_err(handshake_timeout_error)?
            .map_err(|error| handshake_error(error, error_policy, diagnostics))?;
            Ok(ResponsesWebSocketConnection::new(connection).with_headers(response.headers()))
        }
    }
}

// A replay with omitted ciphertext must never alias a different response
// that happens to have identical visible text. Only in-memory identities
// survive normalization; encrypted data is not retained a second time.
#[derive(Clone)]
pub(super) struct ReplayIdentity {
    digest: [u8; 32],
    pub(super) referenced: bool,
}

pub(super) fn replay_identities(
    request: &crate::completion::CompletionRequest,
) -> Vec<ReplayIdentity> {
    request
        .replay_spans
        .iter()
        .filter_map(|span| replay_identity(&span.output, false))
        .collect()
}

fn replay_identity(output: &[Value], referenced: bool) -> Option<ReplayIdentity> {
    use sha2::{Digest, Sha256};
    if !pl_model_openai_wire::openai::oversized_reasoning(output) {
        return None;
    }
    let mut digest = Sha256::new();
    for (index, item) in output.iter().enumerate() {
        if let Some(text) = item.get("encrypted_content").and_then(Value::as_str) {
            digest.update(index.to_le_bytes());
            digest.update(text.len().to_le_bytes());
            digest.update(text.as_bytes());
        }
    }
    Some(ReplayIdentity {
        digest: digest.finalize().into(),
        referenced,
    })
}

/// Estimate on the same normalized prefix as the sender, without connecting,
/// consuming a continuation or changing the retry/cooldown state.
pub(super) async fn preview_replay(
    runtime: &super::ModelRuntime,
    session: &super::ModelSession,
    request: &crate::completion::CompletionRequest,
    scope: super::PromptCacheScope,
    identities: &mut [ReplayIdentity],
) {
    if session.uses_responses_http_fallback(runtime.connection_fingerprint()) {
        return;
    }
    let guard = session.lock_responses_websocket().await;
    if !guard
        .active
        .as_ref()
        .is_some_and(|a| a.key.0 == runtime.connection_fingerprint() && a.socket.can_reuse())
    {
        return;
    }
    let context =
        super::ModelInvocationContext::new(session.clone()).with_prompt_cache_scope(scope);
    let Ok(key) = runtime.prompt_cache_key(&context) else {
        return;
    };
    let Ok((prepared, _)) =
        runtime.prepare_request_body(request.clone(), key.as_deref(), &context.purpose)
    else {
        return;
    };
    let mut body = prepared.request.body;
    normalize_websocket_request_body(
        &mut body,
        runtime.endpoint().chatgpt_subscription().is_some(),
    );
    let _ = incremental_request(&guard, &body, identities);
}

fn incremental_request(
    session: &ResponsesWebSocketSession,
    current: &Map<String, Value>,
    oversized: &mut [ReplayIdentity],
) -> std::result::Result<Map<String, Value>, IncrementalRequestFallbackReason> {
    let active = session
        .active
        .as_ref()
        .ok_or(IncrementalRequestFallbackReason::MissingPreviousRequest)?;
    let continuation = active
        .continuation
        .as_ref()
        .ok_or(IncrementalRequestFallbackReason::MissingPreviousRequest)?;
    if continuation.oversized.len() > oversized.len()
        || continuation
            .oversized
            .iter()
            .zip(oversized.iter())
            .any(|(a, b)| a.digest != b.digest)
    {
        return Err(IncrementalRequestFallbackReason::RequestPropertiesChanged);
    }
    let previous = &continuation.request;
    let response_id = &continuation.response_id;
    let mut incremental = request_properties(current);
    if request_properties(previous) != incremental {
        return Err(IncrementalRequestFallbackReason::RequestPropertiesChanged);
    }
    let previous_items = previous
        .get("input")
        .and_then(Value::as_array)
        .ok_or(IncrementalRequestFallbackReason::PreviousInputNotArray)?;
    let current_items = current
        .get("input")
        .and_then(Value::as_array)
        .ok_or(IncrementalRequestFallbackReason::CurrentInputNotArray)?;
    // Compare the two borrowed slices without cloning prior turns or media.
    let Some(suffix) = current_items
        .strip_prefix(previous_items.as_slice())
        .and_then(|rest| rest.strip_prefix(continuation.items.as_slice()))
    else {
        let previous_prefix_items = previous_items.len() + continuation.items.len();
        let first_differing_index = previous_items
            .iter()
            .chain(&continuation.items)
            .zip(current_items)
            .position(|(previous, current)| previous != current)
            .unwrap_or_else(|| previous_prefix_items.min(current_items.len()));
        return Err(IncrementalRequestFallbackReason::InputPrefixMismatch {
            previous_prefix_items,
            first_differing_index,
        });
    };
    if active.subscription_auth.is_some() && suffix.is_empty() {
        return Err(IncrementalRequestFallbackReason::NoNewInput);
    }
    incremental.insert("input".to_string(), Value::Array(suffix.to_vec()));
    incremental.insert(
        "previous_response_id".to_string(),
        Value::String(response_id.to_string()),
    );
    oversized[..continuation.oversized.len()].clone_from_slice(&continuation.oversized);
    Ok(incremental)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IncrementalRequestFallbackReason {
    MissingPreviousRequest,
    RequestPropertiesChanged,
    PreviousInputNotArray,
    CurrentInputNotArray,
    NoNewInput,
    InputPrefixMismatch {
        previous_prefix_items: usize,
        first_differing_index: usize,
    },
}

impl IncrementalRequestFallbackReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::MissingPreviousRequest => "missingPreviousRequest",
            Self::RequestPropertiesChanged => "requestPropertiesChanged",
            Self::PreviousInputNotArray => "previousInputNotArray",
            Self::CurrentInputNotArray => "currentInputNotArray",
            Self::NoNewInput => "noNewInput",
            Self::InputPrefixMismatch { .. } => "inputPrefixMismatch",
        }
    }

    const fn prefix_mismatch(self) -> Option<InputPrefixMismatchDiagnostics> {
        match self {
            Self::InputPrefixMismatch {
                previous_prefix_items,
                first_differing_index,
            } => Some(InputPrefixMismatchDiagnostics {
                previous_prefix_items,
                first_differing_index,
            }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InputPrefixMismatchDiagnostics {
    previous_prefix_items: usize,
    first_differing_index: usize,
}

fn request_properties(body: &Map<String, Value>) -> Map<String, Value> {
    body.iter()
        .filter(|(key, _)| !matches!(key.as_str(), "input" | "previous_response_id" | "type"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn response_create_text(body: &mut Map<String, Value>) -> Result<String> {
    body.insert(
        "type".to_string(),
        Value::String("response.create".to_string()),
    );
    pl_model_openai_wire::order_routing_fields(body);
    serde_json::to_string(body).map_err(|error| PureError::ConfigError(error.to_string()))
}

fn message_too_large() -> PureError {
    let mut failure = transport_failure(
        ProviderFailureStage::Stream,
        "Responses WebSocket message too large",
    );
    failure.context.recovery = ProviderRecovery::HttpFallback;
    failure.code = Some("websocket_message_too_large".into());
    failure.into()
}

async fn send_request(
    session: &mut OwnedMutexGuard<ResponsesWebSocketSession>,
    request_text: String,
    idle: std::time::Duration,
    cancellation: tokio_util::sync::CancellationToken,
    dispatch: &AttemptDispatch,
    admission: Option<super::ModelRequestAdmission>,
    is_subscription: bool,
) -> Result<()> {
    let connection = &mut active_connection(session)?.socket;
    if cancellation.is_cancelled() {
        return Err(PureError::LlmError(
            "model invocation cancelled before WebSocket send".into(),
        ));
    }
    if let Some(admit) = &admission {
        admit()?;
    }
    let submission = if is_subscription {
        Some(dispatch.submission.clone())
    } else {
        dispatch.submission.submitting()?;
        None
    };
    timeout(
        idle,
        connection.send(
            Message::Text(request_text.into()),
            cancellation,
            admission,
            submission,
        ),
    )
    .await
    .map_err(|source| {
        transport_failure(
            ProviderFailureStage::Request,
            "Responses WebSocket send timed out",
        )
        .with_source(source)
    })?
}

struct WebSocketEventState {
    guard: OwnedMutexGuard<ResponsesWebSocketSession>,
    received_text: bool,
    state: ResponsesStreamState,
    used_continuation: bool,
    full_request: Map<String, Value>,
    oversized: Vec<ReplayIdentity>,
    model_session: ModelSession,
    replay: ReplayCollector,
    diagnostics: Arc<RequestDiagnostics>,
    is_subscription: bool,
}

impl WebSocketEventState {
    async fn next_event(&mut self) -> Result<RawSseFrame> {
        loop {
            let next = active_connection(&mut self.guard)?.socket.next().await;
            let (message, observed_at) = match next {
                Some(Ok(message)) => message,
                Some(Err(error)) => return Err(self.invalidate_with_connection_error(error)),
                None => {
                    return Err(self.invalidate_with_connection_error(connection_error(
                        "connection closed before a terminal response event",
                    )));
                }
            };
            match message {
                Message::Text(text) => {
                    self.received_text = true;
                    let value: Value = match serde_json::from_str(text.as_str()) {
                        Ok(value) => value,
                        Err(source) => {
                            let error = error::protocol_failure(
                                ProviderFailureStage::Stream,
                                "invalid JSON WebSocket event",
                            )
                            .with_source(source)
                            .into();
                            return Err(self.fail(error));
                        }
                    };
                    let (request_id, header_retry) = error::frame_headers(&value, observed_at);
                    if let Err(error) = self.observe_frame(value) {
                        return Err(self.fail(error));
                    }
                    return Ok(RawSseFrame {
                        data: text.to_string(),
                        event_name: None,
                        request_id,
                        diagnostics: self.diagnostics.clone(),
                        observed_at,
                        header_retry,
                    });
                }
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                Message::Binary(_) => {
                    let error = protocol_error("unexpected binary event");
                    return Err(self.fail(error));
                }
                Message::Close(frame) => {
                    let error = if !self.received_text
                        && frame
                            .as_ref()
                            .is_some_and(|frame| u16::from(frame.code) == 1009)
                    {
                        message_too_large()
                    } else {
                        close_error(frame)
                    };
                    return Err(self.fail(error));
                }
            }
        }
    }

    fn observe_frame(&mut self, value: Value) -> Result<()> {
        let kind = value.get("type").and_then(Value::as_str);
        if matches!(
            kind,
            Some("error" | "response.failed" | "response.incomplete")
        ) {
            self.guard.invalidate();
            self.state = ResponsesStreamState::Failed {
                detail: "provider returned terminal response".into(),
            };
            // The bound codec still receives the full frame, including any usage report.
            return Ok(());
        }
        let event: SseStreamEvent = serde_json::from_value(value).map_err(|source| {
            error::protocol_failure(
                ProviderFailureStage::Stream,
                "invalid Responses WebSocket event structure",
            )
            .with_source(source)
        })?;
        if let Some(update) = crate::runtime::openai::sse::replay_update(&event) {
            self.replay.apply(update)?;
        }
        if event.kind == "response.completed" {
            self.state = ResponsesStreamState::Completed(Box::new(event));
        }
        Ok(())
    }

    fn invalidate_with_connection_error(&mut self, error: PureError) -> PureError {
        self.fail(error)
    }

    fn fail(&mut self, error: PureError) -> PureError {
        self.guard.invalidate();
        self.state = ResponsesStreamState::Failed {
            detail: error.to_string(),
        };
        error
    }

    fn finish_completed_response(&mut self) -> Result<()> {
        let ResponsesStreamState::Completed(completed) = &self.state else {
            return Ok(());
        };
        let event = completed.as_ref().clone();
        self.commit_completed_response(&event)?;
        if self.used_continuation {
            self.model_session.record_continuation_used();
        }
        self.state = ResponsesStreamState::Closed;
        Ok(())
    }

    fn commit_completed_response(&mut self, event: &SseStreamEvent) -> Result<()> {
        let response = event.response.as_ref();
        let response_id = response
            .and_then(|response| response.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map(ToString::to_string);
        let response_items = match self.replay.finish()? {
            Some(AssistantReplay::Responses { output }) => output,
            _ => {
                return Err(protocol_error(
                    "completed Responses stream has no native replay",
                ));
            }
        };
        // Native replay preserves every output field. An abbreviated terminal can
        // use validated completed items, but an id alone cannot prove an empty prefix.
        let complete_output = !response_items.is_empty()
            || response
                .and_then(|response| response.get("output"))
                .is_some_and(Value::is_array);
        if let Some(identity) = replay_identity(&response_items, true) {
            self.oversized.push(identity);
        }
        active_connection(&mut self.guard)?.continuation = response_id
            .filter(|_| complete_output)
            .map(|response_id| ResponsesContinuation {
                oversized: std::mem::take(&mut self.oversized),
                request: std::mem::take(&mut self.full_request),
                response_id,
                items: pl_model_openai_wire::openai::replay_output_items(&response_items)
                    .map(|item| {
                        pl_model_openai_wire::openai::project_responses_history_item(
                            item.clone(),
                            self.is_subscription,
                        )
                    })
                    .collect(),
            });
        Ok(())
    }
}

fn active_connection(
    session: &mut ResponsesWebSocketSession,
) -> Result<&mut ActiveResponsesConnection> {
    session
        .active
        .as_mut()
        .ok_or_else(|| connection_error("connection is unavailable"))
}

impl Drop for WebSocketEventState {
    fn drop(&mut self) {
        if !matches!(self.state, ResponsesStreamState::Closed) {
            self.guard.invalidate();
        }
    }
}
