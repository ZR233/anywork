use crate::StudioRuntime;
pub(in crate::studio::runtime) use pl_studio_session::composer_staging::{
    AttachmentStaging, MAX_COMPOSER_ATTACHMENTS, Operation,
};

impl StudioRuntime {
    /// Cancels a Composer operation already registered by this runtime.
    pub fn cancel_composer_operation(&self, operation_id: &str) -> bool {
        self.session_commands.composer_staging.cancel(operation_id)
    }
}
