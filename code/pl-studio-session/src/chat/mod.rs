//! Content identity, typed errors and immutable body ownership used by History projection.
mod detail;
mod error;
mod item;

pub use detail::{
    ChatContent, ChatContentKey, ContentBytes, ContentData, ContentDescriptor, IndexedText,
};
pub use error::ChatError;
pub use item::{ChatContents, ChatDraft, ChatKey};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimelineEpoch(String);
impl TimelineEpoch {
    pub fn new(epoch: impl Into<String>) -> Result<Self, ChatError> {
        let epoch = epoch.into();
        if epoch.is_empty() {
            return Err(ChatError::InvalidArgument("empty timeline epoch".into()));
        }
        Ok(Self(epoch))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Internal catch-up position, not a product cursor.
use pl_studio_protocol::ContentOwner;

/// One encoding for product content ownership at the Core/storage boundary.
pub fn content_owner_key(owner: &ContentOwner) -> Result<ChatKey, ChatError> {
    match owner {
        ContentOwner::Item { item_id } => ChatKey::new("item", item_id),
        ContentOwner::DisplayObservation {
            block_id,
            member_key,
        } => {
            if block_id.is_empty() || member_key.is_empty() {
                return Err(ChatError::InvalidArgument(
                    "display observation requires block and member identity".into(),
                ));
            }
            let value = serde_json::to_string(&(block_id, member_key))
                .map_err(|error| ChatError::InvalidArgument(error.to_string()))?;
            ChatKey::new("display-observation", &value)
        }
        ContentOwner::Current {
            domain,
            id,
            revision,
        } => {
            if domain.is_empty() || id.is_empty() {
                return Err(ChatError::InvalidArgument(
                    "current content owner requires a domain and identity".into(),
                ));
            }
            let value = serde_json::to_string(&(domain, id, revision))
                .map_err(|error| ChatError::InvalidArgument(error.to_string()))?;
            ChatKey::new("current", &value)
        }
    }
}
