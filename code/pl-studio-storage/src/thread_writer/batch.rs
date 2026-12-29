//! Private scheduling and append-only history candidates over the original reliable queue.
//!
//! The queue still owns Core admission pressure and shutdown ordering. At a selected cut it
//! writes each prepared effect to the append-only History database. The Current writer owns
//! its separate checkpoint and acknowledgement.

use super::*;
use crate::history::HistoryEvent;
use std::collections::BTreeSet;

pub(super) mod events;

use events::{EffectPreparationContext, millis, run_event};

const WINDOW: Duration = Duration::from_millis(20);
const MAX_EFFECTS: usize = 64;
const MAX_BYTES: u64 = 1024 * 1024;

// In transaction order: storage-generated events and slices shared with observation.
type EventSegments = Arc<[Arc<[HistoryEvent]>]>;

#[derive(Debug)]
pub(super) struct FrozenBatch {
    count: usize,
    events: Option<EventSegments>,
}

/// The queue and the frozen SQLite prefix share this same immutable handoff.
/// Only a native terminal obligation will consult the original snapshot again.
#[derive(Debug)]
pub(super) struct Effect {
    pub(super) sequence: u64,
    pub(super) effect: Arc<any_agent::thread::ThreadEffectBatch>,
    pub(super) prepared: Arc<PreparedHistoryFacts>,
    original: std::sync::Weak<HistoryExport>,
    terminal: Option<Arc<HistoryExport>>,
    pub(super) execution_id: Option<String>,
    bytes: u64,
}

impl Effect {
    pub(super) fn new(
        original: &Arc<HistoryExport>,
        prepared: Arc<PreparedHistoryFacts>,
        bytes: u64,
    ) -> Self {
        // A writer replacement may freeze this prefix. Use the report format, not the
        // presence of the current writer's projection adapter, to decide what to keep.
        let terminal = prepared
            .parent_report
            .as_ref()
            .filter(|report| {
                report.payload.format() == "pl.studio.turn-report" && report.payload.version() == 3
            })
            .map(|_| Arc::clone(original));
        Self {
            sequence: original.effect.sequence,
            effect: Arc::clone(&original.effect),
            prepared,
            original: Arc::downgrade(original),
            terminal,
            execution_id: original.state.execution.as_ref().map(|run| run.id.clone()),
            bytes,
        }
    }

    pub(super) fn accepts(&self, original: &Arc<HistoryExport>) -> bool {
        // The weak pointer prevents address reuse without retaining the snapshot's contents.
        self.original.as_ptr() == Arc::as_ptr(original)
    }
}

pub(super) enum Selection {
    Idle,
    Wait(Instant),
    Ready(Vec<Arc<Effect>>),
}

pub(super) fn select(progress: &mut Progress, now: Instant) -> Selection {
    let Some(head) = progress.effects.front() else {
        return Selection::Idle;
    };
    if head.prepared().is_none() {
        return Selection::Idle;
    }
    if progress.in_flight.is_none() {
        let mut count = 0;
        let mut bytes = 0_u64;
        let mut gap = false;
        let mut last = head.sequence;
        let cut = progress
            .write_cuts
            .first_key_value()
            .map(|(&sequence, _)| sequence)
            .or_else(|| {
                (progress.flush_target > progress.durable).then_some(progress.flush_target)
            });
        let flushing = cut.is_some();
        for effect in &progress.effects {
            if effect.prepared().is_none()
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
                || cut.is_some_and(|sequence| last >= sequence)
            {
                break;
            }
        }
        let deadline = head.admitted_at + WINDOW;
        if !gap
            && count == progress.effects.len()
            && count < MAX_EFFECTS
            && bytes < MAX_BYTES
            && !flushing
            && !progress.retry_requested
            && now < deadline
        {
            return Selection::Wait(deadline);
        }
        progress.in_flight = Some(FrozenBatch {
            count,
            events: None,
        });
    }
    let frozen = progress.in_flight.as_ref().expect("selected a batch");
    let selected: Vec<_> = progress
        .effects
        .iter()
        .take(frozen.count)
        .map(|queued| Arc::clone(queued.prepared().expect("frozen prepared prefix")))
        .collect();
    Selection::Ready(selected)
}

async fn freeze_batch(
    inner: &Inner,
    history: &HistoryStore,
    effects: &[Arc<Effect>],
) -> Result<EventSegments> {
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
    for (index, effect) in effects.iter().enumerate() {
        let run = effect.prepared.run_id.to_string();
        let recorded_at = millis(effect.prepared.committed_at)?;
        if runs.insert(run.clone()) {
            events.push(Arc::from([run_event(&run, recorded_at)?]));
        }
        let effect_events = events::prepare_effect_events(
            EffectPreparationContext {
                history,
                resources: &inner.resources,
                local_anchors: &mut anchors,
                prior_events: &events,
            },
            &effect.prepared,
            &effect.effect,
            recorded_at,
            &run,
        )
        .await?;
        if !effect_events.is_empty() {
            events.push(Arc::from(effect_events));
        }
        if let Some(projection) = &inner.native_projection
            && let Some(terminal) = &effect.terminal
            && let Some(original) = &effect.prepared.parent_report
            && let Some(obligation) = projection
                .terminal_obligation(
                    original,
                    &terminal.state,
                    effect.prepared.parent_finish.clone(),
                    &inner.resources,
                    recorded_at,
                    effect.prepared.run_id,
                )
                .await?
        {
            events.push(Arc::from([obligation]));
        }
        validate_capture_repairs(
            history,
            &inner.resources,
            effect,
            &effects[..=index],
            &events,
        )
        .await?;
        if inner.retain_inbox_originals {
            let mut originals = Vec::new();
            for record in effect
                .effect
                .inbox
                .iter()
                .filter(|record| !record.is_program_tick() && !record.is_task_completion())
            {
                originals.push(
                    super::delivery::inbox_event(
                        history,
                        &inner.resources,
                        effect.prepared.run_id,
                        record,
                        recorded_at,
                    )
                    .await?,
                );
            }
            if !originals.is_empty() {
                events.push(Arc::from(originals));
            }
        }
    }
    let events: EventSegments = events.into();
    lock_progress(inner)
        .in_flight
        .as_mut()
        .context("history prefix was not selected")?
        .events = Some(events.clone());
    Ok(events)
}

