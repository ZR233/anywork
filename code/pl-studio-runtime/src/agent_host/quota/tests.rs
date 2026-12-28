use super::*;
use crate::AccountQuotaRestrictionReason;
use pl_protocol::RetryDisposition;
use serde_json::json;

fn quota_failure(code: Option<&str>, error_type: Option<&str>) -> ProviderFailure {
    let mut failure = ProviderFailure::new(
        ProviderFailureKind::Quota,
        "provider text ignored",
        RetryDisposition::Permanent,
    );
    failure.code = code.map(str::to_owned);
    failure.error_type = error_type.map(str::to_owned);
    failure
}

#[test]
fn non_quota_failures_never_create_restrictions() {
    for kind in [
        ProviderFailureKind::RateLimit,
        ProviderFailureKind::Authentication,
        ProviderFailureKind::Authorization,
        ProviderFailureKind::ServiceBusy,
        ProviderFailureKind::Transport,
        ProviderFailureKind::InvalidRequest,
        ProviderFailureKind::Unknown,
    ] {
        let mut failure = ProviderFailure::new(
            kind,
            "insufficient_balance billing_not_active usage_limit_reached 1309",
            RetryDisposition::Retryable {
                retry_after_ms: Some(30_000),
            },
        );
        failure.code = Some("1302".into());
        failure.http_status = Some(429);
        assert_eq!(
            classify_quota_restriction("zhipu", "model-a", &failure),
            None
        );
    }
}

#[test]
fn glm_codes_distinguish_expired_balance_and_account_usage_limits() {
    assert_eq!(
        classify_quota_restriction("zhipu", "glm-5", &quota_failure(Some("1309"), None)),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::Expired,
            model_id: None,
            next_check_at: None,
            pending_verification: false,
        })
    );
    assert_eq!(
        classify_quota_restriction("zhipu", "glm-5", &quota_failure(Some("1113"), None)),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::InsufficientBalance,
            model_id: None,
            next_check_at: None,
            pending_verification: false,
        })
    );
    for code in [
        "1308", "1310", "1316", "1317", "1318", "1319", "1320", "1321",
    ] {
        assert_eq!(
            classify_quota_restriction("zhipu", "glm-5", &quota_failure(Some(code), None)),
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: None,
                next_check_at: None,
                pending_verification: false,
            }),
            "code={code}"
        );
    }

    // 1302 is ordinary rate limiting on GLM and never blocks.
    let mut rate_limit = ProviderFailure::new(
        ProviderFailureKind::RateLimit,
        "Rate limit reached",
        RetryDisposition::Retryable {
            retry_after_ms: Some(1_000),
        },
    );
    rate_limit.code = Some("1302".into());
    rate_limit.http_status = Some(429);
    assert_eq!(
        classify_quota_restriction("zhipu", "glm-5", &rate_limit),
        None
    );
}

#[test]
fn vendor_numeric_codes_do_not_cross_misattribute_across_providers() {
    for protocol in ["minimax", "open_ai", "deep_seek", "open_ai_compatible"] {
        for glm_code in ["1113", "1308", "1309", "1310"] {
            assert_eq!(
                classify_quota_restriction(
                    protocol,
                    "model-a",
                    &quota_failure(Some(glm_code), None),
                ),
                Some(AccountQuotaRestriction {
                    reason: AccountQuotaRestrictionReason::Exhausted,
                    model_id: Some("model-a".into()),
                    next_check_at: None,
                    pending_verification: false,
                }),
                "protocol={protocol} code={glm_code}"
            );
        }
    }
    for protocol in ["zhipu", "open_ai", "deep_seek", "open_ai_compatible"] {
        assert_eq!(
            classify_quota_restriction(protocol, "model-a", &quota_failure(Some("1008"), None)),
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: Some("model-a".into()),
                next_check_at: None,
                pending_verification: false,
            }),
            "protocol={protocol}"
        );
    }
    let mut billing_disabled = quota_failure(Some("403"), Some("PERMISSION_DENIED"));
    billing_disabled.details = Some(Box::new(json!([
        {
            "@type": rules::GOOGLE_ERROR_INFO_TYPE,
            "reason": "BILLING_DISABLED"
        }
    ])));
    assert_eq!(
        classify_quota_restriction("open_ai", "model-a", &billing_disabled),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::Exhausted,
            model_id: Some("model-a".into()),
            next_check_at: None,
            pending_verification: false,
        })
    );
    assert_eq!(
        classify_quota_restriction("gemini", "gemini-model", &billing_disabled),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::Expired,
            model_id: None,
            next_check_at: None,
            pending_verification: false,
        })
    );
}

