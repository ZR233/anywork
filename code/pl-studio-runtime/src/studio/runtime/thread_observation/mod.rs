//! Public observation synchronization command. Execution owns the producer and durability.

#[cfg(test)]
pub(in crate::studio) use crate::studio::session_runtime::native_delivery::RetainedProjection;

use super::StudioRuntime;
use anyhow::Result;

impl StudioRuntime {
    /// Waits for product directories and billing to reach the current committed Thread watermark.
    /// Reattempts a previously failed projection without invoking models or tools.
    pub async fn synchronize_thread_observation(&self, thread_id: &str) -> Result<()> {
        self.thread_observations
            .synchronize(Some(thread_id))
            .await?;
        self.require_session(thread_id)?
            .settle_review_deliveries(thread_id)
            .await?;
        self.thread_observations.synchronize(Some(thread_id)).await
    }
}
