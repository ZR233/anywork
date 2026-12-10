use std::time::{SystemTime, UNIX_EPOCH};

use crate::ContentOwner;
use crate::chat::{ChatError, ChatKey};

/// Canonical wire codec for an execution generation and its positive local sequence.
/// Domain owners add their own namespace, target, and authorization checks around this value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GenerationSequence {
    generation: String,
    sequence: std::num::NonZeroU64,
}

impl GenerationSequence {
    pub(crate) fn new(generation: &str, sequence: std::num::NonZeroU64) -> Option<Self> {
        (!generation.is_empty() && !generation.contains(':')).then(|| Self {
            generation: generation.to_owned(),
            sequence,
        })
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        let (generation, sequence) = value.rsplit_once(':')?;
        let sequence = sequence.parse::<u64>().ok()?;
        let sequence = std::num::NonZeroU64::new(sequence)?;
        let parsed = Self::new(generation, sequence)?;
        (parsed.encode() == value).then_some(parsed)
    }

    pub(crate) fn generation(&self) -> &str {
        &self.generation
    }

    pub(crate) fn sequence(&self) -> std::num::NonZeroU64 {
        self.sequence
    }

    pub(crate) fn encode(&self) -> String {
        format!("{}:{}", self.generation, self.sequence)
    }
}

pub fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

pub(in crate::studio) fn new_root_identity() -> anyhow::Result<crate::AgentThreadIdentity> {
    Ok(crate::AgentThreadIdentity {
        session_id: crate::SessionId::new(new_id("session"))?,
        agent_id: crate::AgentId::new(new_id("agent"))?,
        parent_agent_id: None,
        thread_id: crate::ThreadId::new(new_id("thread"))?,
    })
}

pub fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// One encoding for product content ownership at the Core/storage boundary.
pub(crate) fn content_owner_key(owner: &ContentOwner) -> Result<ChatKey, ChatError> {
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

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    #[test]
    fn generation_sequence_round_trips_canonical_pairs() {
        let pair =
            super::GenerationSequence::new("generation-a", NonZeroU64::new(27).unwrap()).unwrap();
        assert_eq!(pair.encode(), "generation-a:27");
        assert_eq!(
            super::GenerationSequence::parse("generation-a:27"),
            Some(pair)
        );
        for malformed in ["generation-a:0", "generation-a:027", ":1", "generation:a:1"] {
            assert!(
                super::GenerationSequence::parse(malformed).is_none(),
                "{malformed}"
            );
        }
    }

    #[test]
    fn new_ids_keep_the_prefix_and_use_simple_uuid_v4() {
        let id = super::new_id("thread");
        let value = id.strip_prefix("thread-").unwrap();
        let uuid = uuid::Uuid::parse_str(value).unwrap();
        assert_eq!(uuid.get_version_num(), 4);
        assert_eq!(uuid.simple().to_string(), value);
        assert_eq!(value.len(), 32);
    }
}
