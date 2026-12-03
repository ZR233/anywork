//! Agent identity shared by every statistics input, snapshot and query.

use pl_protocol::{AgentId, SessionId, ThreadId};
use serde::{Deserialize, Serialize};

/// Stable identity of one session member, resolved by the directory owner.
///
/// [`SessionId`], [`AgentId`] and [`ThreadId`] are different identity types: equal bytes never
/// mean the same identity, so no ownership may be inferred from `session_id == root_thread_id`
/// or `agent_id == thread_id`. The key is resolved before the member's execution is assembled
/// and bound to its sink; it does not change on reconnect, model change or cold recovery, and a
/// child agent always uses its own key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentKey {
    pub session_id: SessionId,
    pub agent_id: AgentId,
}

/// One materialized execution of an agent: the unit a statistics sink binds to.
///
/// `instance_id` is unique for every materialized execution and is never a small reusable
/// sequence number on its own. Live observations, ACP cost streams and late reports are
/// separated by it, so two executions of the same agent never share live state and a report
/// from a finished instance is rejected instead of polluting the next one. `thread_id` is an
/// internal correlation for run export and storage deletion only; it never identifies the agent.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentExecutionKey {
    pub agent: AgentKey,
    pub thread_id: ThreadId,
    pub instance_id: String,
}
