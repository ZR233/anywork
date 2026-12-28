//! Provider-scoped classification and trusted reset extraction for quota failures.

use pl_protocol::{ProviderFailure, RetryDisposition};
use serde_json::Value;

use crate::AccountQuotaRestrictionReason;

pub(super) const GOOGLE_ERROR_INFO_TYPE: &str = "type.googleapis.com/google.rpc.ErrorInfo";

const PROTOCOL_OPENAI: &str = "open_ai";
const PROTOCOL_DEEPSEEK: &str = "deep_seek";
const PROTOCOL_ZHIPU: &str = "zhipu";
const PROTOCOL_MINIMAX: &str = "minimax";
const PROTOCOL_GEMINI: &str = "gemini";

pub(super) fn classify_reason_and_scope(
    protocol_id: &str,
    failure: &ProviderFailure,
) -> (AccountQuotaRestrictionReason, bool) {
    for candidate in [failure.code.as_deref(), failure.error_type.as_deref()]
        .into_iter()
        .flatten()
    {
        if let Some(classified) = classify_provider_code(protocol_id, candidate) {
            return classified;
        }
    }
    if protocol_id == PROTOCOL_GEMINI && has_google_billing_disabled(failure.details.as_deref()) {
        return (AccountQuotaRestrictionReason::Expired, true);
    }
    if failure.http_status == Some(402) {
        return (AccountQuotaRestrictionReason::InsufficientBalance, false);
    }
    (AccountQuotaRestrictionReason::Exhausted, false)
}

fn classify_provider_code(
    protocol_id: &str,
    value: &str,
) -> Option<(AccountQuotaRestrictionReason, bool)> {
    match protocol_id {
        // https://docs.z.ai/api-reference/api-code.md
        PROTOCOL_ZHIPU => match value {
            "1113" => Some((AccountQuotaRestrictionReason::InsufficientBalance, true)),
            "1309" => Some((AccountQuotaRestrictionReason::Expired, true)),
            "1308" | "1310" | "1316" | "1317" | "1318" | "1319" | "1320" | "1321" => {
                Some((AccountQuotaRestrictionReason::Exhausted, true))
            }
            _ => None,
        },
        PROTOCOL_MINIMAX => match value {
            "1008" => Some((AccountQuotaRestrictionReason::InsufficientBalance, true)),
            "2053" | "2067" => Some((AccountQuotaRestrictionReason::Exhausted, false)),
            _ => None,
        },
        PROTOCOL_DEEPSEEK => match value {
            "insufficient_balance" => {
                Some((AccountQuotaRestrictionReason::InsufficientBalance, true))
            }
            "insufficient_quota" => Some((AccountQuotaRestrictionReason::Exhausted, false)),
            _ => None,
        },
        PROTOCOL_OPENAI => match value {
            "billing_not_active" => Some((AccountQuotaRestrictionReason::Expired, true)),
            "credit_balance_exhausted" => {
                Some((AccountQuotaRestrictionReason::InsufficientBalance, true))
            }
            "billing_hard_limit_reached" => Some((AccountQuotaRestrictionReason::Exhausted, true)),
            "insufficient_quota"
            | "usage_limit_reached"
            | "subscription_sharing_usage_limit_exceeded"
            | "subscription_sharing_workplace_individual_usage_limit_exceeded" => {
                Some((AccountQuotaRestrictionReason::Exhausted, false))
            }
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn trusted_next_check_at(protocol_id: &str, failure: &ProviderFailure) -> Option<i64> {
    if failure.retry == RetryDisposition::WaitUnrepresentable {
        return None;
    }
    if protocol_id == PROTOCOL_OPENAI
        && is_usage_limit_reached(failure)
        && let Some(next_check_at) = chatgpt_usage_limit_reset(failure)
    {
        return Some(next_check_at);
    }
    let wait_ms = failure
        .reported_wait_ms
        .or_else(|| failure.retry.retry_after_ms())
        .filter(|ms| *ms > 0)?;
    let observed_ms = failure.observed_at_unix_ms?;
    let next_ms = observed_ms.checked_add(wait_ms)?;
    i64::try_from(next_ms.div_ceil(1_000)).ok()
}

fn is_usage_limit_reached(failure: &ProviderFailure) -> bool {
    [failure.code.as_deref(), failure.error_type.as_deref()].contains(&Some("usage_limit_reached"))
}

fn chatgpt_usage_limit_reset(failure: &ProviderFailure) -> Option<i64> {
    let details = failure.details.as_deref()?.as_object()?;
    let observed_ms = failure.observed_at_unix_ms;
    if let Some(resets_at) = details
        .get("resetsAt")
        .and_then(Value::as_i64)
        .filter(|secs| *secs > 0)
    {
        let is_future = observed_ms
            .and_then(|ms| i64::try_from(ms / 1_000).ok())
            .is_none_or(|now_secs| resets_at > now_secs);
        if is_future {
            return Some(resets_at);
        }
    }
    let wait_secs = details
        .get("resetsInSeconds")
        .and_then(Value::as_u64)
        .filter(|secs| *secs > 0)?;
    let wait_ms = wait_secs.checked_mul(1_000)?;
    let next_ms = observed_ms?.checked_add(wait_ms)?;
    i64::try_from(next_ms.div_ceil(1_000)).ok()
}

fn has_google_billing_disabled(details: Option<&Value>) -> bool {
    details.and_then(Value::as_array).is_some_and(|entries| {
        entries.iter().any(|entry| {
            entry.get("@type").and_then(Value::as_str) == Some(GOOGLE_ERROR_INFO_TYPE)
                && entry.get("reason").and_then(Value::as_str) == Some("BILLING_DISABLED")
        })
    })
}
