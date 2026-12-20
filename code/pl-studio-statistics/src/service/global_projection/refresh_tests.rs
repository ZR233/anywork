//! 全局性能投影的刷新回归：提交唤醒后采用材料、空闲不发布与关闭时的最终摘要。
//!
//! 待迁移的跨域合同：真实供应商的重试回执经 Thread 写入器落到已提交会话费用的端到端回归
//! （原路径 `code/pl-studio-statistics/src/service/global_projection/refresh_tests.rs` 的
//! `retry_receipts_reach_the_committed_session_costs`）依赖 Runtime 的线程写入器、历史持久化
//! 与供应商夹具；Statistics 不反向依赖 Runtime，该合同由 `pl-studio-runtime` 复验。

use super::*;
use crate::ledger::calls::{PurposeUsageProjection, SessionUsageProjection};
use std::time::Duration;

#[tokio::test]
async fn committed_wakes_adopt_material_without_polling_and_idle_periods_do_not_publish()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
    let owner = GlobalStatisticsProjection::new(store.clone(), "committed-wake".into());
    // Register the reader before the projection adopts its first material.
    let mut updates = owner.subscribe_wake().expect("reader registration");
    owner.initialize_projection().await;
    updates.changed().await?;
    let initial = owner.snapshot().await;
    assert!(!initial.statistics_gap);
    #[cfg(feature = "benchmarks")]
    let before_idle = store.observation().snapshot();

    store.mark_statistics_gap();
    // A wake carries no facts; the observer adopts the committed status itself.
    owner.wake.notify(StatisticsWakeScope::Committed);
    tokio::time::timeout(Duration::from_secs(5), updates.changed()).await??;
    let published = owner.snapshot().await;
    assert!(published.statistics_gap);
    assert!(published.revision > initial.revision);
    assert_eq!(owner.snapshot().await.revision, published.revision);

    // Without a wake the owner stays idle: no polling, no publication, no SQL read.
    let mut pending = Box::pin(updates.changed());
    assert!(futures::poll!(pending.as_mut()).is_pending());
    drop(pending);
    assert_eq!(owner.snapshot().await.revision, published.revision);
    #[cfg(feature = "benchmarks")]
    {
        let idle = store.observation().snapshot().since(&before_idle);
        assert_eq!(idle.counters["sql_summary_read"], 0);
        assert_eq!(idle.counters["sql_performance_summary_read"], 0);
        assert_eq!(idle.counters["materialized_refresh"], 0);
    }
    owner.close().await?;
    assert!(
        owner
            .observer
            .as_ref()
            .unwrap()
            .task
            .lock()
            .unwrap()
            .is_none()
    );
    store.close().await?;
    Ok(())
}

fn own_usage(thread: &str, revision: u64, usd: f64) -> SessionUsageProjection {
    SessionUsageProjection {
        root_thread_id: "root".into(),
        thread_id: thread.into(),
        revision,
        has_unpriced_usage: false,
        has_incomplete_usage: false,
        purpose_costs: vec![PurposeUsageProjection {
            purpose: Some("turn".into()),
            estimated_costs: vec![crate::LegacyCostAmount {
                currency: "USD".into(),
                amount: usd,
            }],
        }],
    }
}

#[tokio::test]
async fn close_publishes_each_threads_latest_saved_summary_after_observer_cancellation()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
    let owner = GlobalStatisticsProjection::new(store.clone(), "final-refresh".into());
    owner.initialize_projection().await;
    assert!(
        store
            .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("root")?))
            .await?
            .rollup
            .is_none()
    );
    // Studio broadcasts observer cancellation before Thread writers finish. Final close must
    // still adopt summaries committed during that drain, without waiting for another tick.
    owner.request_close();
    tokio::task::yield_now().await;
    let calls = &store;
    let mut progress = calls.subscribe_materials();
    for summary in [
        own_usage("root", 1, 10.0),
        own_usage("grandchild", 1, 30.0),
        own_usage("child", 2, 25.0),
    ] {
        calls.seed_fixture_usage(summary)?;
    }
    let mut auxiliary = own_usage("auxiliary", 1, 0.0);
    auxiliary.has_unpriced_usage = true;
    auxiliary.purpose_costs = vec![PurposeUsageProjection {
        purpose: Some("compaction".into()),
        estimated_costs: vec![crate::LegacyCostAmount {
            currency: "EUR".into(),
            amount: 3.0,
        }],
    }];
    calls.seed_fixture_usage(auxiliary)?;
    let mut incomplete = own_usage("unreported", 1, 0.0);
    incomplete.purpose_costs.clear();
    incomplete.has_incomplete_usage = true;
    calls.seed_fixture_usage(incomplete)?;
    let mut other_root = own_usage("other-root", 1, 99.0);
    other_root.root_thread_id = "other-root".into();
    calls.seed_fixture_usage(other_root)?;
    let ticket = calls.admitted_ticket();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if progress.borrow_and_update().processed_ticket >= ticket {
                return Ok::<_, anyhow::Error>(());
            }
            progress.changed().await?;
        }
    })
    .await??;
    assert!(progress.borrow().last_error.is_none());
    assert!(!progress.borrow().statistics_gap);

    owner.close().await?;
    let snapshot = owner.snapshot().await;
    assert!(!snapshot.statistics_pending);
    assert!(!snapshot.read_failed);
    let cost = calls
        .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("root")?))
        .await?
        .rollup;
    let cost = cost.expect("final saved summaries must be visible");
    assert_eq!(
        cost.costs
            .standard
            .amounts
            .iter()
            .map(|cost| (
                cost.currency.as_str(),
                cost.known_amount.normalize().to_string()
            ))
            .collect::<Vec<_>>(),
        [("EUR", "3".into()), ("USD", "65".into())]
    );
    assert!(cost.costs.standard.coverage.native_attempts.unknown_records > 0);
    let json = serde_json::to_value(&cost)?;
    assert_eq!(json["costs"]["standard"]["completeness"], "partial");
    assert!(
        json["purpose_costs"][0]["costs"]["standard"]
            .get("coverage")
            .is_some()
    );
    let unbound = cost
        .purpose_costs
        .iter()
        .find(|purpose| purpose.purpose.is_none())
        .expect("the unreported call has an unattributed purpose bucket");
    assert!(unbound.costs.standard.amounts.is_empty());
    assert!(unbound.costs.standard.coverage.unknown_records > 0);
    let other_cost = calls
        .read_session_cost_rollup(Some(&pl_protocol::SessionId::new("other-root")?))
        .await?
        .rollup;
    let other_cost = other_cost.expect("other root still has its own cost");
    assert_eq!(
        other_cost.costs.standard.amounts[0]
            .known_amount
            .to_string(),
        "99"
    );
    assert_eq!(
        serde_json::to_value(other_cost)?["costs"]["standard"]["completeness"],
        "complete"
    );
    store.close().await?;
    Ok(())
}