#[test]
fn distinguishes_openai_deepseek_and_minimax_without_reading_prose() {
    assert_eq!(
        classify_quota_restriction(
            "open_ai",
            "gpt-5",
            &quota_failure(Some("billing_not_active"), Some("insufficient_quota")),
        ),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::Expired,
            model_id: None,
            next_check_at: None,
            pending_verification: false,
        })
    );
    assert_eq!(
        classify_quota_restriction(
            "open_ai",
            "gpt-5",
            &quota_failure(Some("credit_balance_exhausted"), None),
        ),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::InsufficientBalance,
            model_id: None,
            next_check_at: None,
            pending_verification: false,
        })
    );
    assert_eq!(
        classify_quota_restriction(
            "open_ai",
            "gpt-5",
            &quota_failure(Some("billing_hard_limit_reached"), None),
        ),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::Exhausted,
            model_id: None,
            next_check_at: None,
            pending_verification: false,
        })
    );
    assert_eq!(
        classify_quota_restriction(
            "deep_seek",
            "deepseek-chat",
            &quota_failure(Some("insufficient_balance"), Some("invalid_request_error")),
        ),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::InsufficientBalance,
            model_id: None,
            next_check_at: None,
            pending_verification: false,
        })
    );
    assert_eq!(
        classify_quota_restriction("minimax", "MiniMax-M2", &quota_failure(Some("1008"), None)),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::InsufficientBalance,
            model_id: None,
            next_check_at: None,
            pending_verification: false,
        })
    );
    for code in ["2053", "2067"] {
        assert_eq!(
            classify_quota_restriction("minimax", "MiniMax-M2", &quota_failure(Some(code), None)),
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: Some("MiniMax-M2".into()),
                next_check_at: None,
                pending_verification: false,
            })
        );
    }
    let mut http_402 = quota_failure(None, None);
    http_402.http_status = Some(402);
    assert_eq!(
        classify_quota_restriction("open_ai_compatible", "model-a", &http_402),
        Some(AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::InsufficientBalance,
            model_id: Some("model-a".into()),
            next_check_at: None,
            pending_verification: false,
        })
    );
}

#[test]
fn chatgpt_usage_limit_reset_uses_structured_resets_at_and_falls_back_safely() {
    // Authoritative resetsAt wins even when Retry-After is absent or shorter.
    let mut resets_at = quota_failure(None, Some("usage_limit_reached"));
    resets_at.observed_at_unix_ms = Some(1_700_000_000_200);
    resets_at.reported_wait_ms = Some(1_000);
    resets_at.details = Some(Box::new(json!({
        "resetsAt": 1_700_003_600,
        "resetsInSeconds": 30
    })));
    assert_eq!(
        classify_quota_restriction("open_ai", "gpt-5", &resets_at).and_then(|r| r.next_check_at),
        Some(1_700_003_600)
    );

    // Stale/past resetsAt falls back to resetsInSeconds when available.
    let mut stale_abs = quota_failure(None, Some("usage_limit_reached"));
    stale_abs.observed_at_unix_ms = Some(1_700_000_000_200);
    stale_abs.details = Some(Box::new(json!({
        "resetsAt": 1_699_999_000,
        "resetsInSeconds": 120
    })));
    assert_eq!(
        classify_quota_restriction("open_ai", "gpt-5", &stale_abs).and_then(|r| r.next_check_at),
        Some(1_700_000_121)
    );

    // Non-usage_limit_reached or non-open_ai ignores resetsAt/resetsInSeconds.
    let mut other_code = quota_failure(Some("insufficient_quota"), None);
    other_code.observed_at_unix_ms = Some(1_700_000_000_000);
    other_code.details = Some(Box::new(json!({"resetsAt": 1_700_003_600})));
    assert_eq!(
        classify_quota_restriction("open_ai", "gpt-5", &other_code).and_then(|r| r.next_check_at),
        None
    );
    assert_eq!(
        classify_quota_restriction("zhipu", "glm-5", &resets_at).and_then(|r| r.next_check_at),
        Some(1_700_000_002)
    );

    // Existing paths without explicit reset time keep None (backoff).
    let mut missing_reset = quota_failure(Some("usage_limit_reached"), None);
    missing_reset.observed_at_unix_ms = Some(1_700_000_000_000);
    assert_eq!(
        classify_quota_restriction("open_ai", "gpt-5", &missing_reset)
            .and_then(|r| r.next_check_at),
        None
    );
}

#[test]
fn next_check_at_uses_trusted_wait_and_rounds_up_without_guessing() {
    let mut with_wait = quota_failure(Some("usage_limit_reached"), None);
    with_wait.observed_at_unix_ms = Some(1_700_000_000_200);
    with_wait.reported_wait_ms = Some(1_000);
    assert_eq!(
        classify_quota_restriction("open_ai", "model-a", &with_wait).and_then(|r| r.next_check_at),
        Some(1_700_000_002)
    );

    let mut zero_wait = quota_failure(Some("usage_limit_reached"), None);
    zero_wait.observed_at_unix_ms = Some(1_700_000_000_200);
    zero_wait.reported_wait_ms = Some(0);
    assert_eq!(
        classify_quota_restriction("open_ai", "model-a", &zero_wait).and_then(|r| r.next_check_at),
        None
    );

    let mut missing_observed = quota_failure(Some("usage_limit_reached"), None);
    missing_observed.reported_wait_ms = Some(5_000);
    assert_eq!(
        classify_quota_restriction("open_ai", "model-a", &missing_observed)
            .and_then(|r| r.next_check_at),
        None
    );

    let mut overflow = quota_failure(Some("usage_limit_reached"), None);
    overflow.observed_at_unix_ms = Some(u64::MAX);
    overflow.reported_wait_ms = Some(1);
    assert_eq!(
        classify_quota_restriction("open_ai", "model-a", &overflow).and_then(|r| r.next_check_at),
        None
    );

    let mut unrepresentable = ProviderFailure::new(
        ProviderFailureKind::Quota,
        "unrepresentable",
        RetryDisposition::WaitUnrepresentable,
    );
    unrepresentable.observed_at_unix_ms = Some(1_700_000_000_000);
    unrepresentable.reported_wait_ms = Some(5_000);
    unrepresentable.details = Some(Box::new(json!({"resetsAt": 1_700_003_600})));
    assert_eq!(
        classify_quota_restriction("open_ai", "model-a", &unrepresentable)
            .and_then(|r| r.next_check_at),
        None
    );
}

