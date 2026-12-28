//! Account domain reads and field intents. Each frame retains its original owner's clock.

use serde::{Deserialize, Serialize};

use super::{
    AcpAccountSettings, AcpAuthSnapshot, AcpInstallSnapshot, AcpLocalDetectionSnapshot,
    ResourceStamp, StudioAccountModelCatalog, StudioAccountSettings,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AccountIdentity {
    Native { account_id: String },
    Acp { account_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountCapabilities {
    pub set_default: bool,
    pub edit: bool,
    pub remove: bool,
    pub query_usage: bool,
    pub sync_models: bool,
    pub edit_models: bool,
    pub acp_auth: bool,
}

/// Lightweight settings-only list row. ACP never receives synthetic Native facts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountSummary {
    pub identity: AccountIdentity,
    pub name: String,
    pub brand_key: Option<String>,
    /// Display-only URL origin; never an editable endpoint or raw configuration fallback.
    pub display_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_account: Option<crate::ChatGptAccountInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_connection: Option<crate::ChatGptConnectionState>,
    pub is_default: bool,
    pub billing_kind: Option<crate::BillingKind>,

    pub billing_policy: Option<crate::BillingPolicy>,

    pub billing_policy_override: Option<crate::BillingPolicy>,
    pub credential_ready: Option<bool>,
    pub usage_query_revision: Option<u64>,
    /// Configured ACP availability only; not evidence of connection or authentication.
    /// Absent for Native accounts.
    pub acp_enabled: Option<bool>,
    /// Configured Native execution admission; absent for ACP accounts.
    pub native_enabled: Option<bool>,
    /// ACP connection identity from the authentication owner; absent for Native accounts.
    /// This is not a cross-domain freshness watermark.
    pub acp_connection_revision: Option<u64>,
    /// 受管 ACP 模板标识；普通 command / 本地 CLI 与 Native 账号均为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_template: Option<crate::AcpProvider>,
    pub capabilities: AccountCapabilities,
}

/// Safe, display-only diagnostic from the published ACP definitions snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StudioAcpDefinitionDiagnostic {
    pub file_name: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum AccountDetail {
    Native(Box<StudioAccountSettings>),
    Acp(AcpAccountSettings),
}

/// Explicit observation demand, not a statistics scope/page/ACK protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AccountObservationTarget {
    Summaries,
    Detail { identity: AccountIdentity },
    Models { account_id: String },
    Usage,
    AcpAuth,
    AcpInstall,
    AcpLocalDetection,
    ChatGptLogin { login_id: String },
}

/// Complete replacement for one domain only. Missing detail/catalog means the target was deleted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AccountDomainFrame {
    Summaries {
        stamp: ResourceStamp,
        accounts: Vec<AccountSummary>,
        acp_diagnostics: Vec<StudioAcpDefinitionDiagnostic>,
    },
    Detail {
        stamp: ResourceStamp,
        identity: AccountIdentity,
        account: Option<AccountDetail>,
    },
    Models {
        stamp: ResourceStamp,
        account_id: String,
        catalog: Option<StudioAccountModelCatalog>,
    },
    Usage {
        stamp: ResourceStamp,
        accounts: Vec<AccountUsageObservation>,
    },
    AcpAuth {
        stamp: ResourceStamp,
        snapshot: AcpAuthSnapshot,
    },
    AcpInstall {
        stamp: ResourceStamp,
        snapshot: AcpInstallSnapshot,
    },
    AcpLocalDetection {
        stamp: ResourceStamp,
        snapshot: AcpLocalDetectionSnapshot,
    },
    ChatGptLogin {
        stamp: ResourceStamp,
        snapshot: super::ChatGptLoginSnapshot,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountUsagePhase {
    Unchecked,
    Querying,
    Succeeded,
    Unsupported,
    MissingCredential,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountUsageFailureCode {
    Configuration,
    Query,
    Cancelled,
    TaskFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountUsageFailure {
    pub code: AccountUsageFailureCode,
    pub retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountUsageObservation {
    pub account_id: String,
    pub query_revision: u64,
    pub revision: u64,
    pub phase: AccountUsagePhase,
    pub operation_id: Option<String>,
    pub checked_at: Option<i64>,
    pub failure: Option<AccountUsageFailure>,
    /// Only from this exact query identity, including while querying or after failure.
    pub last_good: Option<AccountUsageSuccess>,
    #[serde(default)]
    pub quota_restrictions: Vec<AccountQuotaRestriction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountQuotaRestrictionReason {
    Exhausted,
    Expired,
    InsufficientBalance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountQuotaRestriction {
    pub reason: AccountQuotaRestrictionReason,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub next_check_at: Option<i64>,
    pub pending_verification: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountUsageSuccess {
    pub checked_at: i64,
    pub value: AccountUsageValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AccountUsageValue {
    Balance {
        available: bool,
        balances: Vec<AccountMoneyBalance>,
    },
    Subscription {
        level: Option<String>,
        quotas: Vec<AccountQuota>,
    },
}

/// Decimal strings and currencies are provider facts; never summed across currencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountMoneyBalance {
    pub currency: String,
    pub total: String,
    pub granted: String,
    pub topped_up: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountQuota {
    pub window: AccountQuotaWindow,
    pub percentage: f64,
    pub used: Option<f64>,
    pub total: Option<f64>,
    pub remaining: Option<f64>,
    pub reset_at: Option<i64>,
    pub details: Vec<AccountQuotaDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum AccountQuotaWindow {
    FiveHour,
    Weekly,
    McpMonthly,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountQuotaDetail {
    pub name: String,
    pub used: Option<f64>,
    pub total: Option<f64>,
    pub percentage: Option<f64>,
}

/// Missing fields keep current values; restore uses template defaults (or clears optional fields).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum AccountTextPatch {
    #[default]
    Keep,
    Set {
        value: String,
    },
    Restore,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum AccountModelsPatch {
    #[default]
    Keep,
    Set {
        models: Vec<super::AccountModelUpdate>,
    },
    Restore,
}

/// Missing keeps the current override; restore clears it to use the shared default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ResponseIdleTimeoutPatch {
    #[default]
    Keep,
    Set {
        value: u64,
    },
    Restore,
}

impl ResponseIdleTimeoutPatch {
    fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PatchAccountRequest {
    pub operation_id: String,
    pub expected_revision: u64,
    pub account_id: String,
    /// Omitted to keep the current Native enablement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub authentication: super::AccountAuthenticationIntent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_compaction_policy: Option<super::RemoteCompactionPolicy>,
    #[serde(default, skip_serializing_if = "ResponseIdleTimeoutPatch::is_keep")]
    pub response_idle_timeout_secs: ResponseIdleTimeoutPatch,
    #[serde(default)]
    pub name: AccountTextPatch,
    #[serde(default)]
    pub base_url: AccountTextPatch,
    #[serde(default)]
    pub template_id: AccountTextPatch,
    #[serde(default)]
    pub protocol: AccountTextPatch,
    pub secret: super::AccountSecretUpdate,
    #[serde(default)]
    pub custom_models: AccountModelsPatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountConnectionMode {
    Http,
    WebSocket,
}

/// Explicit tagged intent: no omitted/null ambiguity and no stale sibling model fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum AutoCompactIntent {
    Set(u64),
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum ModelConnectionIntent {
    Set(AccountConnectionMode),
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetAccountModelAutoCompactRequest {
    pub operation_id: String,
    pub expected_revision: u64,
    pub account_id: String,
    pub model_id: String,
    pub limit: AutoCompactIntent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetAccountModelConnectionRequest {
    pub operation_id: String,
    pub expected_revision: u64,
    pub account_id: String,
    pub model_id: String,
    pub connection: ModelConnectionIntent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncAccountModelsRequest {
    pub operation_id: String,
    pub account_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncAccountModelsReply {
    /// Duplicate requests return the original operation, rather than claiming a new operation ran.
    pub operation_id: String,
    pub account_id: String,
    pub query_generation: u64,
    pub joined_existing: bool,
}

#[cfg(test)]
mod response_idle_timeout_patch_tests {
    use super::{PatchAccountRequest, ResponseIdleTimeoutPatch};
    use serde_json::{Value, json};

    #[test]
    fn account_patch_wire_distinguishes_omission_set_and_restore() {
        for (wire, expected) in [
            (None, ResponseIdleTimeoutPatch::Keep),
            (
                Some(json!({"kind": "set", "value": 45})),
                ResponseIdleTimeoutPatch::Set { value: 45 },
            ),
            (
                Some(json!({"kind": "restore"})),
                ResponseIdleTimeoutPatch::Restore,
            ),
        ] {
            let mut body = json!({
                "operationId": "patch-idle", "expectedRevision": 1, "accountId": "fixture",
                "secret": {"action": "preserve"},
            });
            if let Some(wire) = &wire {
                body["responseIdleTimeoutSecs"] = wire.clone();
            }
            let patch: PatchAccountRequest = serde_json::from_value(body).unwrap();
            assert_eq!(patch.response_idle_timeout_secs, expected);
            let encoded: Value = serde_json::to_value(patch).unwrap();
            assert_eq!(encoded.get("responseIdleTimeoutSecs"), wire.as_ref());
        }
    }
}

#[cfg(test)]
mod quota_restriction_wire_tests {
    use super::{
        AccountQuotaRestriction, AccountQuotaRestrictionReason, AccountUsageObservation,
        AccountUsagePhase,
    };
    use serde_json::json;

    #[test]
    fn quota_restriction_uses_camel_case_and_rejects_unknown_fields() {
        for (reason, wire) in [
            (AccountQuotaRestrictionReason::Exhausted, "exhausted"),
            (AccountQuotaRestrictionReason::Expired, "expired"),
            (
                AccountQuotaRestrictionReason::InsufficientBalance,
                "insufficientBalance",
            ),
        ] {
            let restriction = AccountQuotaRestriction {
                reason,
                model_id: Some("MiniMax-M4".into()),
                next_check_at: Some(1_800_000_000),
                pending_verification: true,
            };
            let encoded = serde_json::to_value(&restriction).unwrap();
            assert_eq!(
                encoded,
                json!({
                    "reason": wire,
                    "modelId": "MiniMax-M4",
                    "nextCheckAt": 1_800_000_000,
                    "pendingVerification": true,
                })
            );
            let decoded: AccountQuotaRestriction = serde_json::from_value(encoded).unwrap();
            assert_eq!(decoded, restriction);
        }
        let omitted: AccountQuotaRestriction = serde_json::from_value(json!({
            "reason": "exhausted",
            "pendingVerification": false,
        }))
        .unwrap();
        assert_eq!(omitted.model_id, None);
        assert_eq!(omitted.next_check_at, None);
        assert!(
            serde_json::from_value::<AccountQuotaRestriction>(json!({
                "reason": "exhausted",
                "pendingVerification": false,
                "extraField": 1,
            }))
            .is_err()
        );
    }

    #[test]
    fn usage_observation_defaults_missing_quota_restrictions_for_existing_caches() {
        let observation: AccountUsageObservation = serde_json::from_value(json!({
            "accountId": "acct-1",
            "queryRevision": 2,
            "revision": 3,
            "phase": "succeeded",
            "operationId": null,
            "checkedAt": 76,
            "failure": null,
            "lastGood": null,
        }))
        .unwrap();
        assert_eq!(observation.phase, AccountUsagePhase::Succeeded);
        assert!(observation.quota_restrictions.is_empty());
        let encoded = serde_json::to_value(&observation).unwrap();
        assert_eq!(encoded.get("quotaRestrictions"), Some(&json!([])));
    }
}
