//! Startup error adaptation for persisted product objects.
pub(in crate::studio) use pl_studio_storage::studio_objects::PersistedStudioObject;
#[cfg(test)]
pub(in crate::studio) use pl_studio_storage::studio_objects::{put_object, studio_object};

#[cfg(test)]
pub(crate) use pl_studio_storage::studio_objects::checked_bump_revision;