#[tokio::test]
async fn observer_records_model_restriction_ignores_stale_revision_and_honors_model_isolation()
-> anyhow::Result<()> {
    use crate::config::{ConfigPaths, ConfigRuntime, ConfigStore, StudioConfig};
    use crate::studio::StudioStore;
    use pl_model::{
        config::{AccountConfig, AccountId, ModelRouteConfig},
        model::CatalogModel,
        protocol::ProtocolId,
    };

    let home = tempfile::tempdir()?;
    let mut config = StudioConfig::default_config()?;
    config.models.accounts.clear();
    let account_id = AccountId::new("acct")?;
    let account = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint("Test", "http://127.0.0.1:1"),
        vec![
            CatalogModel::compatible("model-a"),
            CatalogModel::compatible("model-b"),
        ],
    );
    config.models.accounts.insert(account_id.clone(), account);
    for route in config
        .models
        .routes
        .values_mut()
        .chain(config.mode_model_routes.values_mut())
    {
        *route = ModelRouteConfig {
            account_id: account_id.clone(),
            model_id: "model-a".into(),
            effort: None,
        };
    }
    let config_runtime = ConfigRuntime::initialize_current_for_test(
        ConfigStore::transient(
            ConfigPaths::from_config_dir(home.path()),
            config,
            crate::config::test_config_environment(),
        ),
        crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
    )?;
    let store = StudioStore::open_memory().await?;
    let usage = AccountUsageRuntime::new(store.product().clone(), config_runtime.clone());
    usage.load_cache().await?;
    let query_revision = config_runtime
        .read()?
        .usage_query_revision(&account_id)
        .expect("account has usage query revision");

    let observer_a = AccountUsageObserver::new(
        NativeQuotaObservation {
            account_usage: usage.clone(),
            query_revision,
        },
        ProtocolId::from_static("open_ai"),
        "acct".into(),
        "model-a".into(),
    );
    let observer_b = AccountUsageObserver::new(
        NativeQuotaObservation {
            account_usage: usage.clone(),
            query_revision,
        },
        ProtocolId::from_static("open_ai"),
        "acct".into(),
        "model-b".into(),
    );
    let stale_observer = AccountUsageObserver::new(
        NativeQuotaObservation {
            account_usage: usage.clone(),
            query_revision: query_revision.wrapping_add(1),
        },
        ProtocolId::from_static("open_ai"),
        "acct".into(),
        "model-a".into(),
    );
    assert!(stale_observer.begin().is_none());

    let guard_before_restriction = observer_a.begin().expect("fresh guard");
    let guard_a = observer_a.begin().expect("fresh guard");
    guard_a
        .record_failure(&quota_failure(Some("usage_limit_reached"), None))
        .await;
    assert!(usage.quota_blocked("acct", "model-a"));
    assert!(!usage.quota_blocked("acct", "model-b"));

    // A call started before the restriction was recorded must not clear it.
    guard_before_restriction.record_success().await;
    assert!(usage.quota_blocked("acct", "model-a"));

    // Non-quota 429 and auth failures leave healthy sibling models unblocked.
    let mut rate_limit = ProviderFailure::new(
        ProviderFailureKind::RateLimit,
        "insufficient_balance",
        RetryDisposition::Retryable {
            retry_after_ms: Some(1_000),
        },
    );
    rate_limit.http_status = Some(429);
    let mut auth = ProviderFailure::new(
        ProviderFailureKind::Authentication,
        "billing_not_active",
        RetryDisposition::Permanent,
    );
    auth.http_status = Some(401);
    let guard_b = observer_b.begin().expect("fresh guard");
    guard_b.record_failure(&rate_limit).await;
    guard_b.record_failure(&auth).await;
    assert!(!usage.quota_blocked("acct", "model-b"));

    // Account-wide billing_not_active blocks every model on the account.
    observer_a
        .begin()
        .expect("fresh guard")
        .record_failure(&quota_failure(Some("billing_not_active"), None))
        .await;
    assert!(usage.quota_blocked("acct", "model-a"));
    assert!(usage.quota_blocked("acct", "model-b"));
    Ok(())
}
