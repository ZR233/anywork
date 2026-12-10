//! Per-lane resources supplied by the Studio host.
#[cfg(all(test, target_os = "linux"))]
mod runner;
use crate::{
    agent_host::session::ComposedAgentSession, studio::storage::thread_writer::FileDisplayFact,
};
use anyhow::Result;
pub(crate) use pl_studio_connectors::conversation_lanes::ConversationState;
use tokio::sync::mpsc;

#[cfg(test)]
pub(crate) type ConversationLanes =
    pl_studio_connectors::conversation_lanes::ConversationLanes<LaneSession>;

#[cfg(test)]
use std::time::Duration;

impl pl_studio_connectors::native_turn::NativeConversation for ComposedAgentSession {
    type Tools = crate::thread_assembler::StudioThreadTools;

    async fn configure(
        &mut self,
        model: any_agent::thread::RuntimeModel,
        tools: Self::Tools,
        facts: Vec<any_agent::thread::RuntimeFact>,
    ) -> Result<()> {
        ComposedAgentSession::configure(self, model, tools, facts).await
    }

    fn subscribe(&self) -> any_agent::thread::LoopEventSubscription {
        ComposedAgentSession::subscribe(self)
    }

    async fn run(
        &mut self,
        input_id: String,
        content: Vec<any_agent::context::ContextContent>,
        steps: any_agent::thread::ModelStepLimit,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<Option<String>> {
        ComposedAgentSession::run(self, input_id, content, steps, cancellation).await
    }

    async fn flush_turn(&mut self) -> Result<()> {
        ComposedAgentSession::flush_turn(self).await
    }
}

pub(crate) struct ResidentSession {
    pub(crate) agent: ComposedAgentSession,
    pub(crate) files: mpsc::UnboundedReceiver<FileDisplayFact>,
}

#[derive(Default)]
pub(crate) struct LaneSession {
    pub(crate) resident: Option<ResidentSession>,
    pub(crate) mcp: Option<pl_tool::mcp::McpRuntimeHandle>,
}

impl ConversationState for LaneSession {
    async fn retire(&mut self) -> Result<()> {
        if let Some(resident) = &mut self.resident {
            resident.agent.close().await?;
            self.resident = None;
        }
        if let Some(runtime) = &self.mcp {
            runtime.shutdown().await?;
            self.mcp = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lanes_serialize_and_deduplicate_while_independent_chats_progress() -> anyhow::Result<()>
    {
        let lanes = ConversationLanes::default();
        let (events, mut seen) = mpsc::unbounded_channel();
        let (release, blocked) = tokio::sync::oneshot::channel();
        let mark = events.clone();
        lanes.admit("bot", "one", "a".into(), "a".into(), move |_, _| {
            Box::pin(async move {
                let _ = mark.send("a-start");
                let _ = blocked.await;
                let _ = mark.send("a-end");
            })
        })?;
        for (chat, id, name) in [
            ("one", "a", "duplicate"),
            ("one", "b", "b"),
            ("two", "a", "other"),
        ] {
            let mark = events.clone();
            lanes.admit("bot", chat, id.into(), id.into(), move |_, _| {
                Box::pin(async move {
                    let _ = mark.send(name);
                })
            })?;
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            let first = seen.recv().await;
            let second = seen.recv().await;
            assert!(
                (first, second) == (Some("a-start"), Some("other"))
                    || (first, second) == (Some("other"), Some("a-start"))
            );
            release.send(()).unwrap();
            assert_eq!(seen.recv().await, Some("a-end"));
            assert_eq!(seen.recv().await, Some("b"));
        })
        .await?;
        lanes.close().await?;
        assert!(seen.try_recv().is_err());
        assert!(
            lanes
                .admit("bot", "one", "c".into(), "c".into(), |_, _| Box::pin(
                    async {}
                ))
                .is_err()
        );
        Ok(())
    }
}
