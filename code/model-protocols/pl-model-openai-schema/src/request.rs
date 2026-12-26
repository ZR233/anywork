//! Wire fields shared by OpenAI request producers and consumers.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Developer,
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent<Media> {
    Text(String),
    Parts(Vec<ContentPart<Media>>),
}

/// Prepared media and vendor-specific media are supplied by the endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart<Media> {
    Text {
        text: String,
    },
    InputText {
        text: String,
    },
    OutputText {
        text: String,
    },
    #[serde(untagged)]
    Media(Media),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage<Media> {
    pub role: Role,
    pub content: Option<MessageContent<Media>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl<Media> ChatMessage<Media> {
    pub fn new(role: Role, content: Option<MessageContent<Media>>) -> Self {
        Self {
            role,
            content,
            reasoning_content: None,
            reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatToolCall {
    Function { id: String, function: FunctionCall },
    Custom { id: String, custom: CustomCall },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomCall {
    pub name: String,
    pub input: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatTool<Parameters, Format> {
    Function { function: FunctionTool<Parameters> },
    Custom { custom: CustomTool<Format> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionTool<Parameters> {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub parameters: Parameters,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomTool<Format> {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<Format>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolFormat {
    Text,
    Grammar { syntax: String, definition: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatStreamOptions {
    pub include_usage: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponsesReasoning {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponsesText {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verbosity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponsesItem<Content, Output, Tool, Caller> {
    AdditionalTools {
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<Role>,
        tools: Vec<Tool>,
    },
    Message {
        role: Role,
        content: Content,
    },
    FunctionCall {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        name: String,
        arguments: String,
        call_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        caller: Option<Caller>,
    },
    FunctionCallOutput {
        call_id: String,
        output: Output,
        #[serde(skip_serializing_if = "Option::is_none")]
        caller: Option<Caller>,
    },
    CustomToolCall {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        name: String,
        input: String,
        call_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        caller: Option<Caller>,
    },
    CustomToolCallOutput {
        call_id: String,
        output: Output,
        #[serde(skip_serializing_if = "Option::is_none")]
        caller: Option<Caller>,
    },
    Reasoning {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<String>,
    },
    Compaction {
        encrypted_content: String,
    },
    CompactionTrigger,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponsesShortMessage<Media> {
    pub role: Role,
    pub content: MessageContent<Media>,
}

/// Who may invoke a declared Responses tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllowedCaller {
    Direct,
    Programmatic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponsesTool<Parameters, Format, WebSearch> {
    Function {
        #[serde(flatten)]
        function: FunctionTool<Parameters>,
        #[serde(skip_serializing_if = "Option::is_none")]
        strict: Option<bool>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_callers: Vec<AllowedCaller>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_schema: Option<Value>,
    },
    Custom {
        #[serde(flatten)]
        custom: CustomTool<Format>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_callers: Vec<AllowedCaller>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_schema: Option<Value>,
    },
    ProgrammaticToolCalling,
    WebSearch {
        #[serde(flatten)]
        options: WebSearch,
    },
    WebSearchPreview,
}
