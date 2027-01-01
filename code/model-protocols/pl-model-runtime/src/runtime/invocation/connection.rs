//! Connection selection and opening HTTP/SSE or Responses WebSocket streams.
use super::{AttemptDispatch, OpenedCompletionStream};
use crate::completion::CompletionTraceContext;
use crate::protocol::{ConnectionMode, WireApi};
use crate::runtime::cache_key::SessionAffinity;
use crate::runtime::invocation_context::InvocationPurpose;
use crate::runtime::{ModelRuntime, ModelSession, responses_websocket, wire_capture};
use pl_model_wire::provider_error::{ErrorPolicyBinding, ProviderErrorEntry};
use pl_model_wire::wire_codec::{PreparedHttpRequest, WireStreamDecoder};
use pl_protocol::{PureError, Result};

impl ModelRuntime {
    pub(super) fn active_transport(
        &self,
        session: &ModelSession,
        purpose: &InvocationPurpose,
    ) -> ConnectionMode {
        let transport = &self.model.spec.binding.transport();
        let connection_key = self.connection_fingerprint();
        // API-key native compaction adds a request-specific beta header.
        // Subscription triggers are ordinary input items on the same socket.
        if (matches!(purpose, InvocationPurpose::Completion)
            || self.endpoint.chatgpt_subscription().is_some())
            && transport.protocol == WireApi::Responses
            && transport.default_connection_mode == ConnectionMode::WebSocket
            && !session.uses_responses_http_fallback(connection_key)
        {
            return ConnectionMode::WebSocket;
        }
        ConnectionMode::Http
    }

    pub(super) fn supports_http_fallback(&self) -> bool {
        self.model
            .spec
            .binding
            .supported_connection_modes
            .contains(&ConnectionMode::Http)
    }

    pub(super) async fn stream_events(
        &self,
        attempt: pl_model_wire::wire_codec::PreparedAttempt,
        context: &super::ModelInvocationContext,
        transport: ConnectionMode,
        trace: Option<CompletionTraceContext>,
        dispatch: &AttemptDispatch,
    ) -> Result<OpenedCompletionStream> {
        let pl_model_wire::wire_codec::PreparedAttempt {
            request: prepared,
            decoder,
        } = attempt;
        let model_headers = &self.model.spec.binding.request.headers;
        let api = self.model.spec.binding.api();
        prepared.validate_route(&self.endpoint, api, transport, model_headers)?;
        let subscription = self.endpoint.chatgpt_subscription().is_some();
        if transport == ConnectionMode::Http {
            context.session.discard_subscription_websocket().await?;
        }
        let token = match self.endpoint.resolve_bearer_token().await {
            Ok(token) => token,
            Err(error) => {
                if subscription {
                    let _ = context.session.discard_responses_websocket().await;
                }
                return Err(error);
            }
        };
        let affinity = SessionAffinity::for_request(
            self,
            context.prompt_cache_scope.as_ref(),
            transport,
            &prepared,
        );
        let connection = Connection {
            affinity,
            runtime: self,
            prepared,
            trace,
            cancellation: context
                .cancellation
                .clone()
                .expect("complete installs cancellation"),
            dispatch,
            model_headers,
            api,
        };
        match transport {
            ConnectionMode::Http => connection.open_http(token.as_deref(), decoder).await,
            ConnectionMode::WebSocket => {
                connection
                    .open_websocket(context.session.clone(), token, decoder)
                    .await
            }
        }
    }
}

struct Connection<'a> {
    affinity: SessionAffinity,
    runtime: &'a ModelRuntime,
    prepared: PreparedHttpRequest,
    trace: Option<CompletionTraceContext>,
    cancellation: tokio_util::sync::CancellationToken,
    dispatch: &'a AttemptDispatch,
    model_headers: &'a std::collections::HashMap<String, String>,
    api: WireApi,
}

