use crate::thread::current::{CurrentError, ForkCachePolicy, ThreadCurrent};

/// Logical agent state for saving and paused restoration.
///
/// Runtime resources such as model sessions and tool implementations are supplied by the host.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct AgentState(ThreadCurrent);

impl AgentState {
    pub fn id(&self) -> &str {
        &self.0.thread_id
    }

    /// Decodes the current schema and validates the saved agent identity.
    pub fn from_json(bytes: &[u8], id: &str) -> Result<Self, CurrentError> {
        ThreadCurrent::from_json(bytes, id).map(Self)
    }

    /// Branch a complete conversation for a new agent. The host must authorize history and
    /// resource access before restoring the branch. No parent tasks or permissions are resumed.
    pub fn fork_conversation(
        &self,
        id: String,
        cache: ForkCachePolicy,
    ) -> Result<Self, CurrentError> {
        self.0.fork_conversation(id, cache).map(Self)
    }

    pub fn into_current(self) -> ThreadCurrent {
        self.0
    }
}

impl From<ThreadCurrent> for AgentState {
    fn from(current: ThreadCurrent) -> Self {
        Self(current)
    }
}
