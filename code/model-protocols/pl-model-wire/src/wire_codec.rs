//! Shared HTTP/SSE wire codec and stream decoder traits across protocol families.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::completion::CompletionRequest;
use crate::completion::stream::event::ModelStreamEvent;
use crate::model::ModelSpec;
use crate::protocol::{ProtocolEndpoint, WireApi};
use pl_protocol::Result;

/// Per-protocol SSE rules. The HTTP reader only applies the selected rules.
#[derive(Clone, Copy, Default)]
pub(crate) struct SsePolicy {
    pub probe_unlabelled_body: bool,
    typed_terminal: bool,
}

impl SsePolicy {
    pub fn for_wire(api: WireApi, endpoint: Option<&ProtocolEndpoint>) -> Self {
        match api {
            WireApi::Responses => Self {
                probe_unlabelled_body: endpoint.is_some_and(|e| e.chatgpt_subscription().is_some()),
                typed_terminal: true,
            },
            WireApi::ChatCompletions | WireApi::GeminiGenerateContent => Self::default(),
        }
    }

    pub fn ends_stream(self, event: &sse_stream::Sse) -> bool {
        !self.typed_terminal
            && !Self::is_failure_event(event.event.as_deref())
            && is_done_marker(event)
    }

    pub fn skip_marker(self, event: &sse_stream::Sse) -> bool {
        self.typed_terminal
            && matches!(event.event.as_deref(), None | Some("" | "message"))
            && is_done_marker(event)
    }

    pub fn is_failure_event(name: Option<&str>) -> bool {
        matches!(
            name,
            Some("error" | "response.failed" | "response.incomplete")
        )
    }
}

fn is_done_marker(event: &sse_stream::Sse) -> bool {
    event
        .data
        .as_deref()
        .is_some_and(|data| data.trim() == "[DONE]")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibleOutputProtocol {
    NativePhases,
    TaggedText,
}

impl VisibleOutputProtocol {
    pub fn of(api: WireApi) -> Self {
        match api {
            WireApi::Responses => Self::NativePhases,
            WireApi::ChatCompletions | WireApi::GeminiGenerateContent => Self::TaggedText,
        }
    }
}

/// 每次发送独占一个解码器。请求准备失败或取消时，两者一起释放。
pub struct PreparedAttempt {
    pub request: PreparedHttpRequest,
    pub decoder: Box<dyn WireStreamDecoder>,
}

pub struct EncodeHttpRequestInput<'a> {
    pub endpoint: &'a ProtocolEndpoint,
    pub model: &'a ModelSpec,
    pub request: &'a CompletionRequest,
    pub prompt_cache_key: Option<&'a str>,
    pub compaction_body: Option<&'a Map<String, Value>>,
    pub is_compaction: bool,
}

#[derive(Debug, Clone)]
pub struct PreparedHttpRequest {
    pub path_and_query: String,
    pub body: Map<String, Value>,
    pub extra_headers: Vec<(String, String)>,
    pub sent_model: String,
    pub capture_protocol: &'static str,
    pub visible_output: VisibleOutputProtocol,
    pub close_on_terminal: bool,
}

impl PreparedHttpRequest {
    /// Check the final route before obtaining a credential.
    pub fn validate_route(
        &self,
        endpoint: &ProtocolEndpoint,
        api: WireApi,
        mode: crate::protocol::ConnectionMode,
        model_headers: &std::collections::HashMap<String, String>,
    ) -> Result<()> {
        use crate::protocol::ConnectionMode;
        if endpoint.chatgpt_subscription().is_some() {
            endpoint.validate_service_capabilities()?;
            if api != WireApi::Responses || self.path_and_query != "/responses" {
                return Err(pl_protocol::PureError::ConfigError(
                    "ChatGPT requires the official Responses inference endpoint".into(),
                ));
            }
            if !self.extra_headers.is_empty() {
                return Err(pl_protocol::PureError::ConfigError(
                    "ChatGPT Responses does not permit additional wire headers".into(),
                ));
            }
            // Only the verified SIWC binding may use a delegated token for WS.
            return endpoint.validate_bound_headers(model_headers);
        }
        if endpoint.authorization.is_some()
            && (mode != ConnectionMode::Http || api != WireApi::Responses)
        {
            return Err(pl_protocol::PureError::ConfigError(
                "the delegated credential requires Responses over HTTP".into(),
            ));
        }
        if mode == ConnectionMode::WebSocket && api != WireApi::Responses {
            return Err(pl_protocol::PureError::ConfigError(
                "web_socket connection mode requires the Responses API".into(),
            ));
        }
        Ok(())
    }

    /// Live admission is checked against the final wire model, including aliases.
    pub fn validate_admission(&self, endpoint: &ProtocolEndpoint) -> Result<()> {
        let Some(subscription) = endpoint.chatgpt_subscription() else {
            return Ok(());
        };
        subscription.validate_model(&self.sent_model, self.uses_web_search())
    }

    /// Capture only the admission fact needed by an asynchronous socket writer,
    /// not a second copy of the conversation or inline media.
    pub fn uses_web_search(&self) -> bool {
        self.body
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.iter().any(|tool| tool["type"] == "web_search"))
    }
}
#[derive(Debug, Clone)]
pub struct DecodedSseFrame {
    pub events: Vec<ModelStreamEvent>,
    pub usage_capture: Option<CapturedUsageObservation>,
    pub reached_terminal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedUsageObservation {
    pub response_id: Option<String>,
    pub model: Option<String>,
    pub service_tier: Option<String>,
    /// Numeric-only provider usage payload for wire capture receipts.
    pub usage: Value,
}

/// Protocol-family HTTP/SSE wire codec contract.
pub trait WireCodec: Send + Sync + std::fmt::Debug {
    fn supports_wire_api(&self, api: WireApi) -> bool;

    /// Maps a foreign call's canonical identity to this wire's public correlation ID.
    /// The runtime binds the result and any associated media to that same ID.
    fn foreign_call_id(
        &self,
        model: &ModelSpec,
        source: WireApi,
        call: &crate::completion::ToolCall,
    ) -> String;

    fn validate_context_items(
        &self,
        api: WireApi,
        items: &[crate::completion::ModelContextItem],
    ) -> Result<()>;

    fn validate_context(
        &self,
        endpoint: &ProtocolEndpoint,
        model: &ModelSpec,
        isolation: &str,
        request: &CompletionRequest,
    ) -> Result<()>;

    /// Synchronous input validation before runtime attachment preparation.
    /// `request` is caller input, not a body containing runtime-prepared parts. A codec
    /// may validate local controls and reject caller-supplied protocol representations.
    fn preflight(
        &self,
        _endpoint: &ProtocolEndpoint,
        _model: &ModelSpec,
        _request: &CompletionRequest,
    ) -> Result<()> {
        Ok(())
    }

    fn prepare_attempt(&self, input: EncodeHttpRequestInput<'_>) -> Result<PreparedAttempt>;
}

/// Stateful per-attempt SSE frame decoder producing canonical stream events.
pub trait WireStreamDecoder: Send {
    fn decode_frame(
        &mut self,
        data: &str,
        context: &crate::provider_error::StreamFrameContext<'_>,
    ) -> Result<DecodedSseFrame>;

    fn finish(&mut self) -> Vec<ModelStreamEvent>;
}
