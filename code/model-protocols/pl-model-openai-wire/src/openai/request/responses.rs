use crate::completion::{
    ContentPart, MessageContent, MessageRole, ResponsesContextItem, ToolCallCaller, ToolCallKind,
    ToolCallRecord, ToolCallerMode, ToolSpec,
};
use pl_protocol::Result;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::completion::{CompletionRequest, ReasoningConfig, ReasoningSummary};
use crate::model::ResponsesRequestOptions;
use crate::protocol::InstructionWireRole;

use super::body::project_tool_format;
use super::protocol_error;
use pl_model_wire::completion::request_support::{
    message_content_text, record_arguments_text, record_custom_input,
    tool_callers_by_result_position, tool_media_content,
};
use pl_model_wire::completion::tool_schema::{
    HOSTED_OUTPUT_SCHEMA_DIALECT, HostedOutputSchemaResources,
};

use pl_model_openai_schema::request::{
    self as wire, AllowedCaller, CustomTool, FunctionTool, ResponsesReasoning, ResponsesText, Role,
    ToolFormat,
};

type ResponsesContent = wire::ContentPart<Map<String, Value>>;
type ResponsesToolOutput = wire::MessageContent<Map<String, Value>>;
type ResponsesTool = wire::ResponsesTool<Value, ToolFormat, Option<WebSearchOptions>>;
type ResponsesTypedInputItem =
    wire::ResponsesItem<Vec<ResponsesContent>, ResponsesToolOutput, ResponsesTool, ToolCallCaller>;

const DATA_UNAVAILABLE: &str = "tool_data_unavailable";
const MAX_REPLAY_REASONING_ITEMS: usize = 64;
const MAX_REPLAY_REASONING_BYTES: usize = 512 * 1024;

/// Filters pathological encrypted-reasoning chains from one assistant response.
/// Ordinary responses keep their complete replay; an oversized response keeps its
/// visible message and tool calls while dropping opaque reasoning that cannot be
/// replayed safely within bounded request frames.
pub fn replay_output_items(output: &[Value]) -> impl Iterator<Item = &Value> {
    let omit = oversized_reasoning(output);
    output
        .iter()
        .filter(move |item| !omit || !encrypted_reasoning(item))
}

/// A replay guard, independent of the model context window. Plain reasoning
/// (including provider-specific text) never consumes the encrypted replay budget.
pub fn oversized_reasoning(output: &[Value]) -> bool {
    let mut bytes = 0u64;
    for (index, item) in output
        .iter()
        .filter(|item| encrypted_reasoning(item))
        .enumerate()
    {
        bytes = bytes
            .saturating_add(pl_model_types::context::encoded_json_bytes(item).unwrap_or(u64::MAX));
        if index >= MAX_REPLAY_REASONING_ITEMS || bytes > MAX_REPLAY_REASONING_BYTES as u64 {
            return true;
        }
    }
    false
}

fn encrypted_reasoning(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("reasoning")
        && item
            .get("encrypted_content")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty())
}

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
    let kind = value.get("type").and_then(Value::as_str).map(str::to_owned);
    let Some(object) = value.as_object_mut() else {
        return value;
    };
    // These fields are output-only or SDK-only metadata. Codex's typed request model and the
    // official ResponseInputItems helper omit them before sending them back as input.
    object.remove("created_by");
    if strip_status || kind.as_deref() == Some("reasoning") {
        // Strict gateways reject output-only status on native context items.
        object.remove("status");
    }
    if kind.as_deref() == Some("reasoning") {
        let keep_content = object
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part.get("type").and_then(Value::as_str) == Some("reasoning_text"))
            });
        if !keep_content {
            object.remove("content");
        }
    }
    if kind.as_deref() == Some("function_call") {
        object.remove("parsed_arguments");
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
            fields.remove("parsed");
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
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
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
    text: Option<ResponsesText>,
}

