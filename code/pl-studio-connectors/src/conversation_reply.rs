//! Maps Core live previews and committed steps onto a platform reply.
use any_agent::thread::{CoreEvent, CoreLiveEvent, LoopEventSubscription};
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
    let mut displayed = false;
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
                } else {
                    displayed = true;
                }
            }
            item = events.receiver.recv() => {
                let batch = match item {
                    Ok(batch) => batch,
                    // `resync()` returns false once the Owner is closed; on `Lagged` it
                    // atomically re-registers and refreshes the authoritative baseline cut.
                    Err(_) => {
                        if !apply_resync(&mut events, stream, &mut segments, &mut attempt, &mut dirty, &mut displayed).await {
                            return;
                        }
                        continue;
                    }
                };
                if batch.commit_has_tool_calls {
                    segments.clear();
                    dirty = false;
                    displayed = false;
                    if let Err(error) = stream.reset_preview().await {
                        tracing::debug!(%error, "connector preview reset failed");
                    }
                }
                if batch.is_resync_required() || batch.runtime_epoch != events.runtime_epoch {
                    if !apply_resync(&mut events, stream, &mut segments, &mut attempt, &mut dirty, &mut displayed).await {
                        return;
                    }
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
                    if let CoreEvent::Live(CoreLiveEvent::TextStreamDelta {
                        attempt_id,
                        item_id,
                        text,
                        replace,
                        ..
                    }) = event
                    {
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
                }
            }
        }
    }
}

