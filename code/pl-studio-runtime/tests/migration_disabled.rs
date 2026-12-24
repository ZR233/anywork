//! Isolated disabled-migration regression entry point; unit tests reuse the same scenarios.

#[cfg(not(feature = "config-document-migration"))]
#[tokio::test]
async fn configuration_maintenance_required_stops_before_layout_or_interactive_recovery()
-> anyhow::Result<()> {
    pl_studio_runtime::migration_test_support::configuration_maintenance_required_stops_before_layout_or_interactive_recovery().await
}

#[cfg(not(feature = "config-document-migration"))]
#[tokio::test]
async fn startup_without_config_migration_preserves_pending_recovery_without_resuming_it()
-> anyhow::Result<()> {
    pl_studio_runtime::migration_test_support::startup_without_config_migration_preserves_pending_recovery_without_resuming_it().await
}

#[cfg(not(feature = "history-migration"))]
#[tokio::test]
async fn history_disabled_admission_blocks_legacy_and_unfinished_before_writes()
-> anyhow::Result<()> {
    pl_studio_runtime::migration_test_support::history_disabled_admission_blocks_legacy_and_unfinished_before_writes().await
}

#[cfg(not(feature = "current-migration"))]
#[tokio::test]
async fn refuses_current_v3_resource_and_preserves_originals() -> anyhow::Result<()> {
    pl_studio_runtime::migration_test_support::refuses_current_v3_resource_and_preserves_originals()
        .await
}
