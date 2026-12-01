//! 用现有 History body 和业务事件编码保存可证实的旧事实。

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};

use crate::{
    history::{
        HistoryBodyRole, HistoryBusinessRowScope, HistoryCostHead, HistoryDemand, HistoryEvent,
        HistoryEventKind, HistoryLimits, HistoryReader, HistorySource, HistoryStore,
        HistoryTimelineRole, PendingBody,
        body::{BusinessEnvelope, BusinessFactEnvelope},
        milliseconds_from_seconds, pack_bodies, read_event_body_bytes,
    },
    studio::storage::thread_writer::batch::events::turn_event,
};

use super::facts::ValidatedFacts;

const EFFECT_BODY: &str = "canonical_payload";

pub(super) struct HistoryReceipt {
    pub(super) database_id: String,
    pub(super) head: u64,
}

pub(super) async fn write(
    directory: &Path,
    thread_id: &str,
    effects: &[Vec<u8>],
    facts: &ValidatedFacts,
) -> Result<HistoryReceipt> {
    let path = directory.join("history.sqlite");
    let history = HistoryStore::open(&path, thread_id, HistoryLimits::default()).await?;
    let database_id = history.database_id().to_owned();
    let written = append(&history, effects, facts).await;
    let closed = history.close().await;
    let expected_head = written?;
    closed?;
    let reader = HistoryStore::open_reader(&path, thread_id, HistoryLimits::default()).await?;
    let verified = verify(&reader, effects, expected_head).await;
    reader.close().await;
    verified?;
    Ok(HistoryReceipt {
        database_id,
        head: expected_head,
    })
}

async fn append(
    history: &HistoryStore,
    effects: &[Vec<u8>],
    facts: &ValidatedFacts,
) -> Result<u64> {
    let database_id = history.database_id();
    for (index, (bytes, at)) in effects.iter().zip(&facts.effect_times).enumerate() {
        let id = effect_id(index);
        let mut event = HistoryEvent::new(
            id.clone(),
            HistoryEventKind::LegacyObserved,
            HistoryTimelineRole::Hidden,
            *at,
        );
        event.occurred_at = Some(*at);
        event.source = Some(HistorySource::Receipt { receipt_id: id });
        let bodies = pack_bodies(
            &mut event,
            vec![PendingBody::new(
                EFFECT_BODY,
                HistoryBodyRole::CanonicalPayload,
                Some("application/json".into()),
                bytes.clone(),
            )],
            database_id,
        )?;
        event.payload_json = serde_json::to_string(&BusinessFactEnvelope {
            fact_type: "pl.core.thread-effect-batch".into(),
            data: None,
            bodies,
        })?;
        history.accept_batch(&[event]).await?;
    }
    for turn in facts.turns.values() {
        let event = turn_event(
            format!("legacy:schema12:turn:{}", turn.turn_id),
            turn,
            None,
            turn.updated_at,
            true,
            database_id,
        )?;
        history.accept_batch(&[event]).await?;
    }
    let costs = verified_costs(facts)?;
    for ((purpose, currency), (cost, at)) in costs {
        let head = HistoryCostHead {
            purpose: Some(purpose),
            currency,
            cost_delta: None,
            cost_total: cost,
            cache_savings_delta: None,
            cache_savings_total: None,
            updated_at: at,
            detail_event_id: None,
        };
        let key = head.row_key()?;
        let mut event = HistoryEvent::new(
            format!("legacy:schema12:{key}"),
            HistoryEventKind::UsageRecorded,
            HistoryTimelineRole::Hidden,
            at,
        );
        event.row_scope = Some(HistoryBusinessRowScope::Cost);
        event.row_key = Some(key);
        event.is_anchor = true;
        event.payload_schema = "anywork.cost/1".into();
        event.payload_json = serde_json::to_string(&BusinessEnvelope {
            head,
            bodies: Vec::new(),
        })?;
        history.accept_batch(&[event]).await?;
    }
    Ok(history.durable_head())
}

type CostTotals = BTreeMap<(String, String), (f64, i64)>;

fn verified_costs(facts: &ValidatedFacts) -> Result<CostTotals> {
    let mut totals = CostTotals::new();
    for billing in &facts.billing {
        for cost in billing.accounting.estimated_costs() {
            let at = milliseconds_from_seconds(billing.committed_at)?;
            let total = totals
                .entry((billing.purpose.clone(), cost.currency))
                .or_insert((0.0, at));
            total.0 += cost.amount;
            total.1 = total.1.max(at);
            ensure!(total.0.is_finite(), "旧模型估算金额合计溢出");
        }
    }
    Ok(totals)
}

async fn verify(reader: &HistoryReader, effects: &[Vec<u8>], expected_head: u64) -> Result<()> {
    ensure!(
        reader.head().await? == expected_head,
        "History 回读水位与导入不符"
    );
    for (index, bytes) in effects.iter().enumerate() {
        let event = reader
            .read_event(effect_id(index), HistoryDemand::default())
            .await?;
        let restored = read_event_body_bytes(reader, &event, EFFECT_BODY, Some(bytes.len()))
            .await?
            .context("History 回读缺少原始 effect 正文")?;
        ensure!(restored == *bytes, "History 回读的原始 effect 字节不一致");
    }
    Ok(())
}

fn effect_id(index: usize) -> String {
    format!("legacy:schema12:effect:{}", index + 1)
}
