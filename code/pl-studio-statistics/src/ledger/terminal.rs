//! `api_call_ledger` 终态行：Native/ACP 的幂等插入与重放比对、AGY 实测补证的读取与更新，
//! 以及终态双维费用评估的写入。
//!
//! 所有函数只借用调用方的同一事务：终态、费用评估、累计聚合、线程用量与性能样本由调用方
//! 按原顺序在同一事务内提交，这里不开启也不提交事务，不读取调用库之外的数据。

use anyhow::{Context, Result, ensure};
use sea_orm::{ConnectionTrait, Value};

use super::identity::{CallAgentKey, CallIdentity};
use super::statement;
use crate::{CostKind, CostValue, Decimal, UsageCosts};

/// 一条 Native 终态账本行的持久字段。
///
/// `inference_id` 是物理传输子尝试的身份；`billing_json` 是原始回执或旧日志正文字节；
/// `identity` 为目录 owner 绑定的归属，旧库未归属的行保持 `None`。
#[derive(Debug, Clone, Copy)]
pub struct NativeTerminalEntry<'a> {
    pub inference_id: &'a str,
    pub root_thread_id: &'a str,
    pub thread_id: &'a str,
    pub run_id: Option<&'a str>,
    pub recorded_at: i64,
    pub content_hash: &'a str,
    pub billing_json: &'a str,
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
                kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,billing_json,
                session_id,agent_id,instance_id,effective_cost_account,effective_cost_at)
             VALUES('native',?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(kind,inference_id) DO NOTHING",
            vec![
                entry.inference_id.into(),
                entry.root_thread_id.into(),
                entry.thread_id.into(),
                entry.run_id.into(),
                entry.recorded_at.into(),
                entry.content_hash.into(),
                entry.billing_json.into(),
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
            "SELECT content_hash,root_thread_id,thread_id,run_id,session_id,agent_id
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
                    .map(|identity| identity.agent.agent_id.clone()),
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
                kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,billing_json,
                session_id,agent_id,instance_id,observation_json,effective_cost_account,effective_cost_at)
             VALUES('acp',?,?,?,?,?,?,NULL,?,?,?,?,?,?)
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
            "SELECT content_hash,root_thread_id,thread_id,run_id,session_id,agent_id
             FROM api_call_ledger WHERE kind='acp' AND inference_id=?",
            vec![entry.record_id.into()],
        ))
        .await?
        .context("conflicting ACP terminal is missing from the ledger")?;
    ensure!(
        existing.try_get::<String>("", "content_hash")? == entry.content_hash
            && existing.try_get::<String>("", "root_thread_id")? == entry.root_thread_id
            && existing.try_get::<String>("", "thread_id")? == entry.thread_id
            && existing.try_get::<Option<String>>("", "run_id")? == entry.run_id
            && existing
                .try_get::<Option<String>>("", "session_id")?
                .as_deref()
                == Some(entry.agent.session_id.as_str())
            && existing
                .try_get::<Option<String>>("", "agent_id")?
                .as_deref()
                == Some(entry.agent.agent_id.as_str()),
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
    /// 旧行可能尚未归属；`None` 不代表任意 Agent。
    pub agent: Option<CallAgentKey>,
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
        let session_id = row.try_get::<Option<String>>("", "session_id")?;
        let agent_id = row.try_get::<Option<String>>("", "agent_id")?;
        Ok(AcpTerminalRecord {
            recorded_at: row.try_get("", "recorded_at")?,
            run_id: row.try_get::<Option<String>>("", "run_id")?,
            agent: match (session_id, agent_id) {
                (Some(session_id), Some(agent_id)) => Some(CallAgentKey {
                    session_id,
                    agent_id,
                }),
                (None, None) => None,
                // 四张身份表上两列同时有值或同时为空；半空行只可能来自损坏的库。
                _ => anyhow::bail!("ACP terminal {record_id} carries a partial agent identity"),
            },
            observation_json: row.try_get::<String>("", "observation_json")?,
            agy_account_id: row.try_get::<Option<String>>("", "agy_account_id")?,
            agy_conversation_id: row.try_get::<Option<String>>("", "agy_conversation_id")?,
            agy_prompt_index: row.try_get::<Option<i64>>("", "agy_prompt_index")?,
        })
    })
    .transpose()
}

/// 同一 AGY 证据 `(account, conversation, prompt_index)` 若已归属给另一条终态，返回其
/// `inference_id`；`excluding_record_id` 是正在补证的记录自身。
pub async fn agy_evidence_owner(
    db: &impl ConnectionTrait,
    account_id: &str,
    conversation_id: &str,
    prompt_index: i64,
    excluding_record_id: &str,
) -> Result<Option<String>> {
    let other = db
        .query_one_raw(statement(
            "SELECT inference_id FROM api_call_ledger
             WHERE agy_account_id=? AND agy_conversation_id=? AND agy_prompt_index=?
               AND NOT (kind='acp' AND inference_id=?)",
            vec![
                account_id.into(),
                conversation_id.into(),
                prompt_index.into(),
                excluding_record_id.into(),
            ],
        ))
        .await?;
    Ok(other
        .map(|row| row.try_get("", "inference_id"))
        .transpose()?)
}

/// 一次 AGY 实测补证对终态行的更新；Terminal 身份与内容哈希不变，证据独立比较。
#[derive(Debug, Clone, Copy)]
pub struct AcpMeasurementUpdate<'a> {
    pub record_id: &'a str,
    /// 补全后的归一化 observation JSON；Terminal 部分与首次写入完全相同。
    pub observation_json: &'a str,
    pub agy_conversation_id: &'a str,
    pub agy_prompt_index: i64,
    pub agy_account_id: &'a str,
    pub effective_cost_account: Option<&'a str>,
    pub effective_cost_at: i64,
}

/// 把已验证的 AGY 实测写入终态行；调用方已完成归属与证据比对。
pub async fn apply_acp_measurement(
    db: &impl ConnectionTrait,
    update: &AcpMeasurementUpdate<'_>,
) -> Result<()> {
    db.execute_raw(statement(
        "UPDATE api_call_ledger
         SET effective_observation_json=?,agy_conversation_id=?,agy_prompt_index=?,agy_account_id=?,effective_cost_account=?,effective_cost_at=?
         WHERE kind='acp' AND inference_id=?",
        vec![
            update.observation_json.into(),
            update.agy_conversation_id.into(),
            update.agy_prompt_index.into(),
            update.agy_account_id.into(),
            update.effective_cost_account.into(),
            update.effective_cost_at.into(),
            update.record_id.into(),
        ],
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
