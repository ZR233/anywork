use std::collections::{BTreeMap, BTreeSet, VecDeque};

use pl_model_gemini_schema::{
    MODEL_COLLECTION, SSE_QUERY, STREAM_GENERATE_CONTENT,
    content::{Content, FunctionCall, FunctionResponse, Part, Role},
    request::{
        FunctionCallingConfig, FunctionCallingMode, FunctionDeclaration, GenerateContent,
        GenerationConfig, SystemInstruction, SystemText, ThinkingConfig, Tool, ToolConfig,
    },
};
use pl_model_wire::completion::request_support::{
    finalize_body, message_content_text, messages_after_last_compaction, record_arguments_text,
    to_object_map, tool_media_content, validate_tool_history,
};
use pl_model_wire::completion::{
    CompletionRequest, ContentPart, MessageRole, ModelContextItem, ToolSpec,
};
use pl_model_wire::model::{ModelSpec, ProtocolModel};
use pl_model_wire::wire_codec::{PreparedHttpRequest, VisibleOutputProtocol};
use pl_protocol::{PureError, Result};
use serde_json::{Map, Value, json};

fn protocol_error(message: impl Into<String>) -> PureError {
    pl_model_wire::provider_error::invalid_request(format!(
        "Gemini request protocol error: {}",
        message.into()
    ))
    .into()
}

// Pi google-shared.ts applies this only when constructing Parts. Native replay below
// always uses the actual upstream id (including its absence), not a generated one.
fn requires_tool_call_id(model: &str) -> bool {
    if model.starts_with("claude-") || model.starts_with("gpt-oss-") {
        return true;
    }
    let lower = model.to_ascii_lowercase();
    lower
        .match_indices("gemini-")
        .find_map(|(index, prefix)| {
            let suffix = &lower[index + prefix.len()..];
            let version = suffix.strip_prefix("live-").unwrap_or(suffix);
            let digits = version.bytes().take_while(u8::is_ascii_digit).count();
            version[..digits].parse::<u32>().ok()
        })
        .is_some_and(|major| major >= 3)
}

pub fn validate_model_path_segment(model: &str) -> Result<String> {
    let trimmed = model.trim();
    if trimmed.is_empty()
        || trimmed != model
        || trimmed.contains("..")
        || trimmed.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'/' | b'\\' | b'?' | b'#')
        })
    {
        return Err(protocol_error(format!(
            "invalid Gemini model identifier for URL path: {model:?}"
        )));
    }
    Ok(trimmed.to_owned())
}

