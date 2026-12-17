//! Product schema ownership and official migration history.
use anyhow::{Result, ensure};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement};
use sea_orm_migration::{MigrationName, MigrationTrait, MigratorTrait, SchemaManager};
use std::{future::Future, marker::PhantomData};

pub const STUDIO_DATABASE_SCHEMA_VERSION: i64 = 30;

/// The explicit historical AgentClose codec can migrate embedded worktree ownership
/// in the schema transaction; it is never invoked during ordinary product reads.
pub trait LegacyAgentCloseUpgrade: Send + Sync + 'static {
    fn upgrade(db: &impl ConnectionTrait) -> impl Future<Output = Result<()>> + Send;
}

/// The canonical schema and fingerprint are shared by the same product format.
pub struct StudioProductSchema<U>(PhantomData<U>);

impl<U: LegacyAgentCloseUpgrade> crate::product_database::ProductSchema for StudioProductSchema<U> {
    const VERSION: i64 = STUDIO_DATABASE_SCHEMA_VERSION;
    const OLDEST_IN_PLACE: i64 = 22;

    fn fingerprint_cache() -> &'static tokio::sync::OnceCell<String> {
        static FINGERPRINT: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
        &FINGERPRINT
    }

    async fn preflight(db: &DatabaseConnection) -> Result<()> {
        preflight::<U>(db).await
    }

    async fn migrate(db: &DatabaseConnection) -> Result<()> {
        migrate::<U>(db).await
    }

    fn cleanup_error(error: DbErr) -> anyhow::Error {
        crate::product_database::cleanup_error(error)
    }
}

async fn admit<U: LegacyAgentCloseUpgrade>(db: &DatabaseConnection) -> Result<()> {
    let version = version(db).await?;
    if version == 0 {
        ensure!(db.query_one_raw(Statement::from_string(DatabaseBackend::Sqlite, "SELECT 1 FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name<>'seaql_migrations' LIMIT 1")).await?.is_none(), "unversioned nonempty Studio database; existing data preserved");
        ensure!(
            Migrator::<U>::get_applied_migrations_read_only(db)
                .await?
                .is_empty(),
            "Studio schema is missing; existing data preserved"
        );
    } else {
        ensure!(
            (22..=30).contains(&version),
            crate::migration_policy::migration_error(
                "Studio product",
                "preflight",
                crate::product_database::StudioDatabaseError::UnsupportedSchema {
                    found: version,
                    supported: STUDIO_DATABASE_SCHEMA_VERSION
                }
            )
        );
        let manager = SchemaManager::new(db);
        for table in [
            "studio_objects",
            "agent_evaluations",
            "threads",
            "projects",
            "app_settings",
            "agent_evaluation_watermarks",
            "agent_evaluation_retention",
        ] {
            // The marker proves which tables this generation owns. Current format 28 has
            // retired directory mirrors; v2 must still contain them before any migration writes.
            if (table == "agent_evaluations" && version < 24)
                || (matches!(table, "threads" | "projects" | "app_settings") && version >= 27)
                || (matches!(
                    table,
                    "agent_evaluation_watermarks" | "agent_evaluation_retention"
                ) && version < 28)
            {
                continue;
            }
            ensure!(
                manager.has_table(table).await?,
                "required Studio product table {table} is missing; existing data preserved"
            );
        }
    }
    let pending = Migrator::<U>::get_pending_migrations_read_only(db)
        .await
        .map_err(|error| {
            crate::migration_policy::migration_error("Studio product", "preflight", error)
        })?;
    ensure!(
        !pending.is_empty() || version == STUDIO_DATABASE_SCHEMA_VERSION,
        "Studio format conflicts with completed migrations; existing data preserved"
    );
    Ok(())
}

async fn preflight<U: LegacyAgentCloseUpgrade>(db: &DatabaseConnection) -> Result<()> {
    admit::<U>(db).await?;
    crate::sqlite_file::preflight_sqlite(db, "Studio database integrity check failed").await
}

