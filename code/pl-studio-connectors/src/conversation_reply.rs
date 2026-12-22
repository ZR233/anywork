//! Maps Core live previews and committed steps onto a platform reply.
use any_agent::thread::{AttemptOutcome, CoreEvent, CoreLiveEvent, LoopEventSubscription};
use anyhow::Result;
use std::{collections::BTreeMap, future::Future, time::Duration};
use tokio_util::sync::CancellationToken;

use crate::port::ReplyStream;

pub async fn observe_turn<T>(
    turn: impl Future<Output = Result<T>>,
    events: LoopEventSubscription,
    stream: &mut impl ReplyStream,
) -> Result<T> {
    let completed = CancellationToken::new();
    let previews = observe_previews(events, stream, &completed);
    tokio::pin!(turn, previews);
    tokio::select! {
        biased;
        result = &mut turn => {
            completed.cancel();
            // Let an in-flight platform request settle before the caller can send the final reply.
            previews.await;
            result
        }
        () = &mut previews => turn.await,
    }
}

async fn observe_previews(
    mut events: LoopEventSubscription,
    stream: &mut impl ReplyStream,
    completed: &CancellationToken,
) {
    let mut segments = BTreeMap::<String, String>::new();
    let mut attempt = String::new();
    let mut dirty = false;
    let mut ticks = tokio::time::interval(Duration::from_millis(200));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            () = completed.cancelled() => return,
            _ = ticks.tick(), if dirty => {
                dirty = false;
                let preview = segments.values().map(String::as_str).collect::<Vec<_>>().join("\n");
                if let Err(error) = stream.update_preview(&preview).await {
                    tracing::debug!(%error, "connector preview update failed");
                }
            }
            item = events.receiver.recv() => {
                let batch = match item {
                    Ok(batch) => batch,
                    // `resync()` returns false once the Owner is closed; on `Lagged` it
                    // atomically re-registers and refreshes the authoritative baseline cut.
                    Err(_) => {
                        if !events.resync() {
                            return;
                        }
                        rebuild_preview(&events, &mut segments, &mut attempt, &mut dirty);
                        continue;
                    }
                };
                if batch.is_resync_required() || batch.runtime_epoch != events.runtime_epoch {
                    if !events.resync() {
                        return;
                    }
                    rebuild_preview(&events, &mut segments, &mut attempt, &mut dirty);
                    continue;
                }
                if batch.event_seq <= events.last_event_seq {
                    continue;
                }
                events.last_event_seq = batch.event_seq;
                for event in &batch.events {
                    if completed.is_cancelled() {
                        return;
                    }
                    match event {
                        CoreEvent::Live(CoreLiveEvent::TextStreamDelta {attempt_id, item_id, text, replace, ..}) => {
                            if attempt != *attempt_id {
                                segments.clear();
                                attempt.clone_from(attempt_id);
                            }
                            let current = segments.entry(item_id.clone()).or_default();
                            if *replace {
                                current.clear();
                            }
                            current.push_str(text);
                            dirty = true;
                        }
                        CoreEvent::Durable(commit)
                            if commit.attempt.as_ref().is_some_and(|step|
                                matches!(&step.outcome, AttemptOutcome::Committed(output) if !output.tool_calls.is_empty())) =>
                        {
                            segments.clear();
                            dirty = false;
                            if let Err(error) = stream.reset_preview().await {
                                tracing::debug!(%error, "connector preview reset failed");
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn rebuild_preview(
    events: &LoopEventSubscription,
    segments: &mut BTreeMap<String, String>,
    attempt: &mut String,
    dirty: &mut bool,
) {
    segments.clear();
    attempt.clear();
    *dirty = false;
    for event in events.live_baseline() {
        if let CoreLiveEvent::TextStreamDelta {
            attempt_id,
            item_id,
            text,
            replace,
            ..
        } = event
        {
            if *attempt != attempt_id {
                segments.clear();
                *attempt = attempt_id;
            }
            let current = segments.entry(item_id).or_default();
            if replace {
                current.clear();
            }
            current.push_str(&text);
            *dirty = true;
        }
    }
}
