//! Passive source registration. Slots outlive every execution incarnation, including absence.

use crate::timeline::{FeedCloseHandle, ThreadPresentationSource};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

struct SlotState {
    source: Option<ThreadPresentationSource>,
    last_turn: Option<Arc<crate::Turn>>,
    feeds: Option<Vec<FeedCloseHandle>>,
}

/// Passive per-thread handle slot linking resident `ThreadPresentationSource` instances and active
/// `ConversationFeed` handles for seamless cold->live attachment, deletion, and shutdown.
pub struct ObservationSlot {
    #[cfg(any(test, feature = "test-support"))]
    pub fail_initial_display: std::sync::atomic::AtomicBool,
    state: Mutex<SlotState>,
    source_tx: watch::Sender<Option<ThreadPresentationSource>>,
}

impl Default for ObservationSlot {
    fn default() -> Self {
        let (source_tx, _) = watch::channel(None);
        Self {
            #[cfg(any(test, feature = "test-support"))]
            fail_initial_display: Default::default(),
            state: Mutex::new(SlotState {
                source: None,
                last_turn: None,
                feeds: Some(Vec::new()),
            }),
            source_tx,
        }
    }
}

impl ObservationSlot {
    pub fn register_feed(&self, handle: FeedCloseHandle) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(feeds) = state.feeds.as_mut() {
            feeds.retain(|entry| !entry.is_closed());
            feeds.push(handle);
        } else {
            drop(state);
            handle.request_close();
        }
    }

    pub async fn close_readers(&self) -> anyhow::Result<()> {
        let feeds = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Drain active handles while keeping the slot reopenable if a later deletion step
            // fails and the thread remains visible; permanent removal drops the slot itself.
            state.feeds.as_mut().map(std::mem::take).unwrap_or_default()
        };
        for handle in feeds {
            handle.close().await;
        }
        Ok(())
    }

    pub(super) fn install_source(&self, source: ThreadPresentationSource) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.source = Some(source.clone());
        self.source_tx.send_replace(Some(source));
    }

    pub fn retire_source(&self, source: &ThreadPresentationSource) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .source
            .as_ref()
            .is_some_and(|current| current.ptr_eq(source))
        {
            state.source = None;
            self.source_tx.send_replace(None);
        }
    }

    pub fn presentation_source(&self) -> Option<ThreadPresentationSource> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .source
            .clone()
    }

    pub fn subscribe_source(&self) -> watch::Receiver<Option<ThreadPresentationSource>> {
        self.source_tx.subscribe()
    }

    pub(super) fn set_last_turn(&self, turn: crate::Turn) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.last_turn.as_deref() == Some(&turn) {
            return false;
        }
        state.last_turn = Some(Arc::new(turn));
        true
    }

    pub fn last_turn(&self) -> Option<Arc<crate::Turn>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last_turn
            .clone()
    }
}
