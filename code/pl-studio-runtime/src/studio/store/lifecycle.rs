use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
};

use super::schema::{STUDIO_DATABASE_SCHEMA_VERSION, migrate};
use crate::studio::catalog::CatalogStore;
use crate::studio::paths::{SqliteFileMode, StudioPaths, sqlite_family_paths, sqlite_file_options};
use crate::studio::store::settings::SettingsStore;
use crate::studio::store::workspaces::WorkspaceStore;
use crate::studio::store::{StudioDatabaseError, StudioStore};

/// 可原地升级到当前 schema 的上一版本；模式匹配需要 const 模式。
const UPGRADEABLE_STUDIO_DATABASE_SCHEMA_VERSION: i64 = 22;

/// Whether a resolved Studio home already owns persistent state from an earlier run.
///
/// The product database is deliberately *not* part of this decision: every installation, including
/// a brand-new one, materializes `<home>/studio/studio.sqlite`, so its presence says nothing about
/// prior v2 state. The evidence is a session or migration directory, call facts,
/// attachment-draft state, or an existing canonical document. Call and draft state are usable as
/// evidence because a fresh open publishes the three canonical documents before it opens the
/// call store and before the runtime creates its draft root, so either without the documents
/// means the fact source was lost
/// rather than never written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallationState {
    /// No prior Studio state: missing documents describe a new, empty installation.
    Fresh,
    /// Prior Studio state exists: every canonical document must already be on disk.
    Existing,
}

