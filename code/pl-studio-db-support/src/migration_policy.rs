//! 存储数据库家族共享的迁移分类标记。
//!
//! `migration_error` / `data_error` 原在 Runtime `studio::startup` 中定义；存储 owner
//! （产品库、calls 账本）打开同一批 SQLite 家族时使用相同标记，启动层再按标记分类
//! 恢复入口。标记类型必须与存储 owner 同源，因此下沉到这里，Runtime 启动层复用。
//! 本模块只承载标记与构造器，不做 IO。

use sea_orm::{DbErr, RuntimeErr, SqlxError};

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

/// Domain context around the official migrator error; the original cause remains in the chain.
#[derive(Debug, thiserror::Error)]
#[error("{storage} SQLite migration step {step} failed; existing data preserved")]
pub struct StorageMigrationFailed {
    storage: &'static str,
    step: String,
}

pub fn migration_error(
    storage: &'static str,
    step: impl Into<String>,
    error: impl Into<anyhow::Error>,
) -> anyhow::Error {
    error.into().context(StorageMigrationFailed {
        storage,
        step: step.into(),
    })
}

/// Marks persistent-data failures so startup recovery can classify them.
pub fn data_error(error: impl Into<anyhow::Error>) -> anyhow::Error {
    PersistentDataError::mark(error.into())
}

/// SQLite constraint errors are only migration failures when the caller explicitly
/// supplies migration context. The same error from an ordinary write remains an
/// environment/database failure and must not acquire recovery authority.
pub fn sqlite_constraint_error(error: &DbErr) -> bool {
    match error {
        DbErr::Conn(RuntimeErr::SqlxError(error))
        | DbErr::Exec(RuntimeErr::SqlxError(error))
        | DbErr::Query(RuntimeErr::SqlxError(error)) => match error.as_ref() {
            SqlxError::Database(error) => error
                .code()
                .as_deref()
                .and_then(|code| code.parse::<i32>().ok())
                .is_some_and(|code| code & 0xff == 19),
            _ => false,
        },
        _ => false,
    }
}

/// SQLite corruption/decoding failures are persistent-data failures. Busy, locked,
/// connection and ordinary execution failures deliberately remain outside this class.
pub fn sqlite_data_error(error: &DbErr) -> bool {
    match error {
        DbErr::Conn(RuntimeErr::SqlxError(error))
        | DbErr::Exec(RuntimeErr::SqlxError(error))
        | DbErr::Query(RuntimeErr::SqlxError(error)) => match error.as_ref() {
            SqlxError::Database(error) => error
                .code()
                .as_deref()
                .and_then(|code| code.parse::<i32>().ok())
                .is_some_and(|code| matches!(code & 0xff, 11 | 26)),
            SqlxError::ColumnDecode { .. } | SqlxError::Decode(_) => true,
            _ => false,
        },
        DbErr::Type(_) | DbErr::Json(_) => true,
        _ => false,
    }
}

/// Shared environment/database classification for SQLite-backed owners.
///
/// `storage_migration` preserves the historical rule that a constraint is a
/// migration failure only when the caller has explicitly attached migration
/// context. Runtime-specific error types (for example `PureError`) remain
/// outside this crate and are classified by their higher-level owner.
pub fn has_environment_error(error: &anyhow::Error, storage_migration: bool) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() != std::io::ErrorKind::InvalidData)
            || cause.downcast_ref::<DbErr>().is_some_and(|error| {
                !sqlite_data_error(error)
                    && !(storage_migration && sqlite_constraint_error(error))
            })
    })
}

/// Classifies a failed open/initialize for storage families: preserved migration markers and
/// genuine environment failures keep their cause; everything else is rejected persistent data.
/// The product-database owner keeps the richer Runtime-side classification for its own paths.
pub fn input_error(error: anyhow::Error) -> anyhow::Error {
    if has_environment_error(&error, false)
        || error.is::<StorageMigrationFailed>()
        || error.is::<PersistentDataError>()
    {
        error
    } else {
        data_error(error)
    }
}
