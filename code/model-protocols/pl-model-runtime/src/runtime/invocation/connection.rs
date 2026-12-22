//! Connection selection and opening HTTP/SSE or Responses WebSocket streams.
use super::{AttemptDispatch, OpenAiTransport, OpenedCompletionStream};
use crate::completion::CompletionTraceContext;
use crate::protocol::{ConnectionMode, ProtocolEndpoint, WireApi};
use crate::runtime::invocation_context::InvocationPurpose;
use crate::runtime::transport_policy::RESPONSES_WEBSOCKET_IDLE_TIMEOUT;
use crate::runtime::{ModelRuntime, ModelSession, responses_websocket, wire_capture};
use pl_model_wire::provider_error::{ErrorPolicyBinding, ProviderErrorEntry};
use pl_model_wire::wire_codec::PreparedHttpRequest;
use pl_protocol::{PureError, Result};

impl ModelRuntime {
    pub(super) fn active_transport(
        &self,
        session: &ModelSession,
        purpose: &InvocationPurpose,
    ) -> OpenAiTransport {
        let transport = &self.model.extra.binding.transport;
        let connection_key = self.connection_fingerprint();
        if matches!(purpose, InvocationPurpose::Completion)
            && transport.protocol == WireApi::Responses
            && transport.default_connection_mode == ConnectionMode::WebSocket
            && !session.uses_responses_http_fallback(connection_key)
        {
            return OpenAiTransport::ResponsesWebSocket;
        }
        OpenAiTransport::Http
    }
    pub(super) fn supports_http_fallback(&self) -> bool {
        self.model
            .extra
            .binding
            .transport
            .supported_connection_modes
            .contains(&ConnectionMode::Http)
    }
    pub(super) fn stream_events(
        &self,
        prepared: PreparedHttpRequest,
        session: ModelSession,
        trace: Option<CompletionTraceContext>,
        purpose: &InvocationPurpose,
        cancellation: tokio_util::sync::CancellationToken,
        dispatch: &AttemptDispatch<'_>,
    ) -> impl std::future::Future<Output = Result<OpenedCompletionStream>> + Send {
        let http_client = self.http_client.clone();
        #[cfg(test)]
        let http_fixture_origin = self.http_fixture_origin.clone();
        let api_base = self.resolve_base_url();
        let endpoint = self.endpoint.clone();
        let codec = self.codec;
        let error_policy = self.error_policy;
        let model_headers = match purpose {
            InvocationPurpose::Completion => self.model.extra.binding.request.headers.clone(),
            InvocationPurpose::RemoteCompaction { headers, .. } => headers.clone(),
        };
        let wire_api = self.model.extra.binding.transport.protocol;
        let connection_key = self.connection_fingerprint();
        let admission = self.request_admission.clone();
        let transport = self.active_transport(&session, purpose);
        async move {
            validate_subscription_transport(&endpoint, transport, purpose, &prepared)?;
            if endpoint.chatgpt_subscription().is_some() {
                endpoint.validate_bound_headers(&model_headers)?;
            }
            let expected_sent_model = prepared.sent_model.clone();
            let decoder = codec.new_stream_decoder(wire_api, &prepared.body);
            if endpoint.authorization.is_some()
                && (transport != OpenAiTransport::Http || wire_api != WireApi::Responses)
            {
                return Err(PureError::ConfigError(
                    "the delegated credential requires Responses over HTTP".into(),
                ));
            }
            let token = endpoint.resolve_bearer_token().await?;
            let binding = ErrorPolicyBinding {
                policy: error_policy,
                wire_api,
                endpoint: Some(&endpoint),
            };
            if transport == OpenAiTransport::ResponsesWebSocket {
                if wire_api != WireApi::Responses {
                    return Err(PureError::ConfigError(
                        "web_socket connection mode requires the Responses API".to_string(),
                    ));
                }
                let opened = responses_websocket::stream_responses(
                    responses_websocket::StreamResponsesInput {
                        api_base,
                        token,
                        provider_headers: endpoint.http_headers.as_ref(),
                        model_headers: &model_headers,
                        connection_key,
                        model_session: session,
                        body: prepared.body,
                        expected_sent_model,
                        trace,
                        endpoint: &endpoint,
                        error_policy,
                        decoder,
                        visible_output: prepared.visible_output,
                        cancellation,
                        dispatch,
                        admission,
                    },
                )
                .await?;
                return Ok(OpenedCompletionStream {
                    events: opened.events,
                    sent_model: opened.sent_model,
                    idle_timeout: Some(RESPONSES_WEBSOCKET_IDLE_TIMEOUT),
                });
            }
            let validate_subscription_catalog = || {
                let Some(subscription) = endpoint.chatgpt_subscription() else {
                    return Ok(());
                };
                let web_search = prepared
                    .body
                    .get("tools")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|tools| tools.iter().any(|tool| tool["type"] == "web_search"));
                subscription.validate_model(&prepared.sent_model, web_search)
            };
            // Catalog and usage admission can change while resolving a credential or
            // writing the capture. Use the actual wire slug at both boundaries.
            validate_subscription_catalog()?;
            let capture = wire_capture::capture_http(&prepared, trace.as_ref()).await?;
            let mut headers = endpoint.request_headers(token.as_deref(), &model_headers)?;
            for (name, value) in &prepared.extra_headers {
                let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                    .map_err(|error| {
                        PureError::Protocol(format!("invalid wire header name `{name}`: {error}"))
                    })?;
                let header_value =
                    reqwest::header::HeaderValue::from_str(value).map_err(|error| {
                        PureError::Protocol(format!("invalid wire header value `{name}`: {error}"))
                    })?;
                headers.insert(header_name, header_value);
            }
            let request = http_client
                .post(format!("{api_base}{}", prepared.path_and_query))
                .json(&prepared.body)
                .headers(headers)
                .header("accept", "text/event-stream")
                .build()
                .map_err(crate::runtime::transport::reqwest_error_to_pure)?;
            if endpoint.chatgpt_subscription().is_some() {
                pl_model_wire::protocol::chatgpt::validate_responses_request(&request)?;
            }
            if cancellation.is_cancelled() {
                return Err(PureError::LlmError(
                    "model invocation cancelled before HTTP send".into(),
                ));
            }
            if let Some(admit) = &admission {
                admit()?;
            }
            validate_subscription_catalog()?;
            dispatch.submitting()?;
            #[cfg(test)]
            let request = {
                let mut request = request;
                if let Some(mut origin) = http_fixture_origin {
                    // Substitute only the transport destination after policy checks.
                    origin.set_path(request.url().path());
                    origin.set_query(request.url().query());
                    *request.url_mut() = origin;
                }
                request
            };
            let stream = match crate::runtime::transport::sse_frames(
                reqwest::RequestBuilder::from_parts(http_client, request),
                prepared.sse_content_type,
                Some(binding),
            )
            .await
            {
                Ok(stream) => {
                    if let Some(capture) = &capture {
                        capture.record_stage("streamOpened").await?;
                    }
                    stream
                }
                Err(error) => {
                    if let Some(capture) = &capture {
                        capture.record_stage("streamOpenFailed").await?;
                    }
                    return Err(error);
                }
            };

            let raw_stream = wire_capture::observe_http_stream(stream, capture);
            Ok(OpenedCompletionStream {
                events: crate::stream::decode_wire_stream(
                    decoder,
                    raw_stream,
                    prepared.visible_output,
                    prepared.close_on_terminal,
                    trace,
                    crate::stream::StreamErrorBinding {
                        entry: ProviderErrorEntry::Sse,
                        api: wire_api,
                        endpoint,
                        policy: error_policy,
                    },
                ),
                sent_model: prepared.sent_model,
                idle_timeout: None,
            })
        }
    }
}

fn validate_subscription_transport(
    endpoint: &ProtocolEndpoint,
    transport: OpenAiTransport,
    purpose: &InvocationPurpose,
    prepared: &PreparedHttpRequest,
) -> Result<()> {
    if endpoint.chatgpt_subscription().is_none() {
        return Ok(());
    }
    super::super::client::validate_chatgpt_service_capabilities(endpoint)?;
    if transport != OpenAiTransport::Http
        || !matches!(purpose, InvocationPurpose::Completion)
        || prepared.path_and_query != "/responses"
    {
        return Err(PureError::ConfigError(
            "ChatGPT requires the official Responses HTTP inference endpoint".into(),
        ));
    }
    // Model/endpoint headers are checked by validate_chatgpt_binding and request_headers.
    // Codec-owned additions are merged later and must not override that protected identity.
    if !prepared.extra_headers.is_empty() {
        return Err(PureError::ConfigError(
            "ChatGPT Responses does not permit additional wire headers".into(),
        ));
    }
    Ok(())
}