impl ResponsesRequestBody {
    pub(super) fn from_request(
        request: &CompletionRequest,
        model: &crate::model::ModelSpec,
        options: &ResponsesRequestOptions,
        prompt_cache_key: Option<&str>,
        instruction_role: InstructionWireRole,
        chatgpt: bool,
    ) -> Result<Self> {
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
        let declares_local_tools = chatgpt
            && request
                .tools
                .iter()
                .any(|tool| matches!(tool, ToolSpec::Function { .. } | ToolSpec::Custom { .. }));
        if declares_local_tools {
            let projected_tools = project_tools(request.tools.iter().filter(|tool| {
                matches!(tool, ToolSpec::Function { .. } | ToolSpec::Custom { .. })
            }))?;
            input.push(ResponsesInputItem::typed(
                ResponsesTypedInputItem::AdditionalTools {
                    role: Some(Role::Developer),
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
                for value in replay_output_items(&span.output) {
                    input.push(ResponsesInputItem::replay(value.clone(), chatgpt)?);
                }
                replay_end = span.start + span.semantic.len();
                continue;
            }
            if let crate::completion::ModelContextItem::ToolMedia { items } = item {
                let content = tool_media_content(items);
                input.push(ResponsesInputItem::message(
                    Role::User,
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
                    if chatgpt
                        && item.value.get("type").and_then(Value::as_str) == Some("reasoning")
                        && item.value.get("encrypted_content").is_some()
                    {
                        return Err(pl_protocol::PureError::ConfigError(
                            "ChatGPT cannot replay detached encrypted reasoning; rebuild from retained history".into()
                        ));
                    }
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
                            Role::Assistant,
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
                        None => ResponsesToolOutput::Parts(responses_content_for_message(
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

        let tools = project_tools(
            request
                .tools
                .iter()
                .filter(|tool| !chatgpt || matches!(tool, ToolSpec::WebSearch { .. })),
        )?;
        let tools = (!tools.is_empty()).then_some(tools);

        // SIWC declares local tools in input, not in the top-level tools list.
        let omit_tool_defaults = chatgpt && !declares_local_tools && tools.is_none();

        let mut include = Vec::new();
        if model.capabilities.reasoning && (chatgpt || options.include_encrypted_reasoning) {
            include.push("reasoning.encrypted_content".to_owned());
        }
        let reasoning = request.reasoning.as_ref().map(|reasoning| {
            project_reasoning(reasoning, options.default_reasoning_summary.as_deref())
        });
        let text = options
            .support_verbosity
            .filter(|supported| *supported)
            .and(options.default_verbosity.as_deref())
            .filter(|verbosity| !verbosity.trim().is_empty())
            .map(|verbosity| ResponsesText {
                verbosity: Some(verbosity.to_owned()),
                format: None,
            });

        Ok(Self {
            model: model
                .binding
                .request
                .api_model
                .clone()
                .unwrap_or_else(|| model.metadata.model_id.clone()),
            input,
            stream: true,
            tool_choice: (!omit_tool_defaults || request.tool_choice != "auto")
                .then(|| request.tool_choice.clone()),
            parallel_tool_calls: (!omit_tool_defaults || request.parallel_tool_calls)
                .then_some(request.parallel_tool_calls),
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

    fn message(role: Role, content: Vec<ResponsesContent>) -> Self {
        Self::typed(ResponsesTypedInputItem::Message { role, content })
    }
}

impl From<&ToolCallRecord> for ResponsesInputItem {
    fn from(record: &ToolCallRecord) -> Self {
        let caller = record.caller.clone();
        match record.kind {
            ToolCallKind::Function => Self::typed(ResponsesTypedInputItem::FunctionCall {
                id: None,
                status: Some("completed".to_owned()),
                name: record.name.clone(),
                arguments: record_arguments_text(&record.arguments),
                call_id: record.call_id.clone(),
                caller,
            }),
            ToolCallKind::Custom => Self::typed(ResponsesTypedInputItem::CustomToolCall {
                id: None,
                status: Some("completed".to_owned()),
                name: record.name.clone(),
                input: record_custom_input(&record.arguments),
                call_id: record.call_id.clone(),
                caller,
            }),
        }
    }
}

fn responses_role(role: MessageRole, instruction_role: InstructionWireRole) -> Role {
    match role {
        MessageRole::System => match instruction_role {
            InstructionWireRole::Developer => Role::Developer,
            InstructionWireRole::System => Role::System,
        },
        MessageRole::User => Role::User,
        MessageRole::Assistant => Role::Assistant,
        MessageRole::Tool => Role::Tool,
    }
}

#[derive(Debug, Clone, Serialize)]
struct WebSearchOptions {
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
}

fn project_tools<'a>(tools: impl Iterator<Item = &'a ToolSpec>) -> Result<Vec<ResponsesTool>> {
    let mut resources = HostedOutputSchemaResources::default();
    tools
        .map(|tool| project_tool(tool, &mut resources))
        .collect()
}

fn project_tool<'a>(
    tool: &'a ToolSpec,
    resources: &mut HostedOutputSchemaResources<'a>,
) -> Result<ResponsesTool> {
    Ok(match tool {
        ToolSpec::Function {
            name,
            description,
            input_schema,
            allowed_callers,
            output_schema,
        } => ResponsesTool::Function {
            function: FunctionTool {
                name: name.clone(),
                description: Some(description.clone()),
                parameters: input_schema.clone(),
            },
            // Preserve optional and role-specific arguments.
            strict: Some(false),
            allowed_callers: project_allowed_callers(allowed_callers),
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
        } => ResponsesTool::Custom {
            custom: CustomTool {
                name: name.clone(),
                description: Some(description.clone()),
                format: Some(project_tool_format(format)),
            },
            allowed_callers: project_allowed_callers(allowed_callers),
            output_schema: hosted_result_schema(
                name,
                allowed_callers,
                output_schema.as_ref(),
                resources,
            )?,
        },
        ToolSpec::ProgrammaticToolCalling => ResponsesTool::ProgrammaticToolCalling,
        ToolSpec::WebSearch { options } => ResponsesTool::WebSearch {
            options: match options {
                crate::completion::HostedWebSearchOptions::Bare => None,
                crate::completion::HostedWebSearchOptions::OpenAi {
                    external_web_access,
                    indexed_web_access,
                    filters,
                    user_location,
                    search_context_size,
                    search_content_types,
                } => Some(WebSearchOptions {
                    external_web_access: *external_web_access,
                    indexed_web_access: *indexed_web_access,
                    filters: filters.clone(),
                    user_location: user_location.clone(),
                    search_context_size: *search_context_size,
                    search_content_types: search_content_types.clone(),
                }),
            },
        },
    })
}

fn project_allowed_callers(modes: &[ToolCallerMode]) -> Vec<AllowedCaller> {
    modes
        .iter()
        .map(|mode| match mode {
            ToolCallerMode::Direct => AllowedCaller::Direct,
            ToolCallerMode::Programmatic => AllowedCaller::Programmatic,
        })
        .collect()
}

fn project_reasoning(reasoning: &ReasoningConfig, default: Option<&str>) -> ResponsesReasoning {
    let summary = match reasoning.summary {
        None | Some(ReasoningSummary::Disabled) => None,
        Some(ReasoningSummary::Auto) if default.is_some_and(|s| s.eq_ignore_ascii_case("none")) => {
            None
        }
        Some(ReasoningSummary::Auto | ReasoningSummary::Enabled) => Some(
            default
                .filter(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("none"))
                .unwrap_or("auto")
                .to_owned(),
        ),
    };
    ResponsesReasoning {
        effort: None,
        summary,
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
            response_content.push(ResponsesContent::Media(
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
    use serde_json::json;

    fn reasoning(index: usize, bytes: usize) -> Value {
        json!({
            "type": "reasoning",
            "id": format!("rs-{index}"),
            "summary": [],
            "encrypted_content": "x".repeat(bytes),
        })
    }

    #[test]
    fn replay_keeps_bounded_reasoning_and_drops_oversized_chains() {
        let mut ordinary = vec![reasoning(0, 8)];
        ordinary.push(json!({"type": "message", "role": "assistant", "content": []}));
        assert_eq!(replay_output_items(&ordinary).count(), 2);

        let exact = reasoning(
            0,
            MAX_REPLAY_REASONING_BYTES - reasoning(0, 0).to_string().len(),
        );
        assert!(!oversized_reasoning(&[exact]));
        assert!(!oversized_reasoning(&vec![reasoning(0, 1); 64]));
        assert!(!oversized_reasoning(&vec![
            json!({"type":"reasoning","content":"plain"});
            674
        ]));
        let mut excessive = (0..=MAX_REPLAY_REASONING_ITEMS)
            .map(|index| reasoning(index, 8))
            .collect::<Vec<_>>();
        excessive.push(json!({"type": "custom_tool_call", "call_id": "call-1"}));
        let kept = replay_output_items(&excessive).collect::<Vec<_>>();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["type"], "custom_tool_call");

        let mut oversized = vec![
            reasoning(0, MAX_REPLAY_REASONING_BYTES / 2),
            reasoning(1, MAX_REPLAY_REASONING_BYTES / 2),
            json!({"type": "message", "role": "assistant", "content": []}),
        ];
        oversized.push(reasoning(2, 1));
        let kept = replay_output_items(&oversized).collect::<Vec<_>>();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["type"], "message");
    }

    #[test]
    fn history_projection_omits_output_only_and_sdk_only_fields() {
        let reasoning = project_responses_history_item(
            json!({
                "type": "reasoning",
                "id": "rs-1",
                "summary": [],
                "content": [],
                "status": "completed",
                "created_by": "server",
                "encrypted_content": "opaque",
            }),
            true,
        );
        assert!(reasoning.get("content").is_none());
        assert!(reasoning.get("status").is_none());
        assert!(reasoning.get("created_by").is_none());
        assert_eq!(reasoning["encrypted_content"], "opaque");

        let detailed = project_responses_history_item(
            json!({
                "type": "reasoning",
                "id": "rs-2",
                "summary": [],
                "content": [{"type": "reasoning_text", "text": "detail"}],
                "encrypted_content": "opaque",
            }),
            true,
        );
        assert_eq!(detailed["content"][0]["type"], "reasoning_text");

        let call = project_responses_history_item(
            json!({
                "type": "function_call",
                "id": "fc-1",
                "call_id": "call-1",
                "name": "lookup",
                "arguments": "{}",
                "parsed_arguments": {"q": "x"},
                "created_by": "server",
            }),
            true,
        );
        assert!(call.get("parsed_arguments").is_none());
        assert!(call.get("created_by").is_none());

        let message = project_responses_history_item(
            json!({
                "type": "message",
                "id": "msg-1",
                "role": "assistant",
                "content": [{
                    "type": "output_text",
                    "text": "answer",
                    "parsed": {"secret": true},
                    "logprobs": [{"token": "answer"}],
                    "annotations": [{"type": "url_citation"}],
                }],
            }),
            true,
        );
        let part = &message["content"][0];
        assert!(part.get("parsed").is_none());
        assert!(part.get("logprobs").is_none());
        assert_eq!(part["annotations"], json!([]));
    }
}
