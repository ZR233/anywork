use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeAccountQuotaRestrictionReason {
    Exhausted,
    Expired,
    InsufficientBalance,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BridgeAccountQuotaRestriction {
    pub reason: BridgeAccountQuotaRestrictionReason,
    pub model_id: Option<String>,
    pub next_check_at: Option<i64>,
    pub pending_verification: bool,
}
