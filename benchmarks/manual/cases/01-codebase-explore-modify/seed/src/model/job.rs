use std::collections::BTreeSet;

/// Scheduling priority assigned to an incoming job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Low,
    Normal,
    High,
    Critical,
}

impl Default for Priority {
    fn default() -> Self {
        Self::Normal
    }
}

/// Incoming dispatch request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRequest {
    pub job_id: String,
    pub tenant_id: String,
    pub preferred_region: String,
    pub required_capabilities: BTreeSet<String>,
    pub priority: Priority,
    pub slots: usize,
}

impl JobRequest {
    pub fn new(
        job_id: impl Into<String>,
        tenant_id: impl Into<String>,
        preferred_region: impl Into<String>,
    ) -> Self {
        Self {
            job_id: job_id.into(),
            tenant_id: tenant_id.into(),
            preferred_region: preferred_region.into(),
            required_capabilities: BTreeSet::new(),
            priority: Priority::Normal,
            slots: 1,
        }
    }

    pub fn with_capability(mut self, capability: impl Into<String>) -> Self {
        self.required_capabilities.insert(capability.into());
        self
    }

    pub fn with_priority(mut self, priority: Priority) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_slots(mut self, slots: usize) -> Self {
        self.slots = slots.max(1);
        self
    }
}

/// Active lease returned when a job is admitted and placed on a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchLease {
    pub job_id: String,
    pub tenant_id: String,
    pub worker_id: String,
    pub region: String,
    pub slots: usize,
    pub cross_region: bool,
}
