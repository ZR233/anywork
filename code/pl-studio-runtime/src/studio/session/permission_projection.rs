//! Typed Studio approval projection over authoritative core permission facts.
use super::SessionRuntime;
use crate::{
    InteractionRequest, ResolveToolApproval, ToolApprovalResolution, ToolApprovalResolutionPayload,
};
use any_agent::thread::permissions::{PermissionDecision, PermissionResolution};

use pl_studio_session::permission_projection::approval_response_payload;
pub use pl_studio_session::permission_projection::{
    PermissionProjectionError, project_execution_permission,
};

impl SessionRuntime {
    /// Resolves a typed UI decision on the resident canonical owner and returns its resulting DTO.
    ///
    /// # Errors
    /// Rejects missing owners, unknown payload formats, stale revisions and expired execution leases.
    pub async fn resolve_tool_approval(
        &self,
        thread_id: &str,
        mut resolution: ResolveToolApproval,
    ) -> Result<InteractionRequest, PermissionProjectionError> {
        let (owner, local_id) = super::decode_interaction_key(&resolution.interaction_id)?;
        if owner != thread_id {
            return Err(PermissionProjectionError::Identity);
        }
        resolution.interaction_id = local_id.to_owned();
        let thread = {
            self.0
                .state()
                .session
                .members
                .entries
                .get(thread_id)
                .and_then(|entry| {
                    let native = entry.native().ok()?;
                    Some(native.thread.clone())
                })
        }
        .ok_or_else(|| PermissionProjectionError::MissingThread(thread_id.into()))?;
        let snapshot = thread.snapshot();
        let current = snapshot
            .permissions
            .get(&resolution.interaction_id)
            .ok_or_else(|| {
                PermissionProjectionError::MissingPermission(resolution.interaction_id.clone())
            })?;
        project_execution_permission(thread_id, current)?;
        let decision = match resolution.decision {
            ToolApprovalResolution::Approved => PermissionDecision::Allow,
            ToolApprovalResolution::Denied => PermissionDecision::Deny,
        };
        // The operation identity is frozen into the decision payload: a repeat is answered from the
        // same record, and another operation cannot silently replace it.
        let payload = approval_response_payload(
            ToolApprovalResolutionPayload {
                decision: resolution.decision,
                reason: resolution.reason,
            },
            resolution.operation_id,
        )?;
        let record = thread
            .resolve_execution_permission(PermissionResolution {
                id: resolution.interaction_id,
                expected_revision: resolution.expected_revision,
                decision,
                payload: Some(payload),
            })
            .await?;
        project_execution_permission(thread_id, &record)
    }
}
