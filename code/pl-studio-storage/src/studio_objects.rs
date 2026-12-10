//! Stable versioned object storage for bounded Studio working state.

use any_agent::context::content_hash;
use anyhow::{Context, Result, bail};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel,
    QueryFilter,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Source marker for rejected persisted input, distinct from failed database access.
#[derive(Debug, thiserror::Error)]
#[error("invalid persistent data: {0}")]
pub struct PersistentDataError(String);

impl PersistentDataError {
    pub fn mark(error: anyhow::Error) -> anyhow::Error {
        let message = error.to_string();
        error.context(Self(message))
    }
}

/// Only for Storage-owned objects whose decoders perform no I/O. A failed fetch is
/// not a rejected payload; leave its database error untouched.
pub(crate) async fn load_validated_object<T>(
    db: &impl ConnectionTrait,
    owner_id: &str,
) -> Result<Option<T>>
where
    T: PersistedStudioObject,
{
    load_object_row::<T>(db, owner_id)
        .await?
        .map(|row| decode_object::<T>(row).map_err(PersistentDataError::mark))
        .transpose()
}

pub fn checked_bump_revision(revision: &mut u64, kind: &str) -> Result<()> {
    *revision = revision
        .checked_add(1)
        .with_context(|| format!("{kind} revision exhausted"))?;
    Ok(())
}

/// A bounded domain value that can be reconstructed from `studio_objects`.
pub trait PersistedStudioObject: Sized {
    type PersistenceDto: Serialize + DeserializeOwned;

    const OWNER_KIND: &'static str;
    const OBJECT_KIND: &'static str;
    const SCHEMA_VERSION: i64;

    fn revision(&self) -> u64;
    fn to_persistence_dto(&self) -> Self::PersistenceDto;
    fn from_persistence_dto(dto: Self::PersistenceDto) -> Result<Self>;
    fn validate_owner(&self, _owner_id: &str) -> Result<()> {
        Ok(())
    }

    /// A predefined diagnostic category for corrupt auxiliary rows. Callers must
    /// not format payload-bearing errors into operational deletion logs.
    fn deletion_reason(_error: &anyhow::Error) -> Option<&'static str> {
        None
    }
}

pub mod studio_object {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "studio_objects")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub owner_kind: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub owner_id: String,
        #[sea_orm(primary_key, auto_increment = false)]
        pub object_kind: String,
        pub revision: i64,
        pub schema_version: i64,
        pub payload_json: String,
        pub payload_hash: String,
        pub updated_at: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

pub async fn put_object<T>(
    db: &impl ConnectionTrait,
    owner_id: &str,
    value: &T,
    updated_at: i64,
) -> Result<()>
where
    T: PersistedStudioObject,
{
    let payload_json = serde_json::to_string(&value.to_persistence_dto())?;
    let payload_hash = content_hash(payload_json.as_bytes());
    let revision = i64::try_from(value.revision()).context("object revision exceeds SQLite")?;
    let existing = load_object_row::<T>(db, owner_id).await?;
    if let Some(existing) = existing {
        if existing.revision > revision {
            bail!("{} object {owner_id} revision regressed", T::OBJECT_KIND);
        }
        if existing.revision == revision {
            if existing.payload_hash == payload_hash && existing.payload_json == payload_json {
                return Ok(());
            }
            bail!("{} object {owner_id} revision conflicts", T::OBJECT_KIND);
        }
        let mut active = existing.into_active_model();
        active.revision = Set(revision);
        active.schema_version = Set(T::SCHEMA_VERSION);
        active.payload_json = Set(payload_json);
        active.payload_hash = Set(payload_hash);
        active.updated_at = Set(updated_at);
        active.update(db).await?;
        return Ok(());
    }
    studio_object::ActiveModel {
        owner_kind: Set(T::OWNER_KIND.to_string()),
        owner_id: Set(owner_id.to_string()),
        object_kind: Set(T::OBJECT_KIND.to_string()),
        revision: Set(revision),
        schema_version: Set(T::SCHEMA_VERSION),
        payload_json: Set(payload_json),
        payload_hash: Set(payload_hash),
        updated_at: Set(updated_at),
    }
    .insert(db)
    .await?;
    Ok(())
}

