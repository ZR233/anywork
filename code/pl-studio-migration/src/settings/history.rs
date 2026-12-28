//! Frozen historical wire trees for the `observed:accountUsage:v2` setting value.
//!
//! Every structure below is a byte-faithful copy of the wire shapes the historical
//! writers actually emitted, including their per-type strictness (some denied unknown
//! fields, some did not). Nothing here is a live fact source: the types never evolve,
//! never back new writes, and are decoded only at the Settings schema migration
//! boundary. The current payload and the runtime keep consuming the current protocol
//! DTOs; the explicit `TryFrom` conversions below are the only bridge from a frozen
//! tree into current types, and they run at the fallible pre-validation boundary.

use anyhow::{Error, Result, ensure};
use pl_model::config::AccountId;
use pl_studio_protocol::{
    AccountMoneyBalance, AccountQuota, AccountQuotaDetail, AccountQuotaWindow, AccountUsageFailure,
    AccountUsageFailureCode, AccountUsageObservation, AccountUsagePhase, AccountUsageSuccess,
    AccountUsageValue,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use super::payload::{AccountUsageSettingBinding, AccountUsageSettingPayload};

/// Typed admission for the embedded version header. The probe reads this one known
/// field as a real integer; every other field is validated afterwards by one of the
/// complete frozen structures below, never by inspecting a raw JSON value.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FormatVersionProbe {
    #[serde(default, deserialize_with = "present_format_version")]
    pub(super) format_version: Option<u64>,
}

fn present_format_version<'de, D>(deserializer: D) -> std::result::Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Only an absent header selects V2. An explicitly present null is not "unversioned".
    u64::deserialize(deserializer).map(Some)
}

// ---------------------------------------------------------------------------
// Frozen v2 product snapshot: the value before any embedded version header.
// ---------------------------------------------------------------------------

/// Mirror of the historical `AccountUsageStateSnapshot` wire (camelCase, tolerant of
/// unknown fields exactly like the decoder that once wrote it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SnapshotV2 {
    state: ResourceV2<SnapshotDataV2>,
}

impl SnapshotV2 {
    pub(super) fn revision_and_updated_at(&self) -> (u64, i64) {
        (self.state.revision(), self.state.updated_at())
    }
}

/// Mirror of the historical `AccountUsageStateData` wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotDataV2 {
    pub(super) config_fingerprint: String,
    pub(super) usages: Vec<UsageRecordV2>,
}

/// Mirror of the historical `AccountUsageRecord` wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageRecordV2 {
    pub(super) account_id: String,
    pub(super) revision: u64,
    pub(super) updated_at: i64,
    pub(super) last_operation_id: String,
    pub(super) state: UsageStateV2,
}

