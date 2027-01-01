use pl_model_openai_schema::stream::kind;
use pl_model_wire::completion::stream::event::ModelStreamEvent;
use pl_model_wire::completion::{CompletionRequest, ModelContextItem, ToolSpec};
use pl_model_wire::model::{ModelSpec, UsageReport, reasoning_fields};
use pl_model_wire::protocol::{ProtocolEndpoint, WireApi};
use pl_model_wire::provider_error::{ClassifiedProviderError, StreamFrameContext};
use pl_model_wire::wire_codec::{
    CapturedUsageObservation, DecodedSseFrame, EncodeHttpRequestInput, PreparedHttpRequest,
    VisibleOutputProtocol, WireCodec, WireStreamDecoder,
};
use pl_protocol::{ProviderFailure, ProviderFailureKind, PureError, Result};
use serde_json::Value;

use crate::openai::sse::{OpenAiStreamDecoder, SseStreamEvent};
use crate::openai::usage::ProviderTokenUsage;
use crate::openai::{
    OpenAiRequestBody, build_protected_chat, build_request, validate_chatgpt_request,
};

pub static OPENAI_WIRE_CODEC: OpenAiWireCodec = OpenAiWireCodec {
    responses_argument_normalizer: None,
    responses_body: None,
    chat_only_body: None,
};