pub async fn migrate<U: LegacyAgentCloseUpgrade>(db: &DatabaseConnection) -> Result<()> {
    admit::<U>(db).await.map_err(|error| {
        crate::migration_policy::migration_error("Studio product", "preflight", error)
    })?;
    if let Err(error) = Migrator::<U>::up(db, None).await {
        let pending = Migrator::<U>::get_pending_migrations_read_only(db)
            .await
            .unwrap_or_default();
        let step = pending
            .first()
            .map_or("migration bookkeeping", |migration| migration.name());
        return Err(crate::migration_policy::migration_error(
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

struct Migrator<U>(PhantomData<U>);
impl<U: LegacyAgentCloseUpgrade> MigratorTrait for Migrator<U> {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(ProductSchema),
            Box::new(DirectoryFields),
            Box::new(Delegation),
            Box::new(ExplicitClose),
            Box::new(AgentCloseBinding::<U>(PhantomData)),
            Box::new(RemoveDirectoryMirrors::<U>(PhantomData)),
            Box::new(AgentEvaluationGroups),
            Box::new(EmbeddedGit::<U>(PhantomData)),
            Box::new(WorktreeHomePool::<U>(PhantomData)),
        ]
    }
}

/// One-time upgrade of persisted worktree leases to schema 7 and of the user-level worktree
/// pool location. The historical codec receives the same single transaction, so lease rows in
/// the retired `<repo>/.anywork/worktrees/` pool are marked for their controlled move and no
/// physical directory is touched here.
struct WorktreeHomePool<U>(PhantomData<U>);
impl<U> MigrationName for WorktreeHomePool<U> {
    fn name(&self) -> &str {
        "m20261217_000009_worktree_home_pool"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl<U: LegacyAgentCloseUpgrade> MigrationTrait for WorktreeHomePool<U> {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if version(db).await? >= 30 {
            // Re-enrolling a current file must never replay the lease or pool migration.
            return Ok(());
        }
        U::upgrade(db)
            .await
            .map_err(|error| DbErr::Migration(format!("{error:#}")))?;
        db.execute_unprepared("PRAGMA user_version=30").await?;
        Ok(())
    }
}

struct EmbeddedGit<U>(PhantomData<U>);
impl<U> MigrationName for EmbeddedGit<U> {
    fn name(&self) -> &str {
        "m20261212_000008_embedded_git"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl<U: LegacyAgentCloseUpgrade> MigrationTrait for EmbeddedGit<U> {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        U::upgrade(db)
            .await
            .map_err(|e| DbErr::Migration(format!("{e:#}")))?;
        db.execute_unprepared("PRAGMA user_version=29").await?;
        Ok(())
    }
}

struct RemoveDirectoryMirrors<U>(PhantomData<U>);
impl<U> MigrationName for RemoveDirectoryMirrors<U> {
    fn name(&self) -> &str {
        "m20261028_000006_remove_directory_mirrors"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl<U: LegacyAgentCloseUpgrade> MigrationTrait for RemoveDirectoryMirrors<U> {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if version(manager.get_connection()).await? >= 27 {
            // This historical step completes at schema 27. Keep its boundary fixed as
            // later migrations advance the product schema: an unledgered 27 must not
            // re-drop mirrors that were already retired.
            return Ok(());
        }
        U::upgrade(manager.get_connection())
            .await
            .map_err(|error| DbErr::Migration(format!("{error:#}")))?;
        manager.get_connection().execute_unprepared(
            "DROP TABLE threads; DROP TABLE projects; DROP TABLE app_settings; PRAGMA user_version=27"
        ).await?;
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
struct AgentCloseBinding<U>(PhantomData<U>);
impl<U> MigrationName for AgentCloseBinding<U> {
    fn name(&self) -> &str {
        "m20261027_000005_agent_close_binding"
    }
}
#[sea_orm_migration::async_trait::async_trait]
impl<U: LegacyAgentCloseUpgrade> MigrationTrait for AgentCloseBinding<U> {
    fn use_transaction(&self) -> Option<bool> {
        Some(true)
    }
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        if version(db).await? >= 26 {
            // Re-enrolling a current file must never downgrade its format marker.
            return Ok(());
        }
        U::upgrade(db)
            .await
            .map_err(|error| DbErr::Migration(format!("{error:#}")))?;
        db.execute_unprepared("PRAGMA user_version=26").await?;
        Ok(())
    }
}

#[cfg(test)]
mod schema_upgrade_tests {
    use super::*;
    use crate::product_database::{
        connect_memory, database_schema_version, schema_fingerprint, validate_database,
    };
    use anyhow::Context;

    struct NoHistoricalCloseRows;
    impl LegacyAgentCloseUpgrade for NoHistoricalCloseRows {
        async fn upgrade(db: &impl ConnectionTrait) -> Result<()> {
            ensure!(
                db.query_one_raw(Statement::from_string(
                    DatabaseBackend::Sqlite,
                    "SELECT 1 FROM studio_objects WHERE object_kind='agentClose'",
                ))
                .await?
                .is_none(),
                "this product schema fixture owns no legacy AgentClose rows"
            );
            Ok(())
        }
    }

    #[tokio::test]
    async fn v2_product_versions_drop_only_retired_mirrors_and_keep_independent_facts() -> Result<()>
    {
        for version in 22..=26 {
            let db = connect_memory().await?;
            db.execute_unprepared(include_str!("product_schema.sql"))
                .await?;
            db.execute_unprepared(include_str!("agent_evaluations.sql"))
                .await?;
            if version < 25 {
                db.execute_unprepared("ALTER TABLE threads DROP COLUMN explicitly_closed")
                    .await?;
            }
            if version < 24 {
                db.execute_unprepared("ALTER TABLE threads DROP COLUMN delegation_mode; ALTER TABLE threads DROP COLUMN delegation_preference; ALTER TABLE threads DROP COLUMN frozen_model_json").await?;
            }
            if version < 23 {
                db.execute_unprepared("ALTER TABLE threads DROP COLUMN last_user_message_at")
                    .await?;
            }
            db.execute_unprepared(&format!("PRAGMA user_version={version}"))
                .await?;
            db.execute_unprepared("INSERT INTO studio_objects VALUES ('thread','kept-owner','unknownIndependentFact',7,99,'opaque bytes','original hash',123); INSERT INTO agent_evaluations (agent_id,parent_agent_id,account_id,model_id,profile_id,mode,preference,turn_id,revision,task_category,outcome,comment,created_at,updated_at) VALUES ('kept-agent','parent','account','model','profile','profile','balanced','turn',4,'unknown','notRated','kept comment',1,2)").await?;
            if version < 24 {
                // Evaluations were introduced in schema 24, not present in frozen 22/23.
                db.execute_unprepared("DROP TABLE agent_evaluations")
                    .await?;
            }
            for missing in [
                "threads",
                "projects",
                "app_settings",
                "studio_objects",
                "agent_evaluations",
            ] {
                if missing == "agent_evaluations" && version < 24 {
                    continue;
                }
                db.execute_unprepared("SAVEPOINT missing_product_table")
                    .await?;
                db.execute_unprepared(&format!("DROP TABLE {missing}"))
                    .await?;
                let before = schema_fingerprint(&db).await?;
                let error = migrate::<NoHistoricalCloseRows>(&db)
                    .await
                    .expect_err("incomplete v2 must fail before writes");
                assert!(
                    format!("{error:#}").contains(&format!(
                        "required Studio product table {missing} is missing"
                    )),
                    "{error:#}"
                );
                assert_eq!(database_schema_version(&db).await?, version);
                assert_eq!(schema_fingerprint(&db).await?, before);
                assert!(
                    db.query_one_raw(Statement::from_string(
                        DatabaseBackend::Sqlite,
                        "SELECT 1 FROM sqlite_schema WHERE name='seaql_migrations'",
                    ))
                    .await?
                    .is_none(),
                    "a rejected source must not be enrolled"
                );
                db.execute_unprepared(
                    "ROLLBACK TO missing_product_table; RELEASE missing_product_table",
                )
                .await?;
            }
            migrate::<NoHistoricalCloseRows>(&db).await?;
            validate_database::<StudioProductSchema<NoHistoricalCloseRows>>(&db).await?;
            let row = db.query_one_raw(Statement::from_string(DatabaseBackend::Sqlite,"SELECT revision,schema_version,payload_json,payload_hash,updated_at FROM studio_objects WHERE owner_id='kept-owner'")).await?.context("retained product fact")?;
            assert_eq!(row.try_get_by_index::<i64>(0)?, 7);
            assert_eq!(row.try_get_by_index::<i64>(1)?, 99);
            assert_eq!(row.try_get_by_index::<String>(2)?, "opaque bytes");
            assert_eq!(row.try_get_by_index::<String>(3)?, "original hash");
            assert_eq!(row.try_get_by_index::<i64>(4)?, 123);
            let row = db
                .query_one_raw(Statement::from_string(
                    DatabaseBackend::Sqlite,
                    "SELECT comment,revision FROM agent_evaluations WHERE agent_id='kept-agent'",
                ))
                .await?;
            if version >= 24 {
                let row = row.context("retained evaluation")?;
                assert_eq!(row.try_get_by_index::<String>(0)?, "kept comment");
                assert_eq!(row.try_get_by_index::<i64>(1)?, 4);
            } else {
                assert!(row.is_none());
            }
            for name in ["projects", "threads", "app_settings"] {
                assert!(
                    db.query_one_raw(Statement::from_sql_and_values(
                        DatabaseBackend::Sqlite,
                        "SELECT 1 FROM sqlite_schema WHERE name=?",
                        [name.into()]
                    ))
                    .await?
                    .is_none()
                );
            }
            migrate::<NoHistoricalCloseRows>(&db).await?;
            // A current file retains its independent facts when only framework bookkeeping is
            // lost. Adoption must not reset the marker or replay retired mirror deletion.
            db.execute_unprepared("DROP TABLE seaql_migrations").await?;
            migrate::<NoHistoricalCloseRows>(&db).await?;
            validate_database::<StudioProductSchema<NoHistoricalCloseRows>>(&db).await?;
            let row = db.query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT revision,payload_json,payload_hash FROM studio_objects WHERE owner_id='kept-owner'",
            )).await?.context("adopted independent fact")?;
            assert_eq!(row.try_get_by_index::<i64>(0)?, 7);
            assert_eq!(row.try_get_by_index::<String>(1)?, "opaque bytes");
            assert_eq!(row.try_get_by_index::<String>(2)?, "original hash");
            db.close().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn unledgered_schema_27_registers_as_28_without_redropping_mirrors_or_losing_evaluations()
    -> Result<()> {
        let db = connect_memory().await?;
        db.execute_unprepared(include_str!("product_schema.sql"))
            .await?;
        db.execute_unprepared(include_str!("agent_evaluations.sql"))
            .await?;
        db.execute_unprepared("PRAGMA user_version=27;
            INSERT INTO agent_evaluations (agent_id,parent_agent_id,account_id,model_id,profile_id,mode,preference,turn_id,revision,task_category,outcome,quality,instruction_following,comment,created_at,updated_at)
            VALUES ('frozen-agent','parent','retired-account','model','profile','profile','balanced','turn',3,'coding','passed',4,5,'kept rating',10,20);
            DROP TABLE threads; DROP TABLE projects; DROP TABLE app_settings;")
            .await?;

        migrate::<NoHistoricalCloseRows>(&db).await?;
        validate_database::<StudioProductSchema<NoHistoricalCloseRows>>(&db).await?;
        assert_eq!(database_schema_version(&db).await?, 30);
        assert!(
            db.query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='seaql_migrations'",
            ))
            .await?
            .is_some()
        );
        for mirror in ["threads", "projects", "app_settings"] {
            assert!(
                db.query_one_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?",
                    [mirror.into()],
                ))
                .await?
                .is_none(),
                "retired mirror {mirror} was recreated or retained"
            );
        }
        let row = db.query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT account_id,model_id,revision,comment,evaluation_scope,evaluation_model_id FROM agent_evaluations WHERE agent_id='frozen-agent'",
        )).await?.context("legacy evaluation survives 27 to 28")?;
        assert_eq!(row.try_get_by_index::<String>(0)?, "retired-account");
        assert_eq!(row.try_get_by_index::<String>(1)?, "model");
        assert_eq!(row.try_get_by_index::<i64>(2)?, 3);
        assert_eq!(row.try_get_by_index::<String>(3)?, "kept rating");
        assert_eq!(row.try_get_by_index::<String>(4)?, "legacy:retired-account");
        assert_eq!(row.try_get_by_index::<String>(5)?, "model");
        db.close().await?;
        Ok(())
    }
}
