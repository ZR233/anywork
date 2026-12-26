use crate::completion::{
    ContentPart, MessageContent, MessageRole, ToolCallKind, ToolCallRecord, ToolSpec,
};
use pl_protocol::Result;
use serde::Serialize;

use crate::completion::CompletionRequest;
use crate::model::info::{MaxTokensField, ModelSpec};
use crate::protocol::InstructionWireRole;

use super::body::project_tool_format;
use super::protocol_error;
use pl_model_openai_schema::request::{
    self as wire, ChatStreamOptions, ChatToolCall, CustomCall, CustomTool, FunctionCall,
    FunctionTool, Role, ToolFormat,
};
use pl_model_wire::completion::request_support::{
    message_content_text, record_arguments_text, record_custom_input, tool_media_content,
};
use serde_json::{Map, Value};

type ChatMessage = wire::ChatMessage<Map<String, Value>>;
type ChatMessageContent = wire::MessageContent<Map<String, Value>>;
type ChatContentPart = wire::ContentPart<Map<String, Value>>;
type ChatTool = wire::ChatTool<Value, ToolFormat>;

#[derive(Debug, Clone, Serialize)]
pub(super) struct ChatRequestBody {
    model: String,
    messages: Vec<ChatMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<ChatStreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<ChatTool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u64>,
}

impl ChatRequestBody {
    pub(super) fn from_request(
        request: &CompletionRequest,
        model: &ModelSpec,
        instruction_role: InstructionWireRole,
        preflight: bool,
    ) -> Result<Self> {
        let crate::model::ProtocolModel::ChatCompletions(options) = &model.binding.request.protocol
        else {
            return Err(protocol_error("Chat request requires Chat options"));
        };
        let InstructionWireRole::System = instruction_role else {
            return Err(protocol_error(
                "Chat Completions can only send trusted instructions as system",
            ));
        };
        let mut messages = Vec::new();
        let reasoning_fields =
            |message: &crate::completion::Message| -> Result<(Option<String>, Option<String>)> {
                let Some(content) = message
                    .reasoning_content
                    .as_ref()
                    .filter(|content| !content.is_empty())
                else {
                    return Ok((None, None));
                };
                match options
                    .interleaved
                    .as_ref()
                    .map(|capability| &capability.field)
                {
                    Some(field) if *field == crate::model::reasoning_fields::REASONING_CONTENT => {
                        Ok((Some(content.clone()), None))
                    }
                    Some(field) if *field == crate::model::reasoning_fields::REASONING => {
                        Ok((None, Some(content.clone())))
                    }
                    Some(field) if *field == crate::model::reasoning_fields::REASONING_DETAILS => {
                        Err(protocol_error(
                            "typed reasoning_details cannot be reconstructed from text reasoning history",
                        ))
                    }
                    Some(_) => Err(protocol_error("unsupported interleaved reasoning field")),
                    None => Ok((None, None)),
                }
            };

        if let Some(system_prompt) = &request.system_prompt {
            messages.push(text_message(
                Role::System,
                system_prompt.content().to_owned(),
            ));
        }

        for (position, item) in request.input.iter().enumerate() {
            if let crate::completion::ModelContextItem::ToolMedia { items } = item {
                let content = tool_media_content(items);
                messages.push(ChatMessage::new(
                    Role::User,
                    Some(chat_content_for_user(
                        &content,
                        (request, position),
                        preflight,
                    )?),
                ));
                continue;
            }
            let msg = match item {
                crate::completion::ModelContextItem::Message { message }
                | crate::completion::ModelContextItem::ToolResult { message, .. } => message,
                crate::completion::ModelContextItem::ToolMedia { .. } => unreachable!(),
                crate::completion::ModelContextItem::Compaction { .. } => {
                    return Err(protocol_error(
                        "Chat Completions cannot consume remote compaction items",
                    ));
                }
                crate::completion::ModelContextItem::Native { .. } => {
                    return Err(protocol_error(
                        "Chat Completions cannot consume Responses native items",
                    ));
                }
            };
            match msg.role {
                MessageRole::Assistant if msg.tool_calls.is_some() => {
                    let text = message_content_text(&msg.content);
                    let (reasoning_content, reasoning) = reasoning_fields(msg)?;
                    messages.push(ChatMessage {
                        content: (!text.is_empty()).then_some(ChatMessageContent::Text(text)),
                        reasoning_content,
                        reasoning,
                        tool_calls: msg
                            .tool_calls
                            .as_ref()
                            .map(|calls| calls.iter().map(chat_tool_call).collect()),
                        ..ChatMessage::new(Role::Assistant, None)
                    });
                }
                MessageRole::Tool => {
                    let record = msg.tool_result.as_ref().ok_or_else(|| {
                        protocol_error("tool result message missing typed tool_result record")
                    })?;
                    messages.push(ChatMessage {
                        tool_call_id: Some(record.item_id.clone()),
                        ..text_message(Role::Tool, message_content_text(&msg.content))
                    });
                }
                MessageRole::System => messages.push(text_message(
                    Role::System,
                    message_content_text(&msg.content),
                )),
                MessageRole::User => messages.push(ChatMessage::new(
                    Role::User,
                    Some(chat_content_for_user(
                        &msg.content,
                        (request, position),
                        preflight,
                    )?),
                )),
                MessageRole::Assistant => {
                    let (reasoning_content, reasoning) = reasoning_fields(msg)?;
                    messages.push(ChatMessage {
                        reasoning_content,
                        reasoning,
                        ..text_message(Role::Assistant, message_content_text(&msg.content))
                    })
                }
            }
        }

        let tools = if request.tools.is_empty() {
            None
        } else {
            Some(
                request
                    .tools
                    .iter()
                    .map(chat_tool)
                    .collect::<Result<Vec<_>>>()?,
            )
        };
        let tool_choice = tools.as_ref().map(|_| request.tool_choice.clone());

        let (max_tokens, max_completion_tokens) = match options.max_tokens_field {
            MaxTokensField::MaxTokens => (request.max_tokens, None),
            MaxTokensField::MaxCompletionTokens => (None, request.max_tokens),
        };

        Ok(Self {
            model: model
                .binding
                .request
                .api_model
                .clone()
                .unwrap_or_else(|| model.metadata.model_id.clone()),
            messages,
            stream: true,
            stream_options: options.include_usage.then_some(ChatStreamOptions {
                include_usage: true,
            }),
            tool_stream: options.tool_stream.then_some(true),
            tools,
            tool_choice,
            parallel_tool_calls: options
                .parallel_tool_calls
                .then_some(request.parallel_tool_calls),
            temperature: request.temperature,
            max_tokens,
            max_completion_tokens,
        })
    }
}

