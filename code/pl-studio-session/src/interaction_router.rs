//! Product interaction routing reads only canonical Thread snapshots.
use pl_studio_protocol::{ChildInteractionSummary, InteractionRequest, InteractionStatus};

#[derive(Debug, thiserror::Error)]
pub enum StudioInteractionError {
    #[error(transparent)]
    Key(#[from] crate::interaction_key::InteractionKeyError),
    #[error(transparent)]
    Permission(#[from] crate::permission_projection::PermissionProjectionError),
    #[error(transparent)]
    Plan(#[from] crate::plan_confirmation::PlanInteractionError),
    #[error(transparent)]
    User(#[from] crate::user_input::UserInteractionError),
    #[error("interaction identity is missing, ambiguous or incompatible with the response")]
    Identity,
}

/// Projects one interaction from live or cold replay facts without activating execution.
///
/// # Errors
/// Rejects ambiguous identities and unsupported producer payload formats.
pub fn project_thread_interaction(
    thread_id: &str,
    local_id: &str,
    snapshot: &any_agent::thread::ThreadSnapshot,
) -> Result<Option<InteractionRequest>, StudioInteractionError> {
    match (
        snapshot.permissions.get(local_id),
        snapshot.interactions.get(local_id),
    ) {
        (Some(_), Some(_)) => Err(StudioInteractionError::Identity),
        (Some(permission), None) => Ok(Some(
            crate::permission_projection::project_execution_permission(thread_id, permission)?,
        )),
        (None, Some(record)) => match record.request.payload.format() {
            pl_studio_protocol::plan_types::PLAN_CONFIRMATION_FORMAT => Ok(Some(
                crate::plan_confirmation::project_plan_confirmation(thread_id, record)?,
            )),
            _ => Ok(Some(crate::user_input::project_user_input(
                thread_id, record,
            )?)),
        },
        (None, None) => Ok(None),
    }
}

/// Projects the pending user-input and tool-approval interactions visible to a direct parent.
///
/// The same predicate is used by the explicit list query and by the root-scoped product projection,
/// so Plan diagnostics and terminal records cannot drift between the two surfaces.
pub fn project_pending_child_interactions(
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
        record.request.payload.format() == pl_studio_protocol::plan_types::PLAN_CONFIRMATION_FORMAT
    })
}
