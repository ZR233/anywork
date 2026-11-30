//! Optionally trusted Feishu IM events, decoded at the platform boundary.

use super::protocol::im::{content_hash, extract_post_text, extract_text};
use crate::connectors::types::{ChatKind, InboundAttachment, InboundDecision};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(crate) struct InboundPolicy<'a> {
    pub(crate) trusted_users: &'a BTreeSet<String>,
    pub(crate) trusted_chats: &'a BTreeSet<String>,
    pub(crate) bot_open_id: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct ReceiveEnvelope {
    #[serde(default)]
    header: Option<EventHeader>,
    #[serde(default)]
    event: Option<MessageReceiveEvent>,
    #[serde(rename = "type", default)]
    event_alias: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EventHeader {
    #[serde(default)]
    event_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MessageReceiveEvent {
    #[serde(default)]
    sender: Option<EventSender>,
    #[serde(default)]
    message: Option<EventMessage>,
}

#[derive(Debug, Deserialize)]
struct EventSender {
    #[serde(default)]
    sender_id: Option<UserIdSet>,
    #[serde(default)]
    sender_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserIdSet {
    #[serde(default)]
    open_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EventMessage {
    #[serde(default)]
    message_id: Option<String>,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    chat_type: Option<String>,
    #[serde(default)]
    message_type: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    mentions: Option<Vec<EventMention>>,
}

#[derive(Debug, Deserialize)]
struct EventMention {
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    id: Option<UserIdSet>,
}

pub fn classify_event(payload: &Value, policy: InboundPolicy<'_>) -> InboundDecision {
    let Ok(envelope) = serde_json::from_value::<ReceiveEnvelope>(payload.clone()) else {
        return InboundDecision::Ignore;
    };
    let event_type = envelope
        .header
        .as_ref()
        .and_then(|header| header.event_type.as_deref())
        .or(envelope.event_alias.as_deref())
        .unwrap_or_default();
    if event_type != "im.message.receive_v1" {
        return InboundDecision::Ignore;
    }
    let Some(event) = envelope.event else {
        return InboundDecision::Ignore;
    };
    let Some(sender) = event.sender else {
        return InboundDecision::Ignore;
    };
    if sender.sender_type.as_deref() != Some("user") {
        return InboundDecision::Ignore;
    }
    let Some(open_id) = sender
        .sender_id
        .and_then(|ids| ids.open_id)
        .filter(|value| !value.is_empty())
    else {
        return InboundDecision::Ignore;
    };
    let Some(message) = event.message else {
        return InboundDecision::Ignore;
    };
    let Some(chat_id) = message.chat_id.filter(|value| !value.is_empty()) else {
        return InboundDecision::Ignore;
    };
    let Some(message_id) = message.message_id.filter(|value| !value.is_empty()) else {
        return InboundDecision::Ignore;
    };
    let chat_kind = match message.chat_type.as_deref() {
        Some("group") => ChatKind::Group,
        Some("p2p") | None => ChatKind::Direct,
        Some(_) => return InboundDecision::Ignore,
    };
    let content = message.content.as_deref().unwrap_or("");
    let text = match message.message_type.as_deref().unwrap_or("text") {
        "text" => extract_text(content).unwrap_or_default(),
        "post" => extract_post_text(content),
        _ => String::new(),
    };
    let attachments = message_attachments(message.message_type.as_deref(), content);
    let hash = content_hash(&message_id, &chat_id, content);
    if chat_kind == ChatKind::Group {
        if !policy.trusted_chats.contains(&chat_id) {
            return InboundDecision::Ignore;
        }
        if !mentions_current_bot(
            message.mentions.as_deref().unwrap_or(&[]),
            policy.bot_open_id,
        ) {
            return InboundDecision::Ignore;
        }
        if text.is_empty() && attachments.is_empty() {
            return InboundDecision::Ignore;
        }
        return InboundDecision::Execute {
            message_id,
            chat_id,
            open_id,
            text,
            attachments,
            content_hash: hash,
            chat_kind,
        };
    }
    if !policy.trusted_users.contains(&open_id) {
        return InboundDecision::Pairing {
            open_id,
            chat_id,
            display_name: None,
            chat_kind,
        };
    }
    if text.is_empty() && attachments.is_empty() {
        return InboundDecision::Ignore;
    }
    InboundDecision::Execute {
        message_id,
        chat_id,
        open_id,
        text,
        attachments,
        content_hash: hash,
        chat_kind,
    }
}

fn message_attachments(kind: Option<&str>, content: &str) -> Vec<InboundAttachment> {
    #[derive(Deserialize)]
    struct ImageContent {
        image_key: String,
    }
    #[derive(Deserialize)]
    struct FileContent {
        file_key: String,
        file_name: String,
    }
    let attachment = match kind {
        Some("image") => serde_json::from_str::<ImageContent>(content)
            .ok()
            .map(|image| InboundAttachment::Image {
                key: image.image_key,
            }),
        Some("file") => serde_json::from_str::<FileContent>(content)
            .ok()
            .map(|file| InboundAttachment::File {
                key: file.file_key,
                filename: file.file_name,
            }),
        _ => None,
    };
    attachment
        .filter(|item| !item.key().is_empty() && item.frozen_bytes() <= 4096)
        .into_iter()
        .collect()
}

fn mentions_current_bot(mentions: &[EventMention], bot_open_id: Option<&str>) -> bool {
    let Some(bot_open_id) = bot_open_id.filter(|value| !value.is_empty()) else {
        return false;
    };
    mentions.iter().any(|mention| {
        if is_all_mention(mention) {
            return false;
        }
        mention_open_id(mention).as_deref() == Some(bot_open_id)
    })
}

fn is_all_mention(mention: &EventMention) -> bool {
    let key = mention.key.as_deref().unwrap_or_default();
    key.eq_ignore_ascii_case("@_all")
}

fn mention_open_id(mention: &EventMention) -> Option<String> {
    mention
        .id
        .as_ref()
        .and_then(|ids| ids.open_id.clone())
        .filter(|value| !value.is_empty())
}
