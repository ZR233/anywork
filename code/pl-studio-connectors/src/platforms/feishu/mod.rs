//! Feishu China platform adapter.

pub mod inbound;
pub mod protocol;
pub mod reply_stream;

pub mod connection;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FeishuBotConfig {
    pub app_id: String,
    pub trusted_open_ids: BTreeSet<String>,
    pub trusted_chat_ids: BTreeSet<String>,
}
