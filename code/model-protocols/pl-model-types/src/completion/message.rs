use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

/// 一条模型消息是否应投影到产品 GUI。
///
/// `Hidden` 只影响产品展示；消息仍属于 canonical AgentSession，必须照常持久化并发送给 provider。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessagePresentation {
    #[default]
    Visible,
    Hidden,
}

impl MessagePresentation {
    pub const fn is_visible(&self) -> bool {
        matches!(self, Self::Visible)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub role: MessageRole,
    pub content: MessageContent,
    #[serde(default, skip_serializing_if = "MessagePresentation::is_visible")]
    pub presentation: MessagePresentation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// assistant 消息携带的工具调用集合；provider wire 映射忽略该字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallRecord>>,
    /// 工具结果的调用身份与作者数据，供协议投影。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_result: Option<ToolResultRecord>,
    #[serde(default)]
    pub metadata: HashMap<String, String>,
}

impl Message {
    /// Request-only error for a historical call without a result. Never a tool execution.
    pub fn missing_tool_result(call: &ToolCallRecord) -> Self {
        Self {
            role: MessageRole::Tool,
            content: MessageContent::text("No result provided"),
            presentation: MessagePresentation::Hidden,
            reasoning_content: None,
            tool_calls: None,
            tool_result: Some(ToolResultRecord {
                item_id: call.item_id.clone(),
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                kind: call.kind,
                data: None,
            }),
            metadata: HashMap::from([("toolResultError".into(), "true".into())]),
        }
    }

    pub fn is_tool_result_error(&self) -> bool {
        self.role == MessageRole::Tool
            && self
                .metadata
                .get("toolResultError")
                .is_some_and(|value| value == "true")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageContent {
    pub parts: Vec<ContentPart>,
}

impl MessageContent {
    pub fn new(parts: Vec<ContentPart>) -> Self {
        Self { parts }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self {
            parts: vec![ContentPart::Text { text: text.into() }],
        }
    }

    pub fn text_value(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text { text } => Some(text.as_str()),
                ContentPart::Attachment { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ContentPart {
    Text {
        text: String,
    },
    Attachment {
        attachment_id: String,
        modality: AttachmentModality,
        media_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filename: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AttachmentModality {
    Image,
    Video,
    File,
}

impl AttachmentModality {
    /// Local audio is retained as a file. Its MIME type selects the input codec
    /// both on first send and when replaying the stored attachment.
    pub fn model_modality(self, media_type: &str) -> crate::model::ModelModality {
        use crate::model::ModelModality;
        match self {
            Self::Image => ModelModality::Image,
            Self::Video => ModelModality::Video,
            Self::File if media_type.starts_with("audio/") => ModelModality::Audio,
            Self::File => ModelModality::File,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAttachment {
    pub id: String,
    pub modality: AttachmentModality,
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub byte_size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolCallKind {
    Function,
    Custom,
}

/// 编程式调用中嵌套工具调用的来源。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCallCaller {
    Program { caller_id: String },
}

impl ToolCallKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Custom => "custom",
        }
    }
}

/// assistant 消息中的 typed 工具调用记录。
///
/// `item_id` 是 provider 返回的工具调用 item id，`call_id` 是跨协议回放的
/// canonical 调用 id，两者必填。`kind` 为 `function` 时 `arguments` 是解析后的
/// JSON；无法解析的原始参数与 `custom` 工具的输入文本存为字符串字面量，
/// 回放时按原始文本发送。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallRecord {
    pub item_id: String,
    pub call_id: String,
    pub name: String,
    pub kind: ToolCallKind,
    pub arguments: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<ToolCallCaller>,
}

/// tool 结果消息中的 typed 工具调用配对记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultRecord {
    pub item_id: String,
    pub call_id: String,
    pub name: String,
    pub kind: ToolCallKind,
    /// Author-provided program value. A missing field preserves absence in historical messages.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_tool_data"
    )]
    pub data: Option<serde_json::Value>,
}

fn deserialize_tool_data<'de, D>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde_json::Value::deserialize(deserializer).map(Some)
}