type ArgumentNormalizer = fn(&Value, &str) -> Option<String>;
type ChatBodyPolicy =
    fn(&EncodeHttpRequestInput<'_>, &mut serde_json::Map<String, Value>) -> Result<()>;

#[derive(Debug, Clone, Copy, Default)]
pub struct OpenAiWireCodec {
    responses_argument_normalizer: Option<ArgumentNormalizer>,
    responses_body: Option<fn(&mut serde_json::Map<String, Value>)>,
    chat_only_body: Option<ChatBodyPolicy>,
}

impl OpenAiWireCodec {
    /// A Chat-only dialect that validates its fully assembled HTTP body.
    pub const fn chat_only(policy: ChatBodyPolicy) -> Self {
        Self {
            chat_only_body: Some(policy),
            ..OPENAI_WIRE_CODEC
        }
    }

    /// Installs a provider-specific correction for complete Responses function arguments.
    pub const fn with_responses_argument_normalizer(normalizer: ArgumentNormalizer) -> Self {
        Self {
            responses_argument_normalizer: Some(normalizer),
            ..OPENAI_WIRE_CODEC
        }
    }

    /// Apply provider capabilities after merging model defaults and request options.
    pub const fn with_responses_body(policy: fn(&mut serde_json::Map<String, Value>)) -> Self {
        Self {
            responses_body: Some(policy),
            ..OPENAI_WIRE_CODEC
        }
    }
}

fn prepare_protected_chat(
    policy: ChatBodyPolicy,
    input: &EncodeHttpRequestInput<'_>,
    preflight: bool,
) -> Result<OpenAiRequestBody> {
    let mut body = build_protected_chat(input, preflight)?;
    body.reject_reserved_instruction_channel()?;
    body.validate_prompt_cache_key(input.prompt_cache_key)?;
    if let OpenAiRequestBody::Chat(map) = &mut body {
        policy(input, map)?;
    }
    body.sent_model()?;
    Ok(body)
}

impl WireCodec for OpenAiWireCodec {
    fn foreign_call_id(
        &self,
        model: &ModelSpec,
        source: WireApi,
        call: &crate::completion::ToolCall,
    ) -> String {
        crate::openai::foreign_call_id(model.binding.api(), source, call)
    }

    fn supports_wire_api(&self, api: WireApi) -> bool {
        api == WireApi::ChatCompletions
            || (api == WireApi::Responses && self.chat_only_body.is_none())
    }

    fn validate_context_items(&self, api: WireApi, items: &[ModelContextItem]) -> Result<()> {
        if api == WireApi::Responses {
            return Ok(());
        }
        for item in items {
            if matches!(
                item,
                ModelContextItem::Compaction { .. } | ModelContextItem::Native { .. }
            ) {
                return Err(PureError::ConfigError(
                    "session history contains native Responses context (for example an encrypted \
                     compaction checkpoint) that a Chat Completions model cannot consume; use a \
                     Responses-protocol model for this session or start a new session"
                        .into(),
                ));
            }
        }
        Ok(())
    }

    fn validate_context(
        &self,
        endpoint: &ProtocolEndpoint,
        model: &ModelSpec,
        isolation: &str,
        request: &CompletionRequest,
    ) -> Result<()> {
        if let Some(subscription) = endpoint.chatgpt_subscription() {
            endpoint.validate_chatgpt_binding(model)?;
            subscription.validate_model(
                &model.metadata.model_id,
                request
                    .tools
                    .iter()
                    .any(|tool| matches!(tool, ToolSpec::WebSearch { .. })),
            )?;
            validate_chatgpt_request(request)?;
            if let Some(origin) = &request.checkpoint_origin
                && (origin.isolation != isolation || origin.model_id != model.metadata.model_id)
            {
                return Err(PureError::ConfigError(
                    "ChatGPT cannot replay a checkpoint from another account or model".into(),
                ));
            }
            if request.replay_spans.iter().any(|span| {
                span.source_isolation.is_none()
                    && span.output.iter().any(|item| {
                        item.get("type").and_then(Value::as_str) == Some("reasoning")
                            && item.get("encrypted_content").is_some()
                    })
            }) {
                return Err(PureError::ConfigError(
                    "ChatGPT cannot replay encrypted reasoning with unknown credential provenance; rebuild from retained history".into()
                ));
            }
        }
        self.validate_context_items(model.binding.api(), &request.input)?;
        if let pl_model_wire::model::ProtocolModel::ChatCompletions(options) =
            &model.binding.request.protocol
            && options
                .interleaved
                .as_ref()
                .is_some_and(|capability| capability.field == reasoning_fields::REASONING_DETAILS)
            && request
                .input
                .iter()
                .filter_map(ModelContextItem::as_message)
                .any(|message| {
                    message
                        .reasoning_content
                        .as_ref()
                        .is_some_and(|text| !text.is_empty())
                })
        {
            return Err(PureError::ConfigError(
                "typed reasoning_details cannot be reconstructed from text reasoning history"
                    .into(),
            ));
        }
        if request.replay_spans.iter().any(|span| {
            span.source_isolation
                .as_deref()
                .is_some_and(|source| source != isolation)
                && span
                    .output
                    .iter()
                    .any(|item| item.get("type").and_then(Value::as_str) == Some("reasoning"))
        }) {
            return Err(PureError::ConfigError(
                "this request cannot replay native reasoning from a different credential owner"
                    .into(),
            ));
        }
        Ok(())
    }

    fn preflight(
        &self,
        endpoint: &ProtocolEndpoint,
        model: &ModelSpec,
        request: &CompletionRequest,
    ) -> Result<()> {
        if let Some(policy) = self.chat_only_body {
            if !request.wire_parts.is_empty() {
                return Err(pl_model_wire::provider_error::invalid_request(
                    "caller-supplied wire parts are not accepted by this Chat dialect; provide typed attachment sources",
                )
                .into());
            }
            prepare_protected_chat(
                policy,
                &EncodeHttpRequestInput {
                    endpoint,
                    model,
                    request,
                    prompt_cache_key: None,
                    compaction_body: None,
                    is_compaction: false,
                },
                true,
            )?;
        }
        Ok(())
    }

    fn prepare_attempt(
        &self,
        input: EncodeHttpRequestInput<'_>,
    ) -> Result<pl_model_wire::wire_codec::PreparedAttempt> {
        let api = input.model.binding.api();
        let request = self.encode_http_request(input)?;
        let decoder = self.new_stream_decoder(api, &request.body);
        Ok(pl_model_wire::wire_codec::PreparedAttempt { request, decoder })
    }
}

impl OpenAiWireCodec {
    fn encode_http_request(
        &self,
        input: EncodeHttpRequestInput<'_>,
    ) -> Result<PreparedHttpRequest> {
        self.validate_request(&input)?;
        let body = self.encode_body(&input)?;
        let sent_model = body.sent_model()?;
        validate_sent_model(&input, &sent_model)?;
        prepare_http(&input, body, sent_model)
    }

    pub fn new_stream_decoder(
        &self,
        api: WireApi,
        request_body: &serde_json::Map<String, Value>,
    ) -> Box<dyn WireStreamDecoder> {
        let responses_argument_normalizer = self
            .responses_argument_normalizer
            .filter(|_| api == WireApi::Responses);
        let tool_schemas = if responses_argument_normalizer.is_some() {
            request_body
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|tool| tool["type"] == "function")
                .filter_map(|tool| {
                    Some((
                        tool["name"].as_str()?.to_owned(),
                        tool.get("parameters")?.clone(),
                    ))
                })
                .collect()
        } else {
            Default::default()
        };
        Box::new(OpenAiWireStreamDecoder {
            wire_api: api,
            decoder: OpenAiStreamDecoder::new(VisibleOutputProtocol::of(api)),
            terminal_failure: false,
            chat_failure: None,
            responses_argument_normalizer,
            tool_schemas,
        })
    }
}

