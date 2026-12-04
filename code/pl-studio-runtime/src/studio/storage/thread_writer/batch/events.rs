//! Canonical History event bodies for the facts owned by one prepared effect.

use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use crate::studio::{
    storage::tool_task,
    thread_projection::{live::PreparedEffect, order::tool_id},
};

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
    run: any_agent::thread::current::RuntimeEpoch,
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
    let payload = any_agent::context::OpaquePayload::new(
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

async fn repair_turn(
    history: &HistoryStore,
    prior_events: &[std::sync::Arc<[HistoryEvent]>],
    call_id: &str,
) -> Result<String> {
    // The original can precede the repair in this same atomic prefix. The writer must not
    // wait for that prefix to become durable while it is preparing the transaction.
    let original_id = tool_id(call_id);
    if let Some(turn_id) = prior_events
        .iter()
        .flat_map(|segment| segment.iter())
        .find(|event| {
            event.event_id == original_id
                && event.kind == HistoryEventKind::ToolCompleted
                && event.call_id.as_deref() == Some(call_id)
        })
        .and_then(|event| event.turn_id.as_ref())
    {
        return Ok(turn_id.clone());
    }
    let reader = history.reader();
    let saved = tool_task::read_by_call(&reader, call_id).await;
    reader.close().await;
    Ok(saved?
        .with_context(|| format!("missing original task result for archive repair of `{call_id}`"))?
        .task
        .turn_id)
}

/// Builds storage-owned rows that precede the effect’s already prepared completion events.
pub(in crate::studio) async fn prepare_effect_events(
    history: &HistoryStore,
    prepared: &PreparedEffect,
    effect: &any_agent::thread::ThreadEffectBatch,
    recorded_at: i64,
    run: &str,
    local_anchors: &mut BTreeSet<String>,
    prior_events: &[std::sync::Arc<[HistoryEvent]>],
) -> Result<Vec<HistoryEvent>> {
    let database_id = history.database_id();
    let mut events = Vec::new();
    // Resolve original identities and anchor predicates before allocating body IDs.
    let mut repaired_turns = BTreeMap::new();
    for fact in prepared
        .retained_resources
        .iter()
        .filter(|fact| fact.turn_id.is_none())
    {
        if let Entry::Vacant(entry) = repaired_turns.entry(fact.call_id.as_str())
            && effect
                .delivery_repairs
                .iter()
                .any(|repair| repair.call_id == fact.call_id)
        {
            entry.insert(repair_turn(history, prior_events, &fact.call_id).await?);
        }
    }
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
        let turn_id = fact.turn_id.as_deref().or_else(|| {
            repaired_turns
                .get(fact.call_id.as_str())
                .map(String::as_str)
        });
        let captures = effect
            .process_capture_repairs
            .iter()
            .filter(|capture| {
                capture.call_id == fact.call_id && capture.reference == fact.reference
            })
            .collect::<Vec<_>>();
        events.push(crate::studio::history_resources::observed_event(
            (&fact.reference, &captures),
            run,
            &fact.call_id,
            turn_id,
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
                let payload = any_agent::context::OpaquePayload::new(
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
    Ok(events)
}
