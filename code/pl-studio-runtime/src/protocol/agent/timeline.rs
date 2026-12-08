//! 智能体 durable Timeline 的分层分页查询与正文切片协议。

use serde::{Deserialize, Serialize};

use crate::{AgentId, ThreadTextChannel, history::HistoryTimelineRole};

/// `read_agent_session` 返回 Item 的排列方向。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AgentSessionReadOrder {
    Ascending,
    #[default]
    Descending,
}

/// 折叠工作过程的区间坐标（可直接传回 `afterSeq` / `beforeSeq` + `includeWork: true` 展开）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionWorkRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_seq: Option<u64>,
    pub count: u64,
}

/// 事件正文预览摘要；超长或外置分块时可用 `eventId` + `key` 分段读取。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionBodyPreview {
    pub key: String,
    pub total_bytes: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
}

/// 单条会话历史事件的精简投影（去除了双层转义的 `payloadJson` 与冗余 null）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionEntry {
    pub seq: u64,
    pub event_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub role: HistoryTimelineRole,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<ThreadTextChannel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<AgentSessionBodyPreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_after: Option<AgentSessionWorkRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub malformed: Option<String>,
}

/// `read_agent_session` 的稳定 keyset 分页结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionPage {
    pub agent_id: AgentId,
    pub path: Vec<AgentId>,
    pub history_through_seq: u64,
    pub order: AgentSessionReadOrder,
    pub include_work: bool,
    pub include_hidden: bool,
    pub items: Vec<AgentSessionEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_before_oldest: Option<AgentSessionWorkRange>,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `read_agent_session` 指定 `eventId` 时的单条正文字节切片结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSessionBodySlice {
    pub agent_id: AgentId,
    pub event_id: String,
    pub body_key: String,
    pub offset: u64,
    pub byte_length: u64,
    pub total_bytes: u64,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_bodies: Vec<String>,
    pub content: String,
}
