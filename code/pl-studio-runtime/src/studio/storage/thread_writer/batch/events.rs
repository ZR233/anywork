//! Canonical History event bodies for the facts owned by one prepared effect.

use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use crate::studio::{
    storage::tool_task,
    thread_projection::{live::PreparedEffect, order::tool_id},
};

use crate::history::{
    BusinessFactEnvelope, HistoryBusinessRowScope, HistoryEvent, HistoryEventKind, HistoryStore,
    HistoryTimelineRole, HistoryTurnHead,
};
use crate::resource_store::{FileResourceStore, ResourceContentRef, same_archived_bytes};
use serde_json::{Value, json};

pub(crate) async fn store_json(
    resources: &FileResourceStore,
    bytes: Vec<u8>,
) -> Result<ResourceContentRef> {
    let resources = resources.clone();
    tokio::task::spawn_blocking(move || -> Result<_> {
        resources
            .store_bytes_if_non_empty(&bytes, "application/json")?
            .context("serialized history material was empty")
    })
    .await?
}

pub(crate) fn millis(at: i64) -> Result<i64> {
    crate::history::milliseconds_from_seconds(at)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

async fn turn_event(
    event_id: String,
    turn: &HistoryTurnHead,
    detail: Option<&crate::Turn>,
    recorded_at: i64,
    anchor: bool,
    resources: &FileResourceStore,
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
    let detail_ref = if let Some(detail) = detail {
        head.detail_event_id = Some(event.event_id.clone());
        Some(store_json(resources, serde_json::to_vec(detail)?).await?)
    } else {
        None
    };
    event.payload_schema = "anywork.turn/1".into();
    let mut payload = json!({"head": head});
    if let Some(reference) = detail_ref {
        payload["content"] = json!({"turn_detail": reference});
    }
    event.payload_json = serde_json::to_string(&payload)?;
    event.is_anchor = anchor;
    Ok(event)
}

#[derive(Clone, Copy)]
pub(crate) struct BatchWriteContext<'a> {
    pub(crate) recorded_at: i64,
    pub(crate) anchor: bool,
    pub(crate) resources: &'a FileResourceStore,
}

async fn source_event(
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
        resources,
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
    let mut payload = json!({"head": source});
    if let Some(bytes) = continuation_payload {
        payload["content"] = json!({"payload": store_json(resources, bytes).await?});
    }
    event.payload_schema = "anywork.source/1".into();
    event.payload_json = serde_json::to_string(&payload)?;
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
        fields: Default::default(),
    })?;
    Ok(event)
}

async fn delivery_event(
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
        resources,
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
    let reference = store_json(resources, serde_json::to_vec(&payload)?).await?;
    event.payload_schema = "anywork.business/1".into();
    event.payload_json = serde_json::to_string(&json!({"type": prefix, "deliveryRef": reference}))?;
    event.is_anchor = anchor;
    Ok(event)
}

async fn repair_turn(
    history: &HistoryStore,
    resources: &FileResourceStore,
    prior_events: &[std::sync::Arc<[HistoryEvent]>],
    current: &[HistoryEvent],
    call_id: &str,
) -> Result<String> {
    // The original can precede the repair in this same atomic prefix. The writer must not
    // wait for that prefix to become durable while it is preparing the transaction.
    let original_id = tool_id(call_id);
    if let Some(turn_id) = prior_events
        .iter()
        .flat_map(|segment| segment.iter())
        .chain(current)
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
    let saved = tool_task::read_by_call(&reader, resources, call_id).await;
    reader.close().await;
    Ok(saved?
        .with_context(|| format!("missing original task result for archive repair of `{call_id}`"))?
        .task
        .turn_id)
}

/// Storage and the uncommitted prefix visible while freezing a batch.
pub(super) struct EffectPreparationContext<'a> {
    pub(super) history: &'a HistoryStore,
    pub(super) resources: &'a FileResourceStore,
    pub(super) local_anchors: &'a mut BTreeSet<String>,
    pub(super) prior_events: &'a [std::sync::Arc<[HistoryEvent]>],
}

/// Builds storage-owned rows that precede the effect’s already prepared completion events.
pub(super) async fn prepare_effect_events(
    context: EffectPreparationContext<'_>,
    prepared: &PreparedEffect,
    effect: &any_agent::thread::ThreadEffectBatch,
    recorded_at: i64,
    run: &str,
) -> Result<Vec<HistoryEvent>> {
    let EffectPreparationContext {
        history,
        resources,
        local_anchors,
        prior_events,
    } = context;
    let mut events = Vec::new();
    // Resolve original identities and anchor predicates before publishing resources.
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
            entry.insert(
                repair_turn(
                    history,
                    resources,
                    prior_events,
                    &prepared.history_events,
                    &fact.call_id,
                )
                .await?,
            );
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
        events.push(
            delivery_event(
                history.thread_id(),
                "parent_report",
                &report.id,
                serde_json::to_string(report)?,
                prepared.run_id,
                BatchWriteContext {
                    recorded_at,
                    anchor: false,
                    resources,
                },
            )
            .await?,
        );
    }
    for fact in prepared.review_delivery.iter() {
        events.push(
            delivery_event(
                history.thread_id(),
                "review_delivery",
                &fact.message.id,
                serde_json::to_string(fact)?,
                prepared.run_id,
                BatchWriteContext {
                    recorded_at,
                    anchor: false,
                    resources,
                },
            )
            .await?,
        );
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
                capture.call_id == fact.call_id
                    && same_archived_bytes(&capture.reference, &fact.reference)
            })
            .collect::<Vec<_>>();
        events.push(
            crate::studio::history_resources::observed_event(
                (&fact.reference, &captures),
                run,
                &fact.call_id,
                turn_id,
                prepared.sequence,
                recorded_at,
                resources,
            )
            .await?,
        );
    }
    for (turn, anchor) in prepared.history_turns.iter().zip(turn_anchors) {
        let event = turn_event(
            format!("turn:{}:{}:{}", run, turn.turn_id, prepared.sequence),
            turn,
            prepared.history_turn_details.get(&turn.turn_id),
            recorded_at,
            anchor,
            resources,
        )
        .await?;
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
                resources,
            },
        )
        .await?;
        events.push(event);
    }
    let resources = resources.clone();
    let drafts = prepared.history_events.clone();
    let tasks = effect.tasks.clone();
    let deliveries = effect.deliveries.clone();
    events.extend(
        tokio::task::spawn_blocking(move || -> Result<Vec<_>> {
            let mut events = Vec::with_capacity(drafts.len());
            for draft in drafts.iter() {
                let mut event = draft.clone();
                let mut payload: Value = serde_json::from_str(&draft.payload_json)?;
                let delivery = event
                    .call_id
                    .as_deref()
                    .and_then(|call| deliveries.iter().find(|delivery| delivery.call_id == call));
                if let Some(delivery) = delivery
                    && event.kind == HistoryEventKind::ToolCompleted
                    && let Some(task) = tasks.iter().find(|task| task.call_id == delivery.call_id)
                {
                    payload["receiptRef"] = serde_json::to_value(tool_task::store_receipt(
                        &resources, task, delivery,
                    )?)?;
                }
                crate::studio::runtime::chat_item::publish_event_resources(
                    &resources,
                    event.tool_name.as_deref().unwrap_or_default(),
                    &mut payload,
                    delivery,
                )?;
                event.payload_json = serde_json::to_string(&payload)?;
                events.push(event);
            }
            Ok(events)
        })
        .await??,
    );
    Ok(events)
}
