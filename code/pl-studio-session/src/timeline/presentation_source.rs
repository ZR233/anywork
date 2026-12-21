//! Per-thread presentation source publishing stamped `LiveStatusCut` and `SessionMetaSnapshot`
//! watches directly from the owning `LiveOwner` without an intermediate `mpsc` actor or idle timer.

use std::{fmt, sync::Arc};

use any_agent::thread::{ThreadSnapshot, current::RuntimeEpoch};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::history::{HistoryEvent, HistoryEventKind, HistoryStore, HistoryTimelineRole};

use super::live_status_layer::{LiveStatusCut, LiveStatusDataLayer};
use super::models::{LiveStatusSnapshot, SessionMetaSnapshot};

struct Inner {
    runtime_epoch: RuntimeEpoch,
    history: HistoryStore,
    live_status: Arc<LiveStatusDataLayer>,
    latest_live: watch::Sender<Arc<LiveStatusCut>>,
    latest_meta: watch::Sender<Option<Arc<SessionMetaSnapshot>>>,
    cancel: CancellationToken,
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

/// Authoritative per-thread presentation read-model source shared between `LiveOwner` and
/// pull-based `ConversationFeed` readers.
#[derive(Clone)]
pub struct ThreadPresentationSource {
    inner: Arc<Inner>,
}

impl fmt::Debug for ThreadPresentationSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThreadPresentationSource")
            .field("thread_id", &self.inner.history.thread_id())
            .finish_non_exhaustive()
    }
}

impl ThreadPresentationSource {
    /// Opens transient watches for a native Thread and its History writer.
    #[must_use]
    pub fn open(history: HistoryStore, runtime_epoch: RuntimeEpoch) -> Self {
        let live_status = Arc::new(LiveStatusDataLayer::new());
        let initial_cut = Arc::new(live_status.publication_cut(LiveStatusSnapshot::default()));
        let inner = Arc::new(Inner {
            runtime_epoch,
            history,
            live_status,
            latest_live: watch::channel(initial_cut).0,
            latest_meta: watch::channel(None).0,
            cancel: CancellationToken::new(),
        });
        Self { inner }
    }

    #[must_use]
    pub fn runtime_epoch(&self) -> RuntimeEpoch {
        self.inner.runtime_epoch
    }

    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    #[must_use]
    pub fn history(&self) -> &HistoryStore {
        &self.inner.history
    }

    #[must_use]
    pub fn live_status(&self) -> &Arc<LiveStatusDataLayer> {
        &self.inner.live_status
    }

    #[must_use]
    pub fn latest_meta(&self) -> Option<Arc<SessionMetaSnapshot>> {
        self.inner.latest_meta.borrow().clone()
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.cancel.is_cancelled()
    }

    #[must_use]
    pub fn cancellation_token(&self) -> CancellationToken {
        self.inner.cancel.clone()
    }

    pub(super) fn subscribe_live(&self) -> watch::Receiver<Arc<LiveStatusCut>> {
        self.inner.latest_live.subscribe()
    }

    pub(super) fn subscribe_meta(&self) -> watch::Receiver<Option<Arc<SessionMetaSnapshot>>> {
        self.inner.latest_meta.subscribe()
    }

    pub async fn closed(&self) {
        self.inner.cancel.cancelled().await;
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
        for event in events {
            self.observe_record(&event.to_record());
        }
        if let Some(turn) = turn.filter(|_| terminal) {
            self.observe_turn(HistoryEventKind::TurnEnded, &turn.turn_id, recorded_at);
        }
    }

    /// Projects the authoritative `ThreadSnapshot` directly into `LiveStatusDataLayer` and
    /// publishes the updated cut when a visible transition occurred.
    pub fn update_from_snapshot(&self, snapshot: &ThreadSnapshot) {
        if let Some(status) = self.inner.live_status.update_from_snapshot(snapshot) {
            self.inner.publish_live(status);
        }
    }

    /// Flushes dirty coalesced streaming text or reasoning updates when the one-shot deadline fires.
    pub fn flush_pending_text(&self) {
        if let Some(status) = self.inner.live_status.flush_coalesced() {
            self.inner.publish_live(status);
        }
    }

    /// Returns the one-shot deadline for pending coalesced text/reasoning updates, or `None`
    /// when idle (so the owning worker never arms an idle polling timer).
    #[must_use]
    pub fn next_flush_deadline(&self) -> Option<tokio::time::Instant> {
        self.inner.live_status.next_flush_deadline()
    }

    /// Marks this presentation source closed and wakes all watching feeds.
    pub fn close(&self) {
        self.inner.cancel.cancel();
    }

    fn observe_turn(&self, kind: HistoryEventKind, turn_id: &str, recorded_at: i64) {
        let mut event = HistoryEvent::new("", kind, HistoryTimelineRole::Hidden, recorded_at);
        event.turn_id = Some(turn_id.to_owned());
        self.observe_record(&event.to_record());
    }

    fn observe_record(&self, record: &crate::history::HistoryEventRecord) {
        if let Some(snapshot) = self.inner.live_status.on_history_record(record) {
            self.inner.publish_live(snapshot);
        }
    }
}
