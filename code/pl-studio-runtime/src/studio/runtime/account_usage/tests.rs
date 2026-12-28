use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::time::Duration;

use super::*;
use crate::account_usage::QueryQuotaEvidence;
use crate::protocol::{AccountQuotaRestrictionReason, AccountUsageValue};
use crate::{ConfigPaths, ConfigStore, StudioConfig, StudioStore};
use tokio::sync::{Barrier, Notify, oneshot};

const WAIT_TIMEOUT: Duration = Duration::from_secs(5);

struct Harness {
    _temp: tempfile::TempDir,
    storage: StudioStorage,
    config: ConfigRuntime,
    now: Arc<AtomicI64>,
    runtime: AccountUsageRuntime,
}

impl Harness {
    async fn new(
        config: StudioConfig,
        initial_now: i64,
        fetcher: UsageFetcher,
        seed_cache: Option<String>,
    ) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(temp.path());
        let store = ConfigStore::new(paths.clone(), crate::config::test_config_environment());
        let has_chatgpt =
            config.models.accounts.values().any(|account| {
                account.authentication == crate::AccountAuthenticationMethod::ChatGpt
            });
        if has_chatgpt {
            // Seed pre-existing ChatGPT account declarations like startup tests so
            // `initialize_current_for_test` builds the real UnregisteredOAuth baseline.
            assert!(
                config
                    .models
                    .accounts
                    .values()
                    .all(|account| account.bearer_token.is_none()),
                "ChatGPT fixture config must not mix inline API tokens"
            );
            std::fs::write(
                paths.config_file(),
                pl_studio_config::current_document::main::serialize_persisted_config(&config)?,
            )?;
        } else {
            store.save(&config)?;
        }
        let config_runtime = ConfigRuntime::initialize_current_for_test(
            store,
            crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
        )?;
        let storage = StudioStore::open_memory().await?.product().clone();
        if let Some(raw) = seed_cache {
            storage.settings_store().put(CACHE_KEY, &raw).await?;
        }
        let now = Arc::new(AtomicI64::new(initial_now));
        let clock_ref = Arc::clone(&now);
        let runtime = AccountUsageRuntime::with_test_hooks(
            storage.clone(),
            config_runtime.clone(),
            Arc::new(move || clock_ref.load(Ordering::SeqCst)),
            fetcher,
        );
        runtime.load_cache().await?;
        Ok(Self {
            _temp: temp,
            storage,
            config: config_runtime,
            now,
            runtime,
        })
    }

    async fn advance_to(&self, target: i64) {
        self.now.store(target, Ordering::SeqCst);
        self.runtime.recovery_notify.notify_one();
        tokio::task::yield_now().await;
    }

    fn query_revision(&self, account_id: &str) -> u64 {
        let id = AccountId::new(account_id).unwrap();
        self.config
            .read()
            .unwrap()
            .usage_query_revision(&id)
            .unwrap()
    }

    fn observation(&self, account_id: &str) -> AccountUsageObservation {
        self.runtime
            .observations()
            .1
            .into_iter()
            .find(|entry| entry.account_id == account_id)
            .expect("account usage observation")
    }

    async fn wait_for(&self, mut predicate: impl FnMut(&AccountUsageRuntime) -> bool) {
        let mut updates = self.runtime.subscribe();
        let result = tokio::time::timeout(WAIT_TIMEOUT, async {
            loop {
                if predicate(&self.runtime) {
                    return;
                }
                updates
                    .changed()
                    .await
                    .expect("account usage updates stay open while waiting");
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "timed out waiting for account usage state at now={}: {:?}",
            self.now.load(Ordering::SeqCst),
            self.runtime.observations()
        );
    }
}

fn deepseek_account(token: &str, enabled: bool) -> AccountConfig {
    let mut account = AccountConfig::deepseek_template();
    account.bearer_token = Some(token.into());
    account.bearer_token_env = None;
    account.enabled = enabled;
    account
}

fn chatgpt_account(subject: &str, enabled: bool) -> AccountConfig {
    let mut account = pl_model::config::builtin_account_catalog()
        .unwrap()
        .templates
        .into_iter()
        .find(|row| row.id.as_str() == "openai")
        .unwrap()
        .account;
    account.authentication = crate::AccountAuthenticationMethod::ChatGpt;
    account.base_url = pl_model_auth::chatgpt::CHATGPT_RESOURCE.into();
    account.bearer_token = None;
    account.bearer_token_env = None;
    account.enabled = enabled;
    account.chatgpt_account = Some(crate::ChatGptAccountInfo {
        issuer: "https://auth.openai.com".into(),
        subject: subject.into(),
        issued_client_id: "client-1".into(),
        email: None,
        granted_scopes: Vec::new(),
    });
    account
}

fn balance_ready(checked_at: i64, available: bool) -> AccountUsageQueryOutcome {
    AccountUsageQueryOutcome::Ready {
        checked_at,
        value: AccountUsageValue::Balance {
            available,
            balances: Vec::new(),
        },
        quota_evidence: crate::account_usage::balance_quota_evidence(available),
    }
}

#[test]
fn non_retryable_query_failure_keeps_last_good_at_the_same_query_revision() {
    let id = AccountId::new("quota-fixture").unwrap();
    let mut entry = unchecked(&id, 7);
    let mut records = Vec::new();
    let mut seq = 0u64;
    complete_observation(
        &mut entry,
        &mut records,
        Some(AccountUsageQueryOutcome::Ready {
            checked_at: 1,
            value: AccountUsageValue::Subscription {
                level: None,
                quotas: Vec::new(),
            },
            quota_evidence: QueryQuotaEvidence::default(),
        }),
        0,
        1,
        false,
        || {
            seq += 1;
            seq
        },
    );
    let last_good = entry.last_good.clone().expect("successful snapshot");
    let failure = AccountUsageFailure {
        code: AccountUsageFailureCode::Query,
        retryable: false,
    };
    complete_observation(
        &mut entry,
        &mut records,
        Some(AccountUsageQueryOutcome::Failed(failure.clone())),
        0,
        2,
        false,
        || {
            seq += 1;
            seq
        },
    );
    assert_eq!(entry.phase, AccountUsagePhase::Failed);
    assert_eq!(entry.failure, Some(failure));
    assert_eq!(entry.query_revision, 7);
    assert_eq!(entry.last_good, Some(last_good));
}

#[tokio::test]
async fn late_healthy_query_cannot_overwrite_newer_call_restriction() -> Result<()> {
    let mut config = StudioConfig::default_config()?;
    config
        .models
        .accounts
        .insert(AccountId::new("ds")?, deepseek_account("sk-ds", true));
    let started = Arc::new(Notify::new());
    let release = Arc::new(tokio::sync::Mutex::new(None::<oneshot::Sender<()>>));
    let calls = Arc::new(AtomicUsize::new(0));

    let started_clone = Arc::clone(&started);
    let release_clone = Arc::clone(&release);
    let calls_clone = Arc::clone(&calls);
    let fetcher: UsageFetcher = Arc::new(move |_| {
        let started = Arc::clone(&started_clone);
        let release = Arc::clone(&release_clone);
        let calls = Arc::clone(&calls_clone);
        Box::pin(async move {
            let call_no = calls.fetch_add(1, Ordering::SeqCst);
            if call_no == 0 {
                let (tx, rx) = oneshot::channel();
                *release.lock().await = Some(tx);
                started.notify_one();
                let _ = rx.await;
            }
            balance_ready(1_000, true)
        })
    });
    let harness = Harness::new(config, 1_000, fetcher, None).await?;
    let rev = harness.query_revision("ds");

    let rt = harness.runtime.clone();
    let check_task = tokio::spawn(async move { rt.check("ds").await });
    tokio::time::timeout(WAIT_TIMEOUT, started.notified())
        .await
        .expect("initial query started");

    let obs_rev = harness
        .runtime
        .quota_observation_revision("ds", rev)
        .unwrap();
    harness
        .runtime
        .record_model_outcome(
            "ds",
            rev,
            obs_rev,
            "deepseek-chat",
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::InsufficientBalance,
                model_id: None,
                next_check_at: Some(1_120),
                pending_verification: false,
            }),
        )
        .await?;
    release.lock().await.take().unwrap().send(()).unwrap();
    check_task.await??;

    assert!(harness.runtime.quota_blocked("ds", "deepseek-chat"));
    assert_eq!(harness.observation("ds").quota_restrictions.len(), 1);
    harness.runtime.close().await?;
    Ok(())
}

