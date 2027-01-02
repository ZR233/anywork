use pl_model_wire::completion::CompletionRequest;
use pl_model_wire::completion::request_support::{
    merge_base_body, messages_after_last_compaction, to_object_map, validate_tool_history,
};
use pl_model_wire::model::info::{ModelSpec, ResponsesMaxTokensField};
use pl_model_wire::protocol::{InstructionWireRole, WireApi};
use pl_protocol::{PureError, Result};
use serde::Serialize;
use serde_json::{Map, Value};

use body::finalize_body;
mod body;
mod chat;
pub mod chatgpt;
mod responses;

use chat::ChatRequestBody;
pub use pl_model_wire::completion::request_support::sent_model_from_wire_body;
use responses::ResponsesRequestBody;
pub use responses::{oversized_reasoning, project_responses_history_item, replay_output_items};

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum OpenAiRequestBody {
    Responses(Map<String, Value>),
    Chat(Map<String, Value>),
}

impl OpenAiRequestBody {
    /// Model overrides and compaction material cannot replace the host's resolved cache affinity.
    pub fn validate_prompt_cache_key(&self, expected: Option<&str>) -> Result<()> {
        let body = match self {
            Self::Responses(body) | Self::Chat(body) => body,
        };
        let expected = expected.map(|key| Value::String(key.to_owned()));
        if body.get("prompt_cache_key") != expected.as_ref() {
            return Err(protocol_error(
                "prompt_cache_key must match the runtime-resolved PromptCacheScope; model body and parameter wire cannot override it",
            ));
        }
        Ok(())
    }

    pub fn sent_model(&self) -> Result<String> {
        let body = match self {
            Self::Responses(body) | Self::Chat(body) => body,
        };
        sent_model_from_wire_body(body)
    }

    pub fn prepare_compaction(&mut self, chatgpt: bool) {
        match self {
            Self::Responses(body) | Self::Chat(body) => {
                if !chatgpt {
                    body.remove("store");
                }
                for key in ["tool_choice", "previous_response_id"] {
                    body.remove(key);
                }
            }
        }
    }
    pub fn apply_compaction_body(&mut self, options: &Map<String, Value>) {
        match self {
            Self::Responses(body) | Self::Chat(body) => merge_base_body(body, options),
        }
    }

    /// Rejects any attempt to re-open the removed top-level `instructions` channel.
    ///
    /// The trusted instruction body now travels exclusively through the typed `SystemPrompt`
    /// interface; model fixed bodies and parameter wire must not inject the
    /// reserved `instructions` field back into the wire body. The caller's configuration is kept
    /// and the conflict is surfaced as a protocol error before any network I/O.
    pub fn reject_reserved_instruction_channel(&self) -> Result<()> {
        let body = match self {
            Self::Responses(body) | Self::Chat(body) => body,
        };
        if body.contains_key("instructions") {
            return Err(protocol_error(
                "model body or parameter wire must not inject the reserved top-level `instructions` field; use the typed SystemPrompt interface",
            ));
        }
        Ok(())
    }
}

pub fn build_request(
    endpoint: WireApi,
    instruction_role: InstructionWireRole,
    request: &CompletionRequest,
    model: &ModelSpec,
    prompt_cache_key: Option<&str>,
    chatgpt: bool,
) -> Result<OpenAiRequestBody> {
    validate_request_history(model, request)?;
    match endpoint {
        WireApi::Responses => {
            let crate::model::ProtocolModel::Responses(options) = &model.binding.request.protocol
            else {
                return Err(protocol_error(
                    "Responses request requires Responses options",
                ));
            };
            let mut body = to_object_map(&ResponsesRequestBody::from_request(
                request,
                model,
                options,
                prompt_cache_key,
                instruction_role,
                chatgpt,
            )?)?;
            // Only SIWC checks the frozen input and tools against the final body.
            // API-key and gateway requests need no second copy of the history.
            let original = chatgpt.then(|| body.clone());
            if let Some(original) = &original {
                chatgpt::validate_model_overrides(model, request, original)?;
            }
            apply_responses_max_tokens_field(
                &mut body,
                request.max_tokens,
                options.max_tokens_field,
            );
            finalize_body(&mut body, model, request);
            if let Some(original) = &original {
                chatgpt::validate_body(&body, original)?;
            }
            Ok(OpenAiRequestBody::Responses(body))
        }
        WireApi::ChatCompletions => build_chat(request, model, instruction_role, false),
        WireApi::GeminiGenerateContent => Err(protocol_error(
            "OpenAI wire codec does not handle gemini_generate_content",
        )),
    }
}

