use std::collections::BTreeMap;

use crate::error::DispatchError;
use crate::model::policy::QuotaRule;

/// Tracks per-tenant active slots and the shared global burst pool.
#[derive(Debug, Default)]
pub struct QuotaLedger {
    tenant_active: BTreeMap<String, usize>,
    burst_capacity: usize,
    burst_in_use: usize,
}

impl QuotaLedger {
    pub fn new(burst_capacity: usize) -> Self {
        Self {
            tenant_active: BTreeMap::new(),
            burst_capacity,
            burst_in_use: 0,
        }
    }

    pub fn active_for(&self, tenant_id: &str) -> usize {
        self.tenant_active.get(tenant_id).copied().unwrap_or(0)
    }

    pub fn burst_capacity(&self) -> usize {
        self.burst_capacity
    }

    pub fn burst_in_use(&self) -> usize {
        self.burst_in_use
    }

    pub fn burst_available(&self) -> usize {
        self.burst_capacity.saturating_sub(self.burst_in_use)
    }

    /// Charges normal (non-burst) slots against the tenant's `soft_limit`.
    pub fn charge_regular(
        &mut self,
        tenant_id: &str,
        slots: usize,
        rule: QuotaRule,
    ) -> Result<(), DispatchError> {
        let active = self.active_for(tenant_id);
        if active.saturating_add(slots) > rule.soft_limit {
            return Err(DispatchError::QuotaExceeded {
                tenant_id: tenant_id.to_string(),
                active,
                limit: rule.soft_limit,
            });
        }
        *self.tenant_active.entry(tenant_id.to_string()).or_insert(0) += slots;
        Ok(())
    }

    /// Charges slots when borrowing from the global burst pool (up to `hard_limit`).
    pub fn charge_burst(
        &mut self,
        tenant_id: &str,
        slots: usize,
        rule: QuotaRule,
    ) -> Result<(), DispatchError> {
        let active = self.active_for(tenant_id);
        if active.saturating_add(slots) > rule.hard_limit {
            return Err(DispatchError::QuotaExceeded {
                tenant_id: tenant_id.to_string(),
                active,
                limit: rule.hard_limit,
            });
        }
        if self.burst_available() < slots {
            return Err(DispatchError::QuotaExceeded {
                tenant_id: tenant_id.to_string(),
                active,
                limit: rule.soft_limit,
            });
        }
        *self.tenant_active.entry(tenant_id.to_string()).or_insert(0) += slots;
        self.burst_in_use += slots;
        Ok(())
    }

    pub fn release(&mut self, tenant_id: &str, slots: usize, used_burst: bool) {
        if let Some(active) = self.tenant_active.get_mut(tenant_id) {
            *active = active.saturating_sub(slots);
        }
        if used_burst {
            self.burst_in_use = self.burst_in_use.saturating_sub(slots);
        }
    }
}