fn text_message(role: Role, text: String) -> ChatMessage {
    ChatMessage::new(role, Some(ChatMessageContent::Text(text)))
}

fn chat_tool_call(record: &ToolCallRecord) -> ChatToolCall {
    match record.kind {
        ToolCallKind::Function => ChatToolCall::Function {
            id: record.item_id.clone(),
            function: FunctionCall {
                name: record.name.clone(),
                arguments: record_arguments_text(&record.arguments),
            },
        },
        ToolCallKind::Custom => ChatToolCall::Custom {
            id: record.item_id.clone(),
            custom: CustomCall {
                name: record.name.clone(),
                input: record_custom_input(&record.arguments),
            },
        },
    }
}

fn chat_tool(tool: &ToolSpec) -> Result<ChatTool> {
    Ok(match tool {
        ToolSpec::Function {
            name,
            description,
            input_schema,
            ..
        } => ChatTool::Function {
            function: FunctionTool {
                name: name.clone(),
                description: Some(description.clone()),
                parameters: input_schema.clone(),
            },
        },
        ToolSpec::Custom {
            name,
            description,
            format,
            ..
        } => ChatTool::Custom {
            custom: CustomTool {
                name: name.clone(),
                description: Some(description.clone()),
                format: Some(project_tool_format(format)),
            },
        },
        ToolSpec::ProgrammaticToolCalling | ToolSpec::WebSearch { .. } => {
            return Err(protocol_error(
                "Responses-only tools cannot be consumed by Chat Completions",
            ));
        }
    })
}

fn chat_content_for_user(
    content: &MessageContent,
    (request, position): (&crate::completion::CompletionRequest, usize),
    preflight: bool,
) -> Result<ChatMessageContent> {
    let mut has_media = false;
    let mut chat_parts = Vec::new();
    for (index, part) in content.parts.iter().enumerate() {
        if !preflight && let Some(prepared) = request.wire_parts.get(&(position, index)) {
            has_media = true;
            chat_parts.push(ChatContentPart::Media(
                prepared
                    .value(crate::protocol::WireApi::ChatCompletions)?
                    .clone(),
            ));
            continue;
        }
        match part {
            ContentPart::Text { text } => {
                chat_parts.push(ChatContentPart::Text { text: text.clone() });
            }
            ContentPart::Attachment { .. } if preflight => continue,
            ContentPart::Attachment { attachment_id, .. } => {
                return Err(protocol_error(format!(
                    "attachment {attachment_id} has no prepared wire part at ({position}, {index})"
                )));
            }
        }
    }
    if has_media {
        Ok(ChatMessageContent::Parts(chat_parts))
    } else {
        Ok(ChatMessageContent::Text(message_content_text(content)))
    }
}
