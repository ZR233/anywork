//! Serialized admission of platform messages by connector and conversation.
pub(crate) mod files;
pub(crate) mod reply;
pub(crate) mod runner;
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::Duration,
};

use crate::{
    agent_host::session::ComposedAgentSession, studio::storage::thread_writer::FileDisplayFact,
};
use anyhow::{Result, ensure};
use tokio::sync::mpsc;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const ACTIVE_LANES: usize = 64;
const LANE_QUEUE: usize = 16;
const RECENT_MESSAGES: usize = 4096;
const IDLE_WINDOW: Duration = Duration::from_secs(30 * 60);

type Conversation = (String, String);
type Message = (Conversation, String);
type WorkFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
type Work =
    Box<dyn for<'a> FnOnce(&'a mut LaneSession, CancellationToken) -> WorkFuture<'a> + Send>;

pub(crate) struct ResidentSession {
    pub(crate) agent: ComposedAgentSession,
    pub(crate) files: mpsc::UnboundedReceiver<FileDisplayFact>,
}

#[derive(Default)]
pub(crate) struct LaneSession {
    pub(crate) resident: Option<ResidentSession>,
    pub(crate) mcp: Option<pl_tool::mcp::McpRuntimeHandle>,
}

impl LaneSession {
    pub(crate) async fn retire(&mut self) -> Result<()> {
        if let Some(resident) = &self.resident {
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

struct LaneAdmission {
    sender: mpsc::Sender<Work>,
    retire: CancellationToken,
    settled: CancellationToken,
    last_idle: Option<tokio::time::Instant>,
}

#[derive(Default)]
struct Admission {
    lanes: HashMap<Conversation, LaneAdmission>,
    recent: HashMap<Message, String>,
    order: VecDeque<Message>,
}

#[derive(Default)]
pub(crate) struct ConversationLanes {
    admission: Arc<Mutex<Admission>>,
    stop: CancellationToken,
    tasks: TaskTracker,
    pub(crate) history_budget: Arc<AtomicU64>,
    close_error: Arc<Mutex<Option<anyhow::Error>>>,
}

impl ConversationLanes {
    pub(crate) fn admit<F>(
        &self,
        bot: &str,
        chat: &str,
        message: String,
        hash: String,
        work: F,
    ) -> Result<()>
    where
        F: for<'a> FnOnce(&'a mut LaneSession, CancellationToken) -> WorkFuture<'a>
            + Send
            + 'static,
    {
        let key = (bot.to_owned(), chat.to_owned());
        let identity = (key.clone(), message);
        let mut state = self
            .admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ensure!(
            !self.stop.is_cancelled(),
            "connector conversations are closing"
        );
        if let Some(previous) = state.recent.get(&identity) {
            ensure!(previous == &hash, "duplicate message has different content");
            return Ok(());
        }
        if !state.lanes.contains_key(&key) {
            if state.lanes.len() == ACTIVE_LANES {
                if let Some(idle) = state
                    .lanes
                    .values()
                    .filter(|lane| !lane.retire.is_cancelled())
                    .filter_map(|lane| lane.last_idle.map(|time| (time, lane)))
                    .min_by_key(|(time, _)| *time)
                {
                    idle.1.retire.cancel();
                }
                anyhow::bail!(
                    "connector conversation capacity exhausted; retry after an idle session closes"
                );
            }
            let (sender, receiver) = mpsc::channel(LANE_QUEUE);
            let retire = self.stop.child_token();
            let settled = CancellationToken::new();
            state.lanes.insert(
                key.clone(),
                LaneAdmission {
                    sender,
                    retire: retire.clone(),
                    settled: settled.clone(),
                    last_idle: None,
                },
            );
            let work = run_lane(
                key.clone(),
                self.admission.clone(),
                receiver,
                retire,
                self.close_error.clone(),
            );
            self.tasks.spawn(async move {
                let _settled = settled.drop_guard();
                work.await;
            });
        }
        let lane = state.lanes.get_mut(&key).expect("admitted connector lane");
        ensure!(
            !lane.retire.is_cancelled(),
            "connector conversation is retiring"
        );
        lane.sender
            .try_send(Box::new(work))
            .map_err(|_| anyhow::anyhow!("connector conversation queue is full"))?;
        lane.last_idle = None;
        state.recent.insert(identity.clone(), hash);
        state.order.push_back(identity);
        if state.order.len() > RECENT_MESSAGES
            && let Some(expired) = state.order.pop_front()
        {
            state.recent.remove(&expired);
        }
        Ok(())
    }

    /// The caller has already sealed this connector's ingress and joined its connection.
    pub(crate) async fn close_connector(&self, connector: &str) {
        let settled = {
            let state = self
                .admission
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state
                .lanes
                .iter()
                .filter(|((bot, _), _)| bot == connector)
                .map(|(_, lane)| {
                    lane.retire.cancel();
                    lane.settled.clone()
                })
                .collect::<Vec<_>>()
        };
        for lane in settled {
            lane.cancelled().await;
        }
    }

    pub(crate) async fn close(&self) -> Result<()> {
        {
            let _admission = self
                .admission
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.stop.cancel();
            self.tasks.close();
        }
        self.tasks.wait().await;
        let mut error = self
            .close_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(error) = error.take() {
            return Err(error);
        }
        Ok(())
    }
}

async fn run_lane(
    key: Conversation,
    admission: Arc<Mutex<Admission>>,
    mut receiver: mpsc::Receiver<Work>,
    retire: CancellationToken,
    close_error: Arc<Mutex<Option<anyhow::Error>>>,
) {
    let mut session = LaneSession::default();
    loop {
        let next = tokio::select! {
            biased;
            () = retire.cancelled() => break,
            next = tokio::time::timeout(IDLE_WINDOW, receiver.recv()) => next,
        };
        match next {
            Ok(Some(work)) => {
                work(&mut session, retire.child_token()).await;
                let mut state = admission
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if receiver.is_empty()
                    && let Some(lane) = state.lanes.get_mut(&key)
                {
                    lane.last_idle = Some(tokio::time::Instant::now());
                }
            }
            Ok(None) => break,
            Err(_) => {
                let _state = admission
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if receiver.is_empty() {
                    retire.cancel();
                    break;
                }
            }
        }
    }
    if let Err(error) = session.retire().await {
        if let Some(resident) = session.resident.take()
            && let Err(cleanup) = resident.agent.stop_failed_history().await
        {
            tracing::error!(%cleanup, "failed to join connector history after storage failure");
        }
        if let Some(mcp) = session.mcp.take()
            && let Err(cleanup) = mcp.shutdown().await
        {
            tracing::error!(%cleanup, "failed to close connector MCP after storage failure");
        }
        let mut first = close_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        first.get_or_insert(error);
    }
    admission
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .lanes
        .remove(&key);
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
