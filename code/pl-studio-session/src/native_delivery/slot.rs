//! Passive source registration. Slots outlive every execution incarnation, including absence.

use crate::timeline::{FeedCloseHandle, MetaEventBus};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

struct SlotState {
    bus: Option<MetaEventBus>,
    last_turn: Option<Arc<crate::Turn>>,
    feeds: Option<Vec<FeedCloseHandle>>,
}

/// Passive per-thread handle slot linking resident `MetaEventBus` instances and active
/// `ConversationFeed` handles for seamless cold->live attachment, deletion, and shutdown.
pub struct ObservationSlot {
    #[cfg(any(test, feature = "test-support"))]
    pub fail_initial_display: std::sync::atomic::AtomicBool,
    state: Mutex<SlotState>,
    bus_tx: watch::Sender<Option<MetaEventBus>>,
}

impl Default for ObservationSlot {
    fn default() -> Self {
        let (bus_tx, _) = watch::channel(None);
        Self {
            #[cfg(any(test, feature = "test-support"))]
            fail_initial_display: Default::default(),
            state: Mutex::new(SlotState {
                bus: None,
                last_turn: None,
                feeds: Some(Vec::new()),
            }),
            bus_tx,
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

    pub(super) fn install_bus(&self, bus: MetaEventBus) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.bus = Some(bus.clone());
        self.bus_tx.send_replace(Some(bus));
    }

    pub fn retire_bus(&self, bus: &MetaEventBus) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .bus
            .as_ref()
            .is_some_and(|current| current.ptr_eq(bus))
        {
            state.bus = None;
            self.bus_tx.send_replace(None);
        }
    }

    pub fn meta_bus(&self) -> Option<MetaEventBus> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .bus
            .clone()
    }

    pub fn subscribe_bus(&self) -> watch::Receiver<Option<MetaEventBus>> {
        self.bus_tx.subscribe()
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
