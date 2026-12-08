//! Global startup failure and recovery boundary; individual session activation stays separate.

mod backup;
mod error;

pub(super) use backup::StartupBackup;
pub(crate) use backup::validate_credential_recovery;
pub use error::{StudioStartupError, StudioStartupErrorKind};
pub(crate) use error::{cleanup_error, data_error, input_error, migration_error};

pub use pl_studio_protocol::StudioStartupRecovery;
pub(crate) mod storage_layout;