#[tokio::test]
async fn unsupported_chatgpt_persists_promotes_reseals_and_clears_without_querying() -> Result<()> {
    let mut config = StudioConfig::default_config()?;
    config
        .models
        .accounts
        .insert(AccountId::new("gpt")?, chatgpt_account("sub-1", true));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_clone = Arc::clone(&calls);
    let fetcher: UsageFetcher = Arc::new(move |_| {
        calls_clone.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { AccountUsageQueryOutcome::Unsupported })
    });
    let harness = Harness::new(config.clone(), 1_000, Arc::clone(&fetcher), None).await?;
    let rev = harness.query_revision("gpt");
    let obs_rev = harness
        .runtime
        .quota_observation_revision("gpt", rev)
        .unwrap();
    harness
        .runtime
        .record_model_outcome(
            "gpt",
            rev,
            obs_rev,
            "gpt-5",
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Expired,
                model_id: None,
                next_check_at: None,
                pending_verification: false,
            }),
        )
        .await?;
    assert!(harness.runtime.quota_blocked("gpt", "gpt-5"));
    let persisted = harness
        .storage
        .settings_store()
        .get(CACHE_KEY)
        .expect("restriction persisted");
    harness.runtime.close().await?;

    // Restart with the same identity restores the restriction and keeps phase Unsupported.
    let restarted = Harness::new(config, 1_000, fetcher, Some(persisted)).await?;
    assert_eq!(
        restarted.observation("gpt").phase,
        AccountUsagePhase::Unsupported
    );
    assert!(restarted.runtime.quota_blocked("gpt", "gpt-5"));
    assert_eq!(
        restarted.observation("gpt").quota_restrictions[0].next_check_at,
        Some(1_060)
    );

    // Explicit check on Unsupported keeps phase Unsupported and never drops persisted restrictions.
    restarted.runtime.check("gpt").await?;
    assert_eq!(
        restarted.observation("gpt").phase,
        AccountUsagePhase::Unsupported
    );
    assert!(restarted.observation("gpt").last_good.is_none());
    assert!(restarted.runtime.quota_blocked("gpt", "gpt-5"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // At the backoff deadline, the account opens as pending_verification with zero HTTP calls.
    restarted.advance_to(1_060).await;
    restarted
        .wait_for(|rt| !rt.quota_blocked("gpt", "gpt-5"))
        .await;
    assert!(restarted.observation("gpt").quota_restrictions[0].pending_verification);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Repeating exhaustion re-seals with escalated backoff (120s).
    let r_rev = restarted.query_revision("gpt");
    let r_obs = restarted
        .runtime
        .quota_observation_revision("gpt", r_rev)
        .unwrap();
    restarted
        .runtime
        .record_model_outcome(
            "gpt",
            r_rev,
            r_obs,
            "gpt-5",
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Expired,
                model_id: None,
                next_check_at: None,
                pending_verification: false,
            }),
        )
        .await?;
    assert!(restarted.runtime.quota_blocked("gpt", "gpt-5"));
    assert_eq!(
        restarted.observation("gpt").quota_restrictions[0].next_check_at,
        Some(1_180)
    );

    // Promote again, then verify an unrelated failure does NOT block a matching success.
    restarted.advance_to(1_180).await;
    restarted
        .wait_for(|rt| !rt.quota_blocked("gpt", "gpt-5"))
        .await;
    let ok_obs = restarted
        .runtime
        .quota_observation_revision("gpt", r_rev)
        .unwrap();
    // A stale call before re-sealing is ignored; a fresh call after promotion clears it.
    restarted
        .runtime
        .record_model_outcome("gpt", r_rev, r_obs, "gpt-5", None)
        .await?;
    assert_eq!(restarted.observation("gpt").quota_restrictions.len(), 1);
    restarted
        .runtime
        .record_model_outcome("gpt", r_rev, ok_obs, "gpt-5", None)
        .await?;
    assert!(restarted.observation("gpt").quota_restrictions.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Calling with None when nothing is pending must not rewrite settings storage.
    let before_raw = restarted.storage.settings_store().get(CACHE_KEY);
    restarted
        .runtime
        .record_model_outcome("gpt", r_rev, ok_obs, "gpt-5", None)
        .await?;
    assert_eq!(
        restarted.storage.settings_store().get(CACHE_KEY),
        before_raw
    );
    restarted.runtime.close().await?;
    Ok(())
}

