//! `api_call_ledger` 终态行：Native/ACP 的幂等插入与重放比对、AGY 实测补证的读取与更新，
//! 以及终态双维费用评估的写入。
//!
//! 所有函数只借用调用方的同一事务：终态、费用评估、累计聚合、线程用量与性能样本由调用方
//! 按原顺序在同一事务内提交，这里不开启也不提交事务，不读取调用库之外的数据。

use anyhow::{Context, Result, ensure};
use sea_orm::ConnectionTrait;

use super::identity::{CallAgentKey, CallIdentity};
use super::statement;
use crate::{CostKind, CostValue, Decimal, UsageCosts};

/// 一条 Native 终态账本行的持久字段。
///
/// `inference_id` 是物理传输子尝试的身份；
/// `identity` 为目录 owner 绑定的归属，旧库未归属的行保持 `None`。
#[derive(Debug, Clone, Copy)]
pub struct NativeTerminalEntry<'a> {
    pub inference_id: &'a str,
    pub root_thread_id: &'a str,
    pub thread_id: &'a str,
    pub run_id: Option<&'a str>,
    pub recorded_at: i64,
    pub content_hash: &'a str,
    pub identity: Option<&'a CallIdentity>,
    pub effective_cost_account: Option<&'a str>,
    pub effective_cost_at: i64,
}

/// 一条 ACP prompt 终态账本行的持久字段；`observation_json` 是版本化的归一化 Terminal，
/// 其内容哈希即账本里不变的 Terminal 身份。
#[derive(Debug, Clone, Copy)]
pub struct AcpTerminalEntry<'a> {
    pub record_id: &'a str,
    pub agent: &'a CallAgentKey,
    pub instance_id: &'a str,
    pub root_thread_id: &'a str,
    pub thread_id: &'a str,
    pub run_id: Option<&'a str>,
    /// 原观测 UTC 秒，不是入库时间。
    pub completed_at: i64,
    pub content_hash: &'a str,
    pub historical_effective_hash: Option<&'a str>,
    pub observation_json: &'a str,
    pub effective_cost_account: Option<&'a str>,
    pub effective_cost_at: i64,
}

/// 幂等插入一条 `kind='native'` 终态行。
///
/// 返回 `true` 表示本次新插入。已存在同 `(kind,inference_id)` 时逐字段比对原行：内容哈希、
/// 根线程、线程、run 或归属身份任一不同即失败且不覆盖；完全相同返回 `false`，重放不推进
/// 任何材料。
pub async fn insert_native_terminal(
    db: &impl ConnectionTrait,
    entry: &NativeTerminalEntry<'_>,
) -> Result<bool> {
    let inserted = db
        .execute_raw(statement(
            "INSERT INTO api_call_ledger(
                kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,
                session_id,agent_id,instance_id,effective_cost_account,effective_cost_at)
             VALUES('native',?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(kind,inference_id) DO NOTHING",
            vec![
                entry.inference_id.into(),
                entry.root_thread_id.into(),
                entry.thread_id.into(),
                entry.run_id.into(),
                entry.recorded_at.into(),
                entry.content_hash.into(),
                entry
                    .identity
                    .map(|identity| identity.agent.session_id.as_str())
                    .into(),
                entry
                    .identity
                    .map(|identity| identity.agent.agent_id.as_str())
                    .into(),
                entry
                    .identity
                    .map(|identity| identity.instance_id.as_str())
                    .into(),
                entry.effective_cost_account.into(),
                entry.effective_cost_at.into(),
            ],
        ))
        .await?;
    if inserted.rows_affected() != 0 {
        return Ok(true);
    }
    let existing = db
        .query_one_raw(statement(
            "SELECT content_hash,root_thread_id,thread_id,run_id,session_id,agent_id,instance_id
             FROM api_call_ledger WHERE kind='native' AND inference_id=?",
            vec![entry.inference_id.into()],
        ))
        .await?
        .context("conflicting inference is missing from the ledger")?;
    ensure!(
        existing.try_get::<String>("", "content_hash")? == entry.content_hash
            && existing.try_get::<String>("", "root_thread_id")? == entry.root_thread_id
            && existing.try_get::<String>("", "thread_id")? == entry.thread_id
            && existing.try_get::<Option<String>>("", "run_id")?.as_deref() == entry.run_id
            && existing.try_get::<Option<String>>("", "session_id")?
                == entry
                    .identity
                    .map(|identity| identity.agent.session_id.clone())
            && existing.try_get::<Option<String>>("", "agent_id")?
                == entry
                    .identity
                    .map(|identity| identity.agent.agent_id.clone())
            && existing.try_get::<Option<String>>("", "instance_id")?
                == entry.identity.map(|identity| identity.instance_id.clone()),
        "model call {} conflicts with the durable call record",
        entry.inference_id
    );
    Ok(false)
}

