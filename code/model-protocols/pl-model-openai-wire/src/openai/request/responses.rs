use crate::completion::{
    ContentPart, MessageContent, MessageRole, ResponsesContextItem, ToolCallCaller, ToolCallKind,
    ToolCallRecord, ToolCallerMode, ToolSpec,
};
use pl_protocol::Result;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::completion::{CompletionRequest, ReasoningConfig, ReasoningSummary};
use crate::model::ResponsesRequestOptions;
use crate::protocol::InstructionWireRole;

use super::body::ToolFormatBody;
use super::protocol_error;
use pl_model_wire::completion::request_support::{
    message_content_text, record_arguments_text, record_custom_input,
    tool_callers_by_result_position, tool_media_content,
};
use pl_model_wire::completion::tool_schema::{
    HOSTED_OUTPUT_SCHEMA_DIALECT, HostedOutputSchemaResources,
};

const DATA_UNAVAILABLE: &str = "tool_data_unavailable";

fn hosted_result_schema<'a>(
    name: &str,
    allowed_callers: &[ToolCallerMode],
    schema: Option<&'a Value>,
    resources: &mut HostedOutputSchemaResources<'a>,
) -> Result<Option<Value>> {
    if !allowed_callers.contains(&ToolCallerMode::Programmatic) {
        return Ok(None);
    }
    let schema = schema.and_then(Value::as_object).ok_or_else(|| {
        protocol_error(format!(
            "programmatic tool {name} requires a declared output schema document"
        ))
    })?;
    let data_schema = resources
        .embed(name, schema)
        .map_err(|error| protocol_error(format!("tool {name}: {error}")))?;
    Ok(Some(json!({
        "$schema": HOSTED_OUTPUT_SCHEMA_DIALECT,
        "type": "object",
        "properties": {
            "data": data_schema,
            "error": {
                "type": "object",
                "description": "The invocation or its history did not provide a program value.",
                "properties": {
                    "code": {"type": "string", "enum": [DATA_UNAVAILABLE]},
                    "message": {"type": "string"}
                },
                "required": ["code", "message"],
                "additionalProperties": false
            }
        },
        "oneOf": [{"required": ["data"]}, {"required": ["error"]}],
        "additionalProperties": false
    })))
}

fn hosted_result(data: Option<&Value>, content: &MessageContent) -> String {
    match data {
        Some(data) => json!({"data": data}),
        None => json!({"error": {
            "code": DATA_UNAVAILABLE,
            "message": message_content_text(content)
        }}),
    }
    .to_string()
}

/// Project a completed item exactly as it will appear in the next Responses input.
/// WebSocket continuation compares this same representation with the next request.
pub fn project_responses_history_item(mut value: Value, chatgpt: bool) -> Value {
    let strip_status = !chatgpt && ResponsesContextItem::kind_from_wire(&value).is_some();
    let Some(object) = value.as_object_mut() else {
        return value;
    };
    if strip_status {
        // Strict gateways reject output-only status on native context items.
        object.remove("status");
    }
    // Keep opaque reasoning and compaction state. Ordinary output token replay
    // is redundant when the complete text or tool input is already present.
    let has_plain_output = match object.get("type").and_then(Value::as_str) {
        Some("message") => object
            .get_mut("content")
            .and_then(Value::as_array_mut)
            .is_some_and(|parts| trim_output_text_metadata(parts)),
        Some("function_call") => object.get("arguments").is_some_and(Value::is_string),
        Some("custom_tool_call") => object.get("input").is_some_and(Value::is_string),
        Some("web_search_call") => {
            if let Some(action) = object.get_mut("action").and_then(Value::as_object_mut)
                && action.get("type").and_then(Value::as_str) == Some("search")
            {
                action.remove("sources");
                object.remove("results");
            }
            false
        }
        _ => false,
    };
    if has_plain_output {
        object.remove("encrypted_content");
    }
    value
}

