//! Current performance samples: one bounded population, persisted in the caller's
//! existing calls transaction. The input adapter supplies approved Native/ACP facts.
use super::statement;
use crate::{FirstOutputSource, PerformanceSampleRow, PerformanceSummaryRow, Source};
use anyhow::{Context, Result};
use pl_model_types::usage::UsageStatus;
use sea_orm::{ConnectionTrait, QueryResult};

pub const ACP_TEXT_ESTIMATE: &str = "acpTextEstimate";

pub const PERFORMANCE_SAMPLE_LIMIT: usize = 3_000;

/// 样本来源、证据与单位在 schema 13 起持久化为稳定文本，与统计合同的同名枚举一一对应。
/// `UNIT_UNKNOWN` 只用于迁移时无法判定来源的旧行，新写入必须给出明确单位。
pub const SOURCE_NATIVE_API: &str = "nativeApi";
pub const SOURCE_ACP_TEXT_ESTIMATE: &str = "acpTextEstimate";
pub const SOURCE_AGY_LOG: &str = "agyLog";
pub const SOURCE_LEGACY_UNKNOWN: &str = "legacyUnknown";
pub const EVIDENCE_MEASURED: &str = "measured";
pub const EVIDENCE_ESTIMATED: &str = "estimated";
pub const EVIDENCE_UNKNOWN: &str = "unknown";
pub const UNIT_API_ATTEMPT: &str = "apiAttempt";
pub const UNIT_ACP_PROMPT: &str = "acpPrompt";
pub const UNIT_UNKNOWN: &str = "unknown";

/// 一条成功调用样本；未测得的时延保持 `None`，绝不折叠成零时延。
#[derive(Debug, Clone)]
pub struct PerformanceSample {
    pub thread_id: String,
    pub call_id: String,
    pub purpose: Option<String>,
    pub usage_status: UsageStatus,
    pub first_output_source: FirstOutputSource,
    pub throughput_valid: bool,
    pub completed_at: i64,
    pub account_id: Option<String>,
    pub account_display_name: Option<String>,
    pub model_id: Option<String>,
    pub sent_model: Option<String>,
    pub reported_model: Option<String>,
    pub effort: Option<String>,
    pub requested_service_tier: Option<String>,
    pub output_tokens: Option<i64>,
    pub ttft_millis: Option<i64>,
    pub decode_millis: Option<i64>,
    pub response_millis: Option<i64>,
    /// 归属 Agent；无法归属的旧记录保持 `None`。
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub source: &'static str,
    pub evidence: &'static str,
    pub unit: &'static str,
    /// 一个 ACP prompt 内已验证的内部模型调用数；Native 单次 API 调用与估算样本为 `None`。
    pub call_count: Option<i64>,
}

/// 已验证的 AGY 实测：替换同一 `(thread_id,call_id)` 的估算样本，或在估算缺失时补建样本。
#[derive(Debug, Clone)]
pub struct MeasuredAcpSample {
    pub thread_id: String,
    pub call_id: String,
    /// 原终态的观测时间，不是补全入库时间；保持与被替换估算相同的裁剪位置。
    pub completed_at: i64,
    pub session_id: String,
    pub agent_id: String,
    pub account_id: String,
    pub account_display_name: String,
    pub reported_model: Option<String>,
    pub effort: Option<String>,
    pub output_tokens: i64,
    pub response_millis: i64,
    pub call_count: Option<i64>,
}

