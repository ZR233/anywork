//! Admission to a member remains serialized by the generation owner.
use super::SessionRuntime;
use crate::{InteractionRequest, ResolveUserInput};
pub use pl_studio_session::user_input::{UserInteractionError, project_user_input};

impl SessionRuntime {
    pub async fn resolve_user_input(
        &self,
        mut resolution: ResolveUserInput,
    ) -> Result<InteractionRequest, UserInteractionError> {
        let (thread_id, local_id) = super::decode_interaction_key(&resolution.interaction_id)?;
        let thread_id = thread_id.to_owned();
        resolution.interaction_id = local_id.to_owned();
        let _operation = self.agent_operation(&thread_id).await;
        let thread = self
            .0
            .state()
            .members
            .entries
            .get(&thread_id)
            .and_then(|entry| entry.native().ok().map(|native| native.thread.clone()))
            .ok_or(UserInteractionError::Identity)?;
        pl_studio_session::user_input::resolve_user_input(&thread, &thread_id, resolution).await
    }
}
