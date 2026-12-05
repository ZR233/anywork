use anyhow::Result;

use crate::studio::{StudioRecoveryIssue, StudioRuntimeSnapshot};

use super::super::StudioRuntime;

impl StudioRuntime {
    pub(crate) fn publish_settings_state(&self) -> Result<()> {
        // Keep Settings publication in commit order. The watch already holds the
        // initial baseline and the most recent Settings revision delivered to observers.
        self.config_runtime
            .with_consistent_snapshot(|settings, catalog_state| {
                let events = &self.agent_facility.product_events;
                self.observations.model_catalog_publication.publish(
                    events,
                    catalog_state.revision,
                    || super::super::settings_api::model_catalog_snapshot(settings, catalog_state),
                )?;
                if settings.revision > self.settings_updates.borrow().revision {
                    let accounts = self
                        .acp_accounts
                        .settings_view(settings.revision, &settings.acp)?;
                    let config =
                        super::super::settings_api::settings_config_snapshot(settings, accounts)?;
                    self.settings_updates.send_replace(settings.clone());
                    events.emit_settings_config_state(crate::StudioSettingsConfigStateSnapshot {
                        state: crate::ObservedResource::ready(
                            config.revision,
                            config.updated_at,
                            config,
                        ),
                    });
                }
                Ok::<_, anyhow::Error>(())
            })??;
        Ok(())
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
