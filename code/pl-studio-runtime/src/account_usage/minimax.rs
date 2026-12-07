use pl_model::protocol::providers::minimax::usage::{ModelRemain, Usage, UsageError};

use super::AccountUsageQueryOutcome;
use crate::protocol::{
    AccountMoneyBalance, AccountQuota, AccountQuotaWindow, AccountUsageFailure,
    AccountUsageFailureCode, AccountUsageValue,
};

const FIVE_HOURS_MS: i64 = 5 * 60 * 60 * 1_000;

pub(super) fn query_failure(error: UsageError) -> AccountUsageQueryOutcome {
    let code = match error {
        UsageError::UnsupportedEndpoint => return AccountUsageQueryOutcome::Unsupported,
        UsageError::MissingCredential => return AccountUsageQueryOutcome::MissingCredential,
        UsageError::InvalidCredential | UsageError::Client => {
            AccountUsageFailureCode::Configuration
        }
        error if error.credential_rejected() => AccountUsageFailureCode::Configuration,
        _ => AccountUsageFailureCode::Query,
    };
    AccountUsageQueryOutcome::Failed(AccountUsageFailure {
        code,
        retryable: error.retryable(),
    })
}

pub(super) fn usage_value(usage: Usage) -> Result<AccountUsageValue, UsageError> {
    Ok(match usage {
        Usage::Balance(balance) => AccountUsageValue::Balance {
            available: balance.has_available_funds(),
            balances: vec![AccountMoneyBalance {
                currency: String::new(),
                total: balance.available_amount,
                granted: balance.voucher_balance,
                topped_up: balance.cash_balance,
            }],
        },
        Usage::Subscription(models) => AccountUsageValue::Subscription {
            level: None,
            quotas: subscription_quotas(&models)?,
        },
    })
}

fn subscription_quotas(models: &[ModelRemain]) -> Result<Vec<AccountQuota>, UsageError> {
    let mut current = Vec::new();
    let mut weekly = Vec::new();
    let mut has_uninterpretable = false;
    for model in models {
        let bucket = model.model_name.as_str();
        let current_facts = WindowFacts {
            start: model.start_time,
            end: model.end_time,
            status: model.current_interval_status,
            remaining_percent: model.current_interval_remaining_percent,
            total: model.current_interval_total_count,
            reported_count: model.current_interval_usage_count,
            boost: None,
        };
        let weekly_facts = WindowFacts {
            start: model.weekly_start_time,
            end: model.weekly_end_time,
            status: model.current_weekly_status,
            remaining_percent: model.current_weekly_remaining_percent,
            total: model.current_weekly_total_count,
            reported_count: model.current_weekly_usage_count,
            boost: model.weekly_boost_permille,
        };
        for (facts, readings) in [(current_facts, &mut current), (weekly_facts, &mut weekly)] {
            match facts.reading() {
                // There is no provider pool ID. Even equal readings are distinct
                // provider entries; neither merge nor add them.
                WindowObservation::Reading(reading) => readings.push((bucket, reading)),
                WindowObservation::Uninterpretable => has_uninterpretable = true,
                WindowObservation::Absent => {}
            }
        }
    }
    if current.is_empty() && weekly.is_empty() && has_uninterpretable {
        return Err(UsageError::InvalidResponse);
    }

    let single_current = current.len() == 1;
    let single_weekly = weekly.len() == 1;
    Ok(current
        .into_iter()
        .map(|(bucket, reading)| {
            let window = if single_current
                && reading
                    .bounds
                    .is_some_and(|(start, end)| end - start == FIVE_HOURS_MS)
            {
                AccountQuotaWindow::FiveHour
            } else {
                AccountQuotaWindow::Other(format!("{bucket} · Current"))
            };
            reading.into_quota(window)
        })
        .chain(weekly.into_iter().map(|(bucket, reading)| {
            let window = match (single_weekly, reading.boosted) {
                (true, false) => AccountQuotaWindow::Weekly,
                // The DTO uses a 0–100% used bar; it cannot show a boosted value
                // above 100% remaining. Label the comparable, unboosted reading.
                (_, true) => AccountQuotaWindow::Other(format!("{bucket} · Weekly (base)")),
                (false, false) => AccountQuotaWindow::Other(format!("{bucket} · Weekly")),
            };
            reading.into_quota(window)
        }))
        .collect())
}

struct WindowFacts {
    start: Option<i64>,
    end: Option<i64>,
    status: Option<u64>,
    remaining_percent: Option<f64>,
    total: Option<u64>,
    reported_count: Option<u64>,
    boost: Option<u64>,
}

enum WindowObservation {
    Absent,
    Uninterpretable,
    Reading(WindowReading),
}

