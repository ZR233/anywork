//! Private scheduling and append-only history candidates over the original reliable queue.
//!
//! The queue still owns Core admission pressure and shutdown ordering. At a selected cut it
//! writes each prepared effect to the append-only History database. The Current writer owns
//! its separate checkpoint and acknowledgement.

use super::*;
use crate::history::HistoryEvent;
use std::collections::BTreeSet;

pub(crate) mod events;

pub(crate) use events::{
    BatchWriteContext, delivery_event, millis, run_event, source_event, turn_event,
};

/// Local acknowledgement of one durable append-only history cut.
pub(in crate::studio) struct CommittedBatch {
    database_id: String,
}

impl CommittedBatch {
    pub(in crate::studio) fn database_id(&self) -> &str {
        &self.database_id
    }
}

const WINDOW: Duration = Duration::from_millis(20);
const MAX_EFFECTS: usize = 64;
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Debug)]
pub(super) struct FrozenBatch {
    count: usize,
    usage: UsageSummary,
    events: Option<Arc<[HistoryEvent]>>,
}

pub(super) struct Effect {
    pub(super) sequence: u64,
    pub(super) write: Arc<HistoryExport>,
    pub(super) prepared: Arc<PreparedEffect>,
    bytes: u64,
}

pub(super) enum Selection {
    Idle,
    Wait(Instant),
    Ready(Vec<Effect>),
}

pub(super) fn select(
    progress: &mut Progress,
    now: Instant,
    process_bytes: u64,
    resident_pressure: bool,
) -> Selection {
    let Some(head) = progress.effects.front() else {
        return Selection::Idle;
    };
    if head.prepared.is_none() {
        return Selection::Idle;
    }
    if progress.in_flight.is_none() {
        let mut count = 0;
        let mut bytes = 0_u64;
        let mut gap = false;
        let mut last = head.sequence;
        let flushing = progress.flush_target > progress.durable;
        for effect in &progress.effects {
            if effect.prepared.is_none()
                || (count > 0 && last.checked_add(1) != Some(effect.sequence))
            {
                gap = true;
                break;
            }
            if count > 0 && bytes.saturating_add(effect.bytes) > MAX_BYTES {
                break;
            }
            count += 1;
            bytes = bytes.saturating_add(effect.bytes);
            last = effect.sequence;
            if count == MAX_EFFECTS
                || bytes >= MAX_BYTES
                || (flushing && last >= progress.flush_target)
            {
                break;
            }
        }
        let deadline = head.admitted_at + WINDOW;
        let pressure = resident_pressure
            || progress.pressure_paused
            || progress.fault == Some(crate::HistoryFault::QueueFull)
            || progress.effects.len() >= MAX_HISTORY_BATCHES
            || progress.effect_bytes >= MAX_HISTORY_THREAD_BYTES
            || process_bytes >= MAX_HISTORY_PROCESS_BYTES;
        if !gap
            && count == progress.effects.len()
            && count < MAX_EFFECTS
            && bytes < MAX_BYTES
            && !flushing
            && !pressure
            && !progress.retry_requested
            && now < deadline
        {
            return Selection::Wait(deadline);
        }
        progress.in_flight = Some(FrozenBatch {
            count,
            usage: progress.usage.clone(),
            events: None,
        });
    }
    let frozen = progress.in_flight.as_ref().expect("selected a batch");
    let selected: Vec<_> = progress
        .effects
        .iter()
        .take(frozen.count)
        .map(|effect| Effect {
            sequence: effect.sequence,
            write: effect.write.clone(),
            prepared: effect
                .prepared
                .as_ref()
                .expect("frozen prepared prefix")
                .clone(),
            bytes: effect.bytes,
        })
        .collect();
    Selection::Ready(selected)
}

async fn freeze_batch(
    inner: &Inner,
    history: &HistoryStore,
    effects: &[Effect],
) -> Result<Arc<[HistoryEvent]>> {
    let previous = lock_progress(inner)
        .in_flight
        .as_ref()
        .context("history prefix was not selected")?
        .events
        .clone();
    if let Some(events) = previous {
        return Ok(events);
    }
    let mut events = Vec::new();
    let mut runs = BTreeSet::new();
    let mut anchors = BTreeSet::new();
    for effect in effects {
        let run = effect.prepared.run_id.to_string();
        let recorded_at = millis(effect.prepared.committed_at)?;
        if runs.insert(run.clone()) {
            events.push(run_event(&run, recorded_at)?);
        }
        events.extend(
            prepare_basic_events(inner, history, effect, recorded_at, &run, &mut anchors).await?,
        );
    }
    let events: Arc<[HistoryEvent]> = events.into();
    lock_progress(inner)
        .in_flight
        .as_mut()
        .context("history prefix was not selected")?
        .events = Some(events.clone());
    Ok(events)
}