impl StudioStore {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_database(path.as_ref()).await
    }

    pub async fn open_memory() -> Result<Self> {
        let db = connect_memory().await?;
        migrate(&db).await?;
        validate_database(&db).await?;
        let home = tempfile::Builder::new()
            .prefix("anywork-memory-store-")
            .tempdir()?;
        let paths = StudioPaths::resolve(Some(home.path().to_path_buf()))?;
        let calls =
            crate::studio::storage::calls::CallsStore::open(&paths.calls_database()).await?;
        // A brand-new in-memory store for tests starts from empty canonical documents and never
        // reads the retired product tables.
        let (catalog, settings, workspaces) =
            load_canonical_documents(&paths, InstallationState::Fresh).await?;
        let store = Self {
            db,
            evaluation_retention: Default::default(),
            calls,
            catalog,
            settings,
            workspaces,
            thread_persistence: Default::default(),
            attachment_locks: Default::default(),
            history_admission: Default::default(),
            session_resource_stores: Default::default(),
            paths,
            legacy_retirements: Default::default(),
            _memory_home: Some(std::sync::Arc::new(home)),
        };
        store.evaluation_retention.start(&store.db).await;
        Ok(store)
    }

    pub(super) async fn open_database(path: &Path) -> Result<Self> {
        let store = Self::prepare_database(path).await?;
        store.start_background_services().await;
        Ok(store)
    }

    pub(crate) async fn prepare_database(path: &Path) -> Result<Self> {
        Self::prepare_database_inner(path, None).await
    }

    /// Initializes canonical storage documents and databases for an unpublished fresh `data/` root.
    pub(in crate::studio) async fn prepare_fresh_layout(path: &Path) -> Result<Self> {
        Self::prepare_database_inner(path, Some(InstallationState::Fresh)).await
    }

    async fn prepare_database_inner(
        path: &Path,
        source_installation: Option<InstallationState>,
    ) -> Result<Self> {
        let path = resolve_configured_database_path(path).await?;
        let paths = StudioPaths::resolve(Some(studio_home_from_database(&path)?))?;
        // Inspect installation facts before any SQLite owner can create or migrate a file.
        let installation = match source_installation {
            Some(installation) => installation,
            None => detect_installation(&paths).await?,
        };
        if installation == InstallationState::Existing {
            for (path, name) in [
                (paths.database(), "studio.sqlite"),
                (paths.calls_database(), "calls/calls.sqlite"),
            ] {
                require_canonical_document(&path, name).await?;
            }
        }
        let database_exists = tokio::fs::try_exists(&path).await?;
        let family_exists = database_family_exists(&path).await?;
        if database_exists {
            inspect_database(&path).await?;
        } else if family_exists {
            return Err(StudioDatabaseError::CorruptDatabase {
                reason: "orphan Studio WAL/SHM files".into(),
            }
            .into());
        }
        let db = connect_sqlite(
            sqlite_file_options(&path, SqliteFileMode::Create, |options| {
                configure_sqlite(options, SqliteSynchronous::Full)
            })
            .await?,
            /* max_connections */ 1,
        )
        .await?;
        let initialization = async {
            migrate(&db).await?;
            validate_database(&db).await?;
            super::schema::load_legacy_retirements(&db).await
        }
        .await;
        let legacy_retirements = match initialization {
            Ok(ids) => std::sync::Arc::new(ids),
            Err(error) => {
                return Err(match db.close().await {
                    Ok(()) => error.context("Studio database initialization failed"),
                    Err(cleanup) => crate::studio::startup::cleanup_error(cleanup).context(error),
                });
            }
        };
        // Canonical TOML is the only fact source for directory and settings reads. A missing or
        // corrupt document on an installation that already owns state fails startup instead of
        // being replaced by an empty default; no retired SQLite table is read here.
        let documents = match load_canonical_documents(&paths, installation).await {
            Ok(documents) => documents,
            Err(error) => {
                let close = db.close().await;
                return Err(match close {
                    Ok(()) => error,
                    Err(close_error) => {
                        crate::studio::startup::cleanup_error(close_error).context(error)
                    }
                });
            }
        };
        let (catalog, settings, workspaces) = documents;
        let calls =
            match crate::studio::storage::calls::CallsStore::prepare(&paths.calls_database()).await
            {
                Ok(calls) => calls,
                Err(error) => {
                    db.close().await.context(
                        "failed to close product database after calls preparation failed",
                    )?;
                    return Err(error);
                }
            };
        let store = Self {
            db,
            evaluation_retention: Default::default(),
            calls,
            catalog,
            settings,
            workspaces,
            thread_persistence: Default::default(),
            attachment_locks: Default::default(),
            history_admission: Default::default(),
            session_resource_stores: Default::default(),
            paths,
            legacy_retirements,
            _memory_home: None,
        };
        Ok(store)
    }

    pub(crate) async fn start_background_services(&self) {
        self.calls.start().await;
        self.evaluation_retention.start(&self.db).await;
    }

    pub(crate) async fn close(&self) -> Result<()> {
        let retention = self.evaluation_retention.close().await;
        let (calls, product) = tokio::join!(self.calls.close(), self.db.close_by_ref());
        calls?;
        product?;
        retention?;
        Ok(())
    }
}

/// Derives the Studio home that owns a product database file.
///
/// The canonical layout places the product database at `<home>/data/studio.sqlite`. Explicit
/// isolated database files used by embedding/tests retain their parent as home; retired product
/// locations are rejected before SQLite is opened, never treated as runtime fallback roots.
fn studio_home_from_database(database: &Path) -> Result<PathBuf> {
    let parent = database
        .parent()
        .context("Studio database path has no parent directory")?;
    if parent.file_name().is_some_and(|name| name == "data") {
        return parent
            .parent()
            .map(Path::to_path_buf)
            .context("data root has no home");
    }
    ensure!(
        !parent
            .file_name()
            .is_some_and(|name| name == "v2" || name == "studio"),
        super::SessionLayoutMigrationFailed {
            source: anyhow::anyhow!(
                "retired Studio database locations are not runtime fallback roots; use explicit v2 layout migration"
            )
        }
    );
    Ok(parent.to_path_buf())
}

