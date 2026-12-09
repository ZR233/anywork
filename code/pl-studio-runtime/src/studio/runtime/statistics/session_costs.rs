//! Test support for coordinated session cost reads.

#![cfg(test)]

use pl_protocol::SessionId;

use super::StatisticsService;
use crate::studio::storage::calls::SessionCostRollup;
use crate::{StudioPurposeCostSnapshot, StudioSessionCostSnapshot};

impl StatisticsService {
    pub(in crate::studio::runtime) fn pause_after_session_cost_sql(
        &self,
    ) -> std::sync::Arc<tokio::sync::Barrier> {
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let previous = self
            .inner
            .after_cost_sql
            .lock()
            .unwrap()
            .replace(barrier.clone());
        assert!(previous.is_none());
        barrier
    }

    pub(super) async fn wait_after_session_cost_sql(&self) {
        let pause = self.inner.after_cost_sql.lock().unwrap().take();
        if let Some(barrier) = pause {
            barrier.wait().await;
            barrier.wait().await;
        }
    }
}

pub(super) fn session_cost_snapshot(
    session_id: &SessionId,
    rollup: SessionCostRollup,
) -> StudioSessionCostSnapshot {
    StudioSessionCostSnapshot {
        root_thread_id: session_id.to_string(),
        costs: rollup.costs,
        purpose_costs: rollup
            .purpose_costs
            .into_iter()
            .map(|entry| StudioPurposeCostSnapshot {
                purpose: entry.purpose,
                costs: entry.costs,
            })
            .collect(),
    }
}