#[tokio::test]
async fn failed_recovery_keeps_last_good_and_backs_off_while_disabled_waits() -> Result<()> {
    let mut config = StudioConfig::default_config()?;
    config
        .models
        .accounts
        .insert(AccountId::new("ds")?, deepseek_account("sk-ds", false));
    let outcomes = Arc::new(tokio::sync::Mutex::new(VecDeque::from([
        balance_ready(1_000, false),
        AccountUsageQueryOutcome::Failed(AccountUsageFailure {
            code: AccountUsageFailureCode::Query,
            retryable: true,
        }),
        balance_ready(1_180, true),
    ])));
    let calls = Arc::new(AtomicUsize::new(0));
    let outcomes_clone = Arc::clone(&outcomes);
    let calls_clone = Arc::clone(&calls);
    let fetcher: UsageFetcher = Arc::new(move |_| {
        let outcomes = Arc::clone(&outcomes_clone);
        let calls = Arc::clone(&calls_clone);
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            outcomes
                .lock()
                .await
                .pop_front()
                .unwrap_or_else(|| balance_ready(1_180, true))
        })
    });
    let harness = Harness::new(config, 1_000, fetcher, None).await?;
    harness.runtime.check("ds").await?;
    assert!(harness.runtime.quota_blocked("ds", "deepseek-chat"));
    let initial_last_good = harness.observation("ds").last_good.clone();
    assert!(initial_last_good.is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Disabled account is not polled when the deadline passes.
    harness.advance_to(1_060).await;
    tokio::task::yield_now().await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Enabling immediately triggers overdue recovery; failure keeps last_good and backs off 120s.
    let snapshot = harness.config.read()?;
    harness.config.update(snapshot.revision, |desired| {
        let mut next = desired.clone();
        next.models
            .accounts
            .get_mut(&AccountId::new("ds").unwrap())
            .unwrap()
            .enabled = true;
        Ok(next)
    })?;
    harness
        .wait_for(|rt| {
            rt.observations()
                .1
                .into_iter()
                .any(|entry| entry.account_id == "ds" && entry.phase == AccountUsagePhase::Failed)
        })
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(harness.observation("ds").last_good, initial_last_good);
    assert!(harness.runtime.quota_blocked("ds", "deepseek-chat"));
    assert_eq!(
        harness.observation("ds").quota_restrictions[0].next_check_at,
        Some(1_180)
    );

    // Next backoff deadline recovers and unblocks.
    harness.advance_to(1_180).await;
    harness
        .wait_for(|rt| !rt.quota_blocked("ds", "deepseek-chat"))
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    harness.runtime.close().await?;
    Ok(())
}