impl OpenAiWireCodec {
    fn validate_request(&self, input: &EncodeHttpRequestInput<'_>) -> Result<()> {
        let api = input.model.binding.api();
        let subscription = input.endpoint.chatgpt_subscription();
        if subscription.is_some() {
            if input.compaction_body.is_some() {
                return Err(PureError::ConfigError(
                    "ChatGPT Responses does not permit a custom compaction body".into(),
                ));
            }
            input.endpoint.validate_chatgpt_binding(input.model)?;
            validate_chatgpt_request(input.request)?;
        }
        if !self.supports_wire_api(api) {
            return Err(pl_model_wire::provider_error::invalid_request(
                "unsupported OpenAI wire API",
            )
            .into());
        }

        Ok(())
    }
    fn encode_body(&self, input: &EncodeHttpRequestInput<'_>) -> Result<OpenAiRequestBody> {
        let api = input.model.binding.api();
        let subscription = input.endpoint.chatgpt_subscription();
        let body = if let Some(policy) = self.chat_only_body {
            prepare_protected_chat(policy, input, false)?
        } else {
            let mut body = build_request(
                api,
                input.endpoint.instruction_wire_role(api),
                input.request,
                input.model,
                input.prompt_cache_key,
                subscription.is_some(),
            )?;
            if let Some(compaction_body) = input.compaction_body {
                body.apply_compaction_body(compaction_body);
            }
            body.reject_reserved_instruction_channel()?;
            body.validate_prompt_cache_key(input.prompt_cache_key)?;
            // SIWC also validates the fixed overlay before parameter mappings.
            if subscription.is_none()
                && input.endpoint.is_openai_resource()
                && let OpenAiRequestBody::Responses(map) = &body
            {
                crate::openai::validate_responses_transport(map)?;
            }
            if input.is_compaction {
                body.prepare_compaction(subscription.is_some());
            }
            if let (Some(project), OpenAiRequestBody::Responses(map)) =
                (self.responses_body, &mut body)
            {
                project(map);
            }
            body
        };

        Ok(body)
    }
}

fn validate_sent_model(input: &EncodeHttpRequestInput<'_>, sent_model: &str) -> Result<()> {
    let subscription = input.endpoint.chatgpt_subscription();
    if let Some(subscription) = subscription {
        if sent_model != input.model.metadata.model_id {
            return Err(PureError::ConfigError(
                "ChatGPT request.model must match the selected official catalog slug".into(),
            ));
        }
        let web_search = input
            .request
            .tools
            .iter()
            .any(|tool| matches!(tool, ToolSpec::WebSearch { .. }));
        if web_search && !input.model.capabilities.supports_web_search() {
            return Err(PureError::ConfigError(
                "ChatGPT request.tools.web_search is not enabled for this model".into(),
            ));
        }
        subscription.validate_model(sent_model, web_search)?;
    }

    Ok(())
}

fn prepare_http(
    input: &EncodeHttpRequestInput<'_>,
    body: OpenAiRequestBody,
    sent_model: String,
) -> Result<PreparedHttpRequest> {
    let api = input.model.binding.api();
    let (path_and_query, map, capture_protocol, close_on_terminal) = match body {
        OpenAiRequestBody::Responses(map) => ("/responses".to_owned(), map, "responsesHttp", true),
        OpenAiRequestBody::Chat(map) => (
            "/chat/completions".to_owned(),
            map,
            "chatCompletions",
            false,
        ),
    };
    let mut request = PreparedHttpRequest {
        path_and_query,
        body: map,
        extra_headers: Vec::new(),
        sent_model,
        capture_protocol,
        visible_output: VisibleOutputProtocol::of(api),
        close_on_terminal,
    };
    if input.is_compaction && input.compaction_body.is_none() {
        prepare_native_compaction(input, &mut request)?;
    }
    if api == WireApi::Responses {
        order_routing_fields(&mut request.body);
    }
    Ok(request)
}

