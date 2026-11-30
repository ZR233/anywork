//! Serialized admission of platform messages by connector and conversation.
pub(crate) mod reply;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::Duration,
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
type Work = Box<dyn FnOnce(CancellationToken) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

#[derive(Default)]
struct Admission {
    lanes: HashMap<Conversation, mpsc::Sender<Work>>,
    recent: HashSet<Message>,
    order: VecDeque<Message>,
}

#[derive(Default)]
pub(crate) struct ConversationLanes {
    admission: Arc<Mutex<Admission>>,
    stop: CancellationToken,
    tasks: TaskTracker,
    pub(crate) history_budget: Arc<AtomicU64>,
}

impl ConversationLanes {
    pub(crate) fn admit<F, Fut>(
        &self,
        bot: &str,
        chat: &str,
        message: String,
        work: F,
    ) -> Result<()>
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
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
        if state.recent.contains(&identity) {
            return Ok(());
        }
        if !state.lanes.contains_key(&key) {
            ensure!(
                state.lanes.len() < ACTIVE_LANES,
                "connector conversation capacity exhausted"
            );
            let (sender, receiver) = mpsc::channel(LANE_QUEUE);
            state.lanes.insert(key.clone(), sender);
            self.tasks.spawn(run_lane(
                key.clone(),
                self.admission.clone(),
                receiver,
                self.stop.clone(),
            ));
        }
        state.lanes[&key]
            .try_send(Box::new(move |cancel| Box::pin(work(cancel))))
            .map_err(|_| anyhow::anyhow!("connector conversation queue is full"))?;
        state.recent.insert(identity.clone());
        state.order.push_back(identity);
        if state.order.len() > RECENT_MESSAGES
            && let Some(expired) = state.order.pop_front()
        {
            state.recent.remove(&expired);
        }
        Ok(())
    }

    pub(crate) async fn close(&self) {
        {
            let _admission = self
                .admission
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.stop.cancel();
            self.tasks.close();
        }
        self.tasks.wait().await;
    }
}

async fn run_lane(
    key: Conversation,
    admission: Arc<Mutex<Admission>>,
    mut receiver: mpsc::Receiver<Work>,
    stop: CancellationToken,
) {
    loop {
        let next = tokio::select! {
            biased;
            () = stop.cancelled() => break,
            next = tokio::time::timeout(IDLE_WINDOW, receiver.recv()) => next,
        };
        match next {
            Ok(Some(work)) => work(stop.child_token()).await,
            Ok(None) => break,
            Err(_) => {
                let mut state = admission
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if receiver.is_empty() {
                    state.lanes.remove(&key);
                    return;
                }
            }
        }
    }
    admission
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .lanes
        .remove(&key);
}
