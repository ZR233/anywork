//! Current outbound receipt store. Historical inbound ledgers are read only.
use sea_orm::{ConnectionTrait, DatabaseConnection};
use sea_orm_migration::{
    DbErr, MigrationName, MigrationTrait, MigratorTrait, SchemaManager, async_trait::async_trait,
};

pub(super) async fn initialize(db: &DatabaseConnection) -> anyhow::Result<()> {
    crate::studio::storage::sqlite_util::preflight_sqlite(
        db,
        "connector send receipt integrity check failed",
    )
    .await?;
    Migrator::up(db, None).await.map_err(|error| {
        crate::studio::startup::migration_error("connector send receipt", "initialization", error)
    })?;
    Ok(())
}

struct Migrator;

#[async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(CreateSendReceipts)]
    }
}

struct CreateSendReceipts;

impl MigrationName for CreateSendReceipts {
    fn name(&self) -> &str {
        "m20261130_000001_connector_send_receipts"
    }
}

#[async_trait]
impl MigrationTrait for CreateSendReceipts {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }

    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "CREATE TABLE send_operations (
                operation_id TEXT PRIMARY KEY,
                bot_id TEXT NOT NULL,
                chat_id TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                status TEXT NOT NULL,
                platform_message_ids TEXT NOT NULL,
                segment_facts TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            )",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, _: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "outbound receipts cannot be rolled back".into(),
        ))
    }
}