/// Classifies the resolved Studio home before any store-owned file is created.
async fn detect_installation(paths: &StudioPaths) -> Result<InstallationState> {
    let mut entries = tokio::fs::read_dir(paths.data_dir()).await?;
    while let Some(entry) = entries.next_entry().await? {
        if !entry.file_type().await?.is_dir()
            || !matches!(entry.file_name().to_str(), Some("model-catalogs" | "temp"))
        {
            return Ok(InstallationState::Existing);
        }
    }
    Ok(InstallationState::Fresh)
}

/// Loads the three canonical directory/settings documents.
///
/// A fresh installation may start from missing documents: an absent file is the empty document it
/// will create on its first write. An installation that already owns state must have every
/// canonical document on disk, because a missing one means the fact source was lost; startup fails
/// closed instead of silently substituting an empty document and masking migrated user data.
async fn load_canonical_documents(
    paths: &StudioPaths,
    installation: InstallationState,
) -> Result<(CatalogStore, SettingsStore, WorkspaceStore)> {
    if installation == InstallationState::Existing {
        require_canonical_document(&paths.catalog_file(), "catalog.toml").await?;
        require_canonical_document(&paths.settings_file(), "settings.toml").await?;
        require_canonical_document(&paths.workspaces_file(), "workspaces.toml").await?;
    }
    let catalog = CatalogStore::load(paths.catalog_file()).await?;
    let settings = SettingsStore::load(paths.settings_file()).await?;
    let workspaces = WorkspaceStore::load(paths.workspaces_file()).await?;
    catalog
        .validate_workspace_references(&workspaces)
        .map_err(crate::studio::startup::data_error)?;
    if installation == InstallationState::Fresh {
        // A truly new installation starts with complete, empty canonical documents: the fact source
        // exists before the first mutation, and a later missing document is unambiguously a loss
        // instead of an as-yet unwritten file. Nothing is created when the home already owns state,
        // because that path fails closed above.
        catalog.persist_if_absent().await?;
        settings.persist_if_absent().await?;
        workspaces.persist_if_absent().await?;
    }
    Ok((catalog, settings, workspaces))
}

async fn require_canonical_document(path: &Path, name: &str) -> Result<()> {
    if !tokio::fs::try_exists(path).await? {
        return Err(crate::studio::startup::data_error(anyhow::anyhow!(
            "Studio {name} is missing on an existing installation ({})",
            path.display()
        )));
    }
    Ok(())
}

async fn connect_memory() -> Result<DatabaseConnection> {
    let mut options = ConnectOptions::new("sqlite::memory:");
    options.map_sqlx_sqlite_opts(|options| configure_sqlite(options, SqliteSynchronous::Normal));
    connect_sqlite(options, /* max_connections */ 1).await
}

async fn connect_sqlite(
    mut options: ConnectOptions,
    max_connections: u32,
) -> Result<DatabaseConnection> {
    options
        .max_connections(max_connections)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(8))
        .acquire_timeout(Duration::from_secs(8))
        .sqlx_logging(false);
    Ok(Database::connect(options).await?)
}

fn configure_sqlite(
    options: sea_orm::sqlx::sqlite::SqliteConnectOptions,
    synchronous: SqliteSynchronous,
) -> sea_orm::sqlx::sqlite::SqliteConnectOptions {
    options
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(synchronous)
        .busy_timeout(Duration::from_secs(5))
        .foreign_keys(true)
}

async fn connect_read_only_database(path: &Path) -> Result<DatabaseConnection> {
    let mut options =
        sqlite_file_options(path, SqliteFileMode::ReadOnly, |options| options).await?;
    options
        .max_connections(1)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(8))
        .acquire_timeout(Duration::from_secs(8))
        .sqlx_logging(false);
    Database::connect(options)
        .await
        .with_context(|| format!("无法以只读方式打开 Studio 数据库：{}", path.display()))
}