pub fn build_http_request(
    request: &CompletionRequest,
    model: &ModelSpec,
) -> Result<PreparedHttpRequest> {
    request.validate_replay_spans()?;
    let messages = messages_after_last_compaction(&request.input);
    validate_tool_history(&messages)?;

    let ProtocolModel::GeminiGenerateContent(options) = &model.binding.request.protocol else {
        return Err(protocol_error(
            "Gemini request requires gemini_generate_content protocol options",
        ));
    };
    if !options.use_parameters_json_schema {
        return Err(protocol_error(
            "Gemini requires parametersJsonSchema; legacy parameters Schema is unsupported",
        ));
    }

    let raw_model = model
        .binding
        .request
        .api_model
        .as_deref()
        .unwrap_or(&model.metadata.model_id);
    let sent_model = validate_model_path_segment(raw_model)?;
    let include_ids = requires_tool_call_id(&sent_model);
    let path_and_query =
        format!("/{MODEL_COLLECTION}/{sent_model}:{STREAM_GENERATE_CONTENT}?{SSE_QUERY}");

    let replay_by_start: BTreeMap<_, _> = request
        .replay_spans
        .iter()
        .map(|span| (span.start, span))
        .collect();

    let mut contents: Vec<Content<Value>> = Vec::new();
    // The validated tool history pairs each result with its call in order, even when
    // the same upstream ID appears in separate assistant responses.
    let mut pending_calls = VecDeque::new();
    let mut index = 0_usize;
    while index < request.input.len() {
        let item = &request.input[index];
        let replay = replay_by_start.get(&index);
        if !pending_calls.is_empty()
            && (replay.is_some()
                || !item
                    .as_message()
                    .is_some_and(|message| message.role == MessageRole::Tool))
        {
            return Err(protocol_error(
                "functionResponse batch must immediately follow its functionCalls",
            ));
        }
        if let Some(span) = replay {
            pending_calls.extend(span.gemini_tool_calls()?);
            if !span.output.is_empty() {
                push_model_parts(&mut contents, span.output.clone());
            }
            index = index.saturating_add(span.semantic.len().max(1));
            continue;
        }
        match item {
            ModelContextItem::ToolMedia { items } => {
                let content = tool_media_content(items);
                let parts = encode_parts(&content.parts, (request, index))?;
                if !parts.is_empty() {
                    push_user_parts(&mut contents, parts);
                }
            }
            ModelContextItem::Message { message }
            | ModelContextItem::ToolResult { message, .. } => match message.role {
                MessageRole::User => {
                    let parts = encode_parts(&message.content.parts, (request, index))?;
                    if !parts.is_empty() {
                        push_user_parts(&mut contents, parts);
                    }
                }
                MessageRole::System => {
                    let text = message_content_text(&message.content);
                    if !text.is_empty() {
                        push_user_parts(
                            &mut contents,
                            vec![serde_json::to_value(Part::text(text))?],
                        );
                    }
                }
                MessageRole::Assistant => {
                    let mut parts = Vec::new();
                    let mut upstream_ids = BTreeSet::new();
                    let mut item_ids = BTreeSet::new();
                    let text = message_content_text(&message.content);
                    if !text.is_empty() {
                        parts.push(serde_json::to_value(Part::text(text))?);
                    }
                    for call in message.tool_calls.iter().flatten() {
                        if !item_ids.insert(call.item_id.as_str()) {
                            return Err(protocol_error(
                                "duplicate functionCall item identity in the same batch",
                            ));
                        }
                        let args_text = record_arguments_text(&call.arguments);
                        let args = serde_json::from_str::<Map<String, Value>>(&args_text).map_err(
                            |_| protocol_error("functionCall args must be a JSON object"),
                        )?;
                        let id = (include_ids && !call.call_id.is_empty())
                            .then_some(call.call_id.as_str());
                        if let Some(id) = id
                            && !upstream_ids.insert(id)
                        {
                            return Err(protocol_error(
                                "duplicate functionCall id in the same batch",
                            ));
                        }
                        pending_calls.push_back((call.name.as_str(), id));
                        parts.push(serde_json::to_value(Part::FunctionCall {
                            function_call: FunctionCall {
                                name: call.name.clone(),
                                id: id.map(str::to_owned),
                                args,
                            },
                            thought_signature: None,
                        })?);
                    }
                    if parts.is_empty() {
                        parts.push(serde_json::to_value(Part::text(""))?);
                    }
                    push_model_parts(&mut contents, parts);
                }
                MessageRole::Tool => {
                    let record = message.tool_result.as_ref().ok_or_else(|| {
                        protocol_error("tool result message missing typed tool_result record")
                    })?;
                    let (name, id) = pending_calls.pop_front().ok_or_else(|| {
                        protocol_error("tool result has no corresponding functionCall")
                    })?;
                    if record.name != name {
                        return Err(protocol_error(
                            "tool result name does not match functionCall",
                        ));
                    }
                    let text = message_content_text(&message.content);
                    let key = if message.is_tool_result_error() {
                        "error"
                    } else {
                        "result"
                    };
                    let part = Part::FunctionResponse {
                        function_response: FunctionResponse {
                            name: name.to_owned(),
                            id: id.map(str::to_owned),
                            response: Map::from_iter([(key.to_owned(), Value::String(text))]),
                        },
                    };
                    push_function_response(&mut contents, serde_json::to_value(part)?);
                }
            },
            ModelContextItem::Compaction { .. } | ModelContextItem::Native { .. } => {
                return Err(protocol_error(
                    "Gemini protocol cannot consume Responses native or compaction items",
                ));
            }
        }
        index += 1;
    }
    if !pending_calls.is_empty() {
        return Err(protocol_error("functionResponse batch is incomplete"));
    }

    let system_instruction = request
        .system_prompt
        .as_ref()
        .filter(|prompt| !prompt.content().is_empty())
        .map(|prompt| SystemInstruction {
            parts: vec![SystemText {
                text: prompt.content().to_owned(),
            }],
        });
    let (tools, tool_config) = request_tools(request)?;
    let thinking_config =
        (options.include_thoughts && model.capabilities.reasoning).then_some(ThinkingConfig {
            include_thoughts: Some(true),
            ..ThinkingConfig::default()
        });
    let generation_config = (request.temperature.is_some()
        || request.max_tokens.is_some()
        || thinking_config.is_some())
    .then_some(GenerationConfig {
        temperature: request.temperature,
        max_output_tokens: request.max_tokens,
        thinking_config,
        ..GenerationConfig::default()
    });
    let mut body = to_object_map(&GenerateContent {
        contents,
        system_instruction,
        tools,
        tool_config,
        generation_config,
    })?;

    for reserved in ["systemInstruction", "system_instruction"] {
        if model.binding.request.body.contains_key(reserved)
            || parameter_writes_path(model, request, reserved)
        {
            return Err(protocol_error(
                "model body or parameter wire must not inject reserved `systemInstruction`; use SystemPrompt",
            ));
        }
    }

    finalize_body(&mut body, model, &request.reasoning);

    if enables_streamed_function_arguments(&body) {
        return Err(protocol_error(
            "streamFunctionCallArguments is unsupported; Gemini requires complete function arguments",
        ));
    }
    for config in ["generationConfig", "generation_config"]
        .into_iter()
        .filter_map(|key| body.get(key))
    {
        for key in ["candidateCount", "candidate_count"] {
            if config
                .get(key)
                .is_some_and(|count| count.as_u64() != Some(1))
            {
                return Err(protocol_error(
                    "Gemini supports exactly one response candidate",
                ));
            }
        }
        for key in ["maxOutputTokens", "max_output_tokens"] {
            if config
                .get(key)
                .and_then(Value::as_u64)
                .is_some_and(|limit| limit > 65_536)
            {
                return Err(protocol_error(
                    "Gemini automatic continuation is unsupported; maxOutputTokens must not exceed 65536",
                ));
            }
        }
    }
    if ["continuationToken", "continuation_token"]
        .into_iter()
        .any(|key| body.contains_key(key))
    {
        return Err(protocol_error(
            "Gemini automatic continuation is unsupported",
        ));
    }

    if body.contains_key("model") {
        return Err(protocol_error(
            "Gemini generateContent body must not contain top-level `model`; model is carried in URL path",
        ));
    }

    Ok(PreparedHttpRequest {
        path_and_query,
        body,
        extra_headers: Vec::new(),
        sent_model,
        capture_protocol: "geminiGenerateContent",
        visible_output: VisibleOutputProtocol::TaggedText,
        close_on_terminal: false,
    })
}

