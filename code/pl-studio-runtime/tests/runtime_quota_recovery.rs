#[path = "support/config.rs"]
mod config;
#[path = "runtime_quota_recovery/harness.rs"]
mod harness;

use anyhow::{Context, Result, ensure};
use harness::{
    DEEPSEEK_TARGET, NATIVE_QUOTA_ERROR, QuotaHarness, ZHIPU_TARGET, assert_inference_requests,
    assert_spawn_quota_blocked, auto_check_deadline, deadline, plan_snapshot,
    restriction_with_reason, unix_now, wait_for_terminal,
};
use pl_provider_fixture::{
    BalanceFixtureEntry, BalanceFixtureState, PlanQuotaFixtureState, Protocol, Reply, Step,
};
use pl_studio_runtime::{
    AccountQuotaRestrictionReason, AccountUsagePhase, DelegationMode, TurnState,
};

#[tokio::test]
async fn zhipu_subscription_quota_exhausts_persists_across_restart_and_recovers_after_reset()
-> Result<()> {
    const CHILD_MSG: &str = "zhipu-recovered-child-task";
    let usage_steps = vec![Step::prompt(
        Protocol::ResponsesHttp,
        CHILD_MSG,
        0,
        Reply::Sse(pl_provider_fixture::responses_text(
            "zhipu-child-ok",
            "zhipu-child-ok",
            ZHIPU_TARGET.model_id,
        )),
    )];
    let mut harness = QuotaHarness::new_transient(ZHIPU_TARGET, usage_steps).await?;
    let result = async {
        let far_reset = unix_now() + 3600;
        let profile_id = verify_zhipu_normal(&mut harness, far_reset).await?;
        exhaust_five_hour_and_block(&mut harness, &profile_id, far_reset, CHILD_MSG).await?;
        restart_and_keep_restriction(&mut harness, far_reset).await?;
        fail_reset_check_keeps_restriction(&mut harness, far_reset).await?;
        reexhaust_and_keep_weekly_block(&mut harness).await?;
        auto_recover_and_ignore_mcp_only(&mut harness, far_reset).await?;
        spawn_recovered_zhipu_child(&mut harness, &profile_id, CHILD_MSG).await
    }
    .await;
    harness.finish(result).await
}

async fn verify_zhipu_normal(harness: &mut QuotaHarness, far_reset: i64) -> Result<String> {
    harness.usage.set_plan_quota(plan_snapshot(
        10.0,
        Some(far_reset),
        10.0,
        Some(far_reset),
        None,
    ))?;
    let obs = harness.check_and_read_usage().await?;
    ensure!(obs.phase == AccountUsagePhase::Succeeded && obs.quota_restrictions.is_empty());
    harness.inspect_listed("zhipu-normal", "call-normal").await
}

async fn exhaust_five_hour_and_block(
    harness: &mut QuotaHarness,
    profile_id: &str,
    far_reset: i64,
    child_msg: &str,
) -> Result<()> {
    harness.usage.set_plan_quota(plan_snapshot(
        100.0,
        Some(far_reset),
        10.0,
        Some(far_reset),
        None,
    ))?;
    let obs = harness.check_and_read_usage().await?;
    let item = restriction_with_reason(&obs, AccountQuotaRestrictionReason::Exhausted)
        .context("expected Exhausted restriction when 5h quota is 100%")?;
    ensure!(
        item.model_id.is_none()
            && item.next_check_at == Some(far_reset)
            && !item.pending_verification
    );
    ensure!(harness.account_enabled()?);
    harness
        .inspect_blocked("zhipu-exhausted", "call-exhausted")
        .await?;
    let spawn = harness
        .try_spawn(
            "zhipu-spawn-blocked",
            "call-spawn-blocked",
            profile_id,
            child_msg,
            NATIVE_QUOTA_ERROR,
        )
        .await?;
    assert_spawn_quota_blocked(&spawn)?;
    assert_inference_requests(&harness.usage_provider, 0, ZHIPU_TARGET)
}

async fn restart_and_keep_restriction(harness: &mut QuotaHarness, far_reset: i64) -> Result<()> {
    let checks_before = harness.usage.snapshot().plan_quota_started;
    harness.restart().await?;
    let obs = harness.read_usage()?;
    let persisted = restriction_with_reason(&obs, AccountQuotaRestrictionReason::Exhausted)
        .context("Exhausted restriction did not persist across restart")?;
    ensure!(persisted.next_check_at == Some(far_reset) && !persisted.pending_verification);
    harness
        .inspect_blocked("zhipu-restarted", "call-restarted")
        .await?;
    ensure!(
        harness.usage.snapshot().plan_quota_started == checks_before,
        "unexpected premature quota check before next_check_at"
    );
    Ok(())
}