/// Mirror of the historical `AccountUsageState` wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
enum UsageStateV2 {
    Unsupported(UnsupportedUsageV2),
    MissingCredential(MissingCredentialUsageV2),
    Ready(ReadyUsageV2),
    Failed(FailedUsageV2),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnsupportedUsageV2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MissingCredentialUsageV2 {
    pub(super) message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadyUsageV2 {
    pub(super) data: UsageDataV2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FailedUsageV2 {
    pub(super) error: StateErrorV2,
}

/// Mirror of the historical `AccountUsageData` wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
enum UsageDataV2 {
    DeepSeekBalance(BalanceUsageV2),
    ZhipuCodingPlan(CodingPlanUsageV2),
}

/// Historical DeepSeek usage wire; field names stayed snake_case, keep them so.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct BalanceUsageV2 {
    pub(super) is_available: bool,
    pub(super) balances: Vec<BalanceInfoV2>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BalanceInfoV2 {
    pub(super) currency: String,
    pub(super) total_balance: String,
    pub(super) granted_balance: String,
    pub(super) topped_up_balance: String,
}

/// Historical Zhipu coding-plan wire; snake_case field names, default enum tagging.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CodingPlanUsageV2 {
    pub(super) level: Option<String>,
    pub(super) limits: Vec<QuotaLimitV2>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct QuotaLimitV2 {
    pub(super) window: QuotaWindowV2,
    pub(super) percentage: f64,
    pub(super) current_value: Option<f64>,
    pub(super) total: Option<f64>,
    pub(super) remaining: Option<f64>,
    pub(super) next_reset_at: Option<i64>,
    pub(super) usage_details: Vec<ToolUsageDetailV2>,
}

/// Externally tagged, exactly like the historical `ZhipuQuotaWindow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum QuotaWindowV2 {
    FiveHour,
    Weekly,
    McpMonthly,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ToolUsageDetailV2 {
    pub(super) name: String,
    pub(super) current_value: Option<f64>,
    pub(super) total: Option<f64>,
    pub(super) percentage: Option<f64>,
}

/// Mirror of the historical `ObservedResource<T>` wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
enum ResourceV2<T> {
    Uninitialized(UninitializedV2),
    Loading(LoadingV2),
    Ready(ReadyV2<T>),
    Refreshing(RefreshingV2<T>),
    Stale(StaleV2<T>),
    Degraded(DegradedV2<T>),
    Failed(FailedV2),
    Stopped(StoppedV2),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UninitializedV2 {
    pub(super) revision: u64,
    pub(super) updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LoadingV2 {
    pub(super) revision: u64,
    pub(super) operation: StateOperationV2,
    pub(super) operation_id: String,
    pub(super) started_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadyV2<T> {
    pub(super) revision: u64,
    pub(super) updated_at: i64,
    pub(super) last_checked_at: Option<i64>,
    pub(super) value: T,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RefreshingV2<T> {
    pub(super) revision: u64,
    pub(super) operation: StateOperationV2,
    pub(super) operation_id: String,
    pub(super) started_at: i64,
    pub(super) last_checked_at: Option<i64>,
    pub(super) value: T,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StaleV2<T> {
    pub(super) revision: u64,
    pub(super) stale_at: i64,
    pub(super) last_checked_at: Option<i64>,
    pub(super) value: T,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DegradedV2<T> {
    pub(super) revision: u64,
    pub(super) failed_at: i64,
    pub(super) last_checked_at: Option<i64>,
    pub(super) operation: StateOperationV2,
    pub(super) error: StateErrorV2,
    pub(super) value: T,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FailedV2 {
    pub(super) revision: u64,
    pub(super) failed_at: i64,
    pub(super) operation: StateOperationV2,
    pub(super) error: StateErrorV2,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoppedV2 {
    pub(super) revision: u64,
    pub(super) stopped_at: i64,
}

/// Mirror of the historical `StateOperation` wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum StateOperationV2 {
    Initialize,
    Activate,
    Reload,
    Reconcile,
    Discover,
    Check,
    Probe,
    Repair,
    Reset,
    Shutdown,
}

/// Mirror of the historical `StateError` wire (camelCase, no unknown-field denial).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateErrorV2 {
    pub(super) code: String,
    pub(super) message: String,
    pub(super) retryable: bool,
}

impl<T> ResourceV2<T> {
    /// The business revision, mirroring the historical accessor for every phase.
    pub(super) fn revision(&self) -> u64 {
        match self {
            Self::Uninitialized(state) => state.revision,
            Self::Loading(state) => state.revision,
            Self::Ready(state) => state.revision,
            Self::Refreshing(state) => state.revision,
            Self::Stale(state) => state.revision,
            Self::Degraded(state) => state.revision,
            Self::Failed(state) => state.revision,
            Self::Stopped(state) => state.revision,
        }
    }

    /// The last state-change time, mirroring the historical per-phase timestamps.
    pub(super) fn updated_at(&self) -> i64 {
        match self {
            Self::Uninitialized(state) => state.updated_at,
            Self::Loading(state) => state.started_at,
            Self::Ready(state) => state.updated_at,
            Self::Refreshing(state) => state.started_at,
            Self::Stale(state) => state.stale_at,
            Self::Degraded(state) => state.failed_at,
            Self::Failed(state) => state.failed_at,
            Self::Stopped(state) => state.stopped_at,
        }
    }
}

// ---------------------------------------------------------------------------
// Frozen v3 cache value: current-shaped fields plus an embedded version header.
// ---------------------------------------------------------------------------

/// Mirror of the historical `formatVersion = 3` cache wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CacheV3 {
    pub(super) format_version: u32,
    pub(super) revision: u64,
    pub(super) updated_at: i64,
    accounts: Vec<BindingV3>,
    #[serde(default)]
    pub(super) legacy_unbound: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BindingV3 {
    pub(super) query_identity: String,
    pub(super) observation: ObservationV3,
}

/// Mirror of the historical `AccountUsageObservation` wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObservationV3 {
    pub(super) account_id: String,
    pub(super) query_revision: u64,
    pub(super) revision: u64,
    pub(super) phase: PhaseV3,
    pub(super) operation_id: Option<String>,
    pub(super) checked_at: Option<i64>,
    pub(super) failure: Option<FailureV3>,
    pub(super) last_good: Option<SuccessV3>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum PhaseV3 {
    Unchecked,
    Querying,
    Succeeded,
    Unsupported,
    MissingCredential,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FailureV3 {
    pub(super) code: FailureCodeV3,
    pub(super) retryable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FailureCodeV3 {
    Configuration,
    Query,
    Cancelled,
    TaskFailed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SuccessV3 {
    pub(super) checked_at: i64,
    pub(super) value: ValueV3,
}

/// Mirror of the historical `AccountUsageValue` wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ValueV3 {
    Balance {
        available: bool,
        balances: Vec<MoneyBalanceV3>,
    },
    Subscription {
        level: Option<String>,
        quotas: Vec<QuotaV3>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MoneyBalanceV3 {
    pub(super) currency: String,
    pub(super) total: String,
    pub(super) granted: String,
    pub(super) topped_up: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuotaV3 {
    pub(super) window: QuotaWindowV3,
    #[serde(deserialize_with = "pl_studio_protocol::legacy_finite_number")]
    pub(super) percentage: f64,
    #[serde(default, deserialize_with = "legacy_optional_number")]
    pub(super) used: Option<f64>,
    #[serde(default, deserialize_with = "legacy_optional_number")]
    pub(super) total: Option<f64>,
    #[serde(default, deserialize_with = "legacy_optional_number")]
    pub(super) remaining: Option<f64>,
    pub(super) reset_at: Option<i64>,
    pub(super) details: Vec<QuotaDetailV3>,
}

/// Adjacently tagged, exactly like the historical `AccountQuotaWindow`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
enum QuotaWindowV3 {
    FiveHour,
    Weekly,
    McpMonthly,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuotaDetailV3 {
    pub(super) name: String,
    #[serde(default, deserialize_with = "legacy_optional_number")]
    pub(super) used: Option<f64>,
    #[serde(default, deserialize_with = "legacy_optional_number")]
    pub(super) total: Option<f64>,
    #[serde(default, deserialize_with = "legacy_optional_number")]
    pub(super) percentage: Option<f64>,
}

fn legacy_optional_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Option::<serde_json::Number>::deserialize(d)?
        .map(|number| {
            number
                .as_f64()
                .filter(|number| number.is_finite())
                .ok_or_else(|| serde::de::Error::custom("legacy quota must be finite"))
        })
        .transpose()
}

// ---------------------------------------------------------------------------
// Explicit bridge from the frozen v3 tree into the current payload types. These
// conversions run only at the fallible pre-validation boundary, before the
// infallible `MigratesTo` step; total mappings stay plain `From`.
// ---------------------------------------------------------------------------

impl From<PhaseV3> for AccountUsagePhase {
    fn from(phase: PhaseV3) -> Self {
        match phase {
            PhaseV3::Unchecked => Self::Unchecked,
            PhaseV3::Querying => Self::Querying,
            PhaseV3::Succeeded => Self::Succeeded,
            PhaseV3::Unsupported => Self::Unsupported,
            PhaseV3::MissingCredential => Self::MissingCredential,
            PhaseV3::Failed => Self::Failed,
        }
    }
}

impl From<FailureCodeV3> for AccountUsageFailureCode {
    fn from(code: FailureCodeV3) -> Self {
        match code {
            FailureCodeV3::Configuration => Self::Configuration,
            FailureCodeV3::Query => Self::Query,
            FailureCodeV3::Cancelled => Self::Cancelled,
            FailureCodeV3::TaskFailed => Self::TaskFailed,
        }
    }
}

impl From<MoneyBalanceV3> for AccountMoneyBalance {
    fn from(balance: MoneyBalanceV3) -> Self {
        Self {
            currency: balance.currency,
            total: balance.total,
            granted: balance.granted,
            topped_up: balance.topped_up,
        }
    }
}

impl From<QuotaDetailV3> for AccountQuotaDetail {
    fn from(detail: QuotaDetailV3) -> Self {
        Self {
            name: detail.name,
            used: detail.used,
            total: detail.total,
            percentage: detail.percentage,
        }
    }
}

impl From<QuotaWindowV3> for AccountQuotaWindow {
    fn from(window: QuotaWindowV3) -> Self {
        match window {
            QuotaWindowV3::FiveHour => Self::FiveHour,
            QuotaWindowV3::Weekly => Self::Weekly,
            QuotaWindowV3::McpMonthly => Self::McpMonthly,
            QuotaWindowV3::Other(other) => Self::Other(other),
        }
    }
}

impl From<QuotaV3> for AccountQuota {
    fn from(quota: QuotaV3) -> Self {
        Self {
            window: quota.window.into(),
            percentage: quota.percentage,
            used: quota.used,
            total: quota.total,
            remaining: quota.remaining,
            reset_at: quota.reset_at,
            details: quota.details.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<ValueV3> for AccountUsageValue {
    fn from(value: ValueV3) -> Self {
        match value {
            ValueV3::Balance {
                available,
                balances,
            } => Self::Balance {
                available,
                balances: balances.into_iter().map(Into::into).collect(),
            },
            ValueV3::Subscription { level, quotas } => Self::Subscription {
                level,
                quotas: quotas.into_iter().map(Into::into).collect(),
            },
        }
    }
}

impl From<SuccessV3> for AccountUsageSuccess {
    fn from(success: SuccessV3) -> Self {
        Self {
            checked_at: success.checked_at,
            value: success.value.into(),
        }
    }
}

impl From<FailureV3> for AccountUsageFailure {
    fn from(failure: FailureV3) -> Self {
        Self {
            code: failure.code.into(),
            retryable: failure.retryable,
        }
    }
}

impl From<ObservationV3> for AccountUsageObservation {
    fn from(observation: ObservationV3) -> Self {
        Self {
            account_id: observation.account_id,
            query_revision: observation.query_revision,
            revision: observation.revision,
            phase: observation.phase.into(),
            operation_id: observation.operation_id,
            checked_at: observation.checked_at,
            failure: observation.failure.map(Into::into),
            last_good: observation.last_good.map(Into::into),
            quota_restrictions: Vec::new(),
        }
    }
}

impl TryFrom<BindingV3> for AccountUsageSettingBinding {
    type Error = Error;

    fn try_from(binding: BindingV3) -> Result<Self> {
        AccountId::new(&binding.observation.account_id)?;
        Ok(Self {
            query_identity: binding.query_identity,
            observation: binding.observation.into(),
            quota_recovery: Vec::new(),
        })
    }
}

impl TryFrom<CacheV3> for AccountUsageSettingPayload {
    type Error = Error;

    fn try_from(cache: CacheV3) -> Result<Self> {
        let mut accounts = Vec::with_capacity(cache.accounts.len());
        let mut seen = BTreeSet::new();
        for binding in cache.accounts {
            let converted = AccountUsageSettingBinding::try_from(binding)?;
            let id = AccountId::new(&converted.observation.account_id)?;
            ensure!(seen.insert(id), "duplicate account usage cache identity");
            accounts.push(converted);
        }
        Ok(Self {
            revision: cache.revision,
            updated_at: cache.updated_at,
            accounts,
            legacy_unbound: cache.legacy_unbound,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CACHE_V3: &str = r#"{"formatVersion":3,"revision":5,"updatedAt":77,"accounts":[{"queryIdentity":"identity-a","observation":{"accountId":"acct-1","queryRevision":2,"revision":3,"phase":"querying","operationId":"op-7","checkedAt":76,"failure":{"code":"cancelled","retryable":true},"lastGood":{"checkedAt":75,"value":{"kind":"subscription","level":"MAX","quotas":[{"window":{"kind":"fiveHour"},"percentage":50,"used":5.5,"total":10.25,"remaining":4.75,"resetAt":99,"details":[{"name":"tool","used":1.25,"total":2.5,"percentage":50}]}]}}}}],"legacyUnbound":"old bytes"}"#;

    #[test]
    fn frozen_v3_converts_to_the_current_payload_via_try_from() {
        let cache: CacheV3 = serde_json::from_str(CACHE_V3).expect("v3 wire parses");
        let payload = AccountUsageSettingPayload::try_from(cache).expect("conversion succeeds");
        assert_eq!(payload.revision, 5);
        assert_eq!(payload.updated_at, 77);
        assert_eq!(payload.legacy_unbound.as_deref(), Some("old bytes"));
        let binding = payload.accounts.first().expect("one binding");
        assert_eq!(binding.query_identity, "identity-a");
        assert_eq!(binding.observation.account_id, "acct-1");
        assert_eq!(binding.observation.phase, AccountUsagePhase::Querying);
        assert_eq!(
            binding
                .observation
                .failure
                .as_ref()
                .map(|failure| failure.code),
            Some(AccountUsageFailureCode::Cancelled)
        );
        let AccountUsageValue::Subscription { level, quotas } = &binding
            .observation
            .last_good
            .as_ref()
            .expect("last good converts")
            .value
        else {
            panic!("expected a subscription value");
        };
        assert_eq!(level.as_deref(), Some("MAX"));
        assert_eq!(quotas[0].window, AccountQuotaWindow::FiveHour);
        assert_eq!(quotas[0].used, Some(5.5));
    }

    #[test]
    fn frozen_v3_try_from_rejects_invalid_and_duplicate_identities() {
        let duplicate_raw = r#"{"formatVersion":3,"revision":5,"updatedAt":77,"accounts":[{"queryIdentity":"a","observation":{"accountId":"dup","queryRevision":1,"revision":1,"phase":"unchecked","operationId":null,"checkedAt":null,"failure":null,"lastGood":null}},{"queryIdentity":"b","observation":{"accountId":"dup","queryRevision":1,"revision":1,"phase":"unchecked","operationId":null,"checkedAt":null,"failure":null,"lastGood":null}}],"legacyUnbound":null}"#;
        let cache: CacheV3 = serde_json::from_str(duplicate_raw).expect("v3 wire parses");
        assert!(AccountUsageSettingPayload::try_from(cache).is_err());

        let blank_raw = r#"{"formatVersion":3,"revision":5,"updatedAt":77,"accounts":[{"queryIdentity":"a","observation":{"accountId":"  ","queryRevision":1,"revision":1,"phase":"unchecked","operationId":null,"checkedAt":null,"failure":null,"lastGood":null}}],"legacyUnbound":null}"#;
        let cache: CacheV3 = serde_json::from_str(blank_raw).expect("v3 wire parses");
        assert!(AccountUsageSettingPayload::try_from(cache).is_err());
    }
}
