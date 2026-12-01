//! 由离线导入写入的旧 Core 事实及精确索引读取口。

use pl_core::thread::input::InputState;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{
    HistoryCut, HistoryDemand, HistoryError, HistoryEvent, HistoryEventKind, HistoryEventRecord,
    HistoryEventsQuery, HistoryReader, HistoryTimelineRole, Result, body::BusinessFactEnvelope,
    milliseconds_from_seconds,
};
use crate::NativeSessionImportedBilling;

mod usage;

const ATTEMPT: &str = "legacy_attempt_accounting";
const COVERAGE: &str = "legacy_attempt_coverage";
const INPUT: &str = "legacy_input_head";

/// 一个有原始供应商收据的旧框架 attempt；不是独立供应商请求或结算事件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryLegacyAttemptAccounting {
    pub billing: NativeSessionImportedBilling,
    pub outcome: HistoryLegacyAttemptOutcome,
}

/// 已保存的旧框架 attempt 终态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HistoryLegacyAttemptOutcome {
    Committed,
    Rejected,
    Cancelled,
    Failed,
    Interrupted,
}

/// 精确 Turn 在已验证旧日志内的覆盖；计数针对框架 attempts。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryLegacyAttemptCoverage {
    /// 旧 Core 日志的最后提交序号。它不属于 History 的 seq 域。
    pub source_fence: u64,
    /// 此已迁移 Turn 的旧终态提交序号。没有保存终态时为 `None`。
    pub terminal_effect_sequence: Option<u64>,
    pub with_accounting: usize,
    pub without_accounting: usize,
    pub nonterminal: usize,
}

/// 单个精确 Turn 在一个 History cut 内的旧账单页。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryLegacyAttemptAccountingPage {
    pub cut: HistoryCut,
    pub next: Option<String>,
    pub coverage: Option<HistoryLegacyAttemptCoverage>,
    pub entries: Vec<HistoryLegacyAttemptAccounting>,
}

/// 在旧日志中能证明的输入受理和最新状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryInputHead {
    pub input_id: String,
    /// 原始受理所在的旧 effect 提交序号。
    pub accepted_sequence: u64,
    pub ordinal: u64,
    pub admission_revision: u64,
    pub revision: u64,
    pub state: InputState,
}

fn entity(kind: &str, id: &str) -> String {
    format!("legacy:schema12:{kind}:{}:{id}", id.len())
}

fn invalid(message: &str) -> HistoryError {
    HistoryError::Integrity(message.into())
}

fn event(
    id: String,
    entity_id: String,
    kind: &str,
    value: &impl Serialize,
    at: i64,
) -> Result<HistoryEvent> {
    let mut event = HistoryEvent::new(
        id,
        HistoryEventKind::LegacyObserved,
        HistoryTimelineRole::Hidden,
        at,
    );
    event.entity_id = Some(entity_id);
    event.occurred_at = Some(at);
    event.payload_json = serde_json::to_string(&BusinessFactEnvelope {
        fact_type: kind.into(),
        data: Some(serde_json::to_value(value)?),
        bodies: Vec::new(),
    })?;
    Ok(event)
}

pub(crate) fn legacy_attempt_event(entry: &HistoryLegacyAttemptAccounting) -> Result<HistoryEvent> {
    let billing = &entry.billing;
    let at = milliseconds_from_seconds(billing.committed_at)?;
    let mut event = event(
        entity(ATTEMPT, &billing.attempt_id),
        entity(COVERAGE, &billing.turn_id),
        ATTEMPT,
        entry,
        at,
    )?;
    event.turn_id = Some(billing.turn_id.clone());
    // attempt_id 索引在现有 History 要求 run 身份。旧记录没有该身份，收据保留原值。
    Ok(event)
}

pub(crate) fn legacy_attempt_coverage_event(
    turn_id: &str,
    coverage: &HistoryLegacyAttemptCoverage,
    at: i64,
) -> Result<HistoryEvent> {
    let key = entity(COVERAGE, turn_id);
    let mut event = event(key.clone(), key, COVERAGE, coverage, at)?;
    event.turn_id = Some(turn_id.into());
    Ok(event)
}

pub(crate) fn legacy_input_event(input: &HistoryInputHead, at: i64) -> Result<HistoryEvent> {
    let key = entity(INPUT, &input.input_id);
    event(key.clone(), key, INPUT, input, at)
}