async fn inspect_database(path: &Path) -> Result<()> {
    let database = connect_read_only_database(path).await?;
    let version = async {
        super::schema::preflight(&database).await?;
        database_schema_version(&database).await
    }
    .await;
    let validation = match version {
        Ok(STUDIO_DATABASE_SCHEMA_VERSION) => validate_database(&database).await,
        // 上一个大版本的 v2 库可以在打开后原地升级；其余版本已在 preflight 以
        // `UnsupportedSchema` 拒绝，这里只保留防御性兜底。
        Ok(0) => Ok(()),
        Ok(version)
            if (UPGRADEABLE_STUDIO_DATABASE_SCHEMA_VERSION..STUDIO_DATABASE_SCHEMA_VERSION)
                .contains(&version) =>
        {
            Ok(())
        }
        Ok(found) => Err(StudioDatabaseError::UnsupportedSchema {
            found,
            supported: STUDIO_DATABASE_SCHEMA_VERSION,
        }
        .into()),
        Err(error) => Err(error),
    };
    let close = database.close().await;
    match (validation, close) {
        (Ok(state), Ok(())) => Ok(state),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error).context("failed to close Studio schema probe"),
        (Err(error), Err(close_error)) => {
            Err(crate::studio::startup::cleanup_error(close_error).context(error))
        }
    }
}

async fn validate_database(db: &DatabaseConnection) -> Result<()> {
    validate_database_version(db, STUDIO_DATABASE_SCHEMA_VERSION).await
}

async fn validate_database_version(db: &DatabaseConnection, expected_version: i64) -> Result<()> {
    let version = database_schema_version(db).await?;
    if version != expected_version {
        return Err(StudioDatabaseError::UnsupportedSchema {
            found: version,
            supported: expected_version,
        }
        .into());
    }

    let actual = schema_fingerprint(db).await?;
    let expected = expected_schema_fingerprint().await?;
    if actual != *expected {
        return Err(StudioDatabaseError::CorruptDatabase {
            reason: "incompatible schema fingerprint".into(),
        }
        .into());
    }
    Ok(())
}

async fn database_schema_version(db: &impl sea_orm::ConnectionTrait) -> Result<i64> {
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "PRAGMA user_version".to_string(),
        ))
        .await?
        .ok_or_else(|| anyhow::anyhow!("SQLite 未返回 user_version"))?;
    Ok(row.try_get("", "user_version")?)
}

async fn expected_schema_fingerprint() -> Result<&'static String> {
    static FINGERPRINT: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    FINGERPRINT
        .get_or_try_init(|| async {
            let database = connect_memory().await?;
            let fingerprint = async {
                migrate(&database).await?;
                schema_fingerprint(&database).await
            }
            .await;
            let close = database.close().await;
            let fingerprint = fingerprint?;
            close?;
            Ok(fingerprint)
        })
        .await
}

async fn schema_fingerprint(db: &DatabaseConnection) -> Result<String> {
    schema_fingerprint_where(db, "1 = 1").await
}

async fn schema_fingerprint_where(db: &DatabaseConnection, predicate: &str) -> Result<String> {
    let rows = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            format!(
                "SELECT type, name, tbl_name, sql
             FROM sqlite_schema
             WHERE name NOT LIKE 'sqlite_%'
               AND tbl_name <> 'seaql_migrations'
               AND type IN ('table', 'index')
               AND sql IS NOT NULL
               AND {predicate}
             ORDER BY type, name"
            ),
        ))
        .await?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let kind: String = row.try_get("", "type")?;
        let name: String = row.try_get("", "name")?;
        let table: String = row.try_get("", "tbl_name")?;
        let sql: String = row.try_get("", "sql")?;
        let normalized_sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        entries.push(format!("{kind}:{name}:{table}:{normalized_sql}"));
    }
    Ok(format!("v1:{}", entries.join("|")))
}