fn trim_output_text_metadata(parts: &mut [Value]) -> bool {
    let mut text_only = !parts.is_empty();
    for part in parts {
        if part["type"] != "output_text" || !part["text"].is_string() {
            text_only = false;
            continue;
        }
        if let Some(fields) = part.as_object_mut() {
            fields.remove("logprobs");
            if let Some(annotations) = fields.get_mut("annotations").and_then(Value::as_array_mut) {
                annotations.clear();
            }
        }
    }
    text_only
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ResponsesRequestBody {
    model: String,
    input: Vec<ResponsesInputItem>,
    stream: bool,
    tool_choice: String,
    parallel_tool_calls: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<ResponsesTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    store: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    include: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ResponsesReasoning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<ResponsesTextControls>,
}

fn additional_tools_item_id(prompt_cache_key: Option<&str>, tools: &[ResponsesTool]) -> String {
    static EPHEMERAL_SALT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    let mut hasher = Sha256::new();
    hasher.update(b"anywork.additional_tools.v1\0");
    if let Some(key) = prompt_cache_key.filter(|key| !key.trim().is_empty()) {
        hasher.update(key.as_bytes());
    } else {
        // Without a per-thread prompt_cache_key, never derive a shared constant ID across
        // unrelated threads; salt with a monotonic per-request counter + process timestamp.
        let seq = EPHEMERAL_SALT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        hasher.update(b"ephemeral:");
        hasher.update(seq.to_le_bytes());
        hasher.update(nanos.to_le_bytes());
    }
    hasher.update(b"\0");
    if let Ok(bytes) = serde_json::to_vec(tools) {
        hasher.update(bytes);
    }
    let digest = hasher.finalize();
    format!(
        "at_{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0],
        digest[1],
        digest[2],
        digest[3],
        digest[4],
        digest[5],
        (digest[6] & 0x0f) | 0x50,
        digest[7],
        (digest[8] & 0x3f) | 0x80,
        digest[9],
        digest[10],
        digest[11],
        digest[12],
        digest[13],
        digest[14],
        digest[15],
    )
}

impl ResponsesRequestBody {
    pub(super) fn from_request(
        request: &CompletionRequest,
        model: &crate::model::ModelDefinition,
        options: &ResponsesRequestOptions,
        prompt_cache_key: Option<&str>,
        instruction_role: InstructionWireRole,
        chatgpt: bool,
    ) -> Result<Self> {
        let use_responses_lite = chatgpt && model.base.use_responses_lite.unwrap_or(false);
        let mut input = Vec::new();
        if let Some(system_prompt) = &request.system_prompt
            && !system_prompt.content().is_empty()
        {
            input.push(ResponsesInputItem::message(
                responses_role(MessageRole::System, instruction_role),
                vec![ResponsesContent::InputText {
                    text: system_prompt.content().to_owned(),
                }],
            ));
        }
        if chatgpt
            && request
                .tools
                .iter()
                .any(|tool| matches!(tool, ToolSpec::Function { .. } | ToolSpec::Custom { .. }))
        {
            let projected_tools =
                ResponsesTool::project_all(request.tools.iter().filter(|tool| {
                    matches!(tool, ToolSpec::Function { .. } | ToolSpec::Custom { .. })
                }))?;
            let id = Some(additional_tools_item_id(prompt_cache_key, &projected_tools));
            input.push(ResponsesInputItem::typed(
                ResponsesTypedInputItem::AdditionalTools {
                    id,
                    role: ResponsesRole::Developer,
                    tools: projected_tools,
                },
            ));
        }
        let tool_callers = tool_callers_by_result_position(&request.input);

        let mut replay_end = 0;
        let mut replay_spans = request.replay_spans.iter().peekable();
        for (position, item) in request.input.iter().enumerate() {
            if position < replay_end {
                continue;
            }
            if replay_spans
                .peek()
                .is_some_and(|span| span.start == position)
            {
                let span = replay_spans
                    .next()
                    .ok_or_else(|| protocol_error("replay span disappeared"))?;
                for value in span.output.iter().cloned() {
                    input.push(ResponsesInputItem::replay(value, chatgpt)?);
                }
                replay_end = span.start + span.semantic.len();
                continue;
            }
            if let crate::completion::ModelContextItem::ToolMedia { items } = item {
                let content = tool_media_content(items);
                input.push(ResponsesInputItem::message(
                    ResponsesRole::User,
                    responses_content_for_message(
                        &content,
                        MessageRole::User,
                        (request, position),
                    )?,
                ));
                continue;
            }
            let msg = match item {
                crate::completion::ModelContextItem::Message { message }
                | crate::completion::ModelContextItem::ToolResult { message, .. } => message,
                crate::completion::ModelContextItem::Compaction { encrypted_content } => {
                    input.push(ResponsesInputItem::typed(
                        ResponsesTypedInputItem::Compaction {
                            encrypted_content: encrypted_content.clone(),
                        },
                    ));
                    continue;
                }
                crate::completion::ModelContextItem::Native { payload } => {
                    let item = crate::completion::ResponsesContextItem::from_payload(payload)?;
                    input.push(ResponsesInputItem::replay(item.value, chatgpt)?);
                    continue;
                }
                crate::completion::ModelContextItem::ToolMedia { .. } => unreachable!(),
            };
            match msg.role {
                MessageRole::Assistant if msg.tool_calls.is_some() => {
                    let text = message_content_text(&msg.content);
                    if !text.is_empty() {
                        input.push(ResponsesInputItem::message(
                            ResponsesRole::Assistant,
                            vec![ResponsesContent::OutputText { text }],
                        ));
                    }
                    if let Some(tool_calls) = msg.tool_calls.as_ref() {
                        input.extend(tool_calls.iter().map(ResponsesInputItem::from));
                    }
                }
                MessageRole::Tool => {
                    let record = msg.tool_result.as_ref().ok_or_else(|| {
                        protocol_error("tool result message missing typed tool_result record")
                    })?;
                    let caller = tool_callers.get(&position).cloned();
                    let output = match &caller {
                        Some(ToolCallCaller::Program { .. }) => {
                            if msg
                                .content
                                .parts
                                .iter()
                                .any(|part| matches!(part, ContentPart::Attachment { .. }))
                            {
                                return Err(protocol_error(
                                    "programmatic tool result media requires separate tool media context",
                                ));
                            }
                            ResponsesToolOutput::Text(hosted_result(
                                record.data.as_ref(),
                                &msg.content,
                            ))
                        }
                        // Schema declarations constrain string outputs. Content arrays preserve the
                        // author's ordinary result even when its declaration changes on replay.
                        None => ResponsesToolOutput::Content(responses_content_for_message(
                            &msg.content,
                            MessageRole::Tool,
                            (request, position),
                        )?),
                    };
                    match record.kind {
                        ToolCallKind::Function => {
                            input.push(ResponsesInputItem::typed(
                                ResponsesTypedInputItem::FunctionCallOutput {
                                    call_id: record.call_id.clone(),
                                    output,
                                    caller,
                                },
                            ));
                        }
                        ToolCallKind::Custom => {
                            input.push(ResponsesInputItem::typed(
                                ResponsesTypedInputItem::CustomToolCallOutput {
                                    call_id: record.call_id.clone(),
                                    output,
                                    caller,
                                },
                            ));
                        }
                    }
                }
                MessageRole::System | MessageRole::User | MessageRole::Assistant => {
                    input.push(ResponsesInputItem::message(
                        responses_role(msg.role, instruction_role),
                        responses_content_for_message(&msg.content, msg.role, (request, position))?,
                    ));
                }
            }
        }

        let tools = ResponsesTool::project_all(
            request
                .tools
                .iter()
                .filter(|tool| !chatgpt || matches!(tool, ToolSpec::WebSearch { .. })),
        )?;
        let tools = (!tools.is_empty()).then_some(tools);

        let mut include = Vec::new();
        if model.extra.capabilities.reasoning && (chatgpt || options.include_encrypted_reasoning) {
            include.push("reasoning.encrypted_content".to_owned());
        }
        let default_summary_none = model
            .base
            .default_reasoning_summary
            .as_deref()
            .map_or(use_responses_lite, |summary| {
                summary.eq_ignore_ascii_case("none")
            });
        let reasoning = match request.reasoning.as_ref() {
            Some(reasoning) => Some(ResponsesReasoning::from_request(
                reasoning,
                default_summary_none,
                use_responses_lite,
            )),
            None if use_responses_lite => Some(ResponsesReasoning {
                summary: None,
                context: Some("all_turns"),
            }),
            None => None,
        };
        let text = model
            .base
            .support_verbosity
            .filter(|supported| *supported)
            .and_then(|_| {
                model
                    .base
                    .default_verbosity
                    .as_deref()
                    .or(use_responses_lite.then_some("low"))
            })
            .filter(|verbosity| !verbosity.trim().is_empty())
            .map(|verbosity| ResponsesTextControls {
                verbosity: verbosity.to_owned(),
            });

        Ok(Self {
            model: model
                .extra
                .binding
                .request
                .api_model
                .clone()
                .unwrap_or_else(|| model.base.slug.clone()),
            input,
            stream: true,
            tool_choice: request.tool_choice.clone(),
            parallel_tool_calls: request.parallel_tool_calls && !use_responses_lite,
            tools,
            temperature: request.temperature,
            store: false,
            include,
            prompt_cache_key: prompt_cache_key.map(ToString::to_string),
            reasoning,
            text,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum ResponsesInputItem {
    Typed(ResponsesTypedInputItem),
    Native(serde_json::Value),
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ResponsesTypedInputItem {
    AdditionalTools {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        role: ResponsesRole,
        tools: Vec<ResponsesTool>,
    },
    Message {
        role: ResponsesRole,
        content: Vec<ResponsesContent>,
    },
    FunctionCall {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        status: &'static str,
        name: String,
        arguments: String,
        call_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        caller: Option<crate::completion::ToolCallCaller>,
    },
    FunctionCallOutput {
        call_id: String,
        output: ResponsesToolOutput,
        #[serde(skip_serializing_if = "Option::is_none")]
        caller: Option<crate::completion::ToolCallCaller>,
    },
    CustomToolCall {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        status: &'static str,
        name: String,
        input: String,
        call_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        caller: Option<crate::completion::ToolCallCaller>,
    },
    CustomToolCallOutput {
        call_id: String,
        output: ResponsesToolOutput,
        #[serde(skip_serializing_if = "Option::is_none")]
        caller: Option<crate::completion::ToolCallCaller>,
    },
    Compaction {
        encrypted_content: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum ResponsesToolOutput {
    Text(String),
    Content(Vec<ResponsesContent>),
}

impl ResponsesInputItem {
    fn typed(item: ResponsesTypedInputItem) -> Self {
        Self::Typed(item)
    }

    fn replay(value: serde_json::Value, chatgpt: bool) -> Result<Self> {
        if chatgpt {
            super::chatgpt::validate_history_item(&value)?;
        }
        Ok(Self::Native(project_responses_history_item(value, chatgpt)))
    }

    fn message(role: ResponsesRole, content: Vec<ResponsesContent>) -> Self {
        Self::typed(ResponsesTypedInputItem::Message { role, content })
    }
}

impl From<&ToolCallRecord> for ResponsesInputItem {
    fn from(record: &ToolCallRecord) -> Self {
        let caller = record.caller.clone();
        match record.kind {
            ToolCallKind::Function => Self::typed(ResponsesTypedInputItem::FunctionCall {
                id: None,
                status: "completed",
                name: record.name.clone(),
                arguments: record_arguments_text(&record.arguments),
                call_id: record.call_id.clone(),
                caller,
            }),
            ToolCallKind::Custom => Self::typed(ResponsesTypedInputItem::CustomToolCall {
                id: None,
                status: "completed",
                name: record.name.clone(),
                input: record_custom_input(&record.arguments),
                call_id: record.call_id.clone(),
                caller,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum ResponsesRole {
    Developer,
    System,
    User,
    Assistant,
    Tool,
}

fn responses_role(role: MessageRole, instruction_role: InstructionWireRole) -> ResponsesRole {
    match role {
        MessageRole::System => match instruction_role {
            InstructionWireRole::Developer => ResponsesRole::Developer,
            InstructionWireRole::System => ResponsesRole::System,
        },
        MessageRole::User => ResponsesRole::User,
        MessageRole::Assistant => ResponsesRole::Assistant,
        MessageRole::Tool => ResponsesRole::Tool,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ResponsesContent {
    InputText {
        text: String,
    },
    OutputText {
        text: String,
    },
    #[serde(untagged)]
    Prepared(serde_json::Map<String, serde_json::Value>),
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ResponsesTool {
    Function {
        name: String,
        description: String,
        parameters: serde_json::Value,
        strict: bool,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        allowed_callers: Vec<crate::completion::ToolCallerMode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_schema: Option<serde_json::Value>,
    },
    Custom {
        name: String,
        description: String,
        format: ToolFormatBody,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        allowed_callers: Vec<crate::completion::ToolCallerMode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_schema: Option<serde_json::Value>,
    },
    ProgrammaticToolCalling,
    #[serde(rename = "web_search")]
    BareWebSearch,
    WebSearch {
        external_web_access: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        indexed_web_access: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        filters: Option<crate::completion::WebSearchFilters>,
        #[serde(skip_serializing_if = "Option::is_none")]
        user_location: Option<crate::completion::WebSearchUserLocation>,
        #[serde(skip_serializing_if = "Option::is_none")]
        search_context_size: Option<crate::completion::WebSearchContextSize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        search_content_types: Option<Vec<String>>,
    },
}

impl ResponsesTool {
    fn project_all<'a>(tools: impl Iterator<Item = &'a ToolSpec>) -> Result<Vec<Self>> {
        let mut resources = HostedOutputSchemaResources::default();
        tools
            .map(|tool| Self::project(tool, &mut resources))
            .collect()
    }

    fn project<'a>(
        tool: &'a ToolSpec,
        resources: &mut HostedOutputSchemaResources<'a>,
    ) -> Result<Self> {
        Ok(match tool {
            ToolSpec::Function {
                name,
                description,
                input_schema,
                allowed_callers,
                output_schema,
            } => Self::Function {
                name: name.clone(),
                description: description.clone(),
                parameters: input_schema.clone(),
                // Preserve optional and role-specific arguments; Responses otherwise
                // attempts strict normalization, which can make these schemas unsatisfiable.
                strict: false,
                allowed_callers: allowed_callers.clone(),
                output_schema: hosted_result_schema(
                    name,
                    allowed_callers,
                    output_schema.as_ref(),
                    resources,
                )?,
            },
            ToolSpec::Custom {
                name,
                description,
                format,
                allowed_callers,
                output_schema,
            } => Self::Custom {
                name: name.clone(),
                description: description.clone(),
                format: ToolFormatBody::from(format),
                allowed_callers: allowed_callers.clone(),
                output_schema: hosted_result_schema(
                    name,
                    allowed_callers,
                    output_schema.as_ref(),
                    resources,
                )?,
            },
            ToolSpec::ProgrammaticToolCalling => Self::ProgrammaticToolCalling,
            ToolSpec::WebSearch { options } => match options {
                crate::completion::HostedWebSearchOptions::Bare => Self::BareWebSearch,
                crate::completion::HostedWebSearchOptions::OpenAi {
                    external_web_access,
                    indexed_web_access,
                    filters,
                    user_location,
                    search_context_size,
                    search_content_types,
                } => Self::WebSearch {
                    external_web_access: *external_web_access,
                    indexed_web_access: *indexed_web_access,
                    filters: filters.clone(),
                    user_location: user_location.clone(),
                    search_context_size: *search_context_size,
                    search_content_types: search_content_types.clone(),
                },
            },
        })
    }
}

#[derive(Debug, Clone, Serialize)]
struct ResponsesTextControls {
    verbosity: String,
}

#[derive(Debug, Clone, Serialize)]
struct ResponsesReasoning {
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<ResponsesReasoningSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<&'static str>,
}

impl ResponsesReasoning {
    fn from_request(
        reasoning: &ReasoningConfig,
        default_summary_none: bool,
        use_responses_lite: bool,
    ) -> Self {
        let summary = reasoning.summary.and_then(|summary| match summary {
            ReasoningSummary::Auto if default_summary_none => None,
            other => ResponsesReasoningSummary::from_summary(other),
        });
        Self {
            summary,
            context: use_responses_lite.then_some("all_turns"),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum ResponsesReasoningSummary {
    Auto,
}

impl ResponsesReasoningSummary {
    fn from_summary(summary: ReasoningSummary) -> Option<Self> {
        match summary {
            ReasoningSummary::Auto | ReasoningSummary::Enabled => Some(Self::Auto),
            ReasoningSummary::Disabled => None,
        }
    }
}

fn responses_content_for_message(
    content: &MessageContent,
    role: MessageRole,
    (request, position): (&crate::completion::CompletionRequest, usize),
) -> Result<Vec<ResponsesContent>> {
    let mut response_content = Vec::new();
    for (index, part) in content.parts.iter().enumerate() {
        if let Some(prepared) = request.wire_parts.get(&(position, index)) {
            response_content.push(ResponsesContent::Prepared(
                prepared.value(crate::protocol::WireApi::Responses)?.clone(),
            ));
            continue;
        }
        match part {
            ContentPart::Text { text } => {
                if role == MessageRole::Assistant {
                    response_content.push(ResponsesContent::OutputText { text: text.clone() });
                } else {
                    response_content.push(ResponsesContent::InputText { text: text.clone() });
                }
            }
            ContentPart::Attachment { attachment_id, .. } => {
                return Err(protocol_error(format!(
                    "attachment {attachment_id} has no prepared wire part at ({position}, {index})"
                )));
            }
        }
    }
    Ok(response_content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tools() -> Vec<ResponsesTool> {
        vec![ResponsesTool::Function {
            name: "read_file".to_owned(),
            description: "Read a file".to_owned(),
            parameters: Value::Object(serde_json::Map::new()),
            strict: false,
            allowed_callers: Vec::new(),
            output_schema: None,
        }]
    }

    #[test]
    fn additional_tools_item_id_is_deterministic_per_cache_key_and_distinct_across_keys() {
        let tools = sample_tools();
        let a1 = additional_tools_item_id(Some("session-alpha"), &tools);
        let a2 = additional_tools_item_id(Some("session-alpha"), &tools);
        let b1 = additional_tools_item_id(Some("session-beta"), &tools);
        assert_eq!(a1, a2);
        assert_ne!(a1, b1);
        assert!(a1.starts_with("at_"));
    }

    #[test]
    fn additional_tools_item_id_without_cache_key_never_collides() {
        let tools = sample_tools();
        let id1 = additional_tools_item_id(None, &tools);
        let id2 = additional_tools_item_id(None, &tools);
        let id3 = additional_tools_item_id(Some("   "), &tools);
        assert_ne!(id1, id2);
        assert_ne!(id2, id3);
        assert_ne!(id1, id3);
    }
}
