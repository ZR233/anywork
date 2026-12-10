//! Product schema ownership and official migration history.
use anyhow::{Result, ensure};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement};
use sea_orm_migration::{MigrationName, MigrationTrait, MigratorTrait, SchemaManager};

pub(in crate::studio) const STUDIO_DATABASE_SCHEMA_VERSION: i64 = 28;

async fn admit(db: &DatabaseConnection) -> Result<()> {
    let version = version(db).await?;
    if version == 0 {
        ensure!(db.query_one_raw(Statement::from_string(DatabaseBackend::Sqlite, "SELECT 1 FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name<>'seaql_migrations' LIMIT 1")).await?.is_none(), "unversioned nonempty Studio database; existing data preserved");
        ensure!(
            Migrator::get_applied_migrations_read_only(db)
                .await?
                .is_empty(),
            "Studio schema is missing; existing data preserved"
        );
    } else {
        ensure!(
            (22..=STUDIO_DATABASE_SCHEMA_VERSION).contains(&version),
            crate::studio::startup::migration_error(
                "Studio product",
                "preflight",
                super::StudioDatabaseError::UnsupportedSchema {
                    found: version,
                    supported: STUDIO_DATABASE_SCHEMA_VERSION
                }
            )
        );
        let manager = SchemaManager::new(db);
        for table in [
            "studio_objects",
            "agent_evaluations",
            "agent_evaluation_watermarks",
            "agent_evaluation_retention",
            "threads",
            "projects",
            "app_settings",
        ] {
            // Validate the tables owned by the source generation before making any changes.
            if (table == "agent_evaluations" && version < 24)
                || (matches!(
                    table,
                    "agent_evaluation_watermarks" | "agent_evaluation_retention"
                ) && version < 28)
                || (matches!(table, "threads" | "projects" | "app_settings") && version >= 27)
            {
                continue;
            }
            ensure!(
                manager.has_table(table).await?,
                "required Studio product table {table} is missing; existing data preserved"
            );
        }
    }
    let pending = Migrator::get_pending_migrations_read_only(db)
        .await
        .map_err(|error| {
            crate::studio::startup::migration_error("Studio product", "preflight", error)
        })?;
    ensure!(
        !pending.is_empty() || version == STUDIO_DATABASE_SCHEMA_VERSION,
        "Studio format conflicts with completed migrations; existing data preserved"
    );
    Ok(())
}

pub(super) async fn preflight(db: &DatabaseConnection) -> Result<()> {
    admit(db).await?;
    crate::studio::storage::sqlite_util::preflight_sqlite(
        db,
        "Studio database integrity check failed",
    )
    .await
}

pub(super) async fn load_legacy_retirements(
    db: &DatabaseConnection,
) -> Result<std::collections::BTreeSet<String>> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Sqlite,
        "SELECT owner_id FROM studio_objects \
         WHERE owner_kind='thread' AND object_kind='agentRetirement'",
    ))
    .await?
    .into_iter()
    .map(|row| row.try_get("", "owner_id").map_err(Into::into))
    .collect()
}

pub(super) async fn migrate(db: &DatabaseConnection) -> Result<()> {
    admit(db).await.map_err(|error| {
        crate::studio::startup::migration_error("Studio product", "preflight", error)
    })?;
    if let Err(error) = Migrator::up(db, None).await {
        let pending = Migrator::get_pending_migrations_read_only(db)
            .await
            .unwrap_or_default();
        let step = pending
            .first()
            .map_or("migration bookkeeping", |migration| migration.name());
        return Err(crate::studio::startup::migration_error(
            "Studio product",
            step,
            error,
        ));
    }
    Ok(())
}

async fn version(db: &impl ConnectionTrait) -> Result<i64, DbErr> {
    db.query_one_raw(Statement::from_string(
        DatabaseBackend::Sqlite,
        "PRAGMA user_version",
    ))
    .await?
    .ok_or_else(|| DbErr::Migration("missing Studio format".into()))?
    .try_get_by_index(0)
}

struct Migrator;
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(ProductSchema),
            Box::new(DirectoryFields),
            Box::new(Delegation),
            Box::new(ExplicitClose),
            Box::new(AgentCloseBinding),
            Box::new(RemoveDirectoryMirrors),
            Box::new(AgentEvaluationGroups),
        ]
    }
}