async fn fail_reset_check_keeps_restriction(
    harness: &mut QuotaHarness,
    far_reset: i64,
) -> Result<()> {
    let soon_reset = unix_now() + 2;
    harness.usage.set_plan_quota(plan_snapshot(
        100.0,
        Some(soon_reset),
        10.0,
        Some(far_reset),
        None,
    ))?;
    harness.check_and_read_usage().await?;
    let failed_before = harness.usage.snapshot().plan_quota_failed;
    harness
        .usage
        .set_plan_quota(PlanQuotaFixtureState::TransientFailure)?;
    harness
        .usage
        .wait_for_state(
            |state| state.plan_quota_failed > failed_before,
            auto_check_deadline(),
        )
        .await?;
    let failed_obs = harness
        .wait_for_usage(deadline(), |row| row.phase == AccountUsagePhase::Failed)
        .await?;
    ensure!(failed_obs.failure.is_some() && failed_obs.last_good.is_some());
    ensure!(
        restriction_with_reason(&failed_obs, AccountQuotaRestrictionReason::Exhausted).is_some()
    );
    harness
        .inspect_blocked("zhipu-auto-failed", "call-failed")
        .await
}

async fn reexhaust_and_keep_weekly_block(harness: &mut QuotaHarness) -> Result<()> {
    let reset = unix_now() + 3600;
    harness
        .usage
        .set_plan_quota(plan_snapshot(100.0, Some(reset), 10.0, Some(reset), None))?;
    let obs = harness.check_and_read_usage().await?;
    let item = restriction_with_reason(&obs, AccountQuotaRestrictionReason::Exhausted)
        .context("expected Exhausted restriction after re-exhaustion")?;
    ensure!(item.next_check_at == Some(reset));
    harness
        .inspect_blocked("zhipu-reexhausted", "call-reexhausted")
        .await?;

    harness
        .usage
        .set_plan_quota(plan_snapshot(10.0, Some(reset), 100.0, Some(reset), None))?;
    let weekly_obs = harness.check_and_read_usage().await?;
    ensure!(
        restriction_with_reason(&weekly_obs, AccountQuotaRestrictionReason::Exhausted).is_some()
    );
    harness
        .inspect_blocked("zhipu-weekly-still-blocked", "call-weekly")
        .await
}

async fn auto_recover_and_ignore_mcp_only(
    harness: &mut QuotaHarness,
    far_reset: i64,
) -> Result<()> {
    let recover_reset = unix_now() + 2;
    harness.usage.set_plan_quota(plan_snapshot(
        100.0,
        Some(recover_reset),
        10.0,
        Some(far_reset),
        None,
    ))?;
    harness.check_and_read_usage().await?;
    let ok_before = harness.usage.snapshot().plan_quota_succeeded;
    harness.usage.set_plan_quota(plan_snapshot(
        10.0,
        Some(far_reset),
        10.0,
        Some(far_reset),
        None,
    ))?;
    harness
        .usage
        .wait_for_state(
            |state| state.plan_quota_succeeded > ok_before,
            auto_check_deadline(),
        )
        .await?;
    harness
        .wait_for_usage(deadline(), |row| {
            row.phase == AccountUsagePhase::Succeeded && row.quota_restrictions.is_empty()
        })
        .await?;

    harness.usage.set_plan_quota(plan_snapshot(
        10.0,
        Some(far_reset),
        10.0,
        Some(far_reset),
        Some(100.0),
    ))?;
    let mcp_obs = harness.check_and_read_usage().await?;
    ensure!(mcp_obs.quota_restrictions.is_empty());
    let _ = harness
        .inspect_listed("zhipu-mcp-only-exhausted", "call-mcp")
        .await?;
    Ok(())
}

