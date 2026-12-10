//! Startup error adaptation for persisted product objects.
#[cfg(test)]
use anyhow::Result;
pub(in crate::studio) use pl_studio_storage::studio_objects::{
    PersistedStudioObject, checked_bump_revision,
};
#[cfg(test)]
pub(in crate::studio) use pl_studio_storage::studio_objects::{
    decode_object, list_deletion_aux, list_objects, load_deletion_aux, load_object_row, put_object,
    studio_object,
};
#[cfg(test)]
use sea_orm::ConnectionTrait;

#[cfg(test)]
pub(in crate::studio) async fn load_object<T>(
    db: &impl ConnectionTrait,
    owner_id: &str,
) -> Result<Option<T>>
where
    T: PersistedStudioObject,
{
    let Some(row) = load_object_row::<T>(db, owner_id).await? else {
        return Ok(None);
    };
    decode_object::<T>(row)
        .map(Some)
        .map_err(crate::studio::startup::input_error)
}