fn request_tools(request: &CompletionRequest) -> Result<(Vec<Tool>, Option<ToolConfig>)> {
    if request.tools.is_empty() {
        return Ok((Vec::new(), None));
    }
    let declarations = request
        .tools
        .iter()
        .map(|tool| match tool {
            ToolSpec::Function {
                name,
                description,
                input_schema,
                ..
            } => Ok(FunctionDeclaration {
                name: name.clone(),
                description: description.clone(),
                parameters_json_schema: function_parameters(input_schema)?,
            }),
            ToolSpec::Custom { .. } => Err(protocol_error(
                "Gemini requires custom tools to be projected to functions",
            )),
            ToolSpec::ProgrammaticToolCalling | ToolSpec::WebSearch { .. } => Err(protocol_error(
                "Gemini generateContent does not accept OpenAI Responses hosted tools",
            )),
        })
        .collect::<Result<Vec<_>>>()?;
    let mode = match request.tool_choice.as_str() {
        "none" => FunctionCallingMode::None,
        "required" => FunctionCallingMode::Any,
        // VALIDATED constrains automatically selected function calls to their schemas.
        _ => FunctionCallingMode::Validated,
    };
    Ok((
        vec![Tool {
            function_declarations: declarations,
        }],
        Some(ToolConfig {
            function_calling_config: FunctionCallingConfig {
                mode,
                stream_function_call_arguments: None,
            },
        }),
    ))
}

