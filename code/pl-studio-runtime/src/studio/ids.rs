use std::time::{SystemTime, UNIX_EPOCH};

pub use pl_studio_protocol::new_id;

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