#[tokio::test]
async fn manual_and_recovery_coalesce_and_credential_change_cancels_inflight() -> Result<()> {
    let mut config = StudioConfig::default_config()?;
    config
        .models
        .accounts
        .insert(AccountId::new("ds")?, deepseek_account("sk-old", true));
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let release = Arc::new(tokio::sync::Mutex::new(None::<oneshot::Sender<()>>));
    let calls_clone = Arc::clone(&calls);
    let started_clone = Arc::clone(&started);
    let release_clone = Arc::clone(&release);
    let fetcher: UsageFetcher = Arc::new(move |_| {
        let calls = Arc::clone(&calls_clone);
        let started = Arc::clone(&started_clone);
        let release = Arc::clone(&release_clone);
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = oneshot::channel();
            *release.lock().await = Some(tx);
            started.notify_one();
            let _ = rx.await;
            balance_ready(1_000, false)
        })
    });
    let harness = Harness::new(config, 1_000, fetcher, None).await?;
    let rev = harness.query_revision("ds");
    let obs_rev = harness
        .runtime
        .quota_observation_revision("ds", rev)
        .unwrap();
    harness
        .runtime
        .record_model_outcome(
            "ds",
            rev,
            obs_rev,
            "deepseek-chat",
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::InsufficientBalance,
                model_id: None,
                next_check_at: Some(1_060),
                pending_verification: false,
            }),
        )
        .await?;

    let rt = harness.runtime.clone();
    let manual = tokio::spawn(async move { rt.check("ds").await });
    tokio::time::timeout(WAIT_TIMEOUT, started.notified())
        .await
        .expect("manual query started");
    // Recovery deadline fires while manual check is in flight -> coalesces to one call.
    harness.advance_to(1_060).await;
    tokio::task::yield_now().await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Rotating credentials cancels the in-flight check and drops old restrictions.
    let snapshot = harness.config.read()?;
    harness.config.update(snapshot.revision, |desired| {
        let mut next = desired.clone();
        next.models
            .accounts
            .get_mut(&AccountId::new("ds").unwrap())
            .unwrap()
            .bearer_token = Some("sk-new".into());
        Ok(next)
    })?;
    if let Some(tx) = release.lock().await.take() {
        let _ = tx.send(());
    }
    manual.await??;
    assert!(!harness.runtime.quota_blocked("ds", "deepseek-chat"));
    assert_ne!(harness.query_revision("ds"), rev);
    assert_eq!(
        harness.observation("ds").phase,
        AccountUsagePhase::Unchecked
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    harness.runtime.close().await?;
    Ok(())
}