/// 幂等插入一条 `kind='acp'` 终态行；重放比对规则与 Native 相同。
pub async fn insert_acp_terminal(
    db: &impl ConnectionTrait,
    entry: &AcpTerminalEntry<'_>,
) -> Result<bool> {
    let inserted = db
        .execute_raw(statement(
            "INSERT INTO api_call_ledger(
                kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,
                session_id,agent_id,instance_id,observation_json,effective_cost_account,effective_cost_at)
             VALUES('acp',?,?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(kind,inference_id) DO NOTHING",
            vec![
                entry.record_id.into(),
                entry.root_thread_id.into(),
                entry.thread_id.into(),
                entry.run_id.into(),
                entry.completed_at.into(),
                entry.content_hash.into(),
                entry.agent.session_id.as_str().into(),
                entry.agent.agent_id.as_str().into(),
                entry.instance_id.into(),
                entry.observation_json.into(),
                entry.effective_cost_account.into(),
                entry.effective_cost_at.into(),
            ],
        ))
        .await?;
    if inserted.rows_affected() != 0 {
        return Ok(true);
    }
    let existing = db
        .query_one_raw(statement(
            "SELECT content_hash,root_thread_id,thread_id,run_id,session_id,agent_id,instance_id,
                    legacy_effective_hash
             FROM api_call_ledger WHERE kind='acp' AND inference_id=?",
            vec![entry.record_id.into()],
        ))
        .await?
        .context("conflicting ACP terminal is missing from the ledger")?;
    let hash: String = existing.try_get("", "content_hash")?;
    ensure!(
        (hash == entry.content_hash
            || (entry.historical_effective_hash == Some(hash.as_str())
                && existing.try_get::<bool>("", "legacy_effective_hash")?))
            && existing.try_get::<String>("", "root_thread_id")? == entry.root_thread_id
            && existing.try_get::<String>("", "thread_id")? == entry.thread_id
            && existing.try_get::<Option<String>>("", "run_id")?.as_deref() == entry.run_id
            && existing
                .try_get::<Option<String>>("", "session_id")?
                .as_deref()
                == Some(entry.agent.session_id.as_str())
            && existing
                .try_get::<Option<String>>("", "agent_id")?
                .as_deref()
                == Some(entry.agent.agent_id.as_str())
            && existing
                .try_get::<Option<String>>("", "instance_id")?
                .as_deref()
                == Some(entry.instance_id),
        "ACP terminal {} conflicts with the durable ledger record",
        entry.record_id
    );
    Ok(false)
}

/// 补证所需的已入库 ACP 终态行。
#[derive(Debug, Clone)]
pub struct AcpTerminalRecord {
    pub recorded_at: i64,
    pub run_id: Option<String>,
    /// 原始归属列；旧行可能尚未归属，是否匹配由调用方按原顺序判定。
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    /// 生效的归一化 Terminal：AGY 实测补全后为 `effective_observation_json`。
    pub observation_json: String,
    pub agy_account_id: Option<String>,
    pub agy_conversation_id: Option<String>,
    pub agy_prompt_index: Option<i64>,
}

/// 读取一条 ACP 终态行供实测补证比对；缺失返回 `None`。
pub async fn read_acp_terminal(
    db: &impl ConnectionTrait,
    record_id: &str,
) -> Result<Option<AcpTerminalRecord>> {
    db.query_one_raw(statement(
        "SELECT recorded_at,run_id,session_id,agent_id,
                COALESCE(effective_observation_json,observation_json) AS observation_json,
                agy_conversation_id,agy_prompt_index,agy_account_id
         FROM api_call_ledger WHERE kind='acp' AND inference_id=?",
        vec![record_id.into()],
    ))
    .await?
    .map(|row| -> Result<AcpTerminalRecord> {
        Ok(AcpTerminalRecord {
            recorded_at: row.try_get("", "recorded_at")?,
            run_id: row.try_get::<Option<String>>("", "run_id")?,
            session_id: row.try_get::<Option<String>>("", "session_id")?,
            agent_id: row.try_get::<Option<String>>("", "agent_id")?,
            observation_json: row.try_get::<String>("", "observation_json")?,
            agy_account_id: row.try_get::<Option<String>>("", "agy_account_id")?,
            agy_conversation_id: row.try_get::<Option<String>>("", "agy_conversation_id")?,
            agy_prompt_index: row.try_get::<Option<i64>>("", "agy_prompt_index")?,
        })
    })
    .transpose()
}

