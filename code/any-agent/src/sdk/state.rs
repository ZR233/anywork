use crate::thread::current::{CurrentError, ThreadCurrent};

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

    pub fn into_current(self) -> ThreadCurrent {
        self.0
    }
}

impl From<ThreadCurrent> for AgentState {
    fn from(current: ThreadCurrent) -> Self {
        Self(current)
    }
}
