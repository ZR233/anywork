use serde::Deserialize;
use serde_json::{Map, Value};

use super::{
    Content, Continuation, CustomTool, Dialect, FunctionTool, Generation, Operation, Rejection,
    Thinking, ToolHistory, nonempty, object_arguments, parse, sampling_valid, tool_choice_valid,
};
use crate::providers::TOOL_NAME;

pub(super) fn decode(
    operation: Operation,
    dialect: Dialect,
    body: &[u8],
    previous: Option<&Continuation<'_>>,
) -> Result<Generation, Rejection> {
    parse::<Responses>(body)?.validate(operation, dialect, previous)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Responses {
    model: String,
    input: ResponsesInput,
    #[serde(rename = "type")]
    event: Option<String>,
    #[serde(default)]
    stream: bool,
    tools: Option<Vec<ResponsesTool>>,
    previous_response_id: Option<String>,
    store: Option<bool>,
    tool_choice: Option<Value>,
    #[serde(rename = "parallel_tool_calls")]
    _parallel_tool_calls: Option<bool>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    max_output_tokens: Option<u64>,
    max_tokens: Option<u64>,
    max_completion_tokens: Option<u64>,
    include: Option<Vec<String>>,
    prompt_cache_key: Option<String>,
    reasoning: Option<ResponsesReasoning>,
    reasoning_effort: Option<String>,
    thinking: Option<Thinking>,
    text: Option<ResponsesText>,
    service_tier: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponsesReasoning {
    effort: Option<String>,
    summary: Option<String>,
}

impl ResponsesReasoning {
    fn valid(&self) -> bool {
        self.effort.as_deref().is_none_or(nonempty) && self.summary.as_deref().is_none_or(nonempty)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponsesText {
    verbosity: Option<String>,
    format: Option<Map<String, Value>>,
}

impl ResponsesText {
    fn valid(&self) -> bool {
        self.verbosity.as_deref().is_none_or(nonempty)
            && self.format.as_ref().is_none_or(|format| {
                format
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(nonempty)
            })
    }
}

impl Responses {
    fn validate(
        self,
        operation: Operation,
        dialect: Dialect,
        previous: Option<&Continuation<'_>>,
    ) -> Result<Generation, Rejection> {
        let websocket = operation == Operation::ResponsesWebSocket;
        if self.model.trim().is_empty()
            || (websocket
                && (self.event.as_deref() != Some("response.create") || self.tools.is_none()))
            || (!websocket && self.event.is_some())
            || self
                .previous_response_id
                .as_deref()
                .is_some_and(|id| !nonempty(id))
            || self.store == Some(true)
            || !self.input.valid()
            || (websocket && self.input.compaction())
            || (self.input.is_empty() && self.previous_response_id.is_none())
            || !sampling_valid(self.temperature, self.top_p)
            || !self.token_limit_valid()
            || !tool_choice_valid(self.tool_choice.as_ref())
            || self
                .include
                .as_ref()
                .is_some_and(|fields| !fields.iter().all(|field| nonempty(field)))
            || self
                .prompt_cache_key
                .as_deref()
                .is_some_and(|key| !nonempty(key))
            || self
                .service_tier
                .as_deref()
                .is_some_and(|tier| !nonempty(tier))
            || self
                .reasoning
                .as_ref()
                .is_some_and(|reasoning| !reasoning.valid())
            || self
                .reasoning_effort
                .as_deref()
                .is_some_and(|effort| !nonempty(effort))
            || self
                .thinking
                .as_ref()
                .is_some_and(|thinking| !thinking.valid())
            || (dialect == Dialect::DeepSeek && !self.input.deepseek_role_valid())
            || self.text.as_ref().is_some_and(|text| !text.valid())
        {
            return Err(Rejection::InvalidRequest);
        }
        let tools = self.tools.unwrap_or_default();
        if !tools.iter().all(ResponsesTool::valid) {
            return Err(Rejection::InvalidRequest);
        }
        let awaiting_tool = match self.previous_response_id.as_deref() {
            None => false,
            Some(id) => {
                previous
                    .filter(|previous| previous.response_id == id && previous.model == self.model)
                    .ok_or(Rejection::InvalidRequest)?
                    .awaiting_tool
            }
        };
        Ok(Generation {
            model: self.model,
            stream: self.stream || websocket,
            include_usage: true,
            use_tools: tools.iter().any(|tool| matches!(tool, ResponsesTool::Function { function } if function.name == TOOL_NAME)),
            tool_result: self.input.fixture_result(awaiting_tool)?,
            compaction: self.input.compaction(),
        })
    }
    fn token_limit_valid(&self) -> bool {
        let mut limits = [
            self.max_output_tokens,
            self.max_tokens,
            self.max_completion_tokens,
        ]
        .into_iter()
        .flatten();
        limits.next() != Some(0) && limits.next().is_none()
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ResponsesInput {
    Text(String),
    Items(Vec<ResponsesInputItem>),
}

impl ResponsesInput {
    fn valid(&self) -> bool {
        match self {
            Self::Text(text) => nonempty(text),
            Self::Items(items) => items.iter().enumerate().all(|(index, item)| {
                item.valid() && (!item.compaction() || index + 1 == items.len())
            }),
        }
    }

    fn fixture_result(&self, awaiting_tool: bool) -> Result<bool, Rejection> {
        let mut history = ToolHistory::new(awaiting_tool);
        if let Self::Items(items) = self {
            for item in items {
                let ResponsesInputItem::Typed(item) = item else {
                    continue;
                };
                match item {
                    ResponsesItem::FunctionCall { call_id, name, .. }
                    | ResponsesItem::CustomToolCall { call_id, name, .. } => {
                        history.call(Some(call_id), name)?
                    }
                    ResponsesItem::FunctionCallOutput { call_id, output }
                    | ResponsesItem::CustomToolCallOutput { call_id, output } => {
                        history.result(Some(call_id), None, output.fixture_result())?
                    }
                    _ => {}
                }
            }
        }
        history.completed()
    }

    fn compaction(&self) -> bool {
        matches!(self, Self::Items(items) if items.last().is_some_and(ResponsesInputItem::compaction))
    }

    fn is_empty(&self) -> bool {
        matches!(self, Self::Items(items) if items.is_empty())
    }

    fn deepseek_role_valid(&self) -> bool {
        match self {
            Self::Items(items) => items.iter().all(|item| {
                !matches!(
                    item,
                    ResponsesInputItem::Typed(ResponsesItem::Message {
                        role: ResponsesRole::Developer,
                        ..
                    }) | ResponsesInputItem::Message(ShortMessage {
                        role: ResponsesRole::Developer,
                        ..
                    })
                )
            }),
            Self::Text(_) => true,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ResponsesInputItem {
    Typed(ResponsesItem),
    Message(ShortMessage),
}

impl ResponsesInputItem {
    fn valid(&self) -> bool {
        match self {
            Self::Typed(item) => item.valid(),
            Self::Message(message) => message.content.valid(),
        }
    }

    fn compaction(&self) -> bool {
        matches!(self, Self::Typed(ResponsesItem::CompactionTrigger))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShortMessage {
    role: ResponsesRole,
    content: Content,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ResponsesItem {
    Message {
        role: ResponsesRole,
        content: Content,
    },
    FunctionCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    FunctionCallOutput {
        call_id: String,
        output: Content,
    },
    CustomToolCall {
        call_id: String,
        name: String,
        input: String,
    },
    CustomToolCallOutput {
        call_id: String,
        output: Content,
    },
    AdditionalTools {
        tools: Vec<ResponsesTool>,
    },
    Reasoning {
        id: String,
        encrypted_content: Option<String>,
    },
    Compaction {
        encrypted_content: String,
    },
    CompactionTrigger,
}

impl ResponsesItem {
    fn valid(&self) -> bool {
        match self {
            Self::Message {
                role: _role,
                content,
            } => content.valid(),
            Self::FunctionCall {
                call_id,
                name,
                arguments,
            } => nonempty(call_id) && nonempty(name) && object_arguments(arguments),
            Self::CustomToolCall {
                call_id,
                name,
                input,
            } => nonempty(call_id) && nonempty(name) && nonempty(input),
            Self::FunctionCallOutput { call_id, output }
            | Self::CustomToolCallOutput { call_id, output } => nonempty(call_id) && output.valid(),
            Self::AdditionalTools { tools } => tools.iter().all(ResponsesTool::valid),
            Self::Reasoning {
                id,
                encrypted_content,
            } => nonempty(id) && encrypted_content.as_deref().is_none_or(nonempty),
            Self::Compaction { encrypted_content } => nonempty(encrypted_content),
            Self::CompactionTrigger => true,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ResponsesRole {
    System,
    Developer,
    Assistant,
    User,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ResponsesTool {
    Function {
        #[serde(flatten)]
        function: FunctionTool,
    },
    Custom {
        #[serde(flatten)]
        custom: CustomTool,
    },
    WebSearch,
    WebSearchPreview,
}

impl ResponsesTool {
    fn valid(&self) -> bool {
        match self {
            Self::Function { function } => nonempty(&function.name),
            Self::Custom { custom } => nonempty(&custom.name),
            Self::WebSearch | Self::WebSearchPreview => true,
        }
    }
}
