//! Product interaction routing reads only canonical Thread snapshots.
use super::{SessionRuntime, decode_interaction_key};
use crate::{
    ChildInteractionSummary, InteractionRequest, InteractionResolution, InteractionStatus,
};

pub use pl_studio_session::interaction_router::{
    StudioInteractionError, project_thread_interaction,
};

/// Projects the pending user-input and tool-approval interactions visible to a direct parent.
///
/// The same predicate is used by the explicit list query and by the root-scoped product projection,
/// so Plan diagnostics and terminal records cannot drift between the two surfaces.
pub(crate) fn project_pending_child_interactions(
    thread_id: &str,
    snapshot: &any_agent::thread::ThreadSnapshot,
) -> Result<Vec<ChildInteractionSummary>, StudioInteractionError> {
    let mut summaries = Vec::new();
    for local_id in snapshot
        .interactions
        .keys()
        .chain(snapshot.permissions.keys())
    {
        let Some(interaction) = project_thread_interaction(thread_id, local_id, snapshot)? else {
            continue;
        };
        if interaction.status() != InteractionStatus::Pending
            || is_child_plan_diagnostic(snapshot, local_id)
        {
            continue;
        }
        summaries.push(ChildInteractionSummary::new(interaction));
    }
    Ok(summaries)
}

fn is_child_plan_diagnostic(snapshot: &any_agent::thread::ThreadSnapshot, local_id: &str) -> bool {
    snapshot.interactions.get(local_id).is_some_and(|record| {
        record.request.payload.format() == crate::plan_tool::PLAN_CONFIRMATION_FORMAT
    })
}

impl SessionRuntime {
    /// Reads a current product interaction without constructing a second mutable interaction owner.
    ///
    /// # Errors
    /// Rejects malformed IDs, ambiguous records and unknown product payload encodings.
    pub fn read_product_interaction(
        &self,
        wire_id: &str,
    ) -> Result<Option<InteractionRequest>, StudioInteractionError> {
        let (thread_id, local_id) = decode_interaction_key(wire_id)?;
        let Some(thread) = self
            .0
            .state()
            .members
            .entries
            .get(thread_id)
            .and_then(|entry| {
                let native = entry.native().ok()?;
                Some(native.thread.clone())
            })
        else {
            return Ok(None);
        };
        let snapshot = thread.snapshot();
        project_thread_interaction(thread_id, local_id, &snapshot)
    }

    /// Resolves the product's existing typed response envelope on the Thread encoded in its ID.
    ///
    /// # Errors
    /// Rejects wrong response kinds, stale records and failed canonical state transitions.
    /// Commits one decision for `wire_id` under the caller's operation identity.
    ///
    /// The operation identity is command provenance; it does not admit or replay old decisions.
    pub async fn resolve_product_interaction(
        &self,
        wire_id: &str,
        expected_revision: u64,
        operation_id: &str,
        response: InteractionResolution,
    ) -> Result<InteractionRequest, StudioInteractionError> {
        let current = self
            .read_product_interaction(wire_id)?
            .ok_or(StudioInteractionError::Identity)?;
        if current.status() != InteractionStatus::Pending || current.revision != expected_revision {
            return Err(StudioInteractionError::Identity);
        }
        let operation_id = operation_id.to_owned();
        let resolved_at = crate::studio::unix_seconds();
        match response {
            InteractionResolution::ToolApproval(response)
                if current.kind() == crate::InteractionKind::ToolApproval =>
            {
                Ok(self
                    .resolve_tool_approval(
                        &current.scope.thread_id,
                        crate::ResolveToolApproval {
                            interaction_id: wire_id.into(),
                            expected_revision,
                            operation_id,
                            resolved_at,
                            decision: response.decision,
                            reason: response.reason,
                        },
                    )
                    .await?)
            }
            InteractionResolution::UserInput(response)
                if current.kind() == crate::InteractionKind::UserInput =>
            {
                let command = crate::ResolveUserInput {
                    interaction_id: wire_id.into(),
                    expected_revision,
                    operation_id,
                    resolved_at,
                    answers: response.answers,
                };
                match current.scope.purpose {
                    crate::InteractionPurpose::General => {
                        Ok(self.resolve_user_input(command).await?)
                    }
                    crate::InteractionPurpose::AgentSessionPlanConfirmation(_) => Ok(self
                        .resolve_plan_confirmation(&current.scope.thread_id, command)
                        .await?),
                }
            }
            InteractionResolution::ToolApproval(_) | InteractionResolution::UserInput(_) => {
                Err(StudioInteractionError::Identity)
            }
        }
    }
}
