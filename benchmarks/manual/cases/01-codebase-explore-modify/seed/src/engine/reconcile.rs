use std::collections::BTreeMap;

use crate::audit::sink::AuditSink;
use crate::audit::AuditEvent;
use crate::model::job::DispatchLease;
use crate::registry::WorkerRegistry;

/// Scans workers marked `Draining`, records drain telemetry, and refreshes routing indices.
pub fn reconcile_draining(
    registry: &WorkerRegistry,
    active_leases: &BTreeMap<String, DispatchLease>,
    idempotency_index: &mut BTreeMap<String, String>,
    audit: &mut AuditSink,
) -> usize {
    let draining = registry.draining_worker_ids();
    let mut observed_jobs = 0usize;

    for worker_id in draining {
        let active_jobs = active_leases
            .values()
            .filter(|lease| lease.worker_id == worker_id)
            .count();
        observed_jobs += active_jobs;

        // Clean up fast lookup entries pointing to draining workers.
        idempotency_index.retain(|_, assigned_worker| assigned_worker != &worker_id);

        audit.record(AuditEvent::WorkerDrained {
            worker_id,
            active_jobs,
        });
    }

    observed_jobs
}
