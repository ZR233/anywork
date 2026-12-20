//! Immutable timeline completion records with opaque payload bytes.

#[cfg(test)]
use std::{collections::BTreeMap, sync::Arc};

use crate::chat::ChatError;
#[cfg(test)]
use crate::chat::{ChatContent, ChatContentKey};

/// Unambiguous typed identity, also usable as a persisted parent/owner key.
/// The producer defines the domain and may reference a parent outside the completion collection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChatKey(String);

impl ChatKey {
    pub fn new(domain: &str, id: &str) -> Result<Self, ChatError> {
        if domain.is_empty() || id.is_empty() {
            return Err(ChatError::InvalidArgument(
                "empty identity domain or id".into(),
            ));
        }
        Ok(Self(format!("{}:{domain}{id}", domain.len())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Producer-supplied, immutable content ownership. Used only by unit test fixtures.
#[cfg(test)]
pub type ChatContents = BTreeMap<ChatContentKey, Arc<ChatContent>>;

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatDraft {
    pub item_id: String,
    pub query_class: String,
    pub parent_id: Option<ChatKey>,
    pub metadata: Arc<[u8]>,
    pub payload: Arc<[u8]>,
    pub contents: Arc<ChatContents>,
}
