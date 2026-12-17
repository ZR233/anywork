/// Aggregate dispatch counters exposed for observability and reporting.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MetricsSnapshot {
    pub total_dispatches: u64,
    pub cross_region_fallbacks: u64,
    pub rejected_requests: u64,
    pub completed_jobs: u64,
    pub cancelled_jobs: u64,
    pub idempotent_hits: u64,
}

#[derive(Debug, Default)]
pub struct MetricsCollector {
    snapshot: MetricsSnapshot,
}

impl MetricsCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        self.snapshot.clone()
    }

    pub fn record_dispatch(&mut self, cross_region: bool) {
        self.snapshot.total_dispatches += 1;
        if cross_region {
            self.snapshot.cross_region_fallbacks += 1;
        }
    }

    pub fn record_rejection(&mut self) {
        self.snapshot.rejected_requests += 1;
    }

    pub fn record_completion(&mut self) {
        self.snapshot.completed_jobs += 1;
    }

    pub fn record_cancellation(&mut self) {
        self.snapshot.cancelled_jobs += 1;
    }

    pub fn record_idempotent_hit(&mut self) {
        self.snapshot.idempotent_hits += 1;
    }
}