/// 一条已归属 AGY 生成明细的账本行持久字段。
///
/// 生成明细与 prompt 终态共用 `kind='acp'` 账本，但身份不同：它按
/// `(account, conversation, generation_index)` 唯一，并记录所属 prompt 的 record id。
#[derive(Debug, Clone, Copy)]
pub struct AcpGenerationEntry<'a> {
    pub record_id: &'a str,
    pub agent: &'a CallAgentKey,
    pub instance_id: &'a str,
    pub root_thread_id: &'a str,
    pub thread_id: &'a str,
    pub run_id: Option<&'a str>,
    pub parent_record_id: &'a str,
    pub completed_at: i64,
    pub content_hash: &'a str,
    pub observation_json: &'a str,
    pub agy_account_id: &'a str,
    pub agy_conversation_id: &'a str,
    pub agy_generation_index: i64,
}

/// 幂等插入一条 ACP 生成明细行；已存在同 `(kind,inference_id)` 时返回 `false`。
pub async fn insert_acp_generation(
    db: &impl ConnectionTrait,
    entry: &AcpGenerationEntry<'_>,
) -> Result<bool> {
    let inserted = db
        .execute_raw(statement(
            "INSERT INTO api_call_ledger(
                kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,
                session_id,agent_id,instance_id,observation_json,
                agy_account_id,agy_conversation_id,agy_generation_index,acp_parent_record_id,
                effective_cost_account,effective_cost_at)
             VALUES('acp',?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(kind,inference_id) DO NOTHING",
            vec![
                entry.record_id.into(),
                entry.root_thread_id.into(),
                entry.thread_id.into(),
                entry.run_id.into(),
                entry.completed_at.into(),
                entry.content_hash.into(),
                entry.agent.session_id.as_str().into(),
                entry.agent.agent_id.as_str().into(),
                entry.instance_id.into(),
                entry.observation_json.into(),
                entry.agy_account_id.into(),
                entry.agy_conversation_id.into(),
                entry.agy_generation_index.into(),
                entry.parent_record_id.into(),
                entry.agy_account_id.into(),
                entry.completed_at.into(),
            ],
        ))
        .await?;
    Ok(inserted.rows_affected() != 0)
}

/// 补全或读取所需的已入库 ACP 生成明细行。
#[derive(Debug, Clone)]
pub struct AcpGenerationRecord {
    pub recorded_at: i64,
    pub run_id: Option<String>,
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub parent_record_id: Option<String>,
    /// 生效的归一化 Terminal。
    pub observation_json: String,
    pub agy_account_id: Option<String>,
    pub agy_conversation_id: Option<String>,
    pub agy_generation_index: Option<i64>,
}

/// 读取一条 ACP 生成明细行；缺失返回 `None`。
pub async fn read_acp_generation(
    db: &impl ConnectionTrait,
    record_id: &str,
) -> Result<Option<AcpGenerationRecord>> {
    db.query_one_raw(statement(
        "SELECT recorded_at,run_id,session_id,agent_id,acp_parent_record_id,
                COALESCE(effective_observation_json,observation_json) AS observation_json,
                agy_account_id,agy_conversation_id,agy_generation_index
         FROM api_call_ledger WHERE kind='acp' AND inference_id=?",
        vec![record_id.into()],
    ))
    .await?
    .map(|row| -> Result<AcpGenerationRecord> {
        Ok(AcpGenerationRecord {
            recorded_at: row.try_get("", "recorded_at")?,
            run_id: row.try_get::<Option<String>>("", "run_id")?,
            session_id: row.try_get::<Option<String>>("", "session_id")?,
            agent_id: row.try_get::<Option<String>>("", "agent_id")?,
            parent_record_id: row.try_get::<Option<String>>("", "acp_parent_record_id")?,
            observation_json: row.try_get::<String>("", "observation_json")?,
            agy_account_id: row.try_get::<Option<String>>("", "agy_account_id")?,
            agy_conversation_id: row.try_get::<Option<String>>("", "agy_conversation_id")?,
            agy_generation_index: row.try_get::<Option<i64>>("", "agy_generation_index")?,
        })
    })
    .transpose()
}

/// 同一生成证据 `(account, conversation, generation_index)` 是否已归属给另一条记录。
pub async fn agy_generation_is_attributed_elsewhere(
    db: &impl ConnectionTrait,
    account_id: &str,
    conversation_id: &str,
    generation_index: i64,
    excluding_record_id: &str,
) -> Result<bool> {
    Ok(db
        .query_one_raw(statement(
            "SELECT inference_id FROM api_call_ledger
             WHERE agy_account_id=? AND agy_conversation_id=? AND agy_generation_index=?
               AND NOT (kind='acp' AND inference_id=?)",
            vec![
                account_id.into(),
                conversation_id.into(),
                generation_index.into(),
                excluding_record_id.into(),
            ],
        ))
        .await?
        .is_some())
}