impl WindowFacts {
    fn reading(self) -> WindowObservation {
        // 1 = finite, 2 = exhausted, 3 = unlimited (also used for absent
        // buckets). Neither unlimited nor an unknown status is a bar.
        match self.status {
            Some(3) => return WindowObservation::Absent,
            None if self.has_no_window() => return WindowObservation::Absent,
            None | Some(1 | 2) => {}
            Some(_) => return WindowObservation::Uninterpretable,
        }
        let remaining_percent = match self.remaining_percent {
            Some(percent) if (0.0..=100.0).contains(&percent) => percent,
            Some(_) => return WindowObservation::Uninterpretable,
            None if self.status == Some(2) => 0.0,
            None => {
                // Pinned official CLI src/utils/quota.ts: when no explicit
                // percentage is present, the old usage_count means remaining.
                // It is intentionally never surfaced as tokens, requests or money.
                let (Some(count), Some(total)) = (self.reported_count, self.total) else {
                    return WindowObservation::Uninterpretable;
                };
                if total == 0 || count > total {
                    return WindowObservation::Uninterpretable;
                }
                count as f64 / total as f64 * 100.0
            }
        };
        let start = self.start.filter(|ms| *ms > 0);
        let end = self.end.filter(|ms| *ms > 0);
        let bounds = start.zip(end).filter(|(start, end)| end > start);
        WindowObservation::Reading(WindowReading {
            percentage: 100.0 - remaining_percent,
            bounds,
            reset_at: end.filter(|_| start.is_none() || bounds.is_some()),
            boosted: self.boost.is_some_and(|rate| rate != 1_000),
        })
    }

    fn has_no_window(&self) -> bool {
        // Old replies include zero counters (even with shared schedule fields)
        // for an absent window. Nonzero or incomplete readings aren't that marker.
        if self.total == Some(0)
            && self.reported_count.is_none_or(|count| count == 0)
            && self.remaining_percent.is_none_or(|percent| percent == 0.0)
        {
            return true;
        }
        self.total.is_none()
            && self.reported_count.is_none()
            && self.remaining_percent.is_none()
            && self.start.is_none_or(|ms| ms == 0)
            && self.end.is_none_or(|ms| ms == 0)
            && self.boost.is_none_or(|rate| matches!(rate, 0 | 1_000))
    }
}

struct WindowReading {
    percentage: f64,
    bounds: Option<(i64, i64)>,
    reset_at: Option<i64>,
    boosted: bool,
}

impl WindowReading {
    fn into_quota(self, window: AccountQuotaWindow) -> AccountQuota {
        AccountQuota {
            window,
            percentage: self.percentage,
            used: None,
            total: None,
            remaining: None,
            reset_at: self.reset_at.map(|ms| ms / 1_000),
            details: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use pl_model::protocol::providers::minimax::usage::Balance;

    use super::*;

    #[test]
    fn minimax_authentication_errors_require_configuration_and_do_not_retry() {
        use AccountUsageFailureCode::{Configuration, Query};

        for (error, code, retryable) in [
            (UsageError::Http(401), Configuration, false),
            (UsageError::Http(403), Configuration, false),
            (UsageError::Provider(1004), Configuration, false),
            (UsageError::Provider(2049), Configuration, false),
            (UsageError::Http(429), Query, true),
            (UsageError::Http(503), Query, true),
            (UsageError::InvalidResponse, Query, false),
        ] {
            let AccountUsageQueryOutcome::Failed(failure) = query_failure(error) else {
                panic!("expected a classified failure for {error}");
            };
            assert_eq!(failure, AccountUsageFailure { code, retryable }, "{error}");
        }
        assert!(matches!(
            query_failure(UsageError::MissingCredential),
            AccountUsageQueryOutcome::MissingCredential
        ));
        assert!(matches!(
            query_failure(UsageError::UnsupportedEndpoint),
            AccountUsageQueryOutcome::Unsupported
        ));
    }

    #[test]
    fn minimax_balance_keeps_wire_precision_and_does_not_infer_currency() {
        let value = usage_value(Usage::Balance(Balance {
            available_amount: "9007199254740993.012345678901".into(),
            cash_balance: "2.120000".into(),
            voucher_balance: "0.000000000000001".into(),
        }))
        .unwrap();
        assert_eq!(
            value,
            AccountUsageValue::Balance {
                available: true,
                balances: vec![AccountMoneyBalance {
                    currency: String::new(),
                    total: "9007199254740993.012345678901".into(),
                    granted: "0.000000000000001".into(),
                    topped_up: "2.120000".into(),
                }],
            }
        );
    }

    #[test]
    fn minimax_plan_interprets_legacy_count_as_remaining_and_omits_empty_week() {
        let rows: Vec<ModelRemain> = serde_json::from_str(
            r#"[{"model_name":"MiniMax-M*","start_time":1776355200999,"end_time":1776373200999,
              "current_interval_total_count":1500,"current_interval_usage_count":228,
              "weekly_start_time":1776009600000,"weekly_end_time":1776614400000,
              "current_weekly_total_count":0,"current_weekly_usage_count":0}]"#,
        )
        .unwrap();
        assert_plan(
            rows,
            &[(AccountQuotaWindow::FiveHour, 84.8, Some(1_776_373_200))],
        );
    }

