//! 存储数据库家族共享的迁移分类标记。
//!
//! `migration_error` / `data_error` 原在 Runtime `studio::startup` 中定义；存储 owner
//! （产品库、calls 账本）打开同一批 SQLite 家族时使用相同标记，启动层再按标记分类
//! 恢复入口。标记类型必须与存储 owner 同源，因此下沉到这里，Runtime 启动层复用。
//! 本模块只承载标记与构造器，不做 IO。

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

/// Classifies a failed open/initialize for storage families: preserved migration markers and
/// genuine environment failures keep their cause; everything else is rejected persistent data.
/// The product-database owner keeps the richer Runtime-side classification for its own paths.
pub fn input_error(error: anyhow::Error) -> anyhow::Error {
    let has_environment = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() != std::io::ErrorKind::InvalidData)
    });
    if has_environment || error.is::<StorageMigrationFailed>() || error.is::<PersistentDataError>()
    {
        error
    } else {
        data_error(error)
    }
}
