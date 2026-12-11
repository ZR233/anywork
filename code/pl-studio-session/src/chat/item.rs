//! Immutable timeline completion records with opaque payload bytes.

use std::{collections::BTreeMap, sync::Arc};

use crate::chat::{ChatContent, ChatContentKey, ChatError};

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

    pub fn from_encoded(encoded: String) -> Result<Self, ChatError> {
        let valid = encoded.split_once(':').is_some_and(|(prefix, rest)| {
            prefix.parse::<usize>().ok().is_some_and(|length| {
                length > 0
                    && length < rest.len()
                    && rest.is_char_boundary(length)
                    && length.to_string() == prefix
            })
        });
        if !valid {
            return Err(ChatError::InvalidArgument("invalid typed identity".into()));
        }
        Ok(Self(encoded))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Producer-supplied, immutable content ownership. Normal pages never clone this manifest.
pub type ChatContents = BTreeMap<ChatContentKey, Arc<ChatContent>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatDraft {
    pub item_id: String,
    pub query_class: String,
    pub parent_id: Option<ChatKey>,
    pub metadata: Arc<[u8]>,
    pub payload: Arc<[u8]>,
    pub contents: Arc<ChatContents>,
}

impl ChatDraft {
    pub fn new(
        item_id: impl Into<String>,
        query_class: impl Into<String>,
        payload: Arc<[u8]>,
    ) -> Self {
        Self {
            item_id: item_id.into(),
            query_class: query_class.into(),
            parent_id: None,
            metadata: Arc::from([]),
            payload,
            contents: Arc::new(BTreeMap::new()),
        }
    }
}
