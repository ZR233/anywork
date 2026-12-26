use pl_model_openai_schema::request::{self as wire, ChatStreamOptions, ChatToolCall, Role};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{
    Dialect, Generation, Media, Rejection, Thinking, ToolHistory, content_valid, is_fixture_result,
    nonempty, object_arguments, parse, sampling_valid, tool_choice_valid,
};
use crate::providers::TOOL_NAME;

type ChatMessage = wire::ChatMessage<Media>;
type ChatTool = wire::ChatTool<Map<String, Value>, Value>;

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
    stream_options: Option<ChatStreamOptions>,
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
        if !self.messages.iter().all(message_valid) || !tools.iter().all(tool_valid) {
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

fn message_valid(message: &ChatMessage) -> bool {
    let calls = message.tool_calls.as_deref().unwrap_or_default();
    let valid_content = message.content.as_ref().is_some_and(content_valid);
    match message.role {
        Role::Developer | Role::System | Role::User => {
            valid_content && message.tool_call_id.is_none() && calls.is_empty()
        }
        Role::Assistant => {
            message.tool_call_id.is_none()
                && (valid_content || !calls.is_empty())
                && calls.iter().all(call_valid)
        }
        Role::Tool => {
            valid_content
                && message.tool_call_id.as_deref().is_some_and(nonempty)
                && calls.is_empty()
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
        if matches!(message.role, Role::Tool) {
            history.result(
                message.tool_call_id.as_deref(),
                None,
                message.content.as_ref().is_some_and(is_fixture_result),
            )?;
        }
    }
    history.completed()
}

fn call_valid(call: &ChatToolCall) -> bool {
    match call {
        ChatToolCall::Function { id, function } => {
            nonempty(id) && nonempty(&function.name) && object_arguments(&function.arguments)
        }
        ChatToolCall::Custom { id, custom } => {
            nonempty(id) && nonempty(&custom.name) && nonempty(&custom.input)
        }
    }
}

fn tool_valid(tool: &ChatTool) -> bool {
    match tool {
        ChatTool::Function { function } => nonempty(&function.name),
        ChatTool::Custom { custom } => nonempty(&custom.name),
    }
}
