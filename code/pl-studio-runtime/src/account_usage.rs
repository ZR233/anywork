mod minimax;

use std::collections::BTreeSet;
use std::time::Duration;

use pl_model::config::AccountConfig;
use pl_model::protocol::ProtocolEndpoint;
use pl_model::protocol::providers::minimax as minimax_provider;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT_LANGUAGE, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::Deserialize;
use serde_json::Value;

use crate::PureError;
use crate::protocol::{
    AccountMoneyBalance, AccountQuota, AccountQuotaDetail, AccountQuotaRestrictionReason,
    AccountQuotaWindow, AccountUsageFailure, AccountUsageFailureCode, AccountUsageValue,
};
use crate::studio::unix_seconds;

const ZHIPU_TOKEN_LIMIT_TYPE: &str = "TOKENS_LIMIT";
const ZHIPU_TIME_LIMIT_TYPE: &str = "TIME_LIMIT";
const BALANCE_SCOPE_KEY: &str = "balance";
const ZHIPU_FIVE_HOUR_SCOPE_KEY: &str = "zhipu:fiveHour";
const ZHIPU_WEEKLY_SCOPE_KEY: &str = "zhipu:weekly";
const ZHIPU_PLAN_EXPIRED_SCOPE_KEY: &str = "zhipu:plan:expired";
const ZHIPU_PLAN_EXHAUSTED_SCOPE_KEY: &str = "zhipu:plan:exhausted";
const ZHIPU_EXPIRED_CODE: &str = "1309";
const ZHIPU_EXHAUSTED_CODES: &[&str] = &["1308", "1310"];
const ZHIPU_RATE_LIMIT_CODE: &str = "1302";