/// 幂等写入一条性能样本；同身份以最新事实覆盖，已归属的 Agent 不会被 `None` 清空。
pub async fn record(db: &impl ConnectionTrait, sample: &PerformanceSample) -> Result<()> {
    db.execute_raw(statement(
        "INSERT INTO performance_samples(
            thread_id,call_id,completed_at,account_id,account_display_name,
            model_id,sent_model,reported_model,effort,output_tokens,
            ttft_millis,decode_millis,response_millis,purpose,usage_status,first_output_source,throughput_valid,requested_service_tier,
            session_id,agent_id,source,evidence,unit,call_count)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
         ON CONFLICT(thread_id,call_id) DO UPDATE SET
            completed_at=excluded.completed_at,
            account_id=excluded.account_id,
            account_display_name=excluded.account_display_name,
            model_id=excluded.model_id,
            sent_model=excluded.sent_model,
            reported_model=excluded.reported_model,
            effort=excluded.effort,
            requested_service_tier=excluded.requested_service_tier,
            output_tokens=excluded.output_tokens,
            ttft_millis=excluded.ttft_millis,
            decode_millis=excluded.decode_millis,
            response_millis=excluded.response_millis,
            purpose=excluded.purpose,usage_status=excluded.usage_status,
            first_output_source=excluded.first_output_source,throughput_valid=excluded.throughput_valid,
            session_id=COALESCE(performance_samples.session_id,excluded.session_id),
            agent_id=COALESCE(performance_samples.agent_id,excluded.agent_id),
            source=excluded.source,evidence=excluded.evidence,unit=excluded.unit,
            call_count=excluded.call_count",
        vec![
            sample.thread_id.clone().into(),
            sample.call_id.clone().into(),
            sample.completed_at.into(),
            sample.account_id.clone().into(),
            sample.account_display_name.clone().into(),
            sample.model_id.clone().into(),
            sample.sent_model.clone().into(),
            sample.reported_model.clone().into(),
            sample.effort.clone().into(),
            sample.output_tokens.into(),
            sample.ttft_millis.into(),
            sample.decode_millis.into(),
            sample.response_millis.into(),
            sample.purpose.clone().into(),
            enum_text(sample.usage_status)?.into(),
            enum_text(sample.first_output_source)?.into(),
            (sample.throughput_valid as i32).into(),
            sample.requested_service_tier.clone().into(),
            sample.session_id.clone().into(),
            sample.agent_id.clone().into(),
            sample.source.into(),
            sample.evidence.into(),
            sample.unit.into(),
            sample.call_count.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// 同一 `(thread_id,call_id)` 成组替换为实测：tokens/耗时/质量/来源一起换，绝不产生第二行。
///
/// 估算与实测的时间基准不同，因此不保留估算的任何数值或模型身份；`model_id` 保持未知，
/// AGY 日志不证明每次实际调用的模型。估算缺失时按同一终态时间补建样本。
pub async fn replace_with_measurement(
    db: &impl ConnectionTrait,
    sample: &MeasuredAcpSample,
) -> Result<()> {
    let updated = db
        .execute_raw(statement(
            "UPDATE performance_samples SET
                account_id=?,account_display_name=?,model_id=NULL,sent_model=NULL,reported_model=?,
                effort=?,output_tokens=?,ttft_millis=NULL,decode_millis=NULL,response_millis=?,
                purpose=NULL,usage_status=?,first_output_source=?,throughput_valid=1,
                requested_service_tier='notApplicable',session_id=?,agent_id=?,
                source=?,evidence=?,unit=?,call_count=?
             WHERE thread_id=? AND call_id=?",
            vec![
                sample.account_id.clone().into(),
                sample.account_display_name.clone().into(),
                sample.reported_model.clone().into(),
                sample.effort.clone().into(),
                sample.output_tokens.into(),
                sample.response_millis.into(),
                enum_text(UsageStatus::Partial)?.into(),
                enum_text(FirstOutputSource::Unobserved)?.into(),
                sample.session_id.clone().into(),
                sample.agent_id.clone().into(),
                SOURCE_AGY_LOG.into(),
                EVIDENCE_MEASURED.into(),
                UNIT_ACP_PROMPT.into(),
                sample.call_count.into(),
                sample.thread_id.clone().into(),
                sample.call_id.clone().into(),
            ],
        ))
        .await?;
    if updated.rows_affected() > 0 {
        return Ok(());
    }
    record(
        db,
        &PerformanceSample {
            thread_id: sample.thread_id.clone(),
            call_id: sample.call_id.clone(),
            purpose: None,
            usage_status: UsageStatus::Partial,
            first_output_source: FirstOutputSource::Unobserved,
            throughput_valid: true,
            completed_at: sample.completed_at,
            account_id: Some(sample.account_id.clone()),
            account_display_name: Some(sample.account_display_name.clone()),
            model_id: None,
            sent_model: None,
            reported_model: sample.reported_model.clone(),
            effort: sample.effort.clone(),
            requested_service_tier: Some("notApplicable".into()),
            output_tokens: Some(sample.output_tokens),
            ttft_millis: None,
            decode_millis: None,
            response_millis: Some(sample.response_millis),
            session_id: Some(sample.session_id.clone()),
            agent_id: Some(sample.agent_id.clone()),
            source: SOURCE_AGY_LOG,
            evidence: EVIDENCE_MEASURED,
            unit: UNIT_ACP_PROMPT,
            call_count: sample.call_count,
        },
    )
    .await
}

fn enum_text(value: impl serde::Serialize) -> Result<String> {
    Ok(serde_json::to_value(value)?
        .as_str()
        .context("expected enum string")?
        .to_owned())
}

pub async fn read_history(
    db: &impl ConnectionTrait,
    limit: u32,
) -> Result<Vec<PerformanceSampleRow>> {
    let rows = db.query_all_raw(statement(
        "SELECT sample.*, json_extract(ledger.effective_observation_json, '$.usage') AS agy_usage
         FROM performance_samples AS sample
         LEFT JOIN api_call_ledger AS ledger
           ON sample.source = 'agyLog' AND sample.evidence = 'measured'
          AND ledger.kind = 'acp' AND ledger.inference_id = sample.call_id
          AND ledger.thread_id = sample.thread_id
         ORDER BY sample.completed_at DESC, sample.thread_id DESC, sample.call_id DESC
         LIMIT ?",
        vec![i64::from(limit.min(PERFORMANCE_SAMPLE_LIMIT as u32)).into()]
    )).await?;
    rows.iter()
        .map(|row| {
            let purpose: Option<String> = row.try_get("", "purpose")?;
            let requested_service_tier =
                row.try_get::<Option<String>>("", "requested_service_tier")?;
            let usage = row
                .try_get::<Option<String>>("", "agy_usage")?
                .as_deref()
                .map(serde_json::from_str::<crate::UsageCounters>)
                .transpose()?
                .filter(|usage| {
                    // An older measurement with only output adds nothing to the row.
                    [
                        usage.input_tokens,
                        usage.cache_read_tokens,
                        usage.cache_write_tokens,
                        usage.reasoning_tokens,
                        usage.total_tokens,
                    ]
                    .into_iter()
                    .any(|counter| counter.is_some())
                });
            let optional = |name| -> Result<Option<u64>> {
                row.try_get::<Option<i64>>("", name)?
                    .map(u64::try_from)
                    .transpose()
                    .map_err(Into::into)
            };
            Ok(PerformanceSampleRow {
                thread_id: row.try_get("", "thread_id")?,
                call_id: row.try_get("", "call_id")?,
                purpose,
                completed_at: row.try_get("", "completed_at")?,
                account_id: row
                    .try_get::<Option<String>>("", "account_id")?
                    .unwrap_or_default(),
                account_display_name: row
                    .try_get::<Option<String>>("", "account_display_name")?
                    .unwrap_or_default(),
                model_id: row.try_get("", "model_id")?,
                sent_model: row
                    .try_get::<Option<String>>("", "sent_model")?
                    .unwrap_or_default(),
                reported_model: row.try_get("", "reported_model")?,
                effort: row.try_get("", "effort")?,
                requested_service_tier,
                completion_tokens: optional("output_tokens")?,
                usage_status: crate::usage_report_status(serde_json::from_value(
                    serde_json::Value::String(row.try_get("", "usage_status")?),
                )?),
                first_output_source: serde_json::from_value(serde_json::Value::String(
                    row.try_get("", "first_output_source")?,
                ))?,
                ttft_millis: optional("ttft_millis")?,
                decode_millis: optional("decode_millis")?,
                response_millis: optional("response_millis")?,
                has_throughput_sample: row.try_get::<i64>("", "throughput_valid")? != 0,
                session_id: row.try_get("", "session_id")?,
                agent_id: row.try_get("", "agent_id")?,
                // Schema 13 stores `agyLog`; the shared wire enum spells it `agYLog`.
                source: match row.try_get::<String>("", "source")? {
                    label if label == SOURCE_AGY_LOG => Source::AgYLog,
                    label => serde_json::from_value(label.into())?,
                },
                evidence: serde_json::from_value(row.try_get::<String>("", "evidence")?.into())?,
                unit: match row.try_get::<String>("", "unit")? {
                    label if label == UNIT_UNKNOWN => None,
                    label => Some(serde_json::from_value(label.into())?),
                },
                call_count: optional("call_count")?,
                usage,
            })
        })
        .collect()
}

pub async fn read_summary(
    db: &impl ConnectionTrait,
) -> Result<(Vec<PerformanceSummaryRow>, Vec<PerformanceSummaryRow>)> {
    let rows = db
        .query_all_raw(statement(
            "WITH eligible AS (
                SELECT *, CASE WHEN source='agyLog' AND evidence='measured'
                    AND unit='acpPrompt' AND reported_model IS NOT NULL
                    AND TRIM(reported_model)<>'' THEN reported_model END AS agy_model
                FROM performance_samples
                WHERE account_id IS NOT NULL AND account_id<>''
                  AND throughput_valid=1 AND output_tokens>0 AND response_millis>0
                  AND usage_status NOT IN ('invalid','legacyUnknown') AND evidence<>?
            ), scoped AS (
                SELECT 0 AS scope, *, model_id AS summary_model FROM eligible
                WHERE source IN ('nativeApi','legacyUnknown')
                  AND model_id IS NOT NULL AND model_id<>''
                UNION ALL
                SELECT 1 AS scope, *, CASE WHEN source='agyLog' THEN agy_model ELSE model_id END
                FROM eligible
                WHERE (source='agyLog' AND agy_model IS NOT NULL)
                   OR (source<>'agyLog' AND model_id IS NOT NULL AND model_id<>'')
            )
            SELECT scope,account_id,COALESCE(MAX(account_display_name),'') AS account_display_name,
                summary_model AS model_id,effort,requested_service_tier,COUNT(*) AS sample_count,
                SUM(output_tokens) AS completion_tokens,
                COALESCE(SUM(ttft_millis),0) AS total_ttft_millis,
                COUNT(ttft_millis) AS ttft_sample_count,
                SUM(response_millis) AS total_response_millis
            FROM scoped
            GROUP BY scope,account_id,summary_model,effort,requested_service_tier
            ORDER BY scope,account_id,summary_model,effort IS NOT NULL,effort,
                     requested_service_tier IS NOT NULL,requested_service_tier",
            vec![EVIDENCE_ESTIMATED.into()],
        ))
        .await?;
    let mut native = Vec::new();
    let mut display = Vec::new();
    for row in &rows {
        let scope: i64 = row.try_get("", "scope")?;
        if scope == 0 {
            native.push(performance_summary_row(row)?);
        } else {
            display.push(performance_summary_row(row)?);
        }
    }
    Ok((display, native))
}

/// 裁剪到固定上限；调用方与其它统计共用一个批次事务提交。
pub async fn trim(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_raw(statement(
        "DELETE FROM performance_samples WHERE (thread_id,call_id) IN (
           SELECT thread_id,call_id FROM performance_samples
           ORDER BY completed_at DESC,thread_id DESC,call_id DESC LIMIT -1 OFFSET ?)",
        vec![(PERFORMANCE_SAMPLE_LIMIT as i64).into()],
    ))
    .await?;
    Ok(())
}

fn performance_summary_row(row: &QueryResult) -> Result<PerformanceSummaryRow> {
    Ok(PerformanceSummaryRow {
        account_id: row.try_get("", "account_id")?,
        account_display_name: row.try_get("", "account_display_name")?,
        model_id: row.try_get("", "model_id")?,
        effort: row.try_get("", "effort")?,
        requested_service_tier: row.try_get("", "requested_service_tier")?,
        sample_count: required_u64(row, "sample_count")?,
        completion_tokens: required_u64(row, "completion_tokens")?,
        total_ttft_millis: required_u64(row, "total_ttft_millis")?,
        ttft_sample_count: required_u64(row, "ttft_sample_count")?,
        total_response_millis: required_u64(row, "total_response_millis")?,
    })
}

fn required_u64(row: &QueryResult, column: &str) -> Result<u64> {
    let value: Option<i64> = row.try_get("", column)?;
    Ok(value
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0))
}
