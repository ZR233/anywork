//! Canonical History event bodies for the facts owned by one prepared effect.

use anyhow::Result;
use std::collections::BTreeSet;

use crate::studio::thread_projection::live::PreparedEffect;

use crate::history::{
    HistoryBodyRole, HistoryBusinessRowScope, HistoryEvent, HistoryEventKind, HistoryStore,
    HistoryTimelineRole, HistoryTurnHead, PendingBody,
    body::{BusinessEnvelope, BusinessFactEnvelope},
    pack_bodies,
};

pub(crate) fn millis(at: i64) -> Result<i64> {
    crate::history::milliseconds_from_seconds(at)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

pub(crate) fn turn_event(
    event_id: String,
    turn: &HistoryTurnHead,
    detail: Option<&crate::Turn>,
    recorded_at: i64,
    anchor: bool,
    database_id: &str,
) -> Result<HistoryEvent> {
    let terminal = matches!(
        turn.state,
        crate::history::HistoryTurnState::Completed
            | crate::history::HistoryTurnState::Cancelled
            | crate::history::HistoryTurnState::Failed
            | crate::history::HistoryTurnState::BudgetLimited
    );
    let mut event = HistoryEvent::new(
        event_id,
        if terminal {
            HistoryEventKind::TurnEnded
        } else if anchor && turn.started_at.is_some() {
            HistoryEventKind::TurnStarted
        } else {
            HistoryEventKind::TurnChanged
        },
        HistoryTimelineRole::Hidden,
        recorded_at,
    );
    event.run_id = turn.run_id.clone();
    event.turn_id = Some(turn.turn_id.clone());
    event.row_scope = Some(HistoryBusinessRowScope::Turn);
    event.row_key = Some(format!("turn:{}", turn.turn_id));
    event.occurred_at = if terminal {
        turn.finished_at
    } else {
        turn.started_at
    };
    let mut head = turn.clone();
    let mut manifest = Vec::new();
    if let Some(detail) = detail {
        head.detail_event_id = Some(event.event_id.clone());
        manifest = pack_bodies(
            &mut event,
            vec![PendingBody::new(
                "turn_detail",
                HistoryBodyRole::CanonicalPayload,
                Some("application/json".into()),
                serde_json::to_vec(detail)?,
            )],
            database_id,
        )?;
    }
    event.payload_schema = "anywork.turn/1".into();
    event.payload_json = serde_json::to_string(&BusinessEnvelope {
        head,
        bodies: manifest,
    })?;
    event.is_anchor = anchor;
    Ok(event)
}

#[derive(Clone, Copy)]
pub(crate) struct BatchWriteContext<'a> {
    pub(crate) recorded_at: i64,
    pub(crate) anchor: bool,
    pub(crate) database_id: &'a str,
}

pub(crate) fn source_event(
    event_id: String,
    source: &crate::history::HistorySourceHead,
    continuation_payload: Option<Vec<u8>>,
    entity_override: Option<&str>,
    run_override: Option<String>,
    turn_override: Option<String>,
    context: BatchWriteContext<'_>,
) -> Result<HistoryEvent> {
    let BatchWriteContext {
        recorded_at,
        anchor,
        database_id,
    } = context;
    let identity = serde_json::to_string(&source.source)?;
    let ended = matches!(&source.lifecycle, crate::ChatSourceLifecycle::Ended { .. });
    let mut event = HistoryEvent::new(
        event_id,
        if ended {
            HistoryEventKind::SourceEnded
        } else {
            HistoryEventKind::SourceStarted
        },
        HistoryTimelineRole::Hidden,
        recorded_at,
    );
    event.source = Some(source.source.clone());
    event.row_scope = Some(HistoryBusinessRowScope::Source);
    event.row_key = Some(format!("source:{identity}"));
    event.occurred_at = source.started_at.or(source.ended_at);
    event.entity_id = entity_override.map(str::to_owned);
    event.run_id = run_override;
    event.turn_id = turn_override;
    let manifest = if let Some(bytes) = continuation_payload {
        pack_bodies(
            &mut event,
            vec![PendingBody::new(
                "payload",
                HistoryBodyRole::CanonicalPayload,
                Some("application/json".into()),
                bytes,
            )],
            database_id,
        )?
    } else {
        Vec::new()
    };
    event.payload_schema = "anywork.source/1".into();
    event.payload_json = serde_json::to_string(&BusinessEnvelope {
        head: source.clone(),
        bodies: manifest,
    })?;
    event.is_anchor = anchor;
    Ok(event)
}

pub(crate) fn run_event(run: &str, recorded_at: i64) -> Result<HistoryEvent> {
    let mut event = HistoryEvent::new(
        format!("run:{run}:started"),
        HistoryEventKind::RunStarted,
        HistoryTimelineRole::Hidden,
        recorded_at,
    );
    event.run_id = Some(run.to_owned());
    event.payload_schema = "anywork.business/1".into();
    event.payload_json = serde_json::to_string(&BusinessFactEnvelope {
        fact_type: "run_started".into(),
        data: None,
        bodies: Vec::new(),
    })?;
    Ok(event)
}

