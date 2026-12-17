use crate::model::job::JobRequest;
use crate::model::policy::RoutingPolicy;
use crate::model::worker::{WorkerNode, WorkerState};
use crate::registry::WorkerRegistry;

/// Filters candidate workers in the job's preferred region.
pub fn match_primary_region<'a>(
    registry: &'a WorkerRegistry,
    job: &JobRequest,
    policy: &RoutingPolicy,
) -> Vec<&'a WorkerNode> {
    registry
        .iter()
        .filter(|worker| {
            worker.region == job.preferred_region
                && worker.state == WorkerState::Healthy
                && worker.has_capabilities(&job.required_capabilities)
                && fits_capacity_and_utilization(worker, job.slots, policy)
        })
        .collect()
}

/// Filters candidate workers in secondary regions for cross-region fallback.
pub fn match_secondary_regions<'a>(
    registry: &'a WorkerRegistry,
    job: &JobRequest,
    policy: &RoutingPolicy,
) -> Vec<&'a WorkerNode> {
    registry
        .iter()
        .filter(|worker| {
            worker.region != job.preferred_region
                && worker.state != WorkerState::Offline
                && worker.has_capabilities(&job.required_capabilities)
                && fits_capacity_and_utilization(worker, job.slots, policy)
        })
        .collect()
}

fn fits_capacity_and_utilization(
    worker: &WorkerNode,
    requested_slots: usize,
    policy: &RoutingPolicy,
) -> bool {
    if worker.capacity == 0 || worker.free_slots() < requested_slots {
        return false;
    }
    let projected = worker.active_slots.saturating_add(requested_slots);
    let max_allowed = (worker.capacity * usize::from(policy.max_worker_utilization_pct)) / 100;
    projected <= max_allowed
}
