pub mod merge;
pub mod parser;

use std::collections::BTreeMap;

use crate::model::policy::{FallbackMode, QuotaRule, RoutingPolicy};

/// Partial override layer used for global defaults or tenant-specific rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyPatch {
    pub fallback_mode: Option<FallbackMode>,
    pub allow_cross_region_fallback: Option<bool>,
    pub soft_limit: Option<usize>,
    pub hard_limit: Option<usize>,
    pub max_worker_utilization_pct: Option<u8>,
}

/// Root hub configuration parsed from key-value sections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubConfig {
    pub global_burst_pool: usize,
    pub global_policy: PolicyPatch,
    pub tenants: BTreeMap<String, PolicyPatch>,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            global_burst_pool: 0,
            global_policy: PolicyPatch::default(),
            tenants: BTreeMap::new(),
        }
    }
}

impl HubConfig {
    pub fn resolve_policy(&self, tenant_id: &str) -> Result<RoutingPolicy, crate::DispatchError> {
        merge::resolve_tenant_policy(&self.global_policy, self.tenants.get(tenant_id))
    }

    pub fn known_quota(&self, tenant_id: &str) -> Result<QuotaRule, crate::DispatchError> {
        Ok(self.resolve_policy(tenant_id)?.quota)
    }
}