/// Gateways can route on the first bytes of an upload, before buffering input.
/// Keep the same order for HTTP and for the final incremental WebSocket body.
pub fn order_routing_fields(body: &mut serde_json::Map<String, Value>) {
    for key in [
        "previous_response_id",
        "service_tier",
        "stream",
        "model",
        "type",
    ] {
        if let Some(value) = body.shift_remove(key) {
            body.shift_insert(0, key.into(), value);
        }
    }
}

/// Apply the explicit trigger to the same projected request used by ordinary turns.
fn prepare_native_compaction(
    input: &EncodeHttpRequestInput<'_>,
    request: &mut PreparedHttpRequest,
) -> Result<()> {
    if input.model.binding.api() != WireApi::Responses {
        return Err(PureError::ConfigError(
            "native compaction requires Responses".into(),
        ));
    }
    let items = request
        .body
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            PureError::ConfigError("Responses compaction input must be an array".into())
        })?;
    items.push(serde_json::json!({"type":"compaction_trigger"}));
    if input.endpoint.chatgpt_subscription().is_some() {
        // Public SIWC uses only the documented Responses input item.
        return Ok(());
    }
    const HEADER: &str = "x-codex-beta-features";
    const FEATURE: &str = "remote_compaction_v2";
    let mut features = input
        .endpoint
        .http_headers
        .iter()
        .flat_map(|h| h.iter())
        .chain(input.model.binding.request.headers.iter())
        .filter(|(key, _)| key.eq_ignore_ascii_case(HEADER))
        .flat_map(|(_, value)| value.split(','))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if !features.contains(&FEATURE) {
        features.push(FEATURE);
    }
    features.dedup();
    request
        .extra_headers
        .push((HEADER.to_owned(), features.join(",")));
    Ok(())
}

struct OpenAiWireStreamDecoder {
    wire_api: WireApi,
    decoder: OpenAiStreamDecoder,
    terminal_failure: bool,
    chat_failure: Option<ProviderFailure>,
    responses_argument_normalizer: Option<ArgumentNormalizer>,
    tool_schemas: std::collections::BTreeMap<String, Value>,
}

impl WireStreamDecoder for OpenAiWireStreamDecoder {
    fn decode_frame(
        &mut self,
        data: &str,
        context: &StreamFrameContext<'_>,
    ) -> Result<DecodedSseFrame> {
        self.decode_openai_frame(data, context).map_err(|error| {
            self.terminal_failure = true;
            match self.chat_failure.take() {
                Some(primary) => primary.with_source(error).into(),
                None => error,
            }
        })
    }

    fn finish(&mut self) -> Vec<ModelStreamEvent> {
        if self.terminal_failure || self.wire_api != WireApi::ChatCompletions {
            return Vec::new();
        }
        let mut events = self.decoder.finish();
        if let Some(failure) = self.chat_failure.take() {
            self.terminal_failure = true;
            events.retain(|event| !matches!(event, ModelStreamEvent::Completed { .. }));
            events.push(ModelStreamEvent::Failed { failure });
        }
        events
    }
}

fn normalize_response_arguments(
    frame: &mut Value,
    tool_schemas: &std::collections::BTreeMap<String, Value>,
    normalize: ArgumentNormalizer,
) {
    let normalize_item = |item: &mut Value| {
        if let (Some(name), Some(arguments)) = (item["name"].as_str(), item["arguments"].as_str())
            && let Some(schema) = tool_schemas.get(name)
            && let Some(arguments) = normalize(schema, arguments)
        {
            item["arguments"] = Value::String(arguments);
        }
    };
    match frame["type"].as_str() {
        Some("response.function_call_arguments.done") => normalize_item(frame),
        Some(kind::OUTPUT_ITEM_DONE) if frame["item"]["type"] == "function_call" => {
            normalize_item(&mut frame["item"]);
        }
        Some(kind::COMPLETED) => {
            if let Some(items) = frame
                .get_mut("response")
                .and_then(|response| response.get_mut("output"))
                .and_then(Value::as_array_mut)
            {
                for item in items
                    .iter_mut()
                    .filter(|item| item["type"] == "function_call")
                {
                    normalize_item(item);
                }
            }
        }
        _ => {}
    }
}

impl OpenAiWireStreamDecoder {
    fn terminate_failure(&mut self, failure: ProviderFailure) -> ProviderFailure {
        self.terminal_failure = true;
        match self.chat_failure.take() {
            Some(primary) => primary.with_source(failure),
            None => failure,
        }
    }

