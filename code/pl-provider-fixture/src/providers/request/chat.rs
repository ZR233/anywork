use serde::Deserialize;
use serde_json::Value;

use super::{
    Content, CustomTool, Dialect, FunctionTool, Generation, Rejection, Thinking, ToolHistory,
    nonempty, object_arguments, parse, sampling_valid, tool_choice_valid,
};
use crate::providers::TOOL_NAME;

pub(super) fn decode(dialect: Dialect, body: &[u8]) -> Result<Generation, Rejection> {
    parse::<Chat>(body)?.validate(dialect)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chat {
    model: String,
    messages: Vec<ChatMessage>,
    #[serde(default)]
    stream: bool,
    stream_options: Option<StreamOptions>,
    tools: Option<Vec<ChatTool>>,
    tool_choice: Option<Value>,
    parallel_tool_calls: Option<bool>,
    tool_stream: Option<bool>,
    max_tokens: Option<u64>,
    max_completion_tokens: Option<u64>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    service_tier: Option<String>,
    reasoning_effort: Option<String>,
    thinking: Option<Thinking>,
    reasoning_split: Option<bool>,
}

impl Chat {
    fn validate(self, dialect: Dialect) -> Result<Generation, Rejection> {
        let include_usage = self
            .stream_options
            .as_ref()
            .is_some_and(|options| options.include_usage);
        if self.model.trim().is_empty()
            || self.messages.is_empty()
            || (include_usage && !self.stream)
            || self.max_tokens == Some(0)
            || self.max_completion_tokens == Some(0)
            || (self.max_tokens.is_some() && self.max_completion_tokens.is_some())
            || !sampling_valid(self.temperature, self.top_p)
            || self
                .service_tier
                .as_deref()
                .is_some_and(|tier| !nonempty(tier))
            || !tool_choice_valid(self.tool_choice.as_ref())
            || self
                .thinking
                .as_ref()
                .is_some_and(|thinking| !thinking.valid())
            || self
                .reasoning_effort
                .as_deref()
                .is_some_and(|effort| !nonempty(effort))
        {
            return Err(Rejection::InvalidRequest);
        }
        if dialect == Dialect::MiniMax {
            self.validate_minimax(include_usage)?;
        }
        let tools = self.tools.unwrap_or_default();
        if !self.messages.iter().all(ChatMessage::valid) || !tools.iter().all(ChatTool::valid) {
            return Err(Rejection::InvalidRequest);
        }
        Ok(Generation {
            model: self.model,
            stream: self.stream,
            include_usage,
            use_tools: tools.iter().any(|tool| matches!(tool, ChatTool::Function { function } if function.name == TOOL_NAME)),
            tool_result: fixture_tool_result(&self.messages)?,
            compaction: false,
        })
    }

    fn validate_minimax(&self, include_usage: bool) -> Result<(), Rejection> {
        let supported_effort = matches!(
            self.reasoning_effort.as_deref(),
            Some("low" | "medium" | "high" | "xhigh" | "max")
        );
        if !self.stream
            || !include_usage
            || self.tool_choice.is_some()
            || self.parallel_tool_calls.is_some()
            || self.tool_stream.is_some()
            || self.max_tokens.is_some()
            || !supported_effort
            || self.reasoning_split == Some(false)
            || self
                .thinking
                .as_ref()
                .is_some_and(|thinking| thinking.kind != "adaptive")
        {
            return Err(Rejection::InvalidRequest);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Deserialize)]
struct ChatMessage {
    role: ChatRole,
    content: Option<Content>,
    tool_call_id: Option<String>,
    tool_calls: Option<Vec<ChatToolCall>>,
}

impl ChatMessage {
    fn valid(&self) -> bool {
        let calls = self.tool_calls.as_deref().unwrap_or_default();
        let content_valid = self.content.as_ref().is_some_and(Content::valid);
        match self.role {
            ChatRole::Developer | ChatRole::System | ChatRole::User => {
                content_valid && self.tool_call_id.is_none() && calls.is_empty()
            }
            ChatRole::Assistant => {
                self.tool_call_id.is_none()
                    && (content_valid || !calls.is_empty())
                    && calls.iter().all(ChatToolCall::valid)
            }
            ChatRole::Tool => {
                content_valid
                    && self.tool_call_id.as_deref().is_some_and(nonempty)
                    && calls.is_empty()
            }
        }
    }
}

fn fixture_tool_result(messages: &[ChatMessage]) -> Result<bool, Rejection> {
    let mut history = ToolHistory::default();
    for message in messages {
        for call in message.tool_calls.iter().flatten() {
            match call {
                ChatToolCall::Function { id, function } => {
                    history.call(Some(id), &function.name)?
                }
                ChatToolCall::Custom { id, custom } => history.call(Some(id), &custom.name)?,
            }
        }
        if matches!(message.role, ChatRole::Tool) {
            history.result(
                message.tool_call_id.as_deref(),
                None,
                message
                    .content
                    .as_ref()
                    .is_some_and(Content::fixture_result),
            )?;
        }
    }
    history.completed()
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChatRole {
    Developer,
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ChatToolCall {
    Function { id: String, function: FunctionCall },
    Custom { id: String, custom: CustomCall },
}

impl ChatToolCall {
    fn valid(&self) -> bool {
        match self {
            Self::Function { id, function } => {
                nonempty(id) && nonempty(&function.name) && object_arguments(&function.arguments)
            }
            Self::Custom { id, custom } => {
                nonempty(id) && nonempty(&custom.name) && nonempty(&custom.input)
            }
        }
    }
}

#[derive(Deserialize)]
struct FunctionCall {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct CustomCall {
    name: String,
    input: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ChatTool {
    Function { function: FunctionTool },
    Custom { custom: CustomTool },
}

impl ChatTool {
    fn valid(&self) -> bool {
        match self {
            Self::Function { function } => nonempty(&function.name),
            Self::Custom { custom } => nonempty(&custom.name),
        }
    }
}