/// Rebuilds preview state from the authoritative Owner cut after `Lagged`, `resync_required`,
/// or epoch mismatch. Returns `false` if the Owner has closed.
///
/// Clears any already-displayed external preview when the authoritative cut has no active model
/// text (for example after entering a tool phase and missing the durable tool-call reset), and
/// replaces immediately when recovering across an attempt change or over previously shown text.
async fn apply_resync(
    events: &mut LoopEventSubscription,
    stream: &mut impl ReplyStream,
    segments: &mut BTreeMap<String, String>,
    attempt: &mut String,
    dirty: &mut bool,
    displayed: &mut bool,
) -> bool {
    if !events.resync() {
        return false;
    }
    let previous_attempt = attempt.clone();
    rebuild_preview(events, segments, attempt, dirty);
    if segments.is_empty() {
        if *displayed {
            *displayed = false;
            if let Err(error) = stream.reset_preview().await {
                tracing::debug!(%error, "connector preview reset failed after resync");
            }
        }
    } else if *displayed || (!previous_attempt.is_empty() && *attempt != previous_attempt) {
        *dirty = false;
        let preview = segments
            .values()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        if let Err(error) = stream.update_preview(&preview).await {
            tracing::debug!(%error, "connector preview replace failed after resync");
        } else {
            *displayed = true;
        }
    }
    true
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

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::{
        model::{
            ActiveModelProgress, AggregateChannel, DynModelSession, ModelError, ModelFailureKind,
            ModelProgress, ModelRequest, ModelSession, ObservedPart, ObservedPartIdentity,
            PreparedModelCall,
        },
        thread::AgentHost,
    };
    use std::sync::Arc;
    use tokio::sync::{Notify, mpsc};

    #[derive(Default)]
    struct RecordingStream {
        updates: Vec<String>,
        resets: usize,
    }

    impl ReplyStream for RecordingStream {
        async fn update_preview(&mut self, text: &str) -> Result<()> {
            self.updates.push(text.to_owned());
            Ok(())
        }

        async fn reset_preview(&mut self) -> Result<()> {
            self.resets += 1;
            self.updates.clear();
            Ok(())
        }

        async fn finish(&mut self, _text: &str) -> Result<()> {
            Ok(())
        }

        async fn fail(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[derive(Clone)]
    struct GateModel {
        gate: Arc<Notify>,
        started: Arc<mpsc::UnboundedSender<String>>,
    }

    impl ModelSession for GateModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> std::result::Result<PreparedModelCall, ModelError> {
            let gate = Arc::clone(&self.gate);
            let started = self.started.clone();
            let attempt_id = request.attempt_id.clone();
            Ok(PreparedModelCall::new(async move {
                let _ = started.send(attempt_id);
                gate.notified().await;
                Err(ModelError {
                    context_recovery: None,
                    kind: ModelFailureKind::Cancelled,
                    details: None,
                    usage: Box::default(),
                    source: None,
                })
            }))
        }

        async fn close(&mut self) -> std::result::Result<(), ModelError> {
            Ok(())
        }
    }

    fn text_progress_snapshot(attempt_id: &str, text: &str) -> any_agent::thread::ThreadSnapshot {
        any_agent::thread::ThreadSnapshot {
            model_progress: Some(ActiveModelProgress {
                attempt_id: attempt_id.into(),
                progress: ModelProgress::new(
                    1,
                    vec![
                        ObservedPart::new(ObservedPartIdentity::Aggregate {
                            channel: AggregateChannel::Text,
                        })
                        .appended(text),
                    ],
                ),
            }),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn resync_with_empty_cut_resets_previously_displayed_preview() -> Result<()> {
        let (tx, _rx) = mpsc::unbounded_channel();
        let host = AgentHost::start_current(
            "resync-empty".into(),
            Some(DynModelSession::new(GateModel {
                gate: Arc::new(Notify::new()),
                started: Arc::new(tx),
            })),
        )?;
        let mut events = host.subscribe_events();
        let mut stream = RecordingStream::default();
        let mut segments = BTreeMap::from([("item-1".to_owned(), "stale preview".to_owned())]);
        let mut attempt = "att-1".to_owned();
        let mut dirty = false;
        let mut displayed = true;
        stream.update_preview("stale preview").await?;

        // Authoritative Owner cut has no active model progress (e.g., entered tool phase).
        let alive = apply_resync(
            &mut events,
            &mut stream,
            &mut segments,
            &mut attempt,
            &mut dirty,
            &mut displayed,
        )
        .await;
        assert!(alive);
        assert!(segments.is_empty());
        assert!(attempt.is_empty());
        assert!(!dirty);
        assert!(!displayed);
        assert_eq!(stream.resets, 1);
        assert!(stream.updates.is_empty());

        // Calling resync again with nothing displayed must NOT spam redundant resets.
        let alive = apply_resync(
            &mut events,
            &mut stream,
            &mut segments,
            &mut attempt,
            &mut dirty,
            &mut displayed,
        )
        .await;
        assert!(alive);
        assert_eq!(stream.resets, 1);

        host.close().await?;
        let alive = apply_resync(
            &mut events,
            &mut stream,
            &mut segments,
            &mut attempt,
            &mut dirty,
            &mut displayed,
        )
        .await;
        assert!(!alive);
        Ok(())
    }

    #[tokio::test]
    async fn resync_across_new_attempt_replaces_preview_without_stale_bleed() -> Result<()> {
        let (tx, _rx) = mpsc::unbounded_channel();
        let host = AgentHost::start_current(
            "resync-new-attempt".into(),
            Some(DynModelSession::new(GateModel {
                gate: Arc::new(Notify::new()),
                started: Arc::new(tx),
            })),
        )?;
        let mut events = host.subscribe_events();
        let mut stream = RecordingStream::default();
        let mut segments = BTreeMap::from([("item-1".to_owned(), "old-att-1".to_owned())]);
        let mut attempt = "att-1".to_owned();
        let mut dirty = false;
        stream.update_preview("old-att-1").await?;

        // Simulate authoritative Owner cut moving to attempt 2 with new text.
        events.view = Arc::new(text_progress_snapshot("att-2", "fresh-att-2"));
        let previous_attempt = attempt.clone();
        rebuild_preview(&events, &mut segments, &mut attempt, &mut dirty);
        assert_eq!(attempt, "att-2");
        assert_ne!(attempt, previous_attempt);
        assert_eq!(
            segments.values().cloned().collect::<Vec<_>>(),
            vec!["fresh-att-2"]
        );
        let preview = segments
            .values()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        stream.update_preview(&preview).await?;
        assert_eq!(
            stream.updates.last().map(String::as_str),
            Some("fresh-att-2")
        );

        host.close().await?;
        Ok(())
    }
}
