use anyhow::Result;

use crate::api::studio::bridge_runtime::{BridgeRuntime, active_bridge};
use crate::api::studio::convert::runtime::{
    bridge_persistence_state, bridge_project_directory, bridge_recovery_state,
    bridge_settings_config_state, bridge_thread_directory_page, runtime_snapshot,
};
use crate::api::studio::types::*;

/// Converts the transport-neutral Studio state into the FRB wire representation.
pub(super) async fn read_studio_state_inner(
    bridge: &'static BridgeRuntime,
) -> Result<BridgeStudioStateSnapshot> {
    let state = bridge.studio.read_bootstrap_state().await?;

    Ok(BridgeStudioStateSnapshot {
        owner_epoch: state.owner_epoch,
        runtime: runtime_snapshot(state.runtime),
        project_directory: bridge_project_directory(state.project_directory.state),
        thread_directory: bridge_thread_directory_page(state.thread_directory.state),
        settings_config: bridge_settings_config_state(state.settings_config.state),
        recovery: bridge_recovery_state(state.recovery.state),
        persistence: bridge_persistence_state(state.persistence),
    })
}

/// Reads the Studio startup state without lifecycle side effects.
pub async fn read_studio_state() -> Result<BridgeStudioStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(read_studio_state_inner(bridge).await?)
}
