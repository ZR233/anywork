//! Current payload stored under the account-usage observation key.

use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use pl_model::config::AccountId;
use pl_studio_protocol::AccountUsageObservation;
use serde::{Deserialize, Serialize};

/// The only setting key whose value has a schema beyond an opaque string.
pub const KEY: &str = "observed:accountUsage:v2";

/// Current payload of [`KEY`]: no embedded format version.
///
/// `deny_unknown_fields` makes both the runtime load and the write boundary reject any
/// legacy shape (for example a `formatVersion` header) instead of silently re-persisting it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountUsageSettingPayload {
    pub revision: u64,
    pub updated_at: i64,
    pub accounts: Vec<AccountUsageSettingBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_unbound: Option<String>,
}

/// One account's private query identity plus its retained observation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountUsageSettingBinding {
    pub query_identity: String,
    pub observation: AccountUsageObservation,
    /// Private recovery progress aligned 1-to-1 with `observation.quota_restrictions`.
    /// Omitted when empty so existing caches stay unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_recovery: Vec<AccountQuotaRecoveryState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountQuotaRestrictionSource {
    Query,
    ModelCall,
}

/// Private persistence metadata for one quota restriction entry.
/// Never contains credentials, raw provider error bodies or task handles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountQuotaRecoveryState {
    pub scope_key: String,
    pub source: AccountQuotaRestrictionSource,
    pub observed_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<i64>,
    #[serde(default)]
    pub backoff_attempts: u32,
}

/// Parses and validates a current payload. Account ids must be valid and unique so an
/// ambiguous cached identity can never reach the runtime binding step.
pub fn parse_current(raw: &str) -> Result<AccountUsageSettingPayload> {
    let payload: AccountUsageSettingPayload = serde_json::from_str(raw)?;
    validate_bindings(&payload.accounts)?;
    Ok(payload)
}

fn validate_bindings(accounts: &[AccountUsageSettingBinding]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for binding in accounts {
        let id = AccountId::new(&binding.observation.account_id)?;
        ensure!(seen.insert(id), "duplicate account usage cache identity");
        for restriction in &binding.observation.quota_restrictions {
            if let Some(model_id) = &restriction.model_id {
                ensure!(
                    !model_id.trim().is_empty(),
                    "account quota restriction modelId must not be blank"
                );
            }
        }
        if !binding.quota_recovery.is_empty() {
            ensure!(
                binding.quota_recovery.len() == binding.observation.quota_restrictions.len(),
                "account quota recovery metadata length mismatch"
            );
            let mut scopes = BTreeSet::new();
            for recovery in &binding.quota_recovery {
                ensure!(
                    !recovery.scope_key.trim().is_empty(),
                    "account quota recovery scopeKey must not be blank"
                );
                ensure!(
                    scopes.insert(recovery.scope_key.as_str()),
                    "duplicate account quota recovery scopeKey"
                );
            }
        }
    }
    Ok(())
}
