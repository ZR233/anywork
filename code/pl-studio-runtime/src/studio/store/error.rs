pub use pl_studio_storage::product_database::StudioDatabaseError;

/// Layout-migration marker that keeps the original cause as its source.
#[derive(Debug, thiserror::Error)]
#[error("Studio 会话布局迁移失败，已保留原目录")]
pub struct SessionLayoutMigrationFailed {
    #[source]
    pub source: anyhow::Error,
}
