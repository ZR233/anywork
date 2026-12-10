//! Current outbound receipt store. Historical inbound ledgers are read only.
use sea_orm::DatabaseConnection;

/// 宿主侧初始化：先完整性预检，再把 schema 迁移交给账本 owner；错误文本与原实现一致。
pub(super) async fn initialize(db: &DatabaseConnection) -> anyhow::Result<()> {
    crate::studio::storage::sqlite_util::preflight_sqlite(
        db,
        "connector send receipt integrity check failed",
    )
    .await?;
    pl_studio_connectors::send_ledger::schema::migrate(db)
        .await
        .map_err(|error| {
            crate::studio::startup::migration_error(
                "connector send receipt",
                "initialization",
                error,
            )
        })?;
    Ok(())
}