fn decode<T: DeserializeOwned>(record: &HistoryEventRecord, kind: &str, key: &str) -> Result<T> {
    if record.kind != HistoryEventKind::LegacyObserved
        || record.timeline_role != HistoryTimelineRole::Hidden
        || record.entity_id.as_deref() != Some(key)
        || record.payload_schema != "anywork.business/1"
    {
        return Err(invalid(
            "legacy fact index differs from its stored identity",
        ));
    }
    let envelope: BusinessFactEnvelope = serde_json::from_str(&record.payload_json)?;
    if envelope.fact_type != kind || !envelope.bodies.is_empty() {
        return Err(invalid("legacy fact contract differs"));
    }
    Ok(serde_json::from_value(envelope.data.ok_or_else(|| {
        invalid("legacy fact has no typed data")
    })?)?)
}

impl HistoryReader {
    /// 按完整 `turn_id` 查旧账单，按原始 effect 序号倒序，`committed_at` 为 Unix 秒。
    /// `next` 只能交回相同 Turn 和 cut。每页复用相同的覆盖；没有标记表示导入覆盖未知。
    /// `HistoryDemand` 限制读入的 History 事实数量和编码字节，第一页覆盖标记也占一个位置。
    pub async fn legacy_attempt_accounting_page(
        &self,
        turn_id: &str,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<HistoryLegacyAttemptAccountingPage> {
        if turn_id.is_empty() {
            return Err(HistoryError::InvalidDemand(
                "turn ID must not be empty".into(),
            ));
        }
        let key = entity(COVERAGE, turn_id);
        let query = HistoryEventsQuery::Entity {
            entity_id: key.clone(),
        };
        let resumed = cursor.is_some();
        let page = self.events_page(query.clone(), cut, cursor, demand).await?;
        let mut records = page.entries.into_iter().peekable();
        let coverage_record = if resumed {
            self.events_page(
                query,
                Some(page.cut.clone()),
                None,
                HistoryDemand {
                    max_rows: 1,
                    ..HistoryDemand::default()
                },
            )
            .await?
            .entries
            .into_iter()
            .next()
        } else if records.peek().is_some_and(|entry| entry.event_id == key) {
            records.next()
        } else {
            None
        };
        let coverage = coverage_record
            .map(|record| {
                if record.turn_id.as_deref() != Some(turn_id) || record.event_id != key {
                    return Err(invalid("legacy attempt coverage belongs to another turn"));
                }
                let coverage: HistoryLegacyAttemptCoverage = decode(&record, COVERAGE, &key)?;
                if coverage.source_fence == 0
                    || coverage
                        .terminal_effect_sequence
                        .is_some_and(|sequence| sequence == 0 || sequence > coverage.source_fence)
                {
                    return Err(invalid("legacy attempt coverage has no source fence"));
                }
                Ok(coverage)
            })
            .transpose()?;
        let mut entries = Vec::new();
        for record in records {
            let entry: HistoryLegacyAttemptAccounting = decode(&record, ATTEMPT, &key)?;
            let billing = &entry.billing;
            if record.turn_id.as_deref() != Some(turn_id)
                || billing.turn_id != turn_id
                || record.event_id != entity(ATTEMPT, &billing.attempt_id)
                || record.occurred_at != Some(milliseconds_from_seconds(billing.committed_at)?)
                || billing.effect_sequence == 0
                || coverage
                    .as_ref()
                    .is_none_or(|coverage| billing.effect_sequence > coverage.source_fence)
            {
                return Err(invalid(
                    "legacy attempt accounting lacks its original turn or commit identity",
                ));
            }
            entries.push(entry);
        }
        Ok(HistoryLegacyAttemptAccountingPage {
            cut: page.cut,
            next: page.next,
            coverage,
            entries,
        })
    }

    /// 在指定 History cut 中按精确输入 ID 读取旧日志的受理及终态，没有旧事实时返回 `None`。
    pub async fn legacy_input_head(
        &self,
        input_id: &str,
        cut: Option<HistoryCut>,
    ) -> Result<Option<HistoryInputHead>> {
        if input_id.is_empty() {
            return Err(HistoryError::InvalidDemand(
                "input ID must not be empty".into(),
            ));
        }
        let key = entity(INPUT, input_id);
        let page = self
            .events_page(
                HistoryEventsQuery::Entity {
                    entity_id: key.clone(),
                },
                cut,
                None,
                HistoryDemand {
                    max_rows: 2,
                    ..HistoryDemand::default()
                },
            )
            .await?;
        match page.entries.as_slice() {
            [] => Ok(None),
            [record] if page.next.is_none() && record.event_id == key => {
                let head: HistoryInputHead = decode(record, INPUT, &key)?;
                if head.input_id != input_id
                    || head.accepted_sequence == 0
                    || head.ordinal == 0
                    || head.admission_revision == 0
                    || head.revision < head.admission_revision
                {
                    return Err(invalid("legacy input head has invalid admission identity"));
                }
                Ok(Some(head))
            }
            _ => Err(invalid("duplicate or invalid legacy input head")),
        }
    }
}