#[tokio::test]
async fn restart_catchup_caps_recovery_concurrency_and_closes_cleanly() -> Result<()> {
    let mut config = StudioConfig::default_config()?;
    let total = recovery::MAX_CONCURRENT_RECOVERY_CHECKS + 2;
    for idx in 0..total {
        config.models.accounts.insert(
            AccountId::new(format!("ds-{idx}"))?,
            deepseek_account(&format!("sk-{idx}"), true),
        );
    }
    let mut bindings = Vec::new();
    for idx in 0..total {
        let id = AccountId::new(format!("ds-{idx}"))?;
        let account = &config.models.accounts[&id];
        let mut obs = unchecked(&id, 1);
        obs.quota_restrictions = vec![AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::InsufficientBalance,
            model_id: None,
            next_check_at: Some(900),
            pending_verification: false,
        }];
        bindings.push(
            pl_studio_storage::settings::payload::AccountUsageSettingBinding {
                query_identity: cache::query_identity(&id, account),
                observation: obs,
                quota_recovery: Vec::new(),
            },
        );
    }
    let seed = serde_json::to_string(
        &pl_studio_storage::settings::payload::AccountUsageSettingPayload {
            revision: 1,
            updated_at: 900,
            accounts: bindings,
            legacy_unbound: None,
        },
    )?;
    let started = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(recovery::MAX_CONCURRENT_RECOVERY_CHECKS + 1));
    let started_clone = Arc::clone(&started);
    let active_clone = Arc::clone(&active);
    let max_clone = Arc::clone(&max_active);
    let barrier_clone = Arc::clone(&barrier);
    let fetcher: UsageFetcher = Arc::new(move |_| {
        let started = Arc::clone(&started_clone);
        let active = Arc::clone(&active_clone);
        let max_active = Arc::clone(&max_clone);
        let barrier = Arc::clone(&barrier_clone);
        Box::pin(async move {
            let call_no = started.fetch_add(1, Ordering::SeqCst);
            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
            max_active.fetch_max(current, Ordering::SeqCst);
            if call_no < recovery::MAX_CONCURRENT_RECOVERY_CHECKS {
                barrier.wait().await;
            }
            active.fetch_sub(1, Ordering::SeqCst);
            balance_ready(1_000, true)
        })
    });
    let harness = Harness::new(config, 1_000, fetcher, Some(seed)).await?;
    tokio::time::timeout(WAIT_TIMEOUT, barrier.wait())
        .await
        .expect("initial recovery wave reached concurrency barrier");
    assert_eq!(
        max_active.load(Ordering::SeqCst),
        recovery::MAX_CONCURRENT_RECOVERY_CHECKS
    );
    harness
        .wait_for(|rt| {
            (0..total).all(|idx| !rt.quota_blocked(&format!("ds-{idx}"), "deepseek-chat"))
        })
        .await;
    harness.runtime.close().await?;
    Ok(())
}

