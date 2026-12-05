//! Agent 身份列的唯一所有者：目录映射回填与"同一 thread 不换 Agent"校验。
//!
//! 身份由目录 owner 解析后绑定到写入路径；本模块不读取目录、不按字节相等猜测归属。
//! 无法确定归属的旧行保持 `NULL`，直到调用方凭明确的目录绑定回填。

use super::*;

/// 统计归属键；`session_id` 与 `agent_id` 在四张身份表上同时有值或同时为 `NULL`。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CallAgentKey {
    pub(crate) session_id: String,
    pub(crate) agent_id: String,
}

impl CallAgentKey {
    /// Internal projection key for native ledger rows whose identity is still NULL.
    pub(super) fn unbound(root: &str) -> Self {
        Self {
            session_id: root.to_owned(),
            agent_id: String::new(),
        }
    }

    /// 空身份不是"未知"的合法表达：未知用 `None` 表示。
    pub(crate) fn new(session_id: impl Into<String>, agent_id: impl Into<String>) -> Result<Self> {
        let key = Self {
            session_id: session_id.into(),
            agent_id: agent_id.into(),
        };
        key.validate()?;
        Ok(key)
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            !self.session_id.is_empty() && !self.agent_id.is_empty(),
            "agent statistics identity must not be empty"
        );
        Ok(())
    }
}

/// 一次执行实例的完整身份：归属键加每次物化唯一的 `instance_id`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallIdentity {
    pub(crate) agent: CallAgentKey,
    pub(crate) instance_id: String,
}

impl CallIdentity {
    pub(crate) fn new(agent: CallAgentKey, instance_id: impl Into<String>) -> Result<Self> {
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
pub(crate) struct ThreadAgentMapping {
    pub(crate) thread_id: String,
    pub(crate) agent: CallAgentKey,
}

impl ThreadAgentMapping {
    pub(crate) fn new(thread_id: impl Into<String>, agent: CallAgentKey) -> Result<Self> {
        let thread_id = thread_id.into();
        ensure!(!thread_id.is_empty(), "thread identity must not be empty");
        Ok(Self { thread_id, agent })
    }
}

/// 四张身份表都只以 thread 为内部关联；任一非空归属即代表该 thread 的 Agent。
///
/// 写入路径只在 `NULL → 有值` 时填身份，回填也只填 `NULL`，因此每张表上任取一行非空归属
/// 即可代表该 thread；发现不同的归属就是冲突，绝不悄悄覆盖。
pub(super) async fn ensure_thread_owner(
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
                SELECT session_id,agent_id FROM call_usage_totals
                 WHERE thread_id=? AND session_id IS NOT NULL AND agent_id IS NOT NULL LIMIT 1)
             UNION ALL SELECT session_id,agent_id FROM (
                SELECT session_id,agent_id FROM performance_samples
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

/// 回填一批明确绑定的身份；同一事务内全部成功或全部不变。
///
/// 调用方先校验映射内部一致（同一 thread 只能出现一次），再逐条拒绝已归属给其他 Agent
/// 的 thread，最后只更新仍为 `NULL` 的行。重复执行不改变任何已回填的行。
pub(super) async fn backfill(
    db: &DatabaseConnection,
    mappings: &[ThreadAgentMapping],
) -> Result<(usize, BTreeSet<String>)> {
    let mut unique = BTreeMap::new();
    for mapping in mappings {
        ensure!(
            unique
                .insert(mapping.thread_id.as_str(), &mapping.agent)
                .is_none_or(|previous| previous == &mapping.agent),
            "thread {} is mapped to more than one agent",
            mapping.thread_id
        );
    }
    let tx = db
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    let mut updated = 0usize;
    let mut changed_agents = BTreeSet::new();
    let mut changed_roots = BTreeSet::new();
    for mapping in mappings {
        let before = updated;
        ensure_thread_owner(&tx, &mapping.thread_id, &mapping.agent).await?;
        for row in tx
            .query_all_raw(statement(
                "SELECT DISTINCT root_thread_id FROM api_call_ledger
             WHERE thread_id=? AND session_id IS NULL AND agent_id IS NULL",
                vec![mapping.thread_id.clone().into()],
            ))
            .await?
        {
            changed_roots.insert(row.try_get::<String>("", "root_thread_id")?);
        }
        for table in [
            "api_call_ledger",
            "legacy_call_usage_summary",
            "call_usage_totals",
            "performance_samples",
        ] {
            updated += usize::try_from(
                tx.execute_raw(statement(
                    &format!(
                        "UPDATE {table} SET session_id=?,agent_id=?
                         WHERE thread_id=? AND session_id IS NULL AND agent_id IS NULL"
                    ),
                    vec![
                        mapping.agent.session_id.clone().into(),
                        mapping.agent.agent_id.clone().into(),
                        mapping.thread_id.clone().into(),
                    ],
                ))
                .await?
                .rows_affected(),
            )
            .unwrap_or(usize::MAX);
        }
        if before != updated {
            changed_agents.insert(&mapping.agent);
        }
    }
    for agent in &changed_agents {
        summary::refresh_agent_costs(&tx, agent).await?;
    }
    for root in &changed_roots {
        summary::refresh_unbound_costs(&tx, root).await?;
    }
    tx.commit().await?;
    changed_roots.extend(
        changed_agents
            .into_iter()
            .map(|agent| agent.session_id.clone()),
    );
    Ok((updated, changed_roots))
}
