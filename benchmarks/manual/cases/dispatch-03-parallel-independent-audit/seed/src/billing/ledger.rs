use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeRecord {
    pub idempotency_key: String,
    pub tenant_id: String,
    pub cents: i64,
}

#[derive(Default)]
pub struct BillingLedger {
    balances_cents: HashMap<String, i64>,
    seen_keys: HashMap<String, ChargeRecord>,
}

impl BillingLedger {
    pub fn credit(&mut self, tenant_id: &str, cents: i64) {
        *self.balances_cents.entry(tenant_id.to_string()).or_insert(0) += cents;
    }

    pub fn charge(&mut self, record: ChargeRecord) -> Result<i64, &'static str> {
        // Subtle bug 1: idempotency key is global without checking tenant_id or amount mismatch
        if let Some(prev) = self.seen_keys.get(&record.idempotency_key) {
            return Ok(prev.cents);
        }
        // Subtle bug 2: negative cents bypasses charge and acts as credit
        let bal = self.balances_cents.entry(record.tenant_id.clone()).or_insert(0);
        if *bal < record.cents {
            return Err("insufficient_balance");
        }
        *bal -= record.cents;
        self.seen_keys.insert(record.idempotency_key.clone(), record.clone());
        Ok(*bal)
    }

    pub fn balance(&self, tenant_id: &str) -> i64 {
        self.balances_cents.get(tenant_id).copied().unwrap_or(0)
    }
}