    fn decode_openai_frame(
        &mut self,
        data: &str,
        context: &StreamFrameContext<'_>,
    ) -> Result<DecodedSseFrame> {
        if self.terminal_failure {
            return Ok(DecodedSseFrame {
                events: Vec::new(),
                usage_capture: None,
                reached_terminal: true,
            });
        }
        if context.wire_api != self.wire_api {
            return Err(context
                .protocol_failure("OpenAI stream frame does not match its bound wire API")
                .into());
        }
        let mut value: Value = serde_json::from_str(data).map_err(|error| {
            context
                .protocol_failure("invalid SSE JSON")
                .with_source(error)
        })?;
        if !value.is_object() {
            return Err(context
                .protocol_failure("OpenAI stream event must be an object")
                .into());
        }
        if self.wire_api == WireApi::Responses
            && (value.get("choices").is_some()
                || value.get("finish_reason").is_some()
                || value.get("object").and_then(Value::as_str) == Some("chat.completion.chunk"))
        {
            return Err(context
                .protocol_failure("Chat Completions frame is not valid on a Responses stream")
                .into());
        }
        if let Some(normalize) = self.responses_argument_normalizer {
            normalize_response_arguments(&mut value, &self.tool_schemas, normalize);
        }
        // Validate the boundary before applying a vendor policy (which can pause an account)
        // or feeding any output from this frame into the observation collector.
        if let Some(problem) = responses_terminal_conflict(&value, context) {
            let failure = self.terminate_failure(context.protocol_failure(problem));
            return Ok(failed_frame(&value, Vec::new(), failure, context.wire_api));
        }
        let failure = context.decode_failure(&value).or_else(|| {
            matches!(
                value.get("type").and_then(Value::as_str),
                Some("error" | kind::FAILED | kind::INCOMPLETE)
            )
            .then(|| ClassifiedProviderError::from_http_status(None).into_failure(&context.failure))
        });
        if let Some(failure) = failure {
            let chat_choice = context.wire_api == WireApi::ChatCompletions
                && value.get("choices").is_some_and(Value::is_array)
                && value.get("error").is_none()
                && !matches!(context.event_name, Some("error"))
                && value.get("type").and_then(Value::as_str) != Some("error");
            if chat_choice {
                // Chat reports final usage in a separate empty-choices chunk.
                self.chat_failure.get_or_insert(failure);
            } else {
                let mut observations = Vec::new();
                if context.wire_api == WireApi::Responses
                    && failure.kind != ProviderFailureKind::Protocol
                    && matches!(
                        response_event_type(&value).or(context.event_name),
                        Some(kind::FAILED | kind::INCOMPLETE)
                    )
                    && let Some(output) = value
                        .get("response")
                        .and_then(|response| response.get("output"))
                        .and_then(Value::as_array)
                {
                    observations = self.decoder.observe_failed_output(output);
                }
                let failure = self.terminate_failure(failure);
                return Ok(failed_frame(
                    &value,
                    observations,
                    failure,
                    context.wire_api,
                ));
            }
        }
        let sample = usage_observation(&value, context.wire_api).map_err(|error| {
            context
                .protocol_failure("invalid OpenAI stream usage")
                .with_source(error)
        })?;
        let service_tier = reported_service_tier(&value);
        let mut event: SseStreamEvent = serde_json::from_value(value).map_err(|error| {
            context
                .protocol_failure("invalid OpenAI stream event")
                .with_source(error)
        })?;
        if event.kind.is_empty()
            && let Some(name) = context.event_name.filter(|name| *name != "message")
        {
            event.kind = name.to_owned();
        }
        if event.kind.is_empty() && event.choices.is_none() {
            return Err(context
                .protocol_failure("OpenAI stream event has no type or choices")
                .into());
        }
        let completed_responses = event.kind == kind::COMPLETED;
        if completed_responses
            && event
                .response
                .as_ref()
                .is_none_or(|response| !response.is_object())
        {
            return Err(context
                .protocol_failure("completed Responses event has no response object")
                .into());
        }
        let mut events = self.decoder.decode(&event);
        if let Some(service_tier) = service_tier {
            events.insert(
                0,
                ModelStreamEvent::ResponseServiceTierObserved { service_tier },
            );
        }
        let reached_terminal = completed_responses;
        let usage_capture = sample.map(|(usage, capture)| {
            let terminal = match context.wire_api {
                WireApi::ChatCompletions => {
                    crate::openai::sse::chat_has_finish_reason(&event)
                        || (self.decoder.chat_finished()
                            && event.choices.as_ref().is_some_and(Vec::is_empty))
                }
                _ => reached_terminal,
            };
            let before_terminal = events
                .iter()
                .position(|event| {
                    matches!(
                        event,
                        ModelStreamEvent::Completed { .. } | ModelStreamEvent::Failed { .. }
                    )
                })
                .unwrap_or(events.len());
            events.insert(before_terminal, ModelStreamEvent::Usage { usage, terminal });
            capture
        });
        for event in &mut events {
            if let ModelStreamEvent::Failed { failure } = event {
                failure.context.request_id = context.failure.request_id.map(context.failure.redact);
                self.terminal_failure = true;
            }
        }
        if self.chat_failure.is_some()
            && event.choices.as_ref().is_some_and(Vec::is_empty)
            && usage_capture.is_some()
        {
            events.extend(self.finish());
        }
        Ok(DecodedSseFrame {
            events,
            usage_capture,
            reached_terminal: self.terminal_failure || reached_terminal,
        })
    }
}

