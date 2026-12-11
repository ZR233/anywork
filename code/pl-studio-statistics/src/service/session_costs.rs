//! Test support for coordinated session cost reads.

#![cfg(any(test, feature = "test-support"))]

use super::StatisticsService;

impl StatisticsService {
    pub fn pause_after_session_cost_sql(&self) -> std::sync::Arc<tokio::sync::Barrier> {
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

    pub async fn wait_after_session_cost_sql(&self) {
        let pause = self.inner.after_cost_sql.lock().unwrap().take();
        if let Some(barrier) = pause {
            barrier.wait().await;
            barrier.wait().await;
        }
    }
}
