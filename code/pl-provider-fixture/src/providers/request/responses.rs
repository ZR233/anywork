use pl_model_openai_schema::request::{
    self as wire, AllowedCaller, ResponsesReasoning, ResponsesText, Role,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{
    Content, Continuation, Dialect, Generation, Media, Operation, Rejection, Thinking, ToolHistory,
    content_valid, is_fixture_result, nonempty, object_arguments, parse, sampling_valid,
    tool_choice_valid,
};
use crate::providers::TOOL_NAME;

type ResponsesTool = wire::ResponsesTool<Map<String, Value>, Value, Map<String, Value>>;
type ResponsesItem = wire::ResponsesItem<Content, Content, ResponsesTool, Value>;
type ShortMessage = wire::ResponsesShortMessage<Media>;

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

fn reasoning_valid(reasoning: &ResponsesReasoning) -> bool {
    reasoning.effort.as_deref().is_none_or(nonempty)
        && reasoning.summary.as_deref().is_none_or(nonempty)
}

fn text_valid(text: &ResponsesText) -> bool {
    text.verbosity.as_deref().is_none_or(nonempty)
        && text.format.as_ref().is_none_or(|format| {
            format
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(nonempty)
        })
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
                .is_some_and(|reasoning| !reasoning_valid(reasoning))
            || self
                .reasoning_effort
                .as_deref()
                .is_some_and(|effort| !nonempty(effort))
            || self
                .thinking
                .as_ref()
                .is_some_and(|thinking| !thinking.valid())
            || (dialect == Dialect::DeepSeek && !self.input.deepseek_role_valid())
            || self.text.as_ref().is_some_and(|text| !text_valid(text))
        {
            return Err(Rejection::InvalidRequest);
        }
        let tools = self.tools.unwrap_or_default();
        if !tools.iter().all(|tool| tool_valid(tool, true)) {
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
            use_tools: tools.iter().any(allows_fixture_call),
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
                    ResponsesItem::FunctionCallOutput {
                        call_id, output, ..
                    }
                    | ResponsesItem::CustomToolCallOutput {
                        call_id, output, ..
                    } => history.result(Some(call_id), None, is_fixture_result(output))?,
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
                        role: Role::Developer,
                        ..
                    }) | ResponsesInputItem::Message(ShortMessage {
                        role: Role::Developer,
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
            Self::Typed(item) => item_valid(item),
            Self::Message(message) => message.role != Role::Tool && content_valid(&message.content),
        }
    }

    fn compaction(&self) -> bool {
        matches!(self, Self::Typed(ResponsesItem::CompactionTrigger))
    }
}

fn item_valid(item: &ResponsesItem) -> bool {
    match item {
        ResponsesItem::Message { role, content } => *role != Role::Tool && content_valid(content),
        ResponsesItem::FunctionCall {
            call_id,
            name,
            arguments,
            ..
        } => nonempty(call_id) && nonempty(name) && object_arguments(arguments),
        ResponsesItem::CustomToolCall {
            call_id,
            name,
            input,
            ..
        } => nonempty(call_id) && nonempty(name) && nonempty(input),
        ResponsesItem::FunctionCallOutput {
            call_id, output, ..
        }
        | ResponsesItem::CustomToolCallOutput {
            call_id, output, ..
        } => nonempty(call_id) && content_valid(output),
        ResponsesItem::AdditionalTools { tools, .. } => {
            // The SIWC additional-tools payload carries direct declarations.
            tools.iter().all(|tool| tool_valid(tool, false))
        }
        ResponsesItem::Reasoning {
            id,
            encrypted_content,
        } => nonempty(id) && encrypted_content.as_deref().is_none_or(nonempty),
        ResponsesItem::Compaction { encrypted_content } => nonempty(encrypted_content),
        ResponsesItem::CompactionTrigger => true,
    }
}

fn allows_fixture_call(tool: &ResponsesTool) -> bool {
    matches!(tool, ResponsesTool::Function { function, allowed_callers, .. }
        if function.name == TOOL_NAME
            && (allowed_callers.is_empty() || allowed_callers.contains(&AllowedCaller::Direct)))
}

fn tool_valid(tool: &ResponsesTool, allow_programmatic: bool) -> bool {
    match tool {
        ResponsesTool::Function {
            function,
            allowed_callers,
            output_schema,
            ..
        } => {
            nonempty(&function.name)
                && caller_policy_valid(allowed_callers, output_schema.as_ref(), allow_programmatic)
        }
        ResponsesTool::Custom {
            custom,
            allowed_callers,
            output_schema,
        } => {
            nonempty(&custom.name)
                && caller_policy_valid(allowed_callers, output_schema.as_ref(), allow_programmatic)
        }
        ResponsesTool::WebSearch { .. } | ResponsesTool::WebSearchPreview => true,
        ResponsesTool::ProgrammaticToolCalling => allow_programmatic,
    }
}

fn caller_policy_valid(
    callers: &[AllowedCaller],
    output_schema: Option<&Value>,
    allow_programmatic: bool,
) -> bool {
    !callers.contains(&AllowedCaller::Programmatic)
        || (allow_programmatic && output_schema.is_some_and(Value::is_object))
}
