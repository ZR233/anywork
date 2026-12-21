//! Agent 身份列的唯一所有者：目录映射回填与"同一 thread 不换 Agent"校验。
//!
//! 身份由目录 owner 解析后绑定到写入路径；本模块不读取目录、不按字节相等猜测归属。
//! 无法确定归属的旧行保持 `NULL`，直到调用方凭明确的目录绑定回填。

use super::*;

pub use crate::ledger::identity::{
    CallAgentKey, CallIdentity, ThreadAgentMapping, ensure_thread_owner,
};

/// 回填一批明确绑定的身份；同一事务内全部成功或全部不变。
///
/// 调用方先校验映射内部一致（同一 thread 只能出现一次），再逐条拒绝已归属给其他 Agent
/// 的 thread，最后只更新仍为 `NULL` 的行。重复执行不改变任何已回填的行。
pub(super) struct Backfill {
    pub(super) updated: usize,
    pub(super) revision: u64,
    pub(super) agents: BTreeSet<CallAgentKey>,
    pub(super) sessions: BTreeSet<String>,
}

pub(super) async fn backfill(
    db: &DatabaseConnection,
    mappings: &[ThreadAgentMapping],
) -> Result<Backfill> {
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
    let mut cost_batch = cost_material::CostBatch::default();
    for mapping in mappings {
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
            changed_agents.insert(mapping.agent.clone());
        }
        for (owner, terminal) in
            agent_read::read_native_thread_costs(&tx, &mapping.thread_id, true).await?
        {
            cost_batch
                .apply_uncovered(&tx, &owner, &terminal, true)
                .await?;
            cost_batch
                .apply_uncovered(&tx, &mapping.agent, &terminal, false)
                .await?;
        }
        let mut saw_native_ledger = false;
        for row in tx
            .query_all_raw(statement(
                "SELECT recorded_at,kind,inference_id,run_id,instance_id,billing_json,observation_json
                 FROM api_call_ledger
                 WHERE thread_id=? AND kind='native' AND session_id IS NULL AND agent_id IS NULL",
                vec![mapping.thread_id.clone().into()],
            ))
            .await?
        {
            saw_native_ledger = true;
            let (terminal, is_terminal) = agent_read::native_row_with_terminal(&row)?;
            let contribution = crate::UsageContribution::from_terminal(&terminal, is_terminal);
            cost_batch
                .agents
                .apply(
                    &tx,
                    &mapping.agent,
                    usage::UsageChange {
                        before: None,
                        after: Some(contribution),
                    },
                )
                .await?;
            changed_agents.insert(mapping.agent.clone());
        }
        if !saw_native_ledger
            && let Some(row) = tx
                .query_one_raw(statement(
                    "SELECT summary_json FROM call_usage_totals
                     WHERE thread_id=? AND session_id IS NULL AND agent_id IS NULL",
                    vec![mapping.thread_id.clone().into()],
                ))
                .await?
        {
            let summary = serde_json::from_str(&row.try_get::<String>("", "summary_json")?)?;
            cost_batch
                .agents
                .apply(
                    &tx,
                    &mapping.agent,
                    usage::UsageChange {
                        before: None,
                        after: Some(crate::UsageContribution::from_legacy_summary(&summary)),
                    },
                )
                .await?;
            changed_agents.insert(mapping.agent.clone());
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
    }
    let mut sessions = changed_roots.clone();
    sessions.extend(changed_agents.iter().map(|agent| agent.session_id.clone()));
    for session in &sessions {
        cost_batch.touch_session(&tx, session).await?;
    }
    let revision = if sessions.is_empty() {
        summary::projection_revision(&tx).await?
    } else {
        summary::advance_projection_revision(&tx).await?
    };
    cost_batch.write(&tx, revision).await?;
    tx.commit().await?;
    Ok(Backfill {
        updated,
        revision: u64::try_from(revision)?,
        agents: changed_agents,
        sessions,
    })
}