/// Check the true frozen original, including originals earlier in this SQLite prefix.
async fn validate_capture_repairs(
    history: &HistoryStore,
    resources: &crate::resource_store::FileResourceStore,
    effect: &Effect,
    prefix: &[Arc<Effect>],
    frozen: &[Arc<[HistoryEvent]>],
) -> Result<()> {
    let repairs = &effect.effect.process_capture_repairs;
    if repairs.is_empty() {
        return Ok(());
    }
    let reader = history.reader();
    let validated = async {
        for repair in repairs.iter() {
            ensure!(
                effect.effect.delivery_repairs.iter().any(|supplement| {
                    supplement.call_id == repair.call_id
                        && supplement.reference.same_material(&repair.reference)
                }) && effect.prepared.retained_resources.iter().any(|fact| {
                    fact.call_id == repair.call_id
                        && fact.reference.same_material(&repair.reference)
                }),
                "process capture supplement has no matching retained resource fact"
            );
            ensure!(
                prefix
                    .iter()
                    .flat_map(|item| item.effect.process_capture_repairs.iter())
                    .all(|other| other.call_id != repair.call_id
                        || other.stream != repair.stream
                        || other == repair),
                "conflicting process capture repairs in one History transaction"
            );
            let original_id = super::order::tool_id(&repair.call_id);
            let frozen_original = frozen
                .iter()
                .flat_map(|segment| segment.iter())
                .find(|event| event.event_id == original_id);
            let original = match frozen_original {
                Some(event) => {
                    super::tool_task::read_frozen_original(event, resources, &repair.call_id)
                        .await?
                }
                None => super::tool_task::read_by_call(&reader, resources, &repair.call_id)
                    .await?
                    .context("process capture repair lacks its committed original")?,
            };
            repair.validate_saved(&original)?;
            let previous = super::resources::read_capture_repair(
                &reader,
                resources,
                &repair.call_id,
                repair.stream,
            )
            .await?;
            ensure!(
                previous.as_ref().is_none_or(|previous| previous == repair),
                "process capture repair conflicts with its committed predecessor"
            );
        }
        Ok(())
    }
    .await;
    reader.close().await;
    validated
}

pub(super) async fn persist(inner: &Inner, effects: &[Arc<Effect>]) -> Result<()> {
    ensure!(!effects.is_empty(), "cannot persist an empty history batch");
    let started = Instant::now();
    ensure!(
        lock_progress(inner)
            .in_flight
            .as_ref()
            .is_some_and(|batch| batch.count == effects.len()),
        "history effects changed after the prefix was frozen"
    );
    {
        let mut progress = lock_progress(inner);
        progress.in_flight_bytes = effects.iter().map(|effect| effect.bytes).sum();
        report(inner, &progress);
    }

    let history = inner.history.clone();
    let database_started = Instant::now();
    lock_progress(inner).enter_stage(Some(HistoryStage::SqlCommit), database_started);
    let committed: Result<()> = async {
        let events = freeze_batch(inner, &history, effects).await?;
        let sequences = history.accept_segments(&events).await?;
        if let Some(observe) = &inner.channel.tool_observer {
            let tasks = effects
                .iter()
                .flat_map(|effect| effect.effect.tasks.iter())
                .map(|task| (task.call_id.as_str(), task))
                .collect::<std::collections::HashMap<_, _>>();
            for (event, seq) in events
                .iter()
                .flat_map(|segment| segment.iter())
                .zip(sequences)
            {
                if let Some(call_id) = &event.call_id {
                    let task = tasks.get(call_id.as_str()).copied();
                    observe(event, seq, task);
                }
            }
        }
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
                HistoryFault::WriteFailed,
                &safe_error_reasons(error),
            );
        }
        progress.enter_stage(Some(HistoryStage::WriterQueue), Instant::now());
    }
    if let Err(error) = committed {
        tracing::debug!(
            target: "conversation_work",
            thread_id = inner.thread_id,
            batch_effects = effects.len(),
            prepared_elapsed_us = database_started.duration_since(started).as_micros() as u64,
            database_elapsed_us,
            success = false,
            error = %error,
            "append-only history batch"
        );
        return Err(error);
    }

    tracing::debug!(
        target: "conversation_work",
        thread_id = inner.thread_id,
        batch_effects = effects.len(),
        first_effect = effects.first().expect("nonempty batch").sequence,
        last_effect = effects.last().expect("nonempty batch").sequence,
        prepared_elapsed_us = database_started.duration_since(started).as_micros() as u64,
        database_elapsed_us,
        success = true,
        "append-only history batch"
    );
    Ok(())
}