#[derive(Debug, Clone)]
pub(crate) enum AccountUsageQueryOutcome {
    Ready {
        checked_at: i64,
        value: AccountUsageValue,
        quota_evidence: QueryQuotaEvidence,
    },
    Unsupported,
    MissingCredential,
    Failed(AccountUsageFailure),
    FailedWithEvidence {
        failure: AccountUsageFailure,
        quota_evidence: QueryQuotaEvidence,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct QueryQuotaEvidence {
    /// Structured windows conclusively observed in this query response.
    pub windows: Vec<QuotaWindowObservation>,
    /// Account-wide call-side restriction reasons covered as healthy or superseded
    /// by structured windows in this response.
    pub covered_account_reasons: Vec<AccountQuotaRestrictionReason>,
    /// Model-scoped call-side `(model_id, reason)` pairs covered as healthy or
    /// superseded by structured windows in this response.
    pub covered_model_reasons: Vec<(String, AccountQuotaRestrictionReason)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuotaWindowObservation {
    pub scope_key: String,
    pub model_id: Option<String>,
    pub restriction: Option<QuotaWindowRestriction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct QuotaWindowRestriction {
    pub reason: AccountQuotaRestrictionReason,
    /// Provider-reported reset deadline in UTC Unix seconds, when valid and positive.
    pub reset_at: Option<i64>,
}

pub(super) fn ms_to_reset_secs(ms: i64) -> Option<i64> {
    (ms > 0).then(|| ms / 1_000 + i64::from(ms % 1_000 != 0))
}

pub(super) fn merge_window_slot(
    slot: &mut Option<Option<QuotaWindowRestriction>>,
    incoming: Option<QuotaWindowRestriction>,
) {
    match (slot.as_mut(), incoming) {
        (None, next) => *slot = Some(next),
        (Some(current @ None), Some(next)) => *current = Some(next),
        (Some(Some(current)), Some(next)) => {
            current.reset_at = match (current.reset_at, next.reset_at) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
        }
        (Some(Some(_)), None) | (Some(None), None) => {}
    }
}

pub(super) fn balance_quota_evidence(available: bool) -> QueryQuotaEvidence {
    QueryQuotaEvidence {
        windows: vec![QuotaWindowObservation {
            scope_key: BALANCE_SCOPE_KEY.to_owned(),
            model_id: None,
            restriction: (!available).then_some(QuotaWindowRestriction {
                reason: AccountQuotaRestrictionReason::InsufficientBalance,
                reset_at: None,
            }),
        }],
        covered_account_reasons: vec![AccountQuotaRestrictionReason::InsufficientBalance],
        covered_model_reasons: Vec::new(),
    }
}

#[derive(Debug, Deserialize)]
struct DeepSeekBalanceResponse {
    is_available: bool,
    balance_infos: Vec<DeepSeekBalanceInfoResponse>,
}

#[derive(Debug, Deserialize)]
struct DeepSeekBalanceInfoResponse {
    currency: String,
    total_balance: String,
    granted_balance: String,
    topped_up_balance: String,
}

#[derive(Debug, Deserialize)]
struct ZhipuEnvelope {
    #[serde(default)]
    code: Option<Value>,
    #[serde(default)]
    success: Option<bool>,
    #[serde(default)]
    data: Option<ZhipuQuotaData>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ZhipuQuotaData {
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    limits: Vec<ZhipuQuotaLimitResponse>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ZhipuQuotaLimitResponse {
    #[serde(rename = "type")]
    limit_type: String,
    #[serde(default)]
    unit: Option<i64>,
    #[serde(default)]
    number: Option<i64>,
    #[serde(default)]
    percentage: Option<f64>,
    #[serde(default)]
    current_value: Option<f64>,
    #[serde(default)]
    usage: Option<f64>,
    #[serde(default)]
    next_reset_time: Option<i64>,
    #[serde(default)]
    usage_details: Option<Value>,
}

async fn query_deepseek_balance(
    info: &ProtocolEndpoint,
) -> crate::Result<(AccountUsageValue, QueryQuotaEvidence)> {
    let token = required_token(info)?;
    let url = endpoint_url(&info.base_url, "/user/balance")?;
    let response = reqwest_client()?
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(http_error)?;
    let status = response.status();
    let body = response.text().await.map_err(http_error)?;
    if !status.is_success() {
        return Err(PureError::HttpError(format!(
            "DeepSeek balance request failed: HTTP {status}"
        )));
    }
    parse_deepseek_balance_with_evidence(&body)
}

#[derive(Debug)]
pub(super) enum ZhipuQueryFailure {
    Plain,
    Expired,
    Exhausted,
}

impl ZhipuQueryFailure {
    pub(super) fn into_outcome(self) -> AccountUsageQueryOutcome {
        match self {
            Self::Plain => plain_query_failure(),
            Self::Expired => zhipu_plan_error_outcome(
                ZHIPU_PLAN_EXPIRED_SCOPE_KEY,
                AccountQuotaRestrictionReason::Expired,
            ),
            Self::Exhausted => zhipu_plan_error_outcome(
                ZHIPU_PLAN_EXHAUSTED_SCOPE_KEY,
                AccountQuotaRestrictionReason::Exhausted,
            ),
        }
    }
}

async fn query_zhipu_coding_plan_usage(
    info: &ProtocolEndpoint,
) -> Result<(AccountUsageValue, QueryQuotaEvidence), ZhipuQueryFailure> {
    let token = required_token(info).map_err(|_| ZhipuQueryFailure::Plain)?;
    let url = endpoint_url(&info.base_url, "/api/monitor/usage/quota/limit")
        .map_err(|_| ZhipuQueryFailure::Plain)?;
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&token).map_err(|_| ZhipuQueryFailure::Plain)?,
    );
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-US,en"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let response = reqwest_client()
        .map_err(|_| ZhipuQueryFailure::Plain)?
        .get(url)
        .headers(headers)
        .send()
        .await
        .map_err(|_| ZhipuQueryFailure::Plain)?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|_| ZhipuQueryFailure::Plain)?;
    if !status.is_success() {
        return Err(zhipu_status_error_failure(status, &body));
    }
    parse_zhipu_coding_plan_usage_outcome(&body)
}

fn parse_deepseek_balance_with_evidence(
    body: &str,
) -> crate::Result<(AccountUsageValue, QueryQuotaEvidence)> {
    let response: DeepSeekBalanceResponse = serde_json::from_str(body)?;
    let available = response.is_available;
    let value = AccountUsageValue::Balance {
        available,
        balances: response
            .balance_infos
            .into_iter()
            .map(|balance| AccountMoneyBalance {
                currency: balance.currency,
                total: balance.total_balance,
                granted: balance.granted_balance,
                topped_up: balance.topped_up_balance,
            })
            .collect(),
    };
    Ok((value, balance_quota_evidence(available)))
}

pub(super) fn parse_zhipu_coding_plan_usage_outcome(
    body: &str,
) -> Result<(AccountUsageValue, QueryQuotaEvidence), ZhipuQueryFailure> {
    let envelope: ZhipuEnvelope =
        serde_json::from_str(body).map_err(|_| ZhipuQueryFailure::Plain)?;
    if matches!(envelope.success, Some(false)) {
        let code = envelope.code.as_ref().and_then(zhipu_code_str);
        return Err(zhipu_coded_failure(code.as_deref()));
    }
    let data = envelope.data.ok_or(ZhipuQueryFailure::Plain)?;
    let evidence = zhipu_quota_evidence(&data.limits);
    let value = AccountUsageValue::Subscription {
        level: data.level,
        quotas: data.limits.into_iter().map(zhipu_quota_limit).collect(),
    };
    Ok((value, evidence))
}

fn zhipu_status_error_failure(status: StatusCode, body: &str) -> ZhipuQueryFailure {
    if status == StatusCode::TOO_MANY_REQUESTS
        && let Ok(value) = serde_json::from_str::<Value>(body)
    {
        let code = value
            .get("error")
            .and_then(|error| error.get("code"))
            .or_else(|| value.get("code"))
            .and_then(zhipu_code_str);
        return zhipu_coded_failure(code.as_deref());
    }
    ZhipuQueryFailure::Plain
}

fn zhipu_code_str(value: &Value) -> Option<String> {
    match value {
        Value::Number(number) => number.as_i64().map(|code| code.to_string()),
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        _ => None,
    }
}

fn zhipu_coded_failure(code: Option<&str>) -> ZhipuQueryFailure {
    match code {
        Some(ZHIPU_EXPIRED_CODE) => ZhipuQueryFailure::Expired,
        Some(code) if ZHIPU_EXHAUSTED_CODES.contains(&code) => ZhipuQueryFailure::Exhausted,
        Some(ZHIPU_RATE_LIMIT_CODE) => ZhipuQueryFailure::Plain,
        _ => ZhipuQueryFailure::Plain,
    }
}

fn zhipu_plan_error_outcome(
    scope_key: &str,
    reason: AccountQuotaRestrictionReason,
) -> AccountUsageQueryOutcome {
    AccountUsageQueryOutcome::FailedWithEvidence {
        failure: AccountUsageFailure {
            code: AccountUsageFailureCode::Query,
            retryable: false,
        },
        quota_evidence: QueryQuotaEvidence {
            windows: vec![QuotaWindowObservation {
                scope_key: scope_key.to_owned(),
                model_id: None,
                restriction: Some(QuotaWindowRestriction {
                    reason,
                    reset_at: None,
                }),
            }],
            covered_account_reasons: vec![reason],
            covered_model_reasons: Vec::new(),
        },
    }
}

fn zhipu_quota_evidence(limits: &[ZhipuQuotaLimitResponse]) -> QueryQuotaEvidence {
    let mut five_hour = None;
    let mut weekly = None;
    for limit in limits {
        let slot = match zhipu_quota_window(limit) {
            AccountQuotaWindow::FiveHour => &mut five_hour,
            AccountQuotaWindow::Weekly => &mut weekly,
            // MCP and unknown limit windows never block text/model delegation.
            AccountQuotaWindow::McpMonthly | AccountQuotaWindow::Other(_) => continue,
        };
        if let Some(restriction) = zhipu_window_restriction(limit) {
            merge_window_slot(slot, restriction);
        }
    }
    // A valid subscription snapshot proves the plan is active again even if a
    // specific token window remains exhausted or is omitted from this response.
    let mut windows = vec![QuotaWindowObservation {
        scope_key: ZHIPU_PLAN_EXPIRED_SCOPE_KEY.to_owned(),
        model_id: None,
        restriction: None,
    }];
    for (scope_key, slot) in [
        (ZHIPU_FIVE_HOUR_SCOPE_KEY, five_hour),
        (ZHIPU_WEEKLY_SCOPE_KEY, weekly),
    ] {
        if let Some(restriction) = slot {
            windows.push(QuotaWindowObservation {
                scope_key: scope_key.to_owned(),
                model_id: None,
                restriction,
            });
        }
    }
    let mut covered_account_reasons = vec![AccountQuotaRestrictionReason::Expired];
    let has_exhausted = matches!(five_hour, Some(Some(_))) || matches!(weekly, Some(Some(_)));
    let both_healthy = matches!(five_hour, Some(None)) && matches!(weekly, Some(None));
    if has_exhausted || both_healthy {
        windows.push(QuotaWindowObservation {
            scope_key: ZHIPU_PLAN_EXHAUSTED_SCOPE_KEY.to_owned(),
            model_id: None,
            restriction: None,
        });
        covered_account_reasons.push(AccountQuotaRestrictionReason::Exhausted);
    }
    QueryQuotaEvidence {
        windows,
        covered_account_reasons,
        covered_model_reasons: Vec::new(),
    }
}

/// Returns `None` when raw fields are missing, invalid or inconclusive.
/// Exact counts always take precedence over potentially rounded percentages.
fn zhipu_window_restriction(
    limit: &ZhipuQuotaLimitResponse,
) -> Option<Option<QuotaWindowRestriction>> {
    let reset_at = limit.next_reset_time.and_then(ms_to_reset_secs);
    if let (Some(used), Some(total)) = (limit.current_value, limit.usage) {
        if !used.is_finite() || !total.is_finite() || used < 0.0 || total <= 0.0 {
            return None;
        }
        return Some((used >= total).then_some(QuotaWindowRestriction {
            reason: AccountQuotaRestrictionReason::Exhausted,
            reset_at,
        }));
    }
    let percentage = limit.percentage?;
    if !percentage.is_finite() || !(0.0..=100.0).contains(&percentage) {
        return None;
    }
    Some((percentage == 100.0).then_some(QuotaWindowRestriction {
        reason: AccountQuotaRestrictionReason::Exhausted,
        reset_at,
    }))
}

fn zhipu_quota_limit(limit: ZhipuQuotaLimitResponse) -> AccountQuota {
    let total = limit.usage;
    let used = limit.current_value;
    AccountQuota {
        window: zhipu_quota_window(&limit),
        percentage: limit.percentage.unwrap_or(0.0),
        used,
        total,
        remaining: match (total, used) {
            (Some(total), Some(current)) => Some((total - current).max(0.0)),
            _ => None,
        },
        reset_at: limit.next_reset_time.map(|value| value / 1_000),
        details: limit
            .usage_details
            .as_ref()
            .map(zhipu_tool_usage_details)
            .unwrap_or_default(),
    }
}

fn zhipu_quota_window(limit: &ZhipuQuotaLimitResponse) -> AccountQuotaWindow {
    match (limit.limit_type.as_str(), limit.unit, limit.number) {
        (ZHIPU_TOKEN_LIMIT_TYPE, Some(3), Some(5)) => AccountQuotaWindow::FiveHour,
        (ZHIPU_TOKEN_LIMIT_TYPE, Some(6), Some(1)) => AccountQuotaWindow::Weekly,
        (ZHIPU_TIME_LIMIT_TYPE, _, _) => AccountQuotaWindow::McpMonthly,
        _ => AccountQuotaWindow::Other(limit.limit_type.clone()),
    }
}

fn zhipu_tool_usage_details(value: &Value) -> Vec<AccountQuotaDetail> {
    match value {
        Value::Array(items) => items.iter().filter_map(zhipu_tool_usage_detail).collect(),
        Value::Object(map) => map
            .iter()
            .map(|(name, value)| {
                zhipu_tool_usage_detail(value).unwrap_or_else(|| AccountQuotaDetail {
                    name: humanize_tool_name(name),
                    used: value.as_f64(),
                    total: None,
                    percentage: None,
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn zhipu_tool_usage_detail(value: &Value) -> Option<AccountQuotaDetail> {
    let object = value.as_object()?;
    let name = first_string(
        object,
        &[
            "name",
            "tool",
            "toolName",
            "type",
            "id",
            "service",
            "serviceName",
        ],
    )?;
    Some(AccountQuotaDetail {
        name: humanize_tool_name(&name),
        used: first_number(object, &["currentValue", "current", "count", "used"]),
        total: first_number(object, &["total", "limit", "quota", "usage"]),
        percentage: first_number(object, &["percentage", "percent"]),
    })
}

fn first_string(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        map.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    })
}

fn first_number(map: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|key| map.get(*key).and_then(number_value))
}

fn number_value(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse::<f64>().ok()))
}

fn humanize_tool_name(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("web_search_prime")
        || trimmed.eq_ignore_ascii_case("web_search")
    {
        "Web Search".to_string()
    } else if trimmed.eq_ignore_ascii_case("web_reader") {
        "Web Reader".to_string()
    } else if trimmed.eq_ignore_ascii_case("zread") {
        "ZRead".to_string()
    } else {
        trimmed
            .replace(['_', '-'], " ")
            .split_whitespace()
            .map(|part| {
                let mut chars = part.chars();
                chars.next().map_or_else(String::new, |first| {
                    let mut word = first.to_uppercase().collect::<String>();
                    word.push_str(chars.as_str());
                    word
                })
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn required_token(info: &ProtocolEndpoint) -> crate::Result<String> {
    info.bearer_token
        .as_ref()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .ok_or_else(|| PureError::ConfigError("account API key is not configured".to_string()))
}

fn endpoint_url(base_url: &str, path: &str) -> crate::Result<String> {
    let mut url = reqwest::Url::parse(base_url.trim())
        .map_err(|error| PureError::ConfigError(format!("invalid account base_url: {error}")))?;
    url.set_path(path);
    url.set_query(None);
    Ok(url.to_string())
}

fn reqwest_client() -> crate::Result<reqwest::Client> {
    reqwest::Client::builder()
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(http_error)
}

fn http_error(error: reqwest::Error) -> PureError {
    PureError::HttpError(error.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccountUsageQueryKind {
    DeepSeek,
    Subscription,
    MiniMax(minimax_provider::Region, minimax_provider::AccountKind),
}

pub(crate) fn account_usage_query_kind(template_id: Option<&str>) -> Option<AccountUsageQueryKind> {
    let template_id = template_id?;
    if let Some((region, kind)) = minimax_provider::account_template(template_id) {
        return Some(AccountUsageQueryKind::MiniMax(region, kind));
    }
    let normalized = template_id.trim().replace('_', "-");
    match normalized.as_str() {
        "deepseek" => Some(AccountUsageQueryKind::DeepSeek),
        "zhipu-coding-plan" => Some(AccountUsageQueryKind::Subscription),
        _ => None,
    }
}

fn configured_usage_query_kind(provider: &AccountConfig) -> Option<AccountUsageQueryKind> {
    let kind = account_usage_query_kind(provider.template_id().map(|id| id.as_str()))?;
    match kind {
        AccountUsageQueryKind::MiniMax(region, _) => (provider.authentication
            == crate::AccountAuthenticationMethod::ApiKey
            && provider.protocol == minimax_provider::ID
            && region.matches_base_url(&provider.base_url))
        .then_some(kind),
        _ => (provider.protocol != minimax_provider::ID).then_some(kind),
    }
}

pub(crate) fn supports_account_usage(provider: &AccountConfig) -> bool {
    !provider.uses_chatgpt_subscription() && configured_usage_query_kind(provider).is_some()
}

/// Reports whether the provider's usage endpoint can conclusively observe or clear
/// a restriction for `(model_id, reason)`.
pub(crate) fn query_can_verify_restriction(
    provider: &AccountConfig,
    model_id: Option<&str>,
    reason: AccountQuotaRestrictionReason,
) -> bool {
    if !supports_account_usage(provider) {
        return false;
    }
    match configured_usage_query_kind(provider) {
        Some(
            AccountUsageQueryKind::DeepSeek
            | AccountUsageQueryKind::MiniMax(_, minimax_provider::AccountKind::Api),
        ) => model_id.is_none() && reason == AccountQuotaRestrictionReason::InsufficientBalance,
        Some(AccountUsageQueryKind::Subscription) => {
            model_id.is_none()
                && matches!(
                    reason,
                    AccountQuotaRestrictionReason::Exhausted
                        | AccountQuotaRestrictionReason::Expired
                )
        }
        Some(AccountUsageQueryKind::MiniMax(_, minimax_provider::AccountKind::MPlan)) => {
            reason == AccountQuotaRestrictionReason::Exhausted
                && model_id.is_some_and(|model| match minimax_known_model_ids(provider) {
                    Ok(ids) => ids.contains(model),
                    // Keep routing through the usage query so catalog failures surface
                    // as Configuration instead of silently releasing a restriction.
                    Err(_) => true,
                })
        }
        None => false,
    }
}

pub(crate) async fn query_account_usage(provider: AccountConfig) -> AccountUsageQueryOutcome {
    if provider.uses_chatgpt_subscription() {
        return AccountUsageQueryOutcome::Unsupported;
    }
    match configured_usage_query_kind(&provider) {
        Some(AccountUsageQueryKind::DeepSeek) => {
            account_usage_data(provider, |endpoint| async move {
                query_deepseek_balance(&endpoint)
                    .await
                    .map_err(|_| plain_query_failure())
            })
            .await
        }
        Some(AccountUsageQueryKind::Subscription) => {
            account_usage_data(provider, |endpoint| async move {
                query_zhipu_coding_plan_usage(&endpoint)
                    .await
                    .map_err(ZhipuQueryFailure::into_outcome)
            })
            .await
        }
        Some(AccountUsageQueryKind::MiniMax(region, kind)) => {
            let catalog_provider =
                (kind == minimax_provider::AccountKind::MPlan).then(|| provider.clone());
            account_usage_data(provider, |endpoint| async move {
                let known_model_ids = match catalog_provider {
                    Some(provider) => minimax_known_model_ids(&provider)
                        .map_err(AccountUsageQueryOutcome::Failed)?,
                    None => BTreeSet::new(),
                };
                minimax_provider::usage::query_usage(&endpoint, region, kind)
                    .await
                    .and_then(|usage| minimax::usage_value_and_evidence(usage, &known_model_ids))
                    .map_err(minimax::query_failure)
            })
            .await
        }
        None => AccountUsageQueryOutcome::Unsupported,
    }
}

async fn account_usage_data<Query, QueryFuture>(
    provider: AccountConfig,
    query: Query,
) -> AccountUsageQueryOutcome
where
    Query: FnOnce(ProtocolEndpoint) -> QueryFuture,
    QueryFuture: std::future::Future<
            Output = Result<(AccountUsageValue, QueryQuotaEvidence), AccountUsageQueryOutcome>,
        >,
{
    if provider
        .resolved_bearer_token()
        .as_ref()
        .is_none_or(|token| token.trim().is_empty())
    {
        return AccountUsageQueryOutcome::MissingCredential;
    }
    let info = match provider.to_endpoint() {
        Ok(info) => info,
        Err(_) => {
            return AccountUsageQueryOutcome::Failed(AccountUsageFailure {
                code: AccountUsageFailureCode::Configuration,
                retryable: false,
            });
        }
    };
    match query(info).await {
        Ok((value, quota_evidence)) => AccountUsageQueryOutcome::Ready {
            checked_at: unix_seconds(),
            value,
            quota_evidence,
        },
        Err(outcome) => outcome,
    }
}

fn minimax_known_model_ids(
    provider: &AccountConfig,
) -> Result<BTreeSet<String>, AccountUsageFailure> {
    provider
        .effective_catalog(None)
        .map(|entries| {
            entries
                .into_iter()
                .map(|entry| entry.model.spec.metadata.model_id)
                .collect()
        })
        .map_err(|_| AccountUsageFailure {
            code: AccountUsageFailureCode::Configuration,
            retryable: false,
        })
}

fn plain_query_failure() -> AccountUsageQueryOutcome {
    AccountUsageQueryOutcome::Failed(AccountUsageFailure {
        code: AccountUsageFailureCode::Query,
        retryable: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chatgpt_has_no_quota_query_even_with_a_subscription_template() {
        let mut account = pl_model::config::builtin_account_catalog()
            .unwrap()
            .templates
            .into_iter()
            .find(|row| row.id.as_str() == "minimax-cn-m-plan")
            .unwrap()
            .account;
        assert!(supports_account_usage(&account));
        account.authentication = crate::AccountAuthenticationMethod::ChatGpt;
        for migration in [false, true] {
            account.chatgpt_needs_migration = migration;
            assert!(!supports_account_usage(&account));
            assert!(matches!(
                query_account_usage(account.clone()).await,
                AccountUsageQueryOutcome::Unsupported
            ));
        }
    }

    #[tokio::test]
    async fn minimax_query_requires_the_template_protocol_and_rejects_opposite_key_kinds() {
        let catalog = pl_model::config::builtin_account_catalog().unwrap();
        for (template_id, opposite_key) in [
            ("minimax", "sk-cp-usage-fixture"),
            ("minimax-cn-m-plan", "sk-api-usage-fixture"),
        ] {
            let template = catalog
                .templates
                .iter()
                .find(|row| row.id.as_str() == template_id)
                .unwrap();
            let mut config = template.account.clone();
            config.bearer_token = Some(opposite_key.into());
            assert!(supports_account_usage(&config));
            assert!(matches!(
                query_account_usage(config.clone()).await,
                AccountUsageQueryOutcome::Failed(AccountUsageFailure {
                    code: AccountUsageFailureCode::Configuration,
                    retryable: false,
                })
            ));
            config.protocol = pl_model::protocol::providers::openai::COMPATIBLE_ID;
            assert!(!supports_account_usage(&config));
            assert!(matches!(
                query_account_usage(config).await,
                AccountUsageQueryOutcome::Unsupported
            ));
        }
    }

    #[test]
    fn deepseek_balance_evidence_follows_is_available_not_display_rounding() {
        let (_, low_available) = parse_deepseek_balance_with_evidence(
            r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"0.0000001","granted_balance":"0.0000001","topped_up_balance":"0"}]}"#,
        )
        .unwrap();
        assert_eq!(
            low_available,
            QueryQuotaEvidence {
                windows: vec![QuotaWindowObservation {
                    scope_key: "balance".into(),
                    model_id: None,
                    restriction: None,
                }],
                covered_account_reasons: vec![AccountQuotaRestrictionReason::InsufficientBalance],
                covered_model_reasons: Vec::new(),
            }
        );

        let (_, exhausted) = parse_deepseek_balance_with_evidence(
            r#"{"is_available":false,"balance_infos":[{"currency":"CNY","total_balance":"0.00","granted_balance":"0.00","topped_up_balance":"0.00"}]}"#,
        )
        .unwrap();
        assert_eq!(
            exhausted.windows,
            vec![QuotaWindowObservation {
                scope_key: "balance".into(),
                model_id: None,
                restriction: Some(QuotaWindowRestriction {
                    reason: AccountQuotaRestrictionReason::InsufficientBalance,
                    reset_at: None,
                }),
            }]
        );
    }

    #[test]
    fn zhipu_evidence_excludes_mcp_and_uses_exact_counts_before_rounded_percentage() {
        let (_, evidence) = parse_zhipu_coding_plan_usage_outcome(
            r#"{
                "success": true,
                "data": {
                    "level": "max",
                    "limits": [
                        {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":100,"currentValue":999,"usage":1000,"nextResetTime":1700000000999},
                        {"type":"TOKENS_LIMIT","unit":6,"number":1,"percentage":99.9,"nextResetTime":1700086400000},
                        {"type":"TIME_LIMIT","unit":5,"number":1,"percentage":100,"currentValue":100,"usage":100,"nextResetTime":1700100000000},
                        {"type":"OTHER_LIMIT","unit":3,"number":5,"percentage":100,"currentValue":10,"usage":10}
                    ]
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            evidence.windows,
            vec![
                QuotaWindowObservation {
                    scope_key: "zhipu:plan:expired".into(),
                    model_id: None,
                    restriction: None,
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:fiveHour".into(),
                    model_id: None,
                    restriction: None,
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:weekly".into(),
                    model_id: None,
                    restriction: None,
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:plan:exhausted".into(),
                    model_id: None,
                    restriction: None,
                },
            ]
        );
        assert_eq!(
            evidence.covered_account_reasons,
            vec![
                AccountQuotaRestrictionReason::Expired,
                AccountQuotaRestrictionReason::Exhausted,
            ]
        );

        let (_, exhausted) = parse_zhipu_coding_plan_usage_outcome(
            r#"{
                "success": true,
                "data": {
                    "limits": [
                        {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":100,"nextResetTime":1700000000999},
                        {"type":"TOKENS_LIMIT","unit":6,"number":1,"currentValue":0,"usage":0,"nextResetTime":0}
                    ]
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            exhausted.windows,
            vec![
                QuotaWindowObservation {
                    scope_key: "zhipu:plan:expired".into(),
                    model_id: None,
                    restriction: None,
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:fiveHour".into(),
                    model_id: None,
                    restriction: Some(QuotaWindowRestriction {
                        reason: AccountQuotaRestrictionReason::Exhausted,
                        reset_at: Some(1_700_000_001),
                    }),
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:plan:exhausted".into(),
                    model_id: None,
                    restriction: None,
                },
            ]
        );
        assert_eq!(
            exhausted.covered_account_reasons,
            vec![
                AccountQuotaRestrictionReason::Expired,
                AccountQuotaRestrictionReason::Exhausted,
            ]
        );

        let (_, partial) = parse_zhipu_coding_plan_usage_outcome(
            r#"{
                "success": true,
                "data": {
                    "limits": [
                        {"type":"TOKENS_LIMIT","unit":3,"number":5,"currentValue":10,"usage":100}
                    ]
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            partial.covered_account_reasons,
            vec![AccountQuotaRestrictionReason::Expired]
        );

        let (_, mcp_only) = parse_zhipu_coding_plan_usage_outcome(
            r#"{
                "success": true,
                "data": {
                    "limits": [
                        {"type":"TIME_LIMIT","percentage":100,"currentValue":50,"usage":50}
                    ]
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            mcp_only.windows,
            vec![QuotaWindowObservation {
                scope_key: "zhipu:plan:expired".into(),
                model_id: None,
                restriction: None,
            }]
        );
        assert_eq!(
            mcp_only.covered_account_reasons,
            vec![AccountQuotaRestrictionReason::Expired]
        );

        assert!(
            parse_zhipu_coding_plan_usage_outcome(
                r#"{"success":false,"code":429,"msg":"rate limited"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn zhipu_structured_codes_separate_expired_exhausted_and_rate_limit() {
        let assert_evidence =
            |outcome: AccountUsageQueryOutcome,
             scope: &str,
             reason: AccountQuotaRestrictionReason| {
                match outcome {
                    AccountUsageQueryOutcome::FailedWithEvidence {
                        failure,
                        quota_evidence,
                    } => {
                        assert_eq!(failure.code, AccountUsageFailureCode::Query);
                        assert!(!failure.retryable);
                        assert_eq!(
                            quota_evidence.windows,
                            vec![QuotaWindowObservation {
                                scope_key: scope.into(),
                                model_id: None,
                                restriction: Some(QuotaWindowRestriction {
                                    reason,
                                    reset_at: None,
                                }),
                            }]
                        );
                        assert_eq!(quota_evidence.covered_account_reasons, vec![reason]);
                    }
                    other => panic!("expected FailedWithEvidence, got {other:?}"),
                }
            };
        let assert_plain = |outcome: AccountUsageQueryOutcome| match outcome {
            AccountUsageQueryOutcome::Failed(failure) => {
                assert_eq!(failure.code, AccountUsageFailureCode::Query);
                assert!(failure.retryable);
            }
            other => panic!("expected plain retryable Failed, got {other:?}"),
        };

        assert_evidence(
            parse_zhipu_coding_plan_usage_outcome(
                r#"{"success":false,"code":1309,"msg":"Coding Plan expired"}"#,
            )
            .unwrap_err()
            .into_outcome(),
            "zhipu:plan:expired",
            AccountQuotaRestrictionReason::Expired,
        );
        assert_evidence(
            parse_zhipu_coding_plan_usage_outcome(r#"{"success":false,"code":"1309"}"#)
                .unwrap_err()
                .into_outcome(),
            "zhipu:plan:expired",
            AccountQuotaRestrictionReason::Expired,
        );
        assert_evidence(
            zhipu_status_error_failure(
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"code":"1309","message":"expired"}}"#,
            )
            .into_outcome(),
            "zhipu:plan:expired",
            AccountQuotaRestrictionReason::Expired,
        );
        assert_evidence(
            zhipu_status_error_failure(StatusCode::TOO_MANY_REQUESTS, r#"{"error":{"code":1309}}"#)
                .into_outcome(),
            "zhipu:plan:expired",
            AccountQuotaRestrictionReason::Expired,
        );
        for body in [r#"{"error":{"code":"1308"}}"#, r#"{"code":1310}"#] {
            assert_evidence(
                zhipu_status_error_failure(StatusCode::TOO_MANY_REQUESTS, body).into_outcome(),
                "zhipu:plan:exhausted",
                AccountQuotaRestrictionReason::Exhausted,
            );
        }
        assert_evidence(
            parse_zhipu_coding_plan_usage_outcome(r#"{"success":false,"code":1308}"#)
                .unwrap_err()
                .into_outcome(),
            "zhipu:plan:exhausted",
            AccountQuotaRestrictionReason::Exhausted,
        );

        // Ordinary rate limits, malformed bodies and non-429 HTTP errors never infer quota state.
        assert_plain(
            parse_zhipu_coding_plan_usage_outcome(
                r#"{"success":false,"code":1302,"msg":"rate limit"}"#,
            )
            .unwrap_err()
            .into_outcome(),
        );
        assert_plain(
            zhipu_status_error_failure(
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"code":"1302","message":"rate limit"}}"#,
            )
            .into_outcome(),
        );
        assert_plain(
            zhipu_status_error_failure(StatusCode::TOO_MANY_REQUESTS, "not json").into_outcome(),
        );
        assert_plain(
            zhipu_status_error_failure(
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"code":"9999"}}"#,
            )
            .into_outcome(),
        );
        assert_plain(
            zhipu_status_error_failure(
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"code":1309.0}}"#,
            )
            .into_outcome(),
        );
        assert_plain(
            zhipu_status_error_failure(
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"error":{"code":"1309"}}"#,
            )
            .into_outcome(),
        );
        assert_plain(
            zhipu_status_error_failure(StatusCode::UNAUTHORIZED, r#"{"error":{"code":"1309"}}"#)
                .into_outcome(),
        );
        assert_plain(
            parse_zhipu_coding_plan_usage_outcome(r#"{"success":true,"code":1309}"#)
                .unwrap_err()
                .into_outcome(),
        );
    }

    #[test]
    fn query_verifiability_matches_each_provider_endpoint_contract() {
        let catalog = pl_model::config::builtin_account_catalog().unwrap();
        let template = |id: &str| {
            catalog
                .templates
                .iter()
                .find(|row| row.id.as_str() == id)
                .unwrap()
                .account
                .clone()
        };
        let deepseek = template("deepseek");
        assert!(query_can_verify_restriction(
            &deepseek,
            None,
            AccountQuotaRestrictionReason::InsufficientBalance
        ));
        assert!(!query_can_verify_restriction(
            &deepseek,
            None,
            AccountQuotaRestrictionReason::Expired
        ));
        assert!(!query_can_verify_restriction(
            &deepseek,
            Some("deepseek-chat"),
            AccountQuotaRestrictionReason::InsufficientBalance
        ));

        let zhipu = template("zhipu-coding-plan");
        assert!(query_can_verify_restriction(
            &zhipu,
            None,
            AccountQuotaRestrictionReason::Expired
        ));
        assert!(query_can_verify_restriction(
            &zhipu,
            None,
            AccountQuotaRestrictionReason::Exhausted
        ));
        assert!(!query_can_verify_restriction(
            &zhipu,
            None,
            AccountQuotaRestrictionReason::InsufficientBalance
        ));
        assert!(!query_can_verify_restriction(
            &zhipu,
            Some("glm-5"),
            AccountQuotaRestrictionReason::Exhausted
        ));

        let minimax_api = template("minimax");
        assert!(query_can_verify_restriction(
            &minimax_api,
            None,
            AccountQuotaRestrictionReason::InsufficientBalance
        ));
        assert!(!query_can_verify_restriction(
            &minimax_api,
            Some("MiniMax-M3.1-Flash"),
            AccountQuotaRestrictionReason::Exhausted
        ));

        let minimax_plan = template("minimax-cn-m-plan");
        assert!(query_can_verify_restriction(
            &minimax_plan,
            Some("MiniMax-M3.1-Flash"),
            AccountQuotaRestrictionReason::Exhausted
        ));
        assert!(!query_can_verify_restriction(
            &minimax_plan,
            Some("MiniMax-Unknown"),
            AccountQuotaRestrictionReason::Exhausted
        ));
        assert!(!query_can_verify_restriction(
            &minimax_plan,
            None,
            AccountQuotaRestrictionReason::Exhausted
        ));
        assert!(!query_can_verify_restriction(
            &minimax_plan,
            Some("MiniMax-M3.1-Flash"),
            AccountQuotaRestrictionReason::Expired
        ));
    }
}