fn response_event_type(value: &Value) -> Option<&str> {
    value
        .get("type")
        .and_then(Value::as_str)
        .filter(|kind| !kind.is_empty())
}

fn responses_terminal_conflict(
    value: &Value,
    context: &StreamFrameContext<'_>,
) -> Option<&'static str> {
    if context.wire_api != WireApi::Responses {
        return None;
    }
    let payload_type = response_event_type(value);
    let terminal_type = |kind: &str| {
        matches!(
            kind,
            kind::COMPLETED | kind::FAILED | kind::INCOMPLETE | "error"
        )
    };
    if let (Some(name), Some(payload)) = (context.event_name, payload_type)
        && name != payload
        && (terminal_type(name) || (name.starts_with("response.") && terminal_type(payload)))
    {
        return Some("Responses terminal event contradicts its SSE event name");
    }
    let kind = payload_type.or(context.event_name)?;
    // A standalone rejection cannot also describe a generation. Otherwise
    // decoding just the error would hide its output from the replay guard.
    if kind == "error"
        && context
            .endpoint
            .is_some_and(|endpoint| endpoint.chatgpt_subscription().is_some())
        && ["response", "output", "item", "delta"]
            .iter()
            .any(|field| value.get(field).is_some_and(|value| !value.is_null()))
    {
        return Some("ChatGPT error event also contains a response or output");
    }
    let status = match kind {
        kind::COMPLETED => "completed",
        kind::FAILED => "failed",
        kind::INCOMPLETE => "incomplete",
        _ => return None,
    };
    let Some(response) = value.get("response").and_then(Value::as_object) else {
        return Some("Responses terminal event has no response object");
    };
    if response
        .get("status")
        .is_some_and(|value| value.as_str() != Some(status))
    {
        return Some("Responses terminal event contradicts its response status");
    }
    if status == "completed"
        && ["error", "incomplete_details"]
            .into_iter()
            .any(|field| response.get(field).is_some_and(|value| !value.is_null()))
    {
        return Some("completed Responses event contains failure metadata");
    }
    if response
        .get("output")
        .is_some_and(|output| !output.is_null() && !output.is_array())
    {
        return Some("Responses terminal event has invalid output");
    }
    None
}

fn usage_observation(
    value: &Value,
    api: WireApi,
) -> serde_json::Result<Option<(UsageReport, CapturedUsageObservation)>> {
    let response = value.get("response");
    let inner = response.and_then(|response| response.get("usage"));
    let outer = value.get("usage").filter(|usage| !usage.is_null());
    let normalize = |usage: ProviderTokenUsage| {
        let report = match api {
            WireApi::ChatCompletions => usage.to_chat_usage(),
            _ => usage.to_responses_usage(),
        }?;
        Some((report, usage))
    };
    let decode = |value: Option<&Value>| {
        value
            .and_then(ProviderTokenUsage::from_value)
            .and_then(normalize)
    };
    let sample = match api {
        WireApi::ChatCompletions => outer
            .cloned()
            .map(serde_json::from_value::<ProviderTokenUsage>)
            .transpose()?
            .and_then(normalize)
            .or_else(|| decode(inner)),
        _ => decode(inner).or_else(|| decode(outer)),
    };
    let Some((report, usage)) = sample else {
        return Ok(None);
    };
    let capture = CapturedUsageObservation {
        response_id: value
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| response.and_then(|r| r.get("id")?.as_str()))
            .map(str::to_owned),
        model: value
            .get("model")
            .and_then(Value::as_str)
            .or_else(|| response.and_then(|r| r.get("model")?.as_str()))
            .map(str::to_owned),
        service_tier: reported_service_tier(value),
        usage: serde_json::to_value(usage)?,
    };
    Ok(Some((report, capture)))
}