impl Connection<'_> {
    async fn open_http(
        self,
        token: Option<&str>,
        decoder: Box<dyn WireStreamDecoder>,
    ) -> Result<OpenedCompletionStream> {
        let endpoint = &self.runtime.endpoint;
        // Credential refresh and capture can each outlive a catalog change.
        self.prepared.validate_admission(endpoint)?;
        let capture = wire_capture::capture_http(&self.prepared, self.trace.as_ref()).await?;
        let request = self.build_http_request(token)?;
        let progress =
            crate::stream::progress::ProgressTimeout::start(self.runtime.response_idle_timeout);
        let raw_stream = self.submit_http(request, capture).await?;
        let progress = progress.with_request_id(
            self.dispatch
                .http
                .get()
                .and_then(|http| http.exchange.request_id()),
        );
        Ok(OpenedCompletionStream {
            events: crate::stream::decode_wire_stream(
                decoder,
                raw_stream,
                self.prepared.visible_output,
                self.prepared.close_on_terminal,
                self.trace,
                crate::stream::StreamErrorBinding {
                    entry: ProviderErrorEntry::Sse,
                    initial_rejection: self.dispatch.initial_rejection.clone(),
                    api: self.api,
                    endpoint: endpoint.clone(),
                    policy: self.runtime.error_policy,
                },
                progress,
            ),
            sent_model: self.prepared.sent_model,
        })
    }

    fn build_http_request(&self, token: Option<&str>) -> Result<reqwest::Request> {
        let prepared = &self.prepared;
        let mut headers = self
            .runtime
            .endpoint
            .request_headers(token, self.model_headers)?;
        for (name, value) in &prepared.extra_headers {
            let header_name =
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
                    PureError::Protocol(format!("invalid wire header name `{name}`: {error}"))
                })?;
            let header_value = reqwest::header::HeaderValue::from_str(value).map_err(|error| {
                PureError::Protocol(format!("invalid wire header value `{name}`: {error}"))
            })?;
            headers.insert(header_name, header_value);
        }
        let mut request = self
            .runtime
            .http_client
            .post(format!(
                "{}{}",
                self.runtime.resolve_base_url(),
                prepared.path_and_query
            ))
            .json(&prepared.body)
            .headers(headers)
            .header("accept", "text/event-stream")
            .build()
            .map_err(crate::runtime::transport::reqwest_error_to_pure)?;

        self.runtime.endpoint.validate_inference_request(&request)?;
        self.affinity.apply(request.headers_mut())?;
        Ok(request)
    }

    async fn submit_http(
        &self,
        request: reqwest::Request,
        capture: Option<wire_capture::HttpCaptureContext>,
    ) -> Result<futures::stream::BoxStream<'static, Result<pl_model_wire::transport::RawSseFrame>>>
    {
        if self.cancellation.is_cancelled() {
            return Err(PureError::LlmError(
                "model invocation cancelled before HTTP send".into(),
            ));
        }
        self.runtime.admit_request()?;
        self.prepared.validate_admission(&self.runtime.endpoint)?;
        self.dispatch.submission.submitting()?;
        if self.runtime.is_official_responses() {
            let input_items = self
                .prepared
                .body
                .get("input")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len);
            tracing::debug!(
                request_mode = "http_full",
                input_items,
                wire_input_items = input_items,
                request_bytes = request
                    .body()
                    .and_then(reqwest::Body::as_bytes)
                    .map_or(0, |body| body.len()),
                "Responses HTTP request prepared"
            );
        }
        #[cfg(test)]
        let request = {
            let mut request = request;
            if let Some(mut origin) = self.runtime.http_fixture_origin.clone() {
                // Substitute only the transport destination after policy checks.
                origin.set_path(request.url().path());
                origin.set_query(request.url().query());
                *request.url_mut() = origin;
            }
            request
        };

        let binding = ErrorPolicyBinding {
            policy: self.runtime.error_policy,
            wire_api: self.api,
            endpoint: Some(&self.runtime.endpoint),
        };
        let http = self
            .dispatch
            .http
            .get_or_init(|| super::http_failure::HttpAttempt::new(&request, self.api));
        let stream = crate::runtime::transport::send_sse(
            &self.runtime.http_client,
            request,
            self.runtime
                .response_idle_timeout
                .unwrap_or(pl_model_wire::transport::DEFAULT_FIRST_PROGRESS_TIMEOUT),
            self.runtime
                .response_idle_timeout
                .unwrap_or(pl_model_wire::transport::HTTP_REQUEST_TIMEOUT),
            Some(binding),
            http.exchange.clone(),
        )
        .await;
        if let Some(capture) = &capture {
            capture
                .record_stage(if stream.is_ok() {
                    "streamOpened"
                } else {
                    "streamOpenFailed"
                })
                .await?;
        }
        Ok(wire_capture::observe_http_stream(stream?, capture))
    }
    async fn open_websocket(
        self,
        session: ModelSession,
        token: Option<String>,
        decoder: Box<dyn WireStreamDecoder>,
    ) -> Result<OpenedCompletionStream> {
        let endpoint = &self.runtime.endpoint;
        let Self {
            prepared,
            trace,
            dispatch,
            cancellation,
            ..
        } = self;
        let opened =
            responses_websocket::stream_responses(responses_websocket::StreamResponsesInput {
                api_base: self.runtime.resolve_base_url(),
                upgrade_client: &self.runtime.http_client,
                proxy: self.runtime.websocket_proxy.as_deref(),
                #[cfg(test)]
                fixture_origin: self.runtime.websocket_fixture_origin.as_ref(),
                token,
                model_headers: self.model_headers,
                affinity: self.affinity,
                connection_key: self.runtime.connection_fingerprint(),
                model_session: session,
                prepared,
                trace,
                endpoint,
                error_policy: self.runtime.error_policy,
                decoder,
                cancellation,
                dispatch,
                admission: self.runtime.request_admission.clone(),
                response_idle_timeout: self.runtime.response_idle_timeout,
            })
            .await?;
        Ok(OpenedCompletionStream {
            events: opened.events,
            sent_model: opened.sent_model,
        })
    }
}