    #[test]
    fn minimax_weekly_keeps_different_buckets_even_with_identical_readings() {
        let rows: Vec<ModelRemain> = serde_json::from_str(
            r#"[
              {"model_name":"general",
               "weekly_start_time":1776009600000,"weekly_end_time":1776614400999,
               "current_weekly_total_count":1000,"current_weekly_usage_count":245,
               "current_weekly_remaining_percent":75.5,"current_weekly_status":1},
              {"model_name":"MiniMax-M4","weekly_start_time":1776009600000,"weekly_end_time":1776614400999,
               "current_weekly_total_count":1000,"current_weekly_usage_count":245,
               "current_weekly_remaining_percent":75.5,"current_weekly_status":1}
            ]"#,
        )
        .unwrap();
        let weekly = |bucket: &str| AccountQuotaWindow::Other(format!("{bucket} · Weekly"));
        assert_plan(
            rows,
            &[
                (weekly("general"), 24.5, Some(1_776_614_400)),
                (weekly("MiniMax-M4"), 24.5, Some(1_776_614_400)),
            ],
        );
    }

    #[test]
    fn minimax_uninterpretable_only_snapshots_fail_instead_of_replacing_last_good_with_empty() {
        for fixture in [
            r#"[{"model_name":"unknown","current_weekly_status":42,"current_weekly_remaining_percent":0}]"#,
            r#"[{"model_name":"missing-reading","current_interval_status":1,"current_interval_total_count":100}]"#,
            r#"[{"model_name":"invalid-percent","current_weekly_remaining_percent":105}]"#,
            r#"[{"model_name":"invalid-legacy-count","current_weekly_total_count":12,"current_weekly_usage_count":14}]"#,
            r#"[{"model_name":"schedule-only","end_time":1776373200999}]"#,
        ] {
            let rows = serde_json::from_str(fixture).unwrap();
            assert!(
                matches!(
                    usage_value(Usage::Subscription(rows)).map_err(query_failure),
                    Err(AccountUsageQueryOutcome::Failed(AccountUsageFailure {
                        code: AccountUsageFailureCode::Query,
                        retryable: false,
                    }))
                ),
                "{fixture}"
            );
        }
    }

    #[test]
    fn minimax_explicitly_empty_or_inapplicable_snapshots_remain_empty_subscriptions() {
        for fixture in [
            "[]",
            r#"[{"model_name":"no-window"}]"#,
            r#"[{"model_name":"old-empty","weekly_end_time":1776614400999,
                 "current_weekly_total_count":0,"current_weekly_usage_count":0}]"#,
            r#"[{"model_name":"not-in-plan","current_interval_status":3,"current_interval_total_count":0,
                 "current_weekly_status":3,"current_weekly_total_count":0}]"#,
            r#"[{"model_name":"unlimited","current_weekly_status":3,"current_weekly_remaining_percent":100}]"#,
        ] {
            let rows = serde_json::from_str(fixture).unwrap();
            assert_plan(rows, &[]);
        }
    }

    #[test]
    fn minimax_plan_does_not_invent_readings_for_unlimited_or_unavailable_windows() {
        let rows: Vec<ModelRemain> = serde_json::from_str(
            r#"[
              {"model_name":"not-in-plan","current_interval_status":3,"current_interval_total_count":0,
               "current_weekly_status":3,"current_weekly_total_count":0},
              {"model_name":"unlimited","current_weekly_status":3,"current_weekly_remaining_percent":100},
              {"model_name":"unknown","current_interval_status":45,"current_interval_total_count":100,"current_interval_usage_count":0},
              {"model_name":"missing","current_interval_status":1,"current_interval_total_count":100},
              {"model_name":"old-daily","start_time":1776355200000,"end_time":1776441600000,
               "current_interval_status":2},
              {"model_name":"general","weekly_start_time":1777009600000,"weekly_end_time":1776614400999,
               "current_weekly_remaining_percent":100,"weekly_boost_permille":1500}
            ]"#,
        )
        .unwrap();
        assert_plan(
            rows,
            &[
                (
                    AccountQuotaWindow::Other("old-daily · Current".into()),
                    100.0,
                    Some(1_776_441_600),
                ),
                (
                    AccountQuotaWindow::Other("general · Weekly (base)".into()),
                    0.0,
                    None,
                ),
            ],
        );
    }

    fn assert_plan(rows: Vec<ModelRemain>, expected: &[(AccountQuotaWindow, f64, Option<i64>)]) {
        let AccountUsageValue::Subscription {
            level: None,
            quotas,
        } = usage_value(Usage::Subscription(rows)).unwrap()
        else {
            panic!("expected a subscription without an inferred plan level");
        };
        assert_eq!(quotas.len(), expected.len(), "{quotas:?}");
        for (quota, (window, percentage, reset_at)) in quotas.iter().zip(expected) {
            assert_eq!(&quota.window, window);
            assert!((quota.percentage - percentage).abs() < 1e-9, "{quota:?}");
            assert_eq!(&quota.reset_at, reset_at);
            assert_eq!(
                (quota.used, quota.total, quota.remaining),
                (None, None, None)
            );
            assert!(quota.details.is_empty());
        }
    }
}
