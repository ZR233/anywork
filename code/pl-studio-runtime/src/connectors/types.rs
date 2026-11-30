//! Normalized event admission and attachment facts.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub enum InboundDecision {
    Ignore,
    Pairing {
        open_id: String,
        chat_id: String,
        display_name: Option<String>,
        chat_kind: ChatKind,
    },
    Execute {
        message_id: String,
        chat_id: String,
        open_id: String,
        text: String,
        attachments: Vec<InboundAttachment>,
        content_hash: String,
        chat_kind: ChatKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
pub enum InboundAttachment {
    Image { key: String },
    File { key: String, filename: String },
}

impl InboundAttachment {
    pub fn key(&self) -> &str {
        match self {
            Self::Image { key } | Self::File { key, .. } => key,
        }
    }
    pub fn frozen_bytes(&self) -> usize {
        match self {
            Self::Image { key } => key.len() + 64,
            Self::File { key, filename } => key.len() + filename.len() + 96,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Direct,
    Group,
}
