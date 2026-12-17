use std::collections::BTreeSet;

/// Operational lifecycle state of a worker node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkerState {
    Healthy,
    Draining,
    Quarantined,
    Offline,
}

/// Static registration spec for a worker node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSpec {
    pub worker_id: String,
    pub region: String,
    pub capacity: usize,
    pub capabilities: BTreeSet<String>,
}

impl WorkerSpec {
    pub fn new(worker_id: impl Into<String>, region: impl Into<String>, capacity: usize) -> Self {
        Self {
            worker_id: worker_id.into(),
            region: region.into(),
            capacity,
            capabilities: BTreeSet::new(),
        }
    }

    pub fn with_capability(mut self, capability: impl Into<String>) -> Self {
        self.capabilities.insert(capability.into());
        self
    }
}

/// Mutable runtime record for a registered worker node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerNode {
    pub worker_id: String,
    pub region: String,
    pub capacity: usize,
    pub active_slots: usize,
    pub capabilities: BTreeSet<String>,
    pub state: WorkerState,
    pub consecutive_failures: u32,
}

impl WorkerNode {
    pub fn from_spec(spec: WorkerSpec) -> Self {
        Self {
            worker_id: spec.worker_id,
            region: spec.region,
            capacity: spec.capacity,
            active_slots: 0,
            capabilities: spec.capabilities,
            state: WorkerState::Healthy,
            consecutive_failures: 0,
        }
    }

    pub fn free_slots(&self) -> usize {
        self.capacity.saturating_sub(self.active_slots)
    }

    pub fn has_capabilities(&self, required: &BTreeSet<String>) -> bool {
        required.is_subset(&self.capabilities)
    }
}