/// 迟到的同源字段补齐：只替换生效的归一化 observation，账本身份与哈希不变。
pub async fn update_acp_generation_observation(
    db: &impl ConnectionTrait,
    record_id: &str,
    observation_json: &str,
) -> Result<()> {
    db.execute_raw(statement(
        "UPDATE api_call_ledger SET effective_observation_json=?
         WHERE kind='acp' AND inference_id=?",
        vec![observation_json.into(), record_id.into()],
    ))
    .await?;
    Ok(())
}

/// 某个 prompt 是否已有已归属的生成明细。
pub async fn has_generation_for_parent(
    db: &impl ConnectionTrait,
    parent_record_id: &str,
) -> Result<bool> {
    Ok(db
        .query_one_raw(statement(
            "SELECT 1 FROM api_call_ledger
             WHERE kind='acp' AND acp_parent_record_id=? LIMIT 1",
            vec![parent_record_id.into()],
        ))
        .await?
        .is_some())
}

/// 替换一条 ACP prompt 终态的生效 observation；账本身份与原始终态哈希不变。
pub async fn replace_acp_terminal_observation(
    db: &impl ConnectionTrait,
    record_id: &str,
    observation_json: &str,
) -> Result<()> {
    db.execute_raw(statement(
        "UPDATE api_call_ledger SET effective_observation_json=?
         WHERE kind='acp' AND inference_id=?",
        vec![observation_json.into(), record_id.into()],
    ))
    .await?;
    Ok(())
}

/// 删除一条性能样本；用于撤回已被生成明细取代的整轮正文估算。
pub async fn delete_performance_sample(
    db: &impl ConnectionTrait,
    thread_id: &str,
    call_id: &str,
) -> Result<()> {
    db.execute_raw(statement(
        "UPDATE api_call_ledger SET perf_source=NULL
         WHERE kind='acp' AND thread_id=? AND inference_id=? AND perf_source='acpTextEstimate'",
        vec![thread_id.into(), call_id.into()],
    ))
    .await?;
    Ok(())
}

/// 写入一条终态的双维费用评估：`standard` 与 `actual` 各一行，按证据修订幂等替换；
/// 引用的价目快照先按快照 ID 去重写入。金额以精确 `Decimal` 字符串持久化，负数显式失败。
pub async fn write_cost_assessments(
    db: &impl ConnectionTrait,
    ledger_kind: &str,
    inference_id: &str,
    evidence_revision: i64,
    costs: &UsageCosts,
) -> Result<()> {
    let mut rows = Vec::with_capacity(24);
    for kind in [CostKind::Standard, CostKind::Actual] {
        let dimension = match kind {
            CostKind::Standard => "standard",
            CostKind::Actual => "actual",
        };
        let assessment = costs.get(kind);
        let snapshot_id = if let Some(snapshot) = &assessment.tariff_snapshot {
            let snapshot_id = snapshot.snapshot_id()?;
            db.execute_raw(statement(
                "INSERT INTO tariff_snapshots(snapshot_id,snapshot_json,provider_id,model_id,
                            source_reference,verified_at,service_tier)
                 VALUES(?,?,?,?,?,?,?) ON CONFLICT(snapshot_id) DO NOTHING",
                vec![
                    snapshot_id.clone().into(),
                    serde_json::to_string(snapshot)?.into(),
                    snapshot.model_identity().provider_id().into(),
                    snapshot.model_identity().model_id().into(),
                    snapshot.source().reference.clone().into(),
                    snapshot.source().verified_at.into(),
                    snapshot.service_tier().into(),
                ],
            ))
            .await?;
            Some(snapshot_id)
        } else {
            None
        };
        let value = serde_json::to_value(&assessment.value)?;
        let (status, currency, amount) = match &assessment.value {
            CostValue::Known { amount, .. } => {
                ensure!(amount.amount >= Decimal::ZERO, "negative cost assessment");
                (
                    "known",
                    Some(amount.currency.as_str()),
                    Some(amount.amount.normalize().to_string()),
                )
            }
            CostValue::Zero { currency, .. } => {
                ("zero", currency.as_ref().map(|code| code.as_str()), None)
            }
            CostValue::Unknown { .. } => ("unknown", None, None),
        };
        rows.extend([
            ledger_kind.into(),
            inference_id.into(),
            dimension.into(),
            evidence_revision.into(),
            status.into(),
            currency.into(),
            amount.into(),
            value["evidence"].as_str().into(),
            value["reason"].as_str().into(),
            snapshot_id.into(),
            assessment
                .breakdown
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?
                .into(),
            serde_json::to_string(assessment)?.into(),
        ]);
    }
    db.execute_raw(statement(
        "INSERT INTO cost_assessments(ledger_kind,inference_id,cost_kind,evidence_revision,
                    value_status,currency,amount_decimal,evidence,reason,tariff_snapshot_id,
                    breakdown_json,assessment_json)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?),(?,?,?,?,?,?,?,?,?,?,?,?)",
        rows,
    ))
    .await?;
    Ok(())
}