pub(crate) fn delivery_event(
    thread_id: &str,
    prefix: &str,
    message_id: &str,
    payload: String,
    run: pl_core::thread::current::RuntimeEpoch,
    context: BatchWriteContext<'_>,
) -> Result<HistoryEvent> {
    let BatchWriteContext {
        recorded_at,
        anchor,
        database_id,
    } = context;
    let kind = match prefix {
        "parent_report" => HistoryEventKind::ParentReportRecorded,
        _ => HistoryEventKind::ReviewDeliveryRecorded,
    };
    let mut event = HistoryEvent::new(
        format!("{prefix}:{message_id}"),
        kind,
        HistoryTimelineRole::Hidden,
        recorded_at,
    );
    event.run_id = Some(run.to_string());
    event.message_id = Some(message_id.to_owned());
    event.source = Some(crate::studio::history_delivery::source(thread_id, prefix));
    let payload = pl_core::context::OpaquePayload::new(
        match prefix {
            "parent_report" => "pl.studio.parent-report",
            _ => "pl.studio.review-delivery",
        },
        1,
        payload,
    )?;
    let manifest = pack_bodies(
        &mut event,
        vec![PendingBody::new(
            "business_fact",
            HistoryBodyRole::CanonicalPayload,
            Some("application/json".into()),
            serde_json::to_vec(&payload)?,
        )],
        database_id,
    )?;
    event.payload_schema = "anywork.business/1".into();
    event.payload_json = serde_json::to_string(&BusinessFactEnvelope {
        fact_type: prefix.to_owned(),
        data: None,
        bodies: manifest,
    })?;
    event.is_anchor = anchor;
    Ok(event)
}

/// Encodes one committed effect without consulting the desktop catalog or live feed.
pub(in crate::studio) async fn prepare_effect_events(
    history: &HistoryStore,
    prepared: &PreparedEffect,
    effect: &pl_core::thread::ThreadEffectBatch,
    recorded_at: i64,
    run: &str,
    local_anchors: &mut BTreeSet<String>,
) -> Result<Vec<HistoryEvent>> {
    let database_id = history.database_id();
    let mut events = Vec::new();
    // Resolve every anchor predicate before allocating body IDs. Cancellation can then occur only
    // before this stage's immutable producer bytes exist; once they exist they are retained below.
    let mut turn_anchors = Vec::with_capacity(prepared.history_turns.len());
    for turn in prepared.history_turns.iter() {
        let row = format!("turn:{}", turn.turn_id);
        let anchor = !local_anchors.contains(&row) && !history.anchor_exists(&row).await?;
        turn_anchors.push(anchor);
        if anchor {
            local_anchors.insert(row);
        }
    }
    let mut source_anchors = Vec::with_capacity(prepared.history_sources.len());
    for source in prepared.history_sources.iter() {
        let identity = serde_json::to_string(&source.source)?;
        let row = format!("source:{identity}");
        let anchor = !local_anchors.contains(&row) && !history.anchor_exists(&row).await?;
        source_anchors.push(anchor);
        if anchor {
            local_anchors.insert(row);
        }
    }

    // 原始受理收据和同一 effect 的其余事实一起提交，不依赖正文投影或桌面父子目录。
    for record in effect.inbox.iter() {
        events.push(crate::history::inbox_receipt_event(
            record,
            Some(run),
            recorded_at,
            database_id,
        )?);
    }
    if let Some(report) = &prepared.parent_report {
        events.push(delivery_event(
            history.thread_id(),
            "parent_report",
            &report.id,
            serde_json::to_string(report)?,
            prepared.run_id,
            BatchWriteContext {
                recorded_at,
                anchor: false,
                database_id,
            },
        )?);
    }
    for fact in prepared.review_delivery.iter() {
        events.push(delivery_event(
            history.thread_id(),
            "review_delivery",
            &fact.message.id,
            serde_json::to_string(fact)?,
            prepared.run_id,
            BatchWriteContext {
                recorded_at,
                anchor: false,
                database_id,
            },
        )?);
    }
    for fact in prepared.retained_resources.iter() {
        events.push(crate::studio::history_resources::observed_event(
            &fact.reference,
            run,
            &fact.call_id,
            fact.turn_id.as_deref(),
            prepared.sequence,
            recorded_at,
            database_id,
        )?);
    }
    for (turn, anchor) in prepared.history_turns.iter().zip(turn_anchors) {
        let event = turn_event(
            format!("turn:{}:{}:{}", run, turn.turn_id, prepared.sequence),
            turn,
            prepared.history_turn_details.get(&turn.turn_id),
            recorded_at,
            anchor,
            database_id,
        )?;
        events.push(event);
    }
    for (index, (source, anchor)) in prepared
        .history_sources
        .iter()
        .zip(source_anchors)
        .enumerate()
    {
        let (continuation_payload, entity_override, run_override, turn_override) =
            if let crate::HistorySource::Operation { operation_id } = &source.source
                && let Some(operation) = effect
                    .continuations
                    .iter()
                    .find(|operation| &operation.request.operation_id == operation_id)
            {
                let payload = pl_core::context::OpaquePayload::new(
                    "pl.core.resume-operation",
                    1,
                    serde_json::to_string(operation)?,
                )?;
                (
                    Some(serde_json::to_vec(&payload)?),
                    Some(operation_id.as_str()),
                    Some(operation.acceptance_epoch.to_string()),
                    Some(operation.turn_id.clone()),
                )
            } else {
                (None, None, None, None)
            };
        let event = source_event(
            format!("source:{run}:{}:{index}", prepared.sequence),
            source,
            continuation_payload,
            entity_override,
            run_override,
            turn_override,
            BatchWriteContext {
                recorded_at,
                anchor,
                database_id,
            },
        )?;
        events.push(event);
    }
    events.extend(prepared.history_events.iter().cloned());
    Ok(events)
}
