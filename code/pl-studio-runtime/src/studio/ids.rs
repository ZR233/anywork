pub use pl_studio_protocol::{GenerationSequence, new_id};

pub(in crate::studio) fn new_root_identity() -> anyhow::Result<crate::AgentThreadIdentity> {
    Ok(crate::AgentThreadIdentity {
        session_id: crate::SessionId::new(new_id("session"))?,
        agent_id: crate::AgentId::new(new_id("agent"))?,
        parent_agent_id: None,
        thread_id: crate::ThreadId::new(new_id("thread"))?,
    })
}

pub use pl_studio_session::unix_seconds;
