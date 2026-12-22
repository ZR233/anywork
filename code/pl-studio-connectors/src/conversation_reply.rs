//! Maps Core live previews and committed steps onto a platform reply.
use any_agent::thread::{CoreLiveEvent, LiveUpdate, LoopEventSubscription};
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
    let mut preview = Preview::default();
    let mut ticks = tokio::time::interval(Duration::from_millis(200));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            () = completed.cancelled() => return,
            _ = ticks.tick(), if preview.dirty => preview.flush(stream).await,
            update = events.next_update() => match update {
                Some(LiveUpdate::Reset) => preview.restore(&events, stream).await,
                Some(LiveUpdate::Delta(batch)) => {
                    let foreground = batch.events.iter().filter(|event| batch.is_current_live_source(event));
                    preview.apply(batch.commit_has_tool_calls, foreground, stream).await;
                }
                None => return,
            }
        }
    }
}

#[derive(Default)]
struct Preview {
    segments: BTreeMap<String, String>,
    source: Option<(String, u32)>,
    dirty: bool,
    displayed: bool,
}

impl Preview {
    async fn apply<'a>(
        &mut self,
        committed_tools: bool,
        events: impl IntoIterator<Item = &'a CoreLiveEvent>,
        stream: &mut impl ReplyStream,
    ) {
        // The final model delta precedes the tool commit in the same publication.
        // The commit wins, including over a queued platform refresh.
        if committed_tools {
            self.clear();
            self.reset(stream).await;
            return;
        }
        for event in events {
            self.accept(event);
        }
    }

    async fn restore(&mut self, events: &LoopEventSubscription, stream: &mut impl ReplyStream) {
        let previous = self.source.take();
        self.clear();
        for event in events.live_baseline() {
            self.accept(&event);
        }
        if self.segments.is_empty() {
            if self.displayed {
                self.reset(stream).await;
            }
        } else if self.displayed || (previous.is_some() && previous != self.source) {
            self.flush(stream).await;
        }
    }

    fn accept(&mut self, event: &CoreLiveEvent) {
        let CoreLiveEvent::TextStreamDelta {
            attempt_id,
            generation,
            item_id,
            text,
            replace,
        } = event
        else {
            return;
        };
        if self
            .source
            .as_ref()
            .is_none_or(|(id, gen_id)| id != attempt_id || gen_id != generation)
        {
            self.segments.clear();
            self.source = Some((attempt_id.clone(), *generation));
        }
        let current = self.segments.entry(item_id.clone()).or_default();
        if *replace {
            current.clear();
        }
        current.push_str(text);
        self.dirty = true;
    }

    fn clear(&mut self) {
        self.segments.clear();
        self.source = None;
        self.dirty = false;
    }

    async fn reset(&mut self, stream: &mut impl ReplyStream) {
        if let Err(error) = stream.reset_preview().await {
            tracing::debug!(%error, "connector preview reset failed");
        } else {
            self.displayed = false;
        }
    }

    async fn flush(&mut self, stream: &mut impl ReplyStream) {
        self.dirty = false;
        let preview = self
            .segments
            .values()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        if let Err(error) = stream.update_preview(&preview).await {
            tracing::debug!(%error, "connector preview update failed");
        } else {
            self.displayed = true;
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
    async fn retry_replaces_the_same_item_and_tool_commit_discards_its_tail() {
        let delta = |generation, text: &str| CoreLiveEvent::TextStreamDelta {
            attempt_id: "attempt".into(),
            item_id: "same-item".into(),
            generation,
            text: text.to_owned(),
            replace: false,
        };
        let mut stream = RecordingStream::default();
        let mut preview = Preview::default();
        preview
            .apply(false, &[delta(0, "old"), delta(1, "fresh")], &mut stream)
            .await;
        preview.flush(&mut stream).await;
        assert_eq!(stream.updates, ["fresh"]);
        preview
            .apply(false, &[delta(1, "pending")], &mut stream)
            .await;
        preview.apply(true, &[delta(1, "tail")], &mut stream).await;
        assert_eq!(stream.resets, 1);
        assert!(!preview.dirty);
        assert!(preview.segments.is_empty());
        assert!(stream.updates.is_empty());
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
        let mut preview = Preview {
            segments: BTreeMap::from([("item-1".to_owned(), "stale preview".to_owned())]),
            source: Some(("att-1".into(), 0)),
            displayed: true,
            dirty: true,
        };
        stream.update_preview("stale preview").await?;

        assert!(events.resync());
        preview.restore(&events, &mut stream).await;
        assert!(preview.segments.is_empty());
        assert!(preview.source.is_none());
        assert!(!preview.dirty);
        assert!(!preview.displayed);
        assert_eq!(stream.resets, 1);
        assert!(stream.updates.is_empty());

        assert!(events.resync());
        preview.restore(&events, &mut stream).await;
        assert_eq!(stream.resets, 1);

        host.close().await?;
        assert!(events.next_update().await.is_none());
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
        let mut preview = Preview {
            segments: BTreeMap::from([("item-1".to_owned(), "old-att-1".to_owned())]),
            source: Some(("att-1".into(), 0)),
            displayed: true,
            dirty: true,
        };
        stream.update_preview("old-att-1").await?;

        events.view = Arc::new(text_progress_snapshot("att-2", "fresh-att-2"));
        preview.restore(&events, &mut stream).await;
        assert_eq!(preview.source, Some(("att-2".into(), 0)));
        assert_eq!(
            preview.segments.values().collect::<Vec<_>>(),
            vec!["fresh-att-2"]
        );
        assert_eq!(
            stream.updates.last().map(String::as_str),
            Some("fresh-att-2")
        );

        host.close().await?;
        Ok(())
    }
}