fn reported_service_tier(value: &Value) -> Option<String> {
    value
        .get("response")
        .and_then(|response| response.get("service_tier")?.as_str())
        .or_else(|| value.get("service_tier")?.as_str())
        .map(str::to_owned)
}

fn failed_frame(
    value: &Value,
    observations: Vec<ModelStreamEvent>,
    failure: ProviderFailure,
    api: WireApi,
) -> DecodedSseFrame {
    let response = value.get("response").unwrap_or(value);
    let mut events = Vec::new();
    if let Some(model) = response.get("model").and_then(Value::as_str) {
        events.push(ModelStreamEvent::ResponseModelObserved {
            model: model.to_owned(),
            terminal: true,
        });
    }
    let usage_capture = usage_observation(value, api)
        .ok()
        .flatten()
        .map(|(usage, capture)| {
            events.push(ModelStreamEvent::Usage {
                usage,
                terminal: true,
            });
            capture
        });
    if let Some(service_tier) = reported_service_tier(value) {
        events.insert(
            0,
            ModelStreamEvent::ResponseServiceTierObserved { service_tier },
        );
    }
    events.extend(observations);
    events.push(ModelStreamEvent::Failed { failure });
    DecodedSseFrame {
        events,
        usage_capture,
        reached_terminal: true,
    }
}

#[cfg(test)]
mod siwc_tests {
    use super::*;
    use crate::completion::ToolCallerMode;
    use pl_model_wire::model::ModelTransportProfile;
    use pl_model_wire::protocol::ConnectionMode;
    use pl_model_wire::protocol::chatgpt::{ChatGptSubscription, RESOURCE};

    struct Credential;

    impl pl_protocol::credential::BearerCredential for Credential {
        fn registration_id(&self) -> &str {
            "test-generation"
        }

        fn workspace_id(&self) -> Option<&str> {
            None
        }

        fn token<'a>(&'a self, _resource: &'a str) -> pl_protocol::credential::TokenFuture<'a> {
            panic!("encoding must not read the credential")
        }
    }

    #[test]
    fn only_a_bound_subscription_can_upgrade_a_delegated_responses_request() {
        let (mut endpoint, model) = subscription(ModelTransportProfile::responses_websocket());
        let mut request = OPENAI_WIRE_CODEC
            .encode_http_request(EncodeHttpRequestInput {
                endpoint: &endpoint,
                model: &model,
                request: &CompletionRequest::builder().build(),
                prompt_cache_key: None,
                compaction_body: None,
                is_compaction: false,
            })
            .unwrap();
        let check = |endpoint: &ProtocolEndpoint, request: &PreparedHttpRequest, api, mode| {
            request.validate_route(endpoint, api, mode, &model.binding.request.headers)
        };
        let ws = ConnectionMode::WebSocket;
        for mode in [ws, ConnectionMode::Http] {
            check(&endpoint, &request, WireApi::Responses, mode).unwrap();
            assert!(check(&endpoint, &request, WireApi::ChatCompletions, mode).is_err());
        }
        request.extra_headers.push(("x-test".into(), "test".into()));
        assert!(check(&endpoint, &request, WireApi::Responses, ws).is_err());
        request.extra_headers.clear();
        request.path_and_query = "/responses?target=other".into();
        assert!(check(&endpoint, &request, WireApi::Responses, ws).is_err());
        request.path_and_query = "/responses".into();
        endpoint.service_capabilities.chatgpt_subscription = None;
        assert!(check(&endpoint, &request, WireApi::Responses, ws).is_err());
        check(
            &endpoint,
            &request,
            WireApi::Responses,
            ConnectionMode::Http,
        )
        .unwrap();
    }