async fn spawn_recovered_zhipu_child(
    harness: &mut QuotaHarness,
    profile_id: &str,
    child_msg: &str,
) -> Result<()> {
    const CHILD_REPLY: &str = "zhipu-child-ok";
    let receipt = harness
        .try_spawn_with_child_report(
            "zhipu-recovered",
            "call-spawn-recovered",
            profile_id,
            child_msg,
            (CHILD_REPLY, "call-child-report"),
        )
        .await?;
    ensure!(
        receipt["ok"].as_bool() == Some(true),
        "expected spawn_agent to succeed after quota recovery: {receipt}"
    );
    let spawned = &receipt["result"];
    ensure!(
        spawned["messageAccepted"].as_bool() == Some(true)
            && spawned["model"]["accountId"].as_str() == Some(ZHIPU_TARGET.account_id)
            && spawned["model"]["modelId"].as_str() == Some(ZHIPU_TARGET.model_id),
        "unexpected spawn_agent receipt after quota recovery: {spawned}"
    );
    let child_id = spawned["agentId"]
        .as_str()
        .context("spawn_agent receipt missing agentId")?;
    let run_ref = spawned["runRef"]
        .as_str()
        .context("spawn_agent receipt missing runRef")?;
    let child_turn = wait_for_terminal(&harness.runtime, child_id, None).await?;
    ensure!(matches!(child_turn.state, TurnState::Completed(_)));
    harness
        .wait_for_root_child_report(child_id, run_ref, CHILD_REPLY)
        .await?;
    assert_inference_requests(&harness.usage_provider, 1, ZHIPU_TARGET)
}

#[tokio::test]
async fn deepseek_rate_limit_does_not_block_and_insufficient_balance_recovers() -> Result<()> {
    const P_RATE_LIMITED: &str = "deepseek-rate-limit";
    const P_EXHAUSTED: &str = "deepseek-insufficient-balance";
    const P_RECOVERED: &str = "deepseek-recovered-call";
    let usage_steps = vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            P_RATE_LIMITED,
            0,
            Reply::HttpErrorWithRetryAfter {
                status: 429,
                code: "rate_limit_exceeded".into(),
                message: "fixture ordinary rate limit".into(),
                retry_after_ms: 10,
            },
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            P_RATE_LIMITED,
            1,
            Reply::Sse(pl_provider_fixture::responses_text(
                "deepseek-rl-recovered",
                "deepseek-rl-recovered",
                DEEPSEEK_TARGET.model_id,
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            P_EXHAUSTED,
            2,
            Reply::HttpError {
                status: 402,
                code: "insufficient_balance".into(),
                message: "fixture insufficient balance".into(),
            },
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            P_RECOVERED,
            3,
            Reply::Sse(pl_provider_fixture::responses_text(
                "deepseek-recovered-ok",
                "deepseek-recovered-ok",
                DEEPSEEK_TARGET.model_id,
            )),
        ),
    ];
    let mut harness = QuotaHarness::new_transient(DEEPSEEK_TARGET, usage_steps).await?;
    let result = async {
        harness
            .usage
            .set_fast_balance(BalanceFixtureState::Available {
                balances: vec![BalanceFixtureEntry::usd("88.00", "8.00", "80.00")],
            })?;
        let normal = harness.check_and_read_usage().await?;
        ensure!(
            normal.phase == AccountUsagePhase::Succeeded && normal.quota_restrictions.is_empty()
        );
        let profile_id = harness
            .inspect_listed("ds-inspect-normal", "ds-call-normal")
            .await?;

        let ds_thread =
            verify_rate_limit_and_tiny_balance_stay_open(&mut harness, P_RATE_LIMITED).await?;
        exhaust_deepseek_balance_and_block(&mut harness, &ds_thread, &profile_id, P_EXHAUSTED)
            .await?;
        restart_and_recover_deepseek_balance(&mut harness, &ds_thread, P_RECOVERED).await
    }
    .await;
    harness.finish(result).await
}

async fn verify_rate_limit_and_tiny_balance_stay_open(
    harness: &mut QuotaHarness,
    prompt: &str,
) -> Result<String> {
    let ds_thread = harness
        .start_target_thread(DelegationMode::Profile, prompt)
        .await?;
    let rl_turn = wait_for_terminal(
        &harness.runtime,
        &ds_thread,
        Some(&format!("input-{prompt}")),
    )
    .await?;
    ensure!(matches!(rl_turn.state, TurnState::Completed(_)));
    assert_inference_requests(&harness.usage_provider, 2, DEEPSEEK_TARGET)?;
    ensure!(harness.read_usage()?.quota_restrictions.is_empty());

    harness
        .usage
        .set_fast_balance(BalanceFixtureState::RateLimited)?;
    let rl_obs = harness.check_and_read_usage().await?;
    ensure!(rl_obs.phase == AccountUsagePhase::Failed && rl_obs.quota_restrictions.is_empty());
    ensure!(harness.usage.snapshot().fast_quota_rate_limited == 1);
    let _ = harness
        .inspect_listed("ds-inspect-rate-limited", "ds-call-rl")
        .await?;

    harness
        .usage
        .set_fast_balance(BalanceFixtureState::Available {
            balances: vec![BalanceFixtureEntry::usd(
                "0.000000000000000001",
                "0.000000000000000001",
                "0.00",
            )],
        })?;
    ensure!(
        harness
            .check_and_read_usage()
            .await?
            .quota_restrictions
            .is_empty()
    );
    let _ = harness
        .inspect_listed("ds-inspect-low-balance", "ds-call-low")
        .await?;
    Ok(ds_thread)
}

