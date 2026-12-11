//! Per-thread transient state and commit notification access for conversation feeds.

use std::{
    fmt,
    sync::{Arc, Weak},
};

use any_agent::thread::{AgentHost, CoreEvent, CoreLiveEvent};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::history::{HistoryEvent, HistoryEventKind, HistoryStore, HistoryTimelineRole};

use super::live_status_layer::{
    LiveStatusCut, LiveStatusDataLayer, STREAMING_TEXT_COALESCE_INTERVAL,
};
use super::models::{LiveStatusSnapshot, SessionMetaSnapshot};

struct Inner {
    runtime_epoch: any_agent::thread::current::RuntimeEpoch,
    history: HistoryStore,
    tx: mpsc::Sender<BusInput>,
    latest_live: watch::Sender<Arc<LiveStatusCut>>,
    live_status: Arc<LiveStatusDataLayer>,
    latest_meta: watch::Sender<Option<Arc<SessionMetaSnapshot>>>,
    cancel: CancellationToken,
    tasks: TaskTracker,
}

impl Inner {
    fn publish_live(&self, snapshot: LiveStatusSnapshot) {
        let cut = self.live_status.publication_cut(snapshot);
        self.latest_live.send_if_modified(|current| {
            if cut.status.revision <= current.status.revision {
                return false;
            }
            *current = Arc::new(cut);
            true
        });
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Per-thread single event exit & broadcast bus.
#[derive(Clone)]
pub struct MetaEventBus {
    inner: Arc<Inner>,
}

impl fmt::Debug for MetaEventBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MetaEventBus")
            .field("thread_id", &self.inner.history.thread_id())
            .finish_non_exhaustive()
    }
}

enum BusInput {
    Event(CoreLiveEvent),
    Rebase(Vec<CoreLiveEvent>),
}

impl MetaEventBus {
    /// Opens transient watches for a native Thread and its History writer.
    #[must_use]
    pub fn open(
        history: HistoryStore,
        runtime_epoch: any_agent::thread::current::RuntimeEpoch,
    ) -> Self {
        let (tx, rx) = mpsc::channel(64);
        let live_status = Arc::new(LiveStatusDataLayer::new());
        let cancel = CancellationToken::new();
        let tasks = TaskTracker::new();

        let inner = Arc::new(Inner {
            runtime_epoch,
            history,
            tx,
            latest_live: watch::channel(Arc::new(
                live_status.publication_cut(LiveStatusSnapshot::default()),
            ))
            .0,
            live_status,
            latest_meta: watch::channel(None).0,
            cancel: cancel.clone(),
            tasks: tasks.clone(),
        });

        let weak = Arc::downgrade(&inner);
        tasks.spawn(run_serial_actor(weak, rx, cancel));

        Self { inner }
    }

