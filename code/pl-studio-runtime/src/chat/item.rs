//! Immutable timeline completion records with opaque payload bytes.

use std::sync::Arc;

use crate::chat::{ChatContents, ChatDraft, ChatError, ChatKey};

/// 冷读初始化使用的唯一完成序号水位，不含展示分组。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatPublicationSeed {
    pub head_seq: u64,
}

impl ChatPublicationSeed {
    pub fn validate(&self) -> Result<(), ChatError> {
        if self.head_seq > i64::MAX as u64 {
            return Err(ChatError::SeqExhausted);
        }
        Ok(())
    }

    /// 检查成功后才推进种子；失败不会消耗序号。
    pub fn advance(&mut self) -> Result<u64, ChatError> {
        let seq = self
            .head_seq
            .checked_add(1)
            .filter(|seq| *seq <= i64::MAX as u64)
            .ok_or(ChatError::SeqExhausted)?;
        self.head_seq = seq;
        Ok(seq)
    }
}

/// Query membership only. A missing parent selects the whole class, not just NULL parents.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChatQuery {
    pub query_class: Option<String>,
    pub parent_id: Option<ChatKey>,
}

impl ChatQuery {
    pub fn new(query_class: impl Into<String>, parent_id: Option<ChatKey>) -> Self {
        Self {
            query_class: Some(query_class.into()),
            parent_id,
        }
    }

    pub fn matches(&self, header: &ChatItemHeader) -> bool {
        self.query_class
            .as_ref()
            .is_none_or(|class| *class == header.query_class)
            && self
                .parent_id
                .as_ref()
                .is_none_or(|parent| Some(parent) == header.parent_id.as_ref())
    }
}

/// Lightweight indexed columns plus length(payload); obtaining this must not fetch the payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatItemHeader {
    pub append_seq: u64,
    pub item_id: String,
    pub query_class: String,
    pub parent_id: Option<ChatKey>,
    pub byte_length: u64,
    /// Opaque, producer-owned provenance for a single completion.
    /// Empty is valid for generic consumers without a product envelope.
    pub metadata: Arc<[u8]>,
}

/// The same frozen allocation is retained by pending and handed to the original writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatItem {
    pub header: ChatItemHeader,
    pub payload: Arc<[u8]>,
    pub contents: Arc<ChatContents>,
}

impl ChatItem {
    /// Freeze bytes with the sequence allocated by the owner (or restored by a history adapter).
    /// Storage adapters supply the original sequence.
    pub fn complete(draft: ChatDraft, append_seq: u64) -> Self {
        Self {
            header: ChatItemHeader {
                append_seq,
                item_id: draft.item_id,
                query_class: draft.query_class,
                parent_id: draft.parent_id,
                byte_length: draft.payload.len() as u64,
                metadata: draft.metadata,
            },
            payload: draft.payload,
            contents: draft.contents,
        }
    }
}
