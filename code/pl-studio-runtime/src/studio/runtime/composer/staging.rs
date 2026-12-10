use crate::StudioRuntime;
pub(in crate::studio::runtime) use pl_studio_session::composer_staging::{
    AttachmentStaging, MAX_COMPOSER_ATTACHMENTS, Operation, validate_operation_id,
};

impl StudioRuntime {
    /// Cancels a Composer operation already registered by this runtime.
    pub fn cancel_composer_operation(&self, operation_id: &str) -> bool {
        self.composer_staging.cancel(operation_id)
    }
}