async fn resolve_configured_database_path(path: &Path) -> Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let file_name = path
        .file_name()
        .context("configured Studio database path has no file name")?
        .to_os_string();
    let parent = path
        .parent()
        .context("configured Studio database path has no parent")?;
    tokio::fs::create_dir_all(parent).await?;
    // Keep StudioPaths in the same logical spelling as workspace identities. Native SQLite
    // paths are derived separately at the IO boundary, not retained as a different home.
    let parent = dunce::canonicalize(parent)
        .context("failed to resolve configured Studio database directory")?;
    let resolved = parent.join(file_name);
    if tokio::fs::try_exists(&resolved).await? {
        validate_database_family_member(&resolved, &parent)?;
    }
    Ok(resolved)
}

async fn database_family_exists(path: &Path) -> Result<bool> {
    for member in sqlite_family_paths(path) {
        if tokio::fs::try_exists(member).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_database_family_member(path: &Path, expected_parent: &Path) -> Result<()> {
    ensure!(
        path.parent() == Some(expected_parent),
        "Studio database cleanup target escaped its configured directory"
    );
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect Studio database file {}", path.display()))?;
    if pl_tool::workspace::path_safety::is_link_or_reparse(&metadata) || !metadata.is_file() {
        bail!(
            "Studio database cleanup target is not a regular non-reparse file: {}",
            path.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod major_version_storage_tests {
    use super::*;

    #[tokio::test]
    async fn existing_installation_requires_both_databases_before_any_creation() -> Result<()> {
        for missing_calls in [false, true] {
            let temp = tempfile::tempdir()?;
            let paths = StudioPaths::from_home(temp.path().to_owned());
            let store = StudioStore::prepare_database(&paths.database()).await?;
            store.close().await?;
            let path = if missing_calls {
                paths.calls_database()
            } else {
                paths.database()
            };
            for member in sqlite_family_paths(&path) {
                if member.exists() {
                    tokio::fs::remove_file(member).await?;
                }
            }
            let catalog = tokio::fs::read(paths.catalog_file()).await?;
            for _ in 0..2 {
                let error = StudioStore::prepare_database(&paths.database())
                    .await
                    .err()
                    .context("missing database must not be recreated")?;
                assert!(format!("{error:#}").contains("is missing on an existing installation"));
                assert!(sqlite_family_paths(&path).iter().all(|path| !path.exists()));
                assert_eq!(tokio::fs::read(paths.catalog_file()).await?, catalog);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn retired_database_locations_are_rejected_before_open_or_rebuild() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = StudioPaths::resolve(Some(temp.path().to_path_buf()))?;
        for name in [
            "studio/studio.sqlite",
            "v2/studio.sqlite",
            "studio/v2/studio.sqlite",
        ] {
            let source = temp.path().join(name);
            tokio::fs::create_dir_all(source.parent().context("source parent")?).await?;
            tokio::fs::write(&source, b"original retired bytes, not a SQLite fixture").await?;
            let error = match StudioStore::open(&source).await {
                Ok(_) => anyhow::bail!("retired product root was accepted"),
                Err(error) => error,
            };
            assert!(format!("{error:#}").contains("retired Studio database locations"));
            assert_eq!(
                tokio::fs::read(&source).await?,
                b"original retired bytes, not a SQLite fixture"
            );
            assert!(!paths.data_dir().exists());
        }
        Ok(())
    }

    #[tokio::test]
    async fn old_sessions_are_never_imported_or_recreated() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = StudioPaths::resolve(Some(temp.path().to_path_buf()))?;
        let old_session = temp.path().join("sessions/old-thread/state.toml");
        let old_catalog = temp.path().join("catalog.toml");
        let old_product = temp.path().join("studio/studio.sqlite");
        let config = temp.path().join("config.toml");
        for (path, data) in [
            (&old_session, b"old checkpoint".as_slice()),
            (&old_catalog, b"old catalog".as_slice()),
            (&old_product, b"old product database".as_slice()),
            (&config, b"provider configuration".as_slice()),
        ] {
            tokio::fs::create_dir_all(path.parent().expect("test path parent")).await?;
            tokio::fs::write(path, data).await?;
        }
        let store = StudioStore::open(paths.database()).await?;
        assert!(store.catalog().sessions().is_empty());
        assert!(store.catalog().agents().is_empty());
        assert!(tokio::fs::try_exists(paths.catalog_file()).await?);
        for (path, expected) in [
            (&old_session, b"old checkpoint".as_slice()),
            (&old_catalog, b"old catalog".as_slice()),
            (&old_product, b"old product database".as_slice()),
            (&config, b"provider configuration".as_slice()),
        ] {
            assert_eq!(tokio::fs::read(path).await?, expected);
        }

        tokio::fs::remove_file(paths.catalog_file()).await?;
        let error = match StudioStore::open(paths.database()).await {
            Ok(_) => anyhow::bail!("a missing v2 catalog was accepted"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("catalog.toml is missing"));
        assert_eq!(tokio::fs::read(old_catalog).await?, b"old catalog");
        Ok(())
    }
}

#[cfg(test)]
mod schema_upgrade_tests {
    use super::*;

    #[tokio::test]
    async fn v2_product_versions_drop_only_retired_mirrors_and_keep_independent_facts() -> Result<()>
    {
        for version in 22..=27 {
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
            if version == 27 {
                db.execute_unprepared(
                    "DROP TABLE threads; DROP TABLE projects; DROP TABLE app_settings",
                )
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
                if (missing == "agent_evaluations" && version < 24)
                    || (matches!(missing, "threads" | "projects" | "app_settings") && version == 27)
                {
                    continue;
                }
                db.execute_unprepared("SAVEPOINT missing_product_table")
                    .await?;
                db.execute_unprepared(&format!("DROP TABLE {missing}"))
                    .await?;
                let before = schema_fingerprint(&db).await?;
                let error = migrate(&db)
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
            migrate(&db).await?;
            validate_database(&db).await?;
            let row = db.query_one_raw(Statement::from_string(DatabaseBackend::Sqlite,"SELECT revision,schema_version,payload_json,payload_hash,updated_at FROM studio_objects WHERE owner_id='kept-owner'")).await?.context("retained product fact")?;
            assert_eq!(row.try_get_by_index::<i64>(0)?, 7);
            assert_eq!(row.try_get_by_index::<i64>(1)?, 99);
            assert_eq!(row.try_get_by_index::<String>(2)?, "opaque bytes");
            assert_eq!(row.try_get_by_index::<String>(3)?, "original hash");
            assert_eq!(row.try_get_by_index::<i64>(4)?, 123);
            let row = db
                .query_one_raw(Statement::from_string(
                    DatabaseBackend::Sqlite,
                    "SELECT comment,revision,evaluation_scope,evaluation_model_id,turn_id,created_at,updated_at
                     FROM agent_evaluations WHERE agent_id='kept-agent'",
                ))
                .await?;
            if version >= 24 {
                let row = row.context("retained evaluation")?;
                assert_eq!(row.try_get_by_index::<String>(0)?, "kept comment");
                assert_eq!(row.try_get_by_index::<i64>(1)?, 4);
                assert_eq!(row.try_get_by_index::<String>(2)?, "legacy:account");
                assert_eq!(row.try_get_by_index::<String>(3)?, "model");
                assert_eq!(row.try_get_by_index::<String>(4)?, "turn");
                assert_eq!(row.try_get_by_index::<i64>(5)?, 1);
                assert_eq!(row.try_get_by_index::<i64>(6)?, 2);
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
            migrate(&db).await?;
            // A current file retains its independent facts when only framework bookkeeping is
            // lost. Adoption must not reset the marker or replay retired mirror deletion.
            db.execute_unprepared("DROP TABLE seaql_migrations").await?;
            migrate(&db).await?;
            validate_database(&db).await?;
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
}