/// Gemini function parameters must declare their named fields at the object root.
/// A tagged union of closed objects can expose those names with unconstrained root entries.
/// All actual constraints stay in their original branches, preserving reference scopes and
/// avoiding duplicate parameter descriptions. Definitions and original branches stay intact.
fn function_parameters(input: &Value) -> Result<Map<String, Value>> {
    let Value::Object(mut root) = input.clone() else {
        return Err(protocol_error(
            "function parameters must be an object schema",
        ));
    };
    if root.contains_key("properties") {
        return Ok(root);
    }
    let Some(variants) = root
        .get("oneOf")
        .or_else(|| root.get("anyOf"))
        .and_then(Value::as_array)
    else {
        return Ok(root);
    };
    if variants.is_empty()
        || root
            .get("type")
            .is_some_and(|value| value.as_str() != Some("object"))
        || root
            .get("additionalProperties")
            .is_some_and(|value| value != &Value::Bool(true))
        || root.contains_key("unevaluatedProperties")
        || variants.iter().any(|variant| {
            variant.get("type").and_then(Value::as_str) != Some("object")
                || variant.get("additionalProperties") != Some(&Value::Bool(false))
                || variant.get("patternProperties").is_some()
                || !variant.get("properties").is_some_and(Value::is_object)
        })
    {
        return Err(protocol_error(
            "a function parameter union without root properties must contain closed object branches",
        ));
    }
    let mut fields = BTreeSet::new();
    for variant in variants {
        fields.extend(
            variant["properties"]
                .as_object()
                .expect("validated object")
                .keys()
                .cloned(),
        );
    }
    let mut common_required: BTreeSet<String> = variants[0]
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    for variant in &variants[1..] {
        common_required.retain(|name| {
            variant
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|required| {
                    required
                        .iter()
                        .any(|value| value.as_str() == Some(name.as_str()))
                })
        });
    }
    let properties: Map<String, Value> = fields.into_iter().map(|name| (name, json!({}))).collect();
    // Keep every branch-local requirement and expose only their intersection globally.
    if !common_required.is_empty() {
        let required = root
            .entry("required")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| protocol_error("function required must be an array"))?;
        for name in common_required {
            let value = Value::String(name);
            if !required.contains(&value) {
                required.push(value);
            }
        }
    }
    root.insert("type".into(), json!("object"));
    root.insert("properties".into(), Value::Object(properties));
    Ok(root)
}

fn enables_streamed_function_arguments(body: &Map<String, Value>) -> bool {
    ["toolConfig", "tool_config"]
        .into_iter()
        .filter_map(|key| body.get(key))
        .flat_map(|tool_config| {
            ["functionCallingConfig", "function_calling_config"]
                .into_iter()
                .filter_map(move |key| tool_config.get(key))
        })
        .flat_map(|calling_config| {
            [
                "streamFunctionCallArguments",
                "stream_function_call_arguments",
            ]
            .into_iter()
            .filter_map(move |key| calling_config.get(key))
        })
        .any(|mode| mode.as_bool() != Some(false))
}

fn parameter_writes_path(
    model: &ModelSpec,
    request: &CompletionRequest,
    reserved_root: &str,
) -> bool {
    let Some(effort) = request.reasoning.as_ref().and_then(|r| r.effort.as_deref()) else {
        return false;
    };
    model.parameters.iter().any(|parameter| {
        parameter.name == "effort"
            && parameter.wire_for(effort).is_some_and(|wire| {
                wire.set
                    .iter()
                    .map(|a| a.path.as_str())
                    .chain(wire.remove.iter().map(String::as_str))
                    .any(|path| {
                        path == reserved_root || path.starts_with(&format!("{reserved_root}."))
                    })
            })
    })
}

fn is_function_response_turn(content: &Content<Value>) -> bool {
    content.role == Role::User
        && !content.parts.is_empty()
        && content
            .parts
            .iter()
            .all(|part| part.get("functionResponse").is_some())
}

fn push_function_response(contents: &mut Vec<Content<Value>>, part: Value) {
    if let Some(last) = contents
        .last_mut()
        .filter(|last| is_function_response_turn(last))
    {
        last.parts.push(part);
    } else {
        contents.push(Content {
            role: Role::User,
            parts: vec![part],
        });
    }
}

fn push_user_parts(contents: &mut Vec<Content<Value>>, parts: Vec<Value>) {
    // Vertex AI rejects user turns that mix function responses with text or inline data.
    if let Some(last) = contents
        .last_mut()
        .filter(|last| last.role == Role::User && !is_function_response_turn(last))
    {
        last.parts.extend(parts);
    } else {
        contents.push(Content {
            role: Role::User,
            parts,
        });
    }
}

fn push_model_parts(contents: &mut Vec<Content<Value>>, parts: Vec<Value>) {
    contents.push(Content {
        role: Role::Model,
        parts,
    });
}

fn encode_parts(
    parts: &[ContentPart],
    (request, position): (&CompletionRequest, usize),
) -> Result<Vec<Value>> {
    let mut encoded = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        if let Some(prepared) = request.wire_parts.get(&(position, index)) {
            encoded.push(Value::Object(
                prepared
                    .value(pl_model_wire::protocol::WireApi::GeminiGenerateContent)?
                    .clone(),
            ));
            continue;
        }
        match part {
            ContentPart::Text { text } => {
                if !text.is_empty() {
                    encoded.push(serde_json::to_value(Part::text(text))?);
                }
            }
            ContentPart::Attachment { attachment_id, .. } => {
                return Err(protocol_error(format!(
                    "attachment {attachment_id} has no prepared wire part at ({position}, {index})"
                )));
            }
        }
    }
    Ok(encoded)
}