struct RemoveDirectoryMirrors;
impl MigrationName for RemoveDirectoryMirrors {
    fn name(&self) -> &str {
        "m20261028_000006_remove_directory_mirrors"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for RemoveDirectoryMirrors {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if version(manager.get_connection()).await? >= 27 {
            // The current schema was validated before opening the writer. SeaORM may be
            // enrolling a current file whose migration records are absent, not upgrading v2.
            return Ok(());
        }
        super::agent_close::upgrade_bindings(manager.get_connection())
            .await
            .map_err(|error| DbErr::Migration(format!("{error:#}")))?;
        manager.get_connection().execute_unprepared(
            "DROP TABLE threads; DROP TABLE projects; DROP TABLE app_settings; PRAGMA user_version=27"
        ).await?;
        Ok(())
    }
}

struct ProductSchema;
impl MigrationName for ProductSchema {
    fn name(&self) -> &str {
        "m20261026_000001_product_schema"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for ProductSchema {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if version(db).await? == 0 {
            db.execute_unprepared(include_str!("product_schema.sql"))
                .await?;
            db.execute_unprepared(include_str!("agent_evaluations.sql"))
                .await?;
            db.execute_unprepared("PRAGMA user_version=25").await?;
        }
        Ok(())
    }
}

struct DirectoryFields;
impl MigrationName for DirectoryFields {
    fn name(&self) -> &str {
        "m20261026_000002_product_directory_fields"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for DirectoryFields {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if version(db).await? == 22 {
            db.execute_unprepared("ALTER TABLE threads ADD COLUMN last_user_message_at INTEGER; PRAGMA user_version=23").await?;
        }
        Ok(())
    }
}

struct Delegation;
impl MigrationName for Delegation {
    fn name(&self) -> &str {
        "m20261026_000003_product_delegation"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for Delegation {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if version(db).await? < 24 {
            db.execute_unprepared("ALTER TABLE threads ADD COLUMN delegation_mode TEXT NOT NULL DEFAULT 'profile'; ALTER TABLE threads ADD COLUMN delegation_preference TEXT NOT NULL DEFAULT 'balanced'; ALTER TABLE threads ADD COLUMN frozen_model_json TEXT;").await?;
            db.execute_unprepared(include_str!("agent_evaluations.sql"))
                .await?;
            db.execute_unprepared("PRAGMA user_version=24").await?;
        }
        Ok(())
    }
}

struct ExplicitClose;
impl MigrationName for ExplicitClose {
    fn name(&self) -> &str {
        "m20261026_000004_product_explicit_close"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for ExplicitClose {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if version(db).await? < 25 {
            db.execute_unprepared("ALTER TABLE threads ADD COLUMN explicitly_closed INTEGER NOT NULL DEFAULT 0 CHECK(explicitly_closed IN (0,1)); PRAGMA user_version=25").await?;
        }
        Ok(())
    }
}

/// AgentClose schema 1 was already persisted by the #147 product. Upgrade its embedded lease
/// independently from top-level lease and workspace-receipt migrations; never rewrite a published step.
struct AgentCloseBinding;
impl MigrationName for AgentCloseBinding {
    fn name(&self) -> &str {
        "m20261027_000005_agent_close_binding"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for AgentCloseBinding {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if version(db).await? >= 26 {
            // Re-enrolling a current file must never downgrade its format marker.
            return Ok(());
        }
        super::agent_close::upgrade_bindings(db)
            .await
            .map_err(|error| DbErr::Migration(format!("{error:#}")))?;
        db.execute_unprepared("PRAGMA user_version=26").await?;
        Ok(())
    }
}

struct AgentEvaluationGroups;
impl MigrationName for AgentEvaluationGroups {
    fn name(&self) -> &str {
        "m20261028_000007_agent_evaluation_groups"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl MigrationTrait for AgentEvaluationGroups {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if version(db).await? < 28 {
            db.execute_unprepared(include_str!("agent_evaluation_groups.sql"))
                .await?;
            db.execute_unprepared("PRAGMA user_version=28").await?;
        }
        Ok(())
    }
}
