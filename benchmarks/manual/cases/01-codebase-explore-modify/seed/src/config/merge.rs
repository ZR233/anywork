use crate::config::PolicyPatch;
use crate::error::DispatchError;
use crate::model::policy::{QuotaRule, RoutingPolicy};

/// Resolves an effective [`RoutingPolicy`] by layering:
/// Built-in default < global patch < tenant patch.
pub fn resolve_tenant_policy(
    global: &PolicyPatch,
    tenant: Option<&PolicyPatch>,
) -> Result<RoutingPolicy, DispatchError> {
    let base = RoutingPolicy::default();
    let fallback_mode = tenant
        .and_then(|t| t.fallback_mode)
        .or(global.fallback_mode)
        .unwrap_or(base.fallback_mode);

    let allow_cross_region_fallback = tenant
        .and_then(|t| t.allow_cross_region_fallback)
        .or(global.allow_cross_region_fallback)
        .unwrap_or(base.allow_cross_region_fallback);

    let soft_limit = tenant
        .and_then(|t| t.soft_limit)
        .or(global.soft_limit)
        .unwrap_or(base.quota.soft_limit);

    let hard_limit = tenant
        .and_then(|t| t.hard_limit)
        .or(global.hard_limit)
        .unwrap_or(base.quota.hard_limit);

    let max_worker_utilization_pct = tenant
        .and_then(|t| t.max_worker_utilization_pct)
        .or(global.max_worker_utilization_pct)
        .unwrap_or(base.max_worker_utilization_pct);

    let quota = QuotaRule::new(soft_limit, hard_limit)?;

    Ok(RoutingPolicy {
        fallback_mode,
        allow_cross_region_fallback,
        quota,
        max_worker_utilization_pct,
    })
}