    #[must_use]
    pub fn runtime_epoch(&self) -> any_agent::thread::current::RuntimeEpoch {
        self.inner.runtime_epoch
    }

    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn observe_loop(&self, thread: AgentHost) {
        let mut subscription = thread.subscribe_events();
        let tx = self.inner.tx.clone();
        let cancel = self.inner.cancel.clone();
        self.inner.tasks.spawn(async move {
            if tx.send(BusInput::Rebase(subscription.live_baseline())).await.is_err() {
                return;
            }
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    result = subscription.receiver.recv() => match result {
                        Ok(batch) => {
                            for event in &batch.events {
                                // Only the ordered history handoff may admit durable facts. After
                                // a lag, a broadcast commit could otherwise overtake its backlog.
                                if let CoreEvent::Live(event) = event
                                    && current_live_source(event, &batch.view)
                                    && tx.send(BusInput::Event(event.clone())).await.is_err()
                                {
                                    return;
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            subscription = thread.subscribe_events();
                            if tx.send(BusInput::Rebase(subscription.live_baseline())).await.is_err() {
                                return;
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn emit_core_event(&self, event: CoreEvent) {
        if let CoreEvent::Live(event) = event {
            let _ = self.inner.tx.send(BusInput::Event(event)).await;
        }
    }

    #[must_use]
    pub fn history(&self) -> &HistoryStore {
        &self.inner.history
    }

    #[must_use]
    pub fn live_status(&self) -> &Arc<LiveStatusDataLayer> {
        &self.inner.live_status
    }

    pub(super) fn subscribe_live(&self) -> watch::Receiver<Arc<LiveStatusCut>> {
        self.inner.latest_live.subscribe()
    }

    pub(super) fn subscribe_meta(&self) -> watch::Receiver<Option<Arc<SessionMetaSnapshot>>> {
        self.inner.latest_meta.subscribe()
    }

    pub(super) async fn closed(&self) {
        self.inner.cancel.cancelled().await;
    }

    #[must_use]
    pub fn latest_meta(&self) -> Option<Arc<SessionMetaSnapshot>> {
        self.inner.latest_meta.borrow().clone()
    }

    pub fn update_session_meta(&self, meta: SessionMetaSnapshot) {
        self.inner.latest_meta.send_replace(Some(Arc::new(meta)));
    }

    pub fn observe_effect(
        &self,
        turn: Option<&any_agent::thread::TurnRecord>,
        events: &[HistoryEvent],
        recorded_at: i64,
    ) {
        let terminal = turn.is_some_and(|turn| turn.state != any_agent::thread::TurnState::Running);
        let started = turn.is_some_and(|turn| turn.state == any_agent::thread::TurnState::Running);
        if let Some(turn) = turn.filter(|_| started) {
            self.observe_turn(HistoryEventKind::TurnStarted, &turn.turn_id, recorded_at);
        }
        self.observe_events(events);
        if let Some(turn) = turn.filter(|_| terminal) {
            self.observe_turn(HistoryEventKind::TurnEnded, &turn.turn_id, recorded_at);
        }
    }

    fn observe_turn(&self, kind: HistoryEventKind, turn_id: &str, recorded_at: i64) {
        let mut event = HistoryEvent::new("", kind, HistoryTimelineRole::Hidden, recorded_at);
        event.turn_id = Some(turn_id.to_owned());
        self.observe_record(&event.to_record());
    }

    fn observe_events(&self, events: &[HistoryEvent]) {
        for event in events {
            self.observe_record(&event.to_record());
        }
    }

    fn observe_record(&self, record: &crate::history::HistoryEventRecord) {
        if let Some(snapshot) = self.inner.live_status.on_history_record(record) {
            self.inner.publish_live(snapshot);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn admit_history(&self, events: Vec<HistoryEvent>) -> anyhow::Result<Vec<u64>> {
        let positions = self.inner.history.accept_batch(&events).await?;
        self.observe_events(&events);
        Ok(positions)
    }

    pub async fn close(&self) {
        self.inner.cancel.cancel();
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
    }
}

/// Model callbacks are attempt-scoped. A queued delta can outlive its attempt but cannot
/// describe a different foreground execution. Tool progress remains independently scoped.
fn current_live_source(event: &CoreLiveEvent, view: &any_agent::thread::ThreadSnapshot) -> bool {
    let attempt_id = match event {
        CoreLiveEvent::TextStreamStarted { attempt_id, .. }
        | CoreLiveEvent::TextStreamDelta { attempt_id, .. }
        | CoreLiveEvent::TextStreamEnded { attempt_id, .. }
        | CoreLiveEvent::ReasoningDelta { attempt_id, .. }
        | CoreLiveEvent::ModelRecovery { attempt_id, .. }
        | CoreLiveEvent::ModelRecoveryCleared { attempt_id } => attempt_id,
        _ => return true,
    };
    let Some(turn_id) = view.execution.as_ref().and_then(|run| run.turn_id.as_ref()) else {
        return false;
    };
    view.attempts
        .iter()
        .any(|attempt| &attempt.attempt_id == attempt_id && &attempt.turn_id == turn_id)
}

async fn run_serial_actor(
    weak: Weak<Inner>,
    mut rx: mpsc::Receiver<BusInput>,
    cancel: CancellationToken,
) {
    let _actor_closed = cancel.clone().drop_guard();
    let mut ticker = tokio::time::interval(STREAMING_TEXT_COALESCE_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            _ = ticker.tick() => {
                if let Some(inner) = weak.upgrade()
                    && let Some(snapshot) = inner.live_status.flush_coalesced()
                {
                    inner.publish_live(snapshot);
                }
            }
            maybe = rx.recv() => {
                let Some(event) = maybe else {
                    break;
                };
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                match event {
                    BusInput::Rebase(baseline) => {
                        let snapshot = inner.live_status.replace_from_baseline(&baseline);
                        inner.publish_live(snapshot);
                    }
                    BusInput::Event(live) => {
                        if let Some(snapshot) = inner.live_status.on_live_event(&live) {
                            inner.publish_live(snapshot);
                        }
                    }
                }
            }
        }
    }
}
