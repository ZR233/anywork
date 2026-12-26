//! OpenAI Chat Completions and Responses streaming payloads.
//!
//! Both HTTP SSE and WebSocket carry the same Responses events. Decoders keep
//! provider-defined nested payloads opaque, while authors may supply narrower
//! serializers for those same fields.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Stable Responses event names for both matching an event and emitting it.
pub mod kind {
    pub const CREATED: &str = "response.created";
    pub const COMPLETED: &str = "response.completed";
    pub const FAILED: &str = "response.failed";
    pub const INCOMPLETE: &str = "response.incomplete";
    pub const OUTPUT_ITEM_ADDED: &str = "response.output_item.added";
    pub const OUTPUT_ITEM_DONE: &str = "response.output_item.done";
    pub const OUTPUT_TEXT_DELTA: &str = "response.output_text.delta";
    pub const REASONING_SUMMARY_DELTA: &str = "response.reasoning_summary_text.delta";
    pub const REASONING_DELTA: &str = "response.reasoning_text.delta";
    pub const FUNCTION_ARGUMENTS_DELTA: &str = "response.function_call_arguments.delta";
    pub const CUSTOM_INPUT_DELTA: &str = "response.custom_tool_call_input.delta";
    pub const CONTENT_PART_ADDED: &str = "response.content_part.added";
    pub const CONTENT_PART_DONE: &str = "response.content_part.done";
    pub const WEB_SEARCH_IN_PROGRESS: &str = "response.web_search_call.in_progress";
    pub const WEB_SEARCH_SEARCHING: &str = "response.web_search_call.searching";
    pub const WEB_SEARCH_COMPLETED: &str = "response.web_search_call.completed";
}

/// An event envelope with the fields used by either streaming API.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StreamEvent<
    Text = String,
    Response = Value,
    Item = Value,
    Part = Value,
    Choices = Vec<ChatChoice>,
    Usage = Value,
    OutputIndex = u32,
    PartIndex = i64,
> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Text>,
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<Part>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<Response>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_index: Option<PartIndex>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_index: Option<PartIndex>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_index: Option<OutputIndex>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Choices>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

impl<Text, Response, Item, Part, Choices, Usage, OutputIndex, PartIndex> Default
    for StreamEvent<Text, Response, Item, Part, Choices, Usage, OutputIndex, PartIndex>
{
    fn default() -> Self {
        Self {
            id: None,
            model: None,
            kind: String::new(),
            delta: None,
            item: None,
            part: None,
            item_id: None,
            call_id: None,
            response: None,
            summary_index: None,
            content_index: None,
            output_index: None,
            choices: None,
            usage: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChatChoice<Text = String, Label = Value, Index = Value, Finish = Text> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<Index>,
    pub delta: ChatDelta<Text, Label>,
    pub finish_reason: Option<Finish>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChatDelta<Text = String, Label = Value> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Label>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatToolCallDelta<Text, Label>>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChatToolCallDelta<Text = String, Label = Value> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Text>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<Label>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<ChatFunctionDelta<Text>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom: Option<ChatCustomDelta<Text>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChatFunctionDelta<Text = String> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Text>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ChatCustomDelta<Text = String> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Text>,
}
