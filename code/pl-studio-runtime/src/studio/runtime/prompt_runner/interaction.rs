//! 交互决议只消费当前 owner 的交互；历史记录不参与命令准入。
//!
//! 决议实现属于窄交互所有者（`session_command`）；Runtime 保留同一入口，桌面与传输层
//! 继续经由它决议，不存在第二份交互状态。
use super::super::{StudioResolveInteractionResponse, StudioRuntime};
use crate::InteractionResolution;
use anyhow::Result;

impl StudioRuntime {
    /// Decide the interaction currently held by its owner. A consumed decision is no longer
    /// actionable; operation IDs correlate commands and do not promise permanent replay.
    pub async fn resolve_interaction(
        &self,
        operation_id: String,
        host_thread_id: String,
        expected_revision: u64,
        interaction_id: String,
        resolution: InteractionResolution,
    ) -> Result<StudioResolveInteractionResponse> {
        self.session_commands
            .domain
            .resolve_native_interaction(
                self.session_commands.as_ref(),
                interaction_id,
                pl_studio_protocol::ResolveInteractionRequest {
                    operation_id,
                    host_thread_id,
                    expected_revision,
                    resolution,
                },
                None,
            )
            .await
    }

    /// Requires `host_thread_id` to be a main session the user may access.
    ///
    /// The child interaction projection and the decision entry share this single check, so a child id
    /// can neither decide nor list interactions of its own subtree.
    pub(in crate::studio::runtime) async fn ensure_root_host(
        &self,
        host_thread_id: &str,
    ) -> Result<crate::studio::ThreadRecord> {
        self.session_commands.ensure_root_host(host_thread_id).await
    }
}