async fn exhaust_deepseek_balance_and_block(
    harness: &mut QuotaHarness,
    ds_thread: &str,
    profile_id: &str,
    prompt: &str,
) -> Result<()> {
    let failed_turn = harness.submit_prompt(ds_thread, prompt).await?;
    ensure!(matches!(failed_turn.state, TurnState::Failed(_)));
    let restricted = harness
        .wait_for_usage(deadline(), |row| {
            restriction_with_reason(row, AccountQuotaRestrictionReason::InsufficientBalance)
                .is_some()
        })
        .await?;
    ensure!(harness.account_enabled()?);
    let item = restriction_with_reason(
        &restricted,
        AccountQuotaRestrictionReason::InsufficientBalance,
    )
    .context("missing InsufficientBalance restriction")?;
    ensure!(item.model_id.is_none());

    harness
        .inspect_blocked("ds-inspect-blocked", "ds-call-blocked")
        .await?;
    let spawn = harness
        .try_spawn(
            "ds-spawn-blocked",
            "ds-call-spawn-blocked",
            profile_id,
            "must-not-run",
            NATIVE_QUOTA_ERROR,
        )
        .await?;
    assert_spawn_quota_blocked(&spawn)?;
    assert_inference_requests(&harness.usage_provider, 3, DEEPSEEK_TARGET)
}

async fn restart_and_recover_deepseek_balance(
    harness: &mut QuotaHarness,
    ds_thread: &str,
    prompt: &str,
) -> Result<()> {
    harness.restart().await?;
    ensure!(
        restriction_with_reason(
            &harness.read_usage()?,
            AccountQuotaRestrictionReason::InsufficientBalance,
        )
        .is_some()
    );
    harness
        .inspect_blocked("ds-inspect-restarted", "ds-call-restarted")
        .await?;

    harness
        .usage
        .set_fast_balance(BalanceFixtureState::Unavailable {
            balances: vec![BalanceFixtureEntry::usd("0.00", "0.00", "0.00")],
        })?;
    ensure!(
        restriction_with_reason(
            &harness.check_and_read_usage().await?,
            AccountQuotaRestrictionReason::InsufficientBalance,
        )
        .is_some()
    );

    harness
        .usage
        .set_fast_balance(BalanceFixtureState::Available {
            balances: vec![BalanceFixtureEntry::usd("25.00", "0.00", "25.00")],
        })?;
    ensure!(
        harness
            .check_and_read_usage()
            .await?
            .quota_restrictions
            .is_empty()
    );
    let _ = harness
        .inspect_listed("ds-inspect-recovered", "ds-call-recovered")
        .await?;
    let recovered = harness.submit_prompt(ds_thread, prompt).await?;
    ensure!(matches!(recovered.state, TurnState::Completed(_)));
    assert_inference_requests(&harness.usage_provider, 4, DEEPSEEK_TARGET)
}

#[tokio::test]
async fn zhipu_expired_subscription_blocks_and_credential_change_drops_stale_restriction()
-> Result<()> {
    let mut harness = QuotaHarness::new_user(ZHIPU_TARGET, Vec::new()).await?;
    let result = async {
        harness
            .usage
            .set_plan_quota(PlanQuotaFixtureState::Expired {
                code: 1309,
                message: "fixture subscription expired".into(),
            })?;
        let expired = harness.check_and_read_usage().await?;
        ensure!(
            restriction_with_reason(&expired, AccountQuotaRestrictionReason::Expired).is_some(),
            "expected Expired restriction from Zhipu code 1309 envelope: {expired:?}"
        );
        ensure!(harness.account_enabled()?);
        harness
            .inspect_blocked("zhipu-expired-inspect", "exp-call-blocked")
            .await?;

        harness
            .patch_secret("rotate-zhipu-key", "fixture-usage-plan-rotated")
            .await?;
        harness
            .wait_for_usage(deadline(), |row| {
                row.query_revision != expired.query_revision && row.quota_restrictions.is_empty()
            })
            .await?;
        let _ = harness
            .inspect_listed("zhipu-rotated-inspect", "exp-call-rotated")
            .await?;
        Ok(())
    }
    .await;
    harness.finish(result).await
}
