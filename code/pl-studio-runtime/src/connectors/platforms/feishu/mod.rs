//! Feishu China platform adapter.

pub(crate) mod inbound;
pub(crate) mod protocol;
pub(crate) mod reply_stream;
pub(crate) mod turn;

pub(crate) mod connection;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct FeishuBotConfig {
    pub app_id: String,
    pub trusted_open_ids: BTreeSet<String>,
    pub trusted_chat_ids: BTreeSet<String>,
}
