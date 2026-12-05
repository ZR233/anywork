use anyhow::Result;

use crate::studio::{StudioRecoveryIssue, StudioRuntimeSnapshot};

use super::super::StudioRuntime;

impl StudioRuntime {
    pub(crate) fn publish_settings_state(&self) -> Result<()> {
        let publication = &self.observations.model_catalog_publication;
        let results = publication.publish_committed(
            &self.config_runtime,
            &self.agent_facility.product_events,
            &self.acp_accounts,
            &self.settings_updates,
        )?;
        if results.needs_retry() {
            publication.retry.notify_one();
        }
        results.result()
    }

    /// 返回当前所有恢复问题的快照。
    ///
    /// 恢复问题由独立的 [`StudioRecoveryRegistry`] 持有，不混入 runtime 快照，
    /// 避免与生命周期转换竞争同一把锁。
    pub fn recovery_issues(&self) -> Vec<StudioRecoveryIssue> {
        self.recovery.snapshot()
    }

    pub async fn runtime_snapshot(&self) -> Result<StudioRuntimeSnapshot> {
        let mut snapshot = self.runtime_state.snapshot();
        snapshot.startup_recovery = self.startup_recovery.clone();
        snapshot.active_turns = self.derive_active_turns().await?;
        Ok(snapshot)
    }
}