async fn prepare_basic_events(
    inner: &Inner,
    history: &HistoryStore,
    effect: &Effect,
    recorded_at: i64,
    run: &str,
    local_anchors: &mut BTreeSet<String>,
) -> Result<Vec<HistoryEvent>> {
    let prepared = &effect.prepared;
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

    if let Some(report) = &prepared.parent_report {
        events.push(delivery_event(
            &inner.thread.id,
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
            &inner.thread.id,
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
                    .write
                    .effect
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

pub(super) async fn persist(inner: &Inner, effects: &[Effect]) -> Result<HistoryStore> {
    ensure!(!effects.is_empty(), "cannot persist an empty history batch");
    let started = Instant::now();
    let mut summary = {
        let progress = lock_progress(inner);
        ensure!(
            progress
                .in_flight
                .as_ref()
                .is_some_and(|batch| batch.count == effects.len()),
            "history effects changed after the prefix was frozen"
        );
        progress
            .in_flight
            .as_ref()
            .map_or_else(|| progress.usage.clone(), |batch| batch.usage.clone())
    };
    for effect in effects {
        let projected = &effect.prepared;
        ensure!(
            projected.sequence == effect.sequence
                && projected.accounting.sequence == effect.sequence
                && projected.accounting.thread_id == inner.thread.id,
            "prepared history batch {} has inconsistent handoff identities",
            effect.sequence
        );
        projected.accounting.fold_into(&mut summary);
    }
    {
        let mut progress = lock_progress(inner);
        progress.in_flight_bytes = effects.iter().map(|effect| effect.bytes).sum();
        report(inner, &progress);
    }

    let history = history_store(inner).await?;
    let database_id = history.database_id().to_owned();
    let database_started = Instant::now();
    lock_progress(inner).enter_stage(Some(HistoryStage::SqlCommit), database_started);
    let committed: Result<()> = async {
        let events = freeze_batch(inner, &history, effects).await?;
        history.accept_batch(&events).await?;
        Ok(())
    }
    .await;
    let database_elapsed_us = database_started.elapsed().as_micros() as u64;
    {
        let mut progress = lock_progress(inner);
        if let Err(error) = &committed {
            inner.channel.diagnose(
                &progress,
                Instant::now(),
                "history_store",
                crate::HistoryFault::WriteFailed,
                &safe_error_reasons(error),
            );
        }
        progress.enter_stage(Some(HistoryStage::WriterQueue), Instant::now());
    }
    if let Err(error) = committed {
        tracing::debug!(
            target: "conversation_work",
            thread_id = inner.thread.id,
            batch_effects = effects.len(),
            prepared_elapsed_us = database_started.duration_since(started).as_micros() as u64,
            database_elapsed_us,
            success = false,
            error = %error,
            "append-only history batch"
        );
        return Err(error);
    }

    let confirmation_started = Instant::now();
    inner
        .conversation
        .confirm_committed(&CommittedBatch { database_id })?;
    {
        let mut progress = lock_progress(inner);
        if summary.applied_sequence >= progress.usage.applied_sequence {
            inner
                .store
                .thread_persistence()
                .set_usage(&inner.thread.id, summary.clone());
            progress.usage = summary;
        }
    }
    inner
        .channel
        .order_index
        .confirm_saved(effects.last().expect("nonempty batch").sequence);
    let mut progress = lock_progress(inner);
    progress.in_flight_bytes = 0;
    report(inner, &progress);
    tracing::debug!(
        target: "conversation_work",
        thread_id = inner.thread.id,
        batch_effects = effects.len(),
        first_effect = effects.first().expect("nonempty batch").sequence,
        last_effect = effects.last().expect("nonempty batch").sequence,
        prepared_elapsed_us = database_started.duration_since(started).as_micros() as u64,
        database_elapsed_us,
        confirmation_elapsed_us = confirmation_started.elapsed().as_micros() as u64,
        success = true,
        "append-only history batch"
    );
    Ok(history)
}