    #[test]
    fn siwc_encodes_public_responses_with_local_tool_declarations() {
        let (endpoint, model) = subscription(ModelTransportProfile::responses_http());
        let request = CompletionRequest::builder()
            .parallel_tool_calls(true)
            .tools(vec![ToolSpec::Function {
                name: "local_tool".into(),
                description: "local tool".into(),
                input_schema: serde_json::json!({"type":"object"}),
                allowed_callers: vec![ToolCallerMode::Direct],
                output_schema: None,
            }])
            .build();
        let encode = |model: &ModelSpec, request: &CompletionRequest| {
            OPENAI_WIRE_CODEC.encode_http_request(EncodeHttpRequestInput {
                endpoint: &endpoint,
                model,
                request,
                prompt_cache_key: None,
                compaction_body: None,
                is_compaction: false,
            })
        };
        let result = encode(&model, &request).unwrap();
        assert_eq!(result.path_and_query, "/responses");
        assert!(result.extra_headers.is_empty());
        assert_eq!(result.body["model"], "allowed");
        assert_eq!(result.body["store"], false);
        assert_eq!(result.body["stream"], true);
        assert_eq!(result.body["parallel_tool_calls"], true);
        assert!(!result.body.contains_key("reasoning"));
        assert!(!result.body.contains_key("text"));
        let tool_item = &result.body["input"][0];
        assert_eq!(tool_item["type"], "additional_tools");
        assert_eq!(tool_item["tools"][0]["name"], "local_tool");
        assert!(tool_item.get("id").is_none());

        for (field, value) in [
            ("background", Value::Null),
            ("conversation", Value::Null),
            ("max_output_tokens", Value::Null),
            ("max_tool_calls", Value::Null),
            ("metadata", Value::Null),
            ("moderation", Value::Null),
            ("multi_agent", Value::Null),
            ("prompt", Value::Null),
            ("prompt_cache_retention", Value::Null),
            ("safety_identifier", Value::Null),
            ("temperature", Value::Null),
            ("top_logprobs", Value::Null),
            ("top_p", Value::Null),
            ("truncation", Value::Null),
            ("user", Value::Null),
            ("previous_response_id", Value::Null),
            ("stream_id", Value::String("other-lane".into())),
            ("type", Value::String("response.create".into())),
            ("programmatic_tool_calling", Value::Null),
            ("input", serde_json::json!("not an array")),
            ("store", Value::Bool(true)),
            ("stream", Value::Bool(false)),
            ("tools", serde_json::json!([{"type":"file_search"}])),
            ("model", serde_json::json!("unlisted")),
        ] {
            let mut overridden = model.clone();
            overridden.binding.request.body.insert(field.into(), value);
            let err = encode(&overridden, &request).unwrap_err();
            assert!(err.to_string().contains(field), "{field}: {err}");
        }
        let mut wrong_model = model.clone();
        wrong_model.metadata.model_id = "not-in-the-catalog".into();
        assert!(encode(&wrong_model, &request).is_err());
        let remote_tool = CompletionRequest::builder()
            .tools(vec![ToolSpec::ProgrammaticToolCalling])
            .build();
        assert!(encode(&model, &remote_tool).is_err());
        let checkpoint = CompletionRequest::builder()
            .input(vec![ModelContextItem::Compaction {
                encrypted_content: "opaque".into(),
            }])
            .build();
        assert!(
            encode(&model, &checkpoint)
                .unwrap_err()
                .to_string()
                .contains("checkpoint")
        );
    }

    fn subscription(transport: ModelTransportProfile) -> (ProtocolEndpoint, ModelSpec) {
        let mut endpoint = ProtocolEndpoint::new(
            pl_model_wire::protocol::ProtocolId::from_static("open_ai"),
            "OpenAI",
            RESOURCE,
        );
        endpoint.authorization = Some(pl_model_wire::protocol::EndpointAuthorization::new(
            Credential,
        ));
        let availability = pl_model_wire::protocol::chatgpt::ChatGptAvailability::default();
        availability
            .publish_catalog(
                "test-registration".into(),
                "test-generation".into(),
                [("allowed".into(), false)].into(),
            )
            .unwrap();
        endpoint.service_capabilities.chatgpt_subscription = Some(ChatGptSubscription::new(
            "test-registration".into(),
            "test-generation".into(),
            availability,
            false,
        ));
        let mut model = pl_model_wire::model::CatalogModel::compatible("allowed").spec;
        model.binding.set_transport(transport);
        (endpoint, model)
    }
}
