//! Maps Core live previews and committed steps onto a platform reply.
use any_agent::thread::{AttemptOutcome, CoreEvent, CoreLiveEvent, LoopEventSubscription};
use anyhow::Result;
use std::{collections::BTreeMap, future::Future, time::Duration};
use tokio_util::sync::CancellationToken;

pub(crate) trait ReplyStream {
    fn update_preview(&mut self, text: &str) -> impl Future<Output = Result<()>> + Send;
    fn reset_preview(&mut self) -> impl Future<Output = Result<()>> + Send;
    fn finish(&mut self, text: &str) -> impl Future<Output = Result<()>> + Send;
    fn fail(&mut self) -> impl Future<Output = Result<()>> + Send;
}

pub(crate) async fn observe_turn<T>(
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
                    // A lost preview prefix cannot be reconstructed. Final text has its own
                    // source and remains available if preview observation ends.
                    Err(_) => return,
                };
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::thread::{LoopEventBatch, ThreadSnapshot, current::RuntimeEpoch};
    use std::sync::Arc;

    #[derive(Default)]
    struct BlockedPreview {
        started: CancellationToken,
        release: CancellationToken,
        settled: bool,
    }

    impl ReplyStream for BlockedPreview {
        async fn update_preview(&mut self, text: &str) -> Result<()> {
            assert_eq!(text, "preview");
            self.started.cancel();
            self.release.cancelled().await;
            self.settled = true;
            Ok(())
        }

        async fn reset_preview(&mut self) -> Result<()> {
            unreachable!()
        }

        async fn finish(&mut self, _: &str) -> Result<()> {
            unreachable!()
        }

        async fn fail(&mut self) -> Result<()> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn connector_turn_completes_while_platform_preview_is_blocked() -> Result<()> {
        let (sender, receiver) = tokio::sync::broadcast::channel(1);
        let runtime_epoch = RuntimeEpoch::new();
        let view = Arc::new(ThreadSnapshot::default());
        let events = LoopEventSubscription {
            runtime_epoch,
            last_event_seq: 0,
            view: view.clone(),
            receiver,
        };
        sender.send(Arc::new(LoopEventBatch {
            thread_id: "connector".into(),
            runtime_epoch,
            event_seq: 1,
            view,
            events: vec![CoreEvent::Live(CoreLiveEvent::TextStreamDelta {
                attempt_id: "attempt".into(),
                item_id: "message".into(),
                generation: 0,
                text: "preview".into(),
                replace: false,
            })],
        }))?;
        let mut stream = BlockedPreview::default();
        let (started, release) = (stream.started.clone(), stream.release.clone());
        let finished = CancellationToken::new();
        let turn = async {
            started.cancelled().await;
            assert!(!release.is_cancelled());
            finished.cancel();
            Ok("final")
        };
        let unblock = async {
            finished.cancelled().await;
            release.cancel();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(observe_turn(turn, events, &mut stream), unblock)
        })
        .await?;
        assert_eq!(result?, "final");
        assert!(stream.settled, "the in-flight preview must settle first");
        Ok(())
    }
}