#[tokio::test]
async fn pending_verification_survives_unrelated_query_failure_and_ignores_other_model()
-> Result<()> {
    let mut config = StudioConfig::default_config()?;
    config
        .models
        .accounts
        .insert(AccountId::new("gpt")?, chatgpt_account("sub-2", true));
    let fetcher: UsageFetcher = Arc::new(|_| {
        Box::pin(async {
            AccountUsageQueryOutcome::Failed(AccountUsageFailure {
                code: AccountUsageFailureCode::Query,
                retryable: true,
            })
        })
    });
    let harness = Harness::new(config, 1_000, fetcher, None).await?;
    let rev = harness.query_revision("gpt");
    let start_obs = harness
        .runtime
        .quota_observation_revision("gpt", rev)
        .unwrap();
    harness
        .runtime
        .record_model_outcome(
            "gpt",
            rev,
            start_obs,
            "model-a",
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: Some("model-a".into()),
                next_check_at: Some(1_060),
                pending_verification: false,
            }),
        )
        .await?;
    harness.advance_to(1_060).await;
    harness
        .wait_for(|rt| !rt.quota_blocked("gpt", "model-a"))
        .await;
    let pending_obs = harness
        .runtime
        .quota_observation_revision("gpt", rev)
        .unwrap();

    // An unrelated query failure bumps entry.revision but must not invalidate pending_obs.
    harness.runtime.check("gpt").await?;
    assert_eq!(harness.observation("gpt").phase, AccountUsagePhase::Failed);

    let before_raw = harness.storage.settings_store().get(CACHE_KEY);
    harness
        .runtime
        .record_model_outcome("gpt", rev, pending_obs, "model-b", None)
        .await?;
    assert_eq!(harness.observation("gpt").quota_restrictions.len(), 1);
    assert_eq!(harness.storage.settings_store().get(CACHE_KEY), before_raw);

    harness
        .runtime
        .record_model_outcome("gpt", rev, pending_obs, "model-a", None)
        .await?;
    assert!(harness.observation("gpt").quota_restrictions.is_empty());
    harness.runtime.close().await?;
    Ok(())
}

fn template_account(template_id: &str, token: &str, enabled: bool) -> AccountConfig {
    let mut account = pl_model::config::builtin_account_catalog()
        .unwrap()
        .templates
        .into_iter()
        .find(|row| row.id.as_str() == template_id)
        .unwrap()
        .account;
    account.bearer_token = Some(token.into());
    account.bearer_token_env = None;
    account.enabled = enabled;
    account
}

#[tokio::test]
async fn zhipu_expired_failure_preserves_last_good_clears_on_ready_and_keeps_exhausted_window()
-> Result<()> {
    let mut config = StudioConfig::default_config()?;
    config.models.accounts.insert(
        AccountId::new("zhipu")?,
        template_account("zhipu-coding-plan", "sk-zhipu", true),
    );
    let parse_ready = |body: &str, checked_at: i64| {
        let (value, quota_evidence) =
            crate::account_usage::parse_zhipu_coding_plan_usage_outcome(body).unwrap();
        AccountUsageQueryOutcome::Ready {
            checked_at,
            value,
            quota_evidence,
        }
    };
    let outcomes = Arc::new(tokio::sync::Mutex::new(VecDeque::from([
        parse_ready(
            r#"{"success":true,"data":{"level":"max","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"currentValue":10,"usage":100,"nextResetTime":1500000},{"type":"TOKENS_LIMIT","unit":6,"number":1,"currentValue":20,"usage":100,"nextResetTime":9000000}]}}"#,
            1_000,
        ),
        crate::account_usage::parse_zhipu_coding_plan_usage_outcome(
            r#"{"success":false,"code":1309,"msg":"fixture subscription expired"}"#,
        )
        .unwrap_err()
        .into_outcome(),
        parse_ready(
            r#"{"success":true,"data":{"level":"max","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"currentValue":100,"usage":100,"nextResetTime":1200000},{"type":"TOKENS_LIMIT","unit":6,"number":1,"currentValue":20,"usage":100,"nextResetTime":9000000}]}}"#,
            1_060,
        ),
        parse_ready(
            r#"{"success":true,"data":{"level":"max","limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"currentValue":10,"usage":100,"nextResetTime":1500000},{"type":"TOKENS_LIMIT","unit":6,"number":1,"currentValue":20,"usage":100,"nextResetTime":9000000}]}}"#,
            1_200,
        ),
    ])));
    let outcomes_clone = Arc::clone(&outcomes);
    let fetcher: UsageFetcher = Arc::new(move |_| {
        let outcomes = Arc::clone(&outcomes_clone);
        Box::pin(async move {
            outcomes
                .lock()
                .await
                .pop_front()
                .expect("scripted zhipu outcome")
        })
    });
    let harness = Harness::new(config, 1_000, fetcher, None).await?;
    harness.runtime.check("zhipu").await?;
    let initial_last_good = harness.observation("zhipu").last_good.clone();
    assert!(initial_last_good.is_some());
    assert!(!harness.runtime.quota_blocked("zhipu", "glm-5"));

    harness.runtime.check("zhipu").await?;
    let expired = harness.observation("zhipu");
    assert_eq!(expired.phase, AccountUsagePhase::Failed);
    assert_eq!(expired.last_good, initial_last_good);
    assert_eq!(expired.quota_restrictions.len(), 1);
    assert_eq!(
        expired.quota_restrictions[0].reason,
        AccountQuotaRestrictionReason::Expired
    );
    assert!(harness.runtime.quota_blocked("zhipu", "glm-5"));

    harness.advance_to(1_060).await;
    harness
        .wait_for(|rt| {
            rt.observations().1.iter().any(|entry| {
                entry.account_id == "zhipu"
                    && entry.phase == AccountUsagePhase::Succeeded
                    && entry.quota_restrictions.len() == 1
                    && entry.quota_restrictions[0].reason
                        == AccountQuotaRestrictionReason::Exhausted
            })
        })
        .await;
    let renewed = harness.observation("zhipu");
    assert_eq!(renewed.quota_restrictions[0].next_check_at, Some(1_200));
    assert!(harness.runtime.quota_blocked("zhipu", "glm-5"));

    harness.advance_to(1_200).await;
    harness
        .wait_for(|rt| !rt.quota_blocked("zhipu", "glm-5"))
        .await;
    assert!(harness.observation("zhipu").quota_restrictions.is_empty());
    harness.runtime.close().await?;
    Ok(())
}

