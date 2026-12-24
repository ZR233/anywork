//! Ledger identity is supplied by the directory; it is never inferred by comparing ID labels.
use super::statement;
use anyhow::{Result, ensure};
use sea_orm::{ConnectionTrait, Value};

/// 统计归属键；`session_id` 与 `agent_id` 在四张身份表上同时有值或同时为 `NULL`。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CallAgentKey {
    pub session_id: String,
    pub agent_id: String,
}

impl CallAgentKey {
    /// Internal projection key for native ledger rows whose identity is still NULL.
    pub fn unbound(root: &str) -> Self {
        Self {
            session_id: root.to_owned(),
            agent_id: String::new(),
        }
    }

    /// 空身份不是"未知"的合法表达：未知用 `None` 表示。
    pub fn new(session_id: impl Into<String>, agent_id: impl Into<String>) -> Result<Self> {
        let key = Self {
            session_id: session_id.into(),
            agent_id: agent_id.into(),
        };
        key.validate()?;
        Ok(key)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.session_id.is_empty() && !self.agent_id.is_empty(),
            "agent statistics identity must not be empty"
        );
        Ok(())
    }
}

/// 一次执行实例的完整身份：归属键加每次物化唯一的 `instance_id`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallIdentity {
    pub agent: CallAgentKey,
    pub instance_id: String,
}

impl CallIdentity {
    pub fn new(agent: CallAgentKey, instance_id: impl Into<String>) -> Result<Self> {
        agent.validate()?;
        let instance_id = instance_id.into();
        ensure!(
            !instance_id.is_empty(),
            "agent execution instance identity must not be empty"
        );
        Ok(Self { agent, instance_id })
    }
}

/// 目录 owner 给出的一条明确绑定：该 thread 的全部统计归此 Agent。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadAgentMapping {
    pub thread_id: String,
    pub agent: CallAgentKey,
}

impl ThreadAgentMapping {
    pub fn new(thread_id: impl Into<String>, agent: CallAgentKey) -> Result<Self> {
        let thread_id = thread_id.into();
        ensure!(!thread_id.is_empty(), "thread identity must not be empty");
        Ok(Self { thread_id, agent })
    }
}

/// 四张身份表都只以 thread 为内部关联；任一非空归属即代表该 thread 的 Agent。
///
/// 写入路径只在 `NULL → 有值` 时填身份，回填也只填 `NULL`，因此每张表上任取一行非空归属
/// 即可代表该 thread；发现不同的归属就是冲突，绝不悄悄覆盖。
pub async fn ensure_thread_owner(
    db: &impl ConnectionTrait,
    thread_id: &str,
    agent: &CallAgentKey,
) -> Result<()> {
    let rows = db
        .query_all_raw(statement(
            "SELECT session_id,agent_id FROM (
                SELECT session_id,agent_id FROM api_call_ledger
                 WHERE thread_id=? AND session_id IS NOT NULL AND agent_id IS NOT NULL LIMIT 1)
             UNION ALL SELECT session_id,agent_id FROM (
                SELECT session_id,agent_id FROM legacy_call_usage_summary
                 WHERE thread_id=? AND session_id IS NOT NULL AND agent_id IS NOT NULL LIMIT 1)
             UNION ALL SELECT session_id,agent_id FROM (
                SELECT session_id,agent_id FROM legacy_usage_carry
                 WHERE thread_id=? AND session_id IS NOT NULL AND agent_id IS NOT NULL LIMIT 1)
             UNION ALL SELECT session_id,agent_id FROM (
                SELECT session_id,agent_id FROM legacy_performance_evidence
                 WHERE thread_id=? AND session_id IS NOT NULL AND agent_id IS NOT NULL LIMIT 1)",
            vec![
                thread_id.into(),
                thread_id.into(),
                thread_id.into(),
                thread_id.into(),
            ],
        ))
        .await?;
    for row in rows {
        let owner = CallAgentKey {
            session_id: row.try_get("", "session_id")?,
            agent_id: row.try_get("", "agent_id")?,
        };
        ensure!(
            owner == *agent,
            "thread {thread_id} is already attributed to agent {}/{}; refusing to reassign it to {}/{}",
            owner.session_id,
            owner.agent_id,
            agent.session_id,
            agent.agent_id
        );
    }
    Ok(())
}

pub fn agent_values(agent: &CallAgentKey) -> Vec<Value> {
    vec![
        agent.session_id.clone().into(),
        agent.agent_id.clone().into(),
    ]
}
