//! Product interaction routing reads only canonical Thread snapshots.
use pl_studio_protocol::InteractionRequest;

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
