use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use pl_studio_storage::product_database::{
    ProductDatabase, ProductSchema, resolve_configured_database_path,
};
use sea_orm::{DatabaseConnection, DbErr};

use super::schema::STUDIO_DATABASE_SCHEMA_VERSION;
use crate::studio::catalog::CatalogStore;
use crate::studio::paths::StudioPaths;
use crate::studio::store::StudioStore;
use crate::studio::store::settings::SettingsStore;
use crate::studio::store::workspaces::WorkspaceStore;

struct StudioProductSchema;

impl ProductSchema for StudioProductSchema {
    const VERSION: i64 = STUDIO_DATABASE_SCHEMA_VERSION;
    const OLDEST_IN_PLACE: i64 = 22;

    fn fingerprint_cache() -> &'static tokio::sync::OnceCell<String> {
        static FINGERPRINT: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
        &FINGERPRINT
    }

    async fn preflight(db: &DatabaseConnection) -> Result<()> {
        super::schema::preflight(db).await
    }

    async fn migrate(db: &DatabaseConnection) -> Result<()> {
        super::schema::migrate(db).await
    }

    fn cleanup_error(error: DbErr) -> anyhow::Error {
        crate::studio::startup::cleanup_error(error)
    }
}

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
        let db = ProductDatabase::open_memory::<StudioProductSchema>().await?;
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
            calls,
            catalog,
            settings,
            workspaces,
            thread_persistence: Default::default(),
            attachment_catalogs: Default::default(),
            history_admission: Default::default(),
            session_resource_stores: Default::default(),
            paths,
            legacy_retirements: Default::default(),
            _memory_home: Some(std::sync::Arc::new(home)),
        };
        Ok(store)
    }

    pub(super) async fn open_database(path: &Path) -> Result<Self> {
        let store = Self::prepare_database(path).await?;
        store.calls.start().await;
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
        let db = ProductDatabase::open::<StudioProductSchema>(&path).await?;
        let initialization = super::schema::load_legacy_retirements(db.connection()).await;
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
            calls,
            catalog,
            settings,
            workspaces,
            thread_persistence: Default::default(),
            attachment_catalogs: Default::default(),
            history_admission: Default::default(),
            session_resource_stores: Default::default(),
            paths,
            legacy_retirements,
            _memory_home: None,
        };
        Ok(store)
    }

    pub(crate) async fn close(&self) -> Result<()> {
        let (calls, product) = tokio::join!(self.calls.close(), self.db.close_by_ref());
        calls?;
        product?;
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
    let catalog = CatalogStore::load(
        paths.catalog_file(),
        pl_studio_migration::catalog::schema::load_document,
    )
    .await?;
    let settings = SettingsStore::load(
        paths.settings_file(),
        pl_studio_migration::settings::migration::load_document,
    )
    .await?;
    let workspaces = WorkspaceStore::load(
        paths.workspaces_file(),
        pl_studio_migration::workspaces::schema::load_document,
    )
    .await?;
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