/// Only the socket that owns a completed response may attach a continuation.
/// Both transports start from the same unpersisted, full streaming request.
pub(crate) fn validate_responses_transport(body: &Map<String, Value>) -> Result<()> {
    for (field, expected) in [
        ("store", Some(Value::Bool(false))),
        ("stream", Some(Value::Bool(true))),
        ("previous_response_id", None),
        ("stream_id", None),
    ] {
        if body.get(field) != expected.as_ref() {
            return Err(PureError::ConfigError(format!(
                "OpenAI Responses transport owns `{field}`; request overrides cannot change it"
            )));
        }
    }
    Ok(())
}

fn validate_request_history(model: &ModelSpec, request: &CompletionRequest) -> Result<()> {
    pl_model_wire::service_tiers::validate(model, request.service_tier.as_deref())?;
    request.validate_replay_spans()?;
    validate_tool_history(&messages_after_last_compaction(&request.input))
}

fn build_chat(
    request: &CompletionRequest,
    model: &ModelSpec,
    instruction_role: InstructionWireRole,
    preflight: bool,
) -> Result<OpenAiRequestBody> {
    let mut body = to_object_map(&ChatRequestBody::from_request(
        request,
        model,
        instruction_role,
        preflight,
    )?)?;
    finalize_body(&mut body, model, request);
    Ok(OpenAiRequestBody::Chat(body))
}

pub(crate) fn build_protected_chat(
    input: &pl_model_wire::wire_codec::EncodeHttpRequestInput<'_>,
    preflight: bool,
) -> Result<OpenAiRequestBody> {
    if input.is_compaction || input.compaction_body.is_some() {
        return Err(protocol_error(
            "this Chat dialect does not support remote compaction",
        ));
    }
    validate_request_history(input.model, input.request)?;
    let modifies_messages =
        |path: &str| path.split('.').find(|segment| !segment.is_empty()) == Some("messages");
    let effort = input
        .request
        .reasoning
        .as_ref()
        .and_then(|reasoning| reasoning.effort.as_deref());
    let parameter_overrides_messages = effort.is_some_and(|effort| {
        input
            .model
            .parameters
            .iter()
            .filter(|parameter| parameter.name == "effort")
            .any(|parameter| {
                parameter.wire_for(effort).is_some_and(|wire| {
                    wire.set
                        .iter()
                        .any(|assignment| modifies_messages(&assignment.path))
                        || wire.remove.iter().any(|path| modifies_messages(path))
                })
            })
    });
    if input.model.binding.request.body.contains_key("messages") || parameter_overrides_messages {
        return Err(protocol_error(
            "this Chat dialect requires typed messages; request body and parameters cannot override messages",
        ));
    }
    build_chat(
        input.request,
        input.model,
        input
            .endpoint
            .instruction_wire_role(WireApi::ChatCompletions),
        preflight,
    )
}

fn apply_responses_max_tokens_field(
    body: &mut Map<String, Value>,
    max_tokens: Option<u64>,
    field: ResponsesMaxTokensField,
) {
    let Some(max_tokens) = max_tokens else {
        return;
    };
    let key = match field {
        ResponsesMaxTokensField::Omit => return,
        ResponsesMaxTokensField::MaxOutputTokens => "max_output_tokens",
        ResponsesMaxTokensField::MaxTokens => "max_tokens",
        ResponsesMaxTokensField::MaxCompletionTokens => "max_completion_tokens",
    };
    body.insert(key.to_string(), Value::from(max_tokens));
}

fn protocol_error(message: impl Into<String>) -> PureError {
    let msg = message.into();
    pl_model_wire::provider_error::invalid_request(format!("OpenAI request protocol error: {msg}"))
        .into()
}
