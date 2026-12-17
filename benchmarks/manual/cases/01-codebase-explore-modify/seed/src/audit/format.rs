use crate::audit::AuditEvent;

/// Formats an [`AuditEvent`] as a single structured key-value line for log export.
pub fn format_event_line(event: &AuditEvent) -> String {
    match event {
        AuditEvent::Dispatched {
            job_id,
            tenant_id,
            worker_id,
            region,
            cross_region,
        } => format!(
            "kind=dispatched job={job_id} tenant={tenant_id} worker={worker_id} region={region} cross_region={cross_region}"
        ),
        AuditEvent::Rejected {
            job_id,
            tenant_id,
            reason,
        } => format!("kind=rejected job={job_id} tenant={tenant_id} reason={reason}"),
        AuditEvent::Completed {
            job_id,
            tenant_id,
            worker_id,
        } => format!("kind=completed job={job_id} tenant={tenant_id} worker={worker_id}"),
        AuditEvent::Cancelled {
            job_id,
            tenant_id,
            worker_id,
        } => format!("kind=cancelled job={job_id} tenant={tenant_id} worker={worker_id}"),
        AuditEvent::WorkerDrained {
            worker_id,
            active_jobs,
        } => format!("kind=worker_drained worker={worker_id} active_jobs={active_jobs}"),
    }
}
