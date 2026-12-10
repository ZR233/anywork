use std::time::{SystemTime, UNIX_EPOCH};

use crate::ContentOwner;
use crate::chat::{ChatError, ChatKey};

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
