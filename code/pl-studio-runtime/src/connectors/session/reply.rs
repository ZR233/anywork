//! Maps Core live previews and committed steps onto a platform reply.
use anyhow::{Result, ensure};
use pl_core::{
    context::ContextContent,
    thread::{
        AttemptOutcome, CoreEvent, CoreLiveEvent, LoopEventSubscription, TurnCompletion,
        TurnOutcome,
    },
};
use std::{collections::BTreeMap, future::Future, time::Duration};

pub(crate) trait ReplyStream {
    async fn update_preview(&mut self, text: &str) -> Result<()>;
    async fn reset_preview(&mut self) -> Result<()>;
    async fn finish(&mut self, text: &str) -> Result<()>;
    async fn fail(&mut self) -> Result<()>;
}

pub(crate) async fn observe_turn(
    turn: impl Future<Output = Result<TurnCompletion>>,
    mut events: LoopEventSubscription,
    stream: &mut impl ReplyStream,
) -> Result<String> {
    tokio::pin!(turn);
    let mut segments = BTreeMap::<String, String>::new();
    let mut attempt = String::new();
    let mut dirty = false;
    let mut observing = true;
    let mut ticks = tokio::time::interval(Duration::from_millis(200));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let completed = loop {
        tokio::select! {
            biased;
            completed = &mut turn => break completed,
            _ = ticks.tick(), if dirty => {
                dirty = false;
                let preview = segments.values().map(String::as_str).collect::<Vec<_>>().join("\n");
                if let Err(error) = stream.update_preview(&preview).await {
                    tracing::debug!(%error, "connector preview update failed");
                }
            }
            item = events.receiver.recv(), if observing => {
                let batch = match item {
                    Ok(batch) => batch,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        segments.clear();
                        attempt.clear();
                        dirty = false;
                        // A gap loses a preview prefix. Continue directly to the canonical final.
                        observing = false;
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        observing = false;
                        continue;
                    }
                };
                for event in &batch.events {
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
                            if commit.export.effect.attempt.as_ref().is_some_and(|step|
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
    }?;
    ensure!(
        completed.outcome == TurnOutcome::Completed,
        "connector turn did not complete"
    );
    let text = completed
        .last_output
        .content
        .iter()
        .filter_map(|content| match content {
            ContextContent::Text { text } => Some(text.as_ref()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    ensure!(
        !text.trim().is_empty(),
        "connector turn produced no final text"
    );
    Ok(text)
}