#[tokio::test]
async fn unverifiable_call_restrictions_promote_without_query_and_uncovered_minimax_model_promotes_on_ready()
-> Result<()> {
    let mut config = StudioConfig::default_config()?;
    config
        .models
        .accounts
        .insert(AccountId::new("ds")?, deepseek_account("sk-ds", true));
    config.models.accounts.insert(
        AccountId::new("mm")?,
        template_account("minimax-cn-m-plan", "sk-cp-mm", true),
    );
    let ds_calls = Arc::new(AtomicUsize::new(0));
    let mm_calls = Arc::new(AtomicUsize::new(0));
    let ds_calls_clone = Arc::clone(&ds_calls);
    let mm_calls_clone = Arc::clone(&mm_calls);
    let fetcher: UsageFetcher = Arc::new(move |account| {
        let ds_calls = Arc::clone(&ds_calls_clone);
        let mm_calls = Arc::clone(&mm_calls_clone);
        Box::pin(async move {
            if account.template_id().map(|id| id.as_str()) == Some("deepseek") {
                ds_calls.fetch_add(1, Ordering::SeqCst);
                balance_ready(1_060, true)
            } else {
                mm_calls.fetch_add(1, Ordering::SeqCst);
                // Simulates a Ready response that only reports wildcard/unmatched buckets.
                AccountUsageQueryOutcome::Ready {
                    checked_at: 1_060,
                    value: AccountUsageValue::Subscription {
                        level: None,
                        quotas: Vec::new(),
                    },
                    quota_evidence: QueryQuotaEvidence::default(),
                }
            }
        })
    });
    let harness = Harness::new(config, 1_000, fetcher, None).await?;
    let ds_rev = harness.query_revision("ds");
    let ds_obs = harness
        .runtime
        .quota_observation_revision("ds", ds_rev)
        .unwrap();
    harness
        .runtime
        .record_model_outcome(
            "ds",
            ds_rev,
            ds_obs,
            "deepseek-chat",
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Expired,
                model_id: None,
                next_check_at: Some(1_060),
                pending_verification: false,
            }),
        )
        .await?;
    let mm_rev = harness.query_revision("mm");
    let mm_obs = harness
        .runtime
        .quota_observation_revision("mm", mm_rev)
        .unwrap();
    harness
        .runtime
        .record_model_outcome(
            "mm",
            mm_rev,
            mm_obs,
            "MiniMax-M3.1-Flash",
            Some(AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: Some("MiniMax-M3.1-Flash".into()),
                next_check_at: Some(1_060),
                pending_verification: false,
            }),
        )
        .await?;

    harness.advance_to(1_060).await;
    harness
        .wait_for(|rt| {
            !rt.quota_blocked("ds", "deepseek-chat")
                && !rt.quota_blocked("mm", "MiniMax-M3.1-Flash")
        })
        .await;
    assert_eq!(ds_calls.load(Ordering::SeqCst), 0);
    assert_eq!(mm_calls.load(Ordering::SeqCst), 1);
    assert!(harness.observation("ds").quota_restrictions[0].pending_verification);
    assert!(harness.observation("mm").quota_restrictions[0].pending_verification);
    harness.runtime.close().await?;
    Ok(())
}
