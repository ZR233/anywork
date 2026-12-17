use crate::model::job::JobRequest;
use crate::model::policy::{FallbackMode, RoutingPolicy};
use crate::registry::WorkerRegistry;
use crate::routing::{matcher, scorer};

/// Pure routing decision before slot and quota mutations are committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteSelection {
    pub worker_id: String,
    pub region: String,
    pub cross_region: bool,
}

/// Plans placement for a job under the resolved [`RoutingPolicy`].
pub fn select_worker(
    registry: &WorkerRegistry,
    job: &JobRequest,
    policy: &RoutingPolicy,
) -> Option<RouteSelection> {
    let primary = matcher::match_primary_region(registry, job, policy);
    if let Some(worker) = scorer::pick_best(&primary) {
        return Some(RouteSelection {
            worker_id: worker.worker_id.clone(),
            region: worker.region.clone(),
            cross_region: false,
        });
    }

    let allow_secondary = match policy.fallback_mode {
        FallbackMode::None => false,
        FallbackMode::CrossRegion => policy.allow_cross_region_fallback,
    };

    if allow_secondary {
        let secondary = matcher::match_secondary_regions(registry, job, policy);
        if let Some(worker) = scorer::pick_best(&secondary) {
            return Some(RouteSelection {
                worker_id: worker.worker_id.clone(),
                region: worker.region.clone(),
                cross_region: true,
            });
        }
    }

    None
}
