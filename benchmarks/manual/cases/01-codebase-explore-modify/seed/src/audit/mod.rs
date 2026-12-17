pub mod format;
pub mod sink;

/// Structured audit events emitted by the dispatch engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditEvent {
    Dispatched {
        job_id: String,
        tenant_id: String,
        worker_id: String,
        region: String,
        cross_region: bool,
    },
    Rejected {
        job_id: String,
        tenant_id: String,
        reason: String,
    },
    Completed {
        job_id: String,
        tenant_id: String,
        worker_id: String,
    },
    Cancelled {
        job_id: String,
        tenant_id: String,
        worker_id: String,
    },
    WorkerDrained {
        worker_id: String,
        active_jobs: usize,
    },
}
