//! 当前外发回执的 schema；历史 inbound 账本只读，不在这里建表。
use sea_orm::{ConnectionTrait, DatabaseConnection};
use sea_orm_migration::{
    DbErr, MigrationName, MigrationTrait, MigratorTrait, SchemaManager, async_trait::async_trait,
};

/// 把回执库推进到当前 schema。完整性预检与错误装饰属于打开连接的宿主，顺序与原实现一致：
/// 先预检再迁移，迁移失败由宿主关闭连接后回报。
pub async fn migrate(db: &DatabaseConnection) -> Result<(), DbErr> {
    Migrator::up(db, None).await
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