pub fn decode_object<T>(row: studio_object::Model) -> Result<T>
where
    T: PersistedStudioObject,
{
    if row.owner_kind != T::OWNER_KIND || row.object_kind != T::OBJECT_KIND {
        bail!("Studio object kind does not match the requested domain type");
    }
    if row.schema_version != T::SCHEMA_VERSION {
        bail!(
            "{} object {} has unsupported schema version {}",
            T::OBJECT_KIND,
            row.owner_id,
            row.schema_version
        );
    }
    let actual_hash = content_hash(row.payload_json.as_bytes());
    if actual_hash != row.payload_hash {
        bail!("{} object {} hash mismatch", T::OBJECT_KIND, row.owner_id);
    }
    let dto = serde_json::from_str::<T::PersistenceDto>(&row.payload_json)?;
    let value = T::from_persistence_dto(dto)?;
    value.validate_owner(&row.owner_id)?;
    let payload_revision =
        i64::try_from(value.revision()).context("object payload revision exceeds SQLite")?;
    if payload_revision != row.revision {
        bail!(
            "{} object {} revision mismatch: row={}, payload={payload_revision}",
            T::OBJECT_KIND,
            row.owner_id,
            row.revision
        );
    }
    Ok(value)
}

pub async fn load_object_row<T>(
    db: &impl ConnectionTrait,
    owner_id: &str,
) -> Result<Option<studio_object::Model>>
where
    T: PersistedStudioObject,
{
    Ok(studio_object::Entity::find_by_id((
        T::OWNER_KIND.to_string(),
        owner_id.to_string(),
        T::OBJECT_KIND.to_string(),
    ))
    .one(db)
    .await?)
}

/// Only deletion may ignore an undecodable auxiliary row. Database failures still propagate,
/// and a skipped row is never repaired or overwritten using an inferred identity.
pub async fn load_deletion_aux<T>(db: &impl ConnectionTrait, owner_id: &str) -> Result<Option<T>>
where
    T: PersistedStudioObject,
{
    Ok(load_object_row::<T>(db, owner_id)
        .await?
        .and_then(decode_deletion_aux::<T>))
}

pub async fn list_deletion_aux<T>(db: &impl ConnectionTrait) -> Result<Vec<T>>
where
    T: PersistedStudioObject,
{
    Ok(list_object_rows::<T>(db)
        .await?
        .into_iter()
        .filter_map(decode_deletion_aux::<T>)
        .collect())
}

pub async fn list_objects<T: PersistedStudioObject>(db: &impl ConnectionTrait) -> Result<Vec<T>> {
    list_object_rows::<T>(db)
        .await?
        .into_iter()
        .map(decode_object::<T>)
        .collect()
}

async fn list_object_rows<T: PersistedStudioObject>(
    db: &impl ConnectionTrait,
) -> Result<Vec<studio_object::Model>> {
    Ok(studio_object::Entity::find()
        .filter(studio_object::Column::OwnerKind.eq(T::OWNER_KIND))
        .filter(studio_object::Column::ObjectKind.eq(T::OBJECT_KIND))
        .all(db)
        .await?)
}

fn decode_deletion_aux<T: PersistedStudioObject>(row: studio_object::Model) -> Option<T> {
    let started = std::time::Instant::now();
    let owner = row.owner_id.clone();
    let reason = if row.schema_version != T::SCHEMA_VERSION {
        "aux_schema"
    } else if content_hash(row.payload_json.as_bytes()) != row.payload_hash {
        "aux_hash"
    } else {
        "aux_invariant"
    };
    match decode_object::<T>(row) {
        Ok(value) => Some(value),
        Err(error) => {
            let parse = error.downcast_ref::<serde_json::Error>();
            // The allowlist identifies known preparation invariants without formatting a
            // payload-bearing serde/anyhow error. Unknown validation failures stay categorical.
            let reason = if parse.is_some() {
                "aux_json"
            } else {
                T::deletion_reason(&error).unwrap_or(reason)
            };
            tracing::warn!(
                stage = "read_aux",
                member = %owner,
                object_kind = T::OBJECT_KIND,
                reason,
                decision = "preserve_unknown_skip",
                outcome = "skipped",
                elapsed_ms = started.elapsed().as_millis() as u64,
                line = parse.map(serde_json::Error::line),
                column = parse.map(serde_json::Error::column),
                "删除跳过不可解码的辅助记录"
            );
            None
        }
    }
}
