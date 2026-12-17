use crate::error::DispatchError;
use crate::model::worker::WorkerState;
use crate::registry::WorkerRegistry;

/// Failure-threshold based worker health transitions.
#[derive(Debug, Clone, Copy)]
pub struct HealthPolicy {
    pub quarantine_threshold: u32,
}

impl Default for HealthPolicy {
    fn default() -> Self {
        Self {
            quarantine_threshold: 3,
        }
    }
}

pub fn record_worker_failure(
    registry: &mut WorkerRegistry,
    worker_id: &str,
    policy: HealthPolicy,
) -> Result<WorkerState, DispatchError> {
    let worker = registry
        .get_mut(worker_id)
        .ok_or_else(|| DispatchError::UnknownWorker(worker_id.to_string()))?;
    worker.consecutive_failures = worker.consecutive_failures.saturating_add(1);
    if worker.consecutive_failures >= policy.quarantine_threshold
        && worker.state == WorkerState::Healthy
    {
        worker.state = WorkerState::Quarantined;
    }
    Ok(worker.state)
}

pub fn record_worker_recovery(
    registry: &mut WorkerRegistry,
    worker_id: &str,
) -> Result<WorkerState, DispatchError> {
    let worker = registry
        .get_mut(worker_id)
        .ok_or_else(|| DispatchError::UnknownWorker(worker_id.to_string()))?;
    worker.consecutive_failures = 0;
    if worker.state == WorkerState::Quarantined {
        worker.state = WorkerState::Healthy;
    }
    Ok(worker.state)
}
