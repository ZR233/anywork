use any_agent::thread::{CoreEvent, CoreLiveEvent};
use anyhow::Result;
use pl_studio_connectors::{conversation_reply::observe_turn, port::ReplyStream};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::thread::{
        LoopEventBatch, LoopEventSubscription, ThreadSnapshot, current::RuntimeEpoch,
    };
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
        sender.send(Arc::new(LoopEventBatch::new(
            "connector".into(),
            runtime_epoch,
            1,
            &view,
            vec![CoreEvent::Live(CoreLiveEvent::TextStreamDelta {
                attempt_id: "attempt".into(),
                item_id: "message".into(),
                generation: 0,
                text: "preview".into(),
                replace: false,
            })],
        )))?;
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
