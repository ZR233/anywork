//! Generic wake-source registry and one-shot ephemeral timers for passive Turn suspension.
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::watch;

/// Coordinates host-owned wake leases that keep an active Turn parked while work is in flight.
#[derive(Debug)]
pub(super) struct WakeRegistry {
    active: Mutex<BTreeMap<u64, String>>,
    next_id: AtomicU64,
    changed: watch::Sender<u64>,
}

impl Default for WakeRegistry {
    fn default() -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            active: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
            changed,
        }
    }
}

impl WakeRegistry {
    pub(super) fn acquire(self: &Arc<Self>, label: String) -> WakeLease {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, label);
        self.changed.send_modify(|seq| *seq = seq.wrapping_add(1));
        WakeLease {
            id,
            registry: Arc::clone(self),
            released: false,
        }
    }

    pub(super) fn has_active(&self) -> bool {
        !self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn release_id(&self, id: u64) {
        let removed = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id)
            .is_some();
        if removed {
            self.changed.send_modify(|seq| *seq = seq.wrapping_add(1));
        }
    }
}

/// RAII lease telling the Thread Owner an external host-owned wake source is active.
///
/// Dropping or releasing this lease notifies the Owner synchronously without async channel waits.
#[derive(Debug)]
pub struct WakeLease {
    id: u64,
    registry: Arc<WakeRegistry>,
    released: bool,
}

/// A non-owning reference to one live lease. Only its issuing Owner may defer
/// a receipt on it. Dropping this ticket never releases or extends the lease.
#[derive(Clone, Debug)]
pub struct WakeTicket {
    registry: Weak<WakeRegistry>,
    id: u64,
}

impl PartialEq for WakeTicket {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.registry.ptr_eq(&other.registry)
    }
}

impl Eq for WakeTicket {}

impl WakeTicket {
    pub(super) fn active_in(&self, registry: &Arc<WakeRegistry>) -> bool {
        self.registry.ptr_eq(&Arc::downgrade(registry))
            && registry
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&self.id)
    }
}

impl WakeLease {
    /// Identifies the work that will deliver a follow-up to this Owner.
    pub fn ticket(&self) -> WakeTicket {
        WakeTicket {
            registry: Arc::downgrade(&self.registry),
            id: self.id,
        }
    }

    /// Explicitly releases this wake lease.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if !self.released {
            self.released = true;
            self.registry.release_id(self.id);
        }
    }
}

impl Drop for WakeLease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

/// Lock-free one-shot timer scheduled by the explicit `wait` control.
///
/// Automatically cancelled if any other deliverable event wakes the Turn before `deadline`.
#[derive(Debug, Clone)]
pub(super) struct WakeTimer {
    pub(super) deadline: tokio::time::Instant,
    pub(super) delay_ms: u64,
    pub(super) reason: Option<String>,
}
