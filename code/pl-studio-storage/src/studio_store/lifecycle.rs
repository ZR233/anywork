use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};

use super::{
    StorageDocumentCodecs, StudioStorage,
    schema::{LegacyAgentCloseUpgrade, StudioProductSchema},
};
use crate::{
    catalog::CatalogStore,
    coordinator::ThreadPersistenceCoordinator,
    paths::StudioPaths,
    product_database::{ProductDatabase, ProductSchema, resolve_configured_database_path},
    settings::SettingsStore,
    workspaces::WorkspaceStore,
};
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

impl StudioStorage {
    pub async fn open_memory<Upgrade: LegacyAgentCloseUpgrade>(
        codecs: StorageDocumentCodecs,
        persistence: ThreadPersistenceCoordinator,
    ) -> Result<Self> {
        let db = ProductDatabase::open_memory::<StudioProductSchema<Upgrade>>().await?;
        let home = tempfile::Builder::new()
            .prefix("anywork-memory-store-")
            .tempdir()?;
        let paths = StudioPaths::resolve(Some(home.path().to_path_buf()))?;
        // A brand-new in-memory store for tests starts from empty canonical documents and never
        // reads the retired product tables. The calls ledger is a separate statistics owner.
        let (catalog, settings, workspaces) =
            load_canonical_documents(&paths, InstallationState::Fresh, codecs).await?;
        let evaluation_retention = std::sync::Arc::new(Default::default());
        let store = Self {
            db,
            evaluation_retention,
            catalog,
            settings,
            workspaces,
            thread_persistence: persistence,
            attachment_catalogs: Default::default(),
            paths,
            legacy_retirements: Default::default(),
            _memory_home: Some(std::sync::Arc::new(home)),
        };
        store.evaluation_retention.start(store.database()).await;
        Ok(store)
    }

    /// Open and validate the canonical product database and documents before publishing the owner.
    pub async fn open<Upgrade: LegacyAgentCloseUpgrade>(
        path: &Path,
        fresh_layout: bool,
        codecs: StorageDocumentCodecs,
        persistence: ThreadPersistenceCoordinator,
    ) -> Result<Self> {
        let source_installation = fresh_layout.then_some(InstallationState::Fresh);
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
        let db = ProductDatabase::open::<StudioProductSchema<Upgrade>>(&path).await?;
        let initialization = super::load_legacy_retirements(db.connection()).await;
        let legacy_retirements = match initialization {
            Ok(ids) => std::sync::Arc::new(ids),
            Err(error) => {
                return Err(match db.close().await {
                    Ok(()) => error.context("Studio database initialization failed"),
                    Err(cleanup) => {
                        StudioProductSchema::<Upgrade>::cleanup_error(cleanup).context(error)
                    }
                });
            }
        };
        // Canonical TOML is the only fact source for directory and settings reads. A missing or
        // corrupt document on an installation that already owns state fails startup instead of
        // being replaced by an empty default; no retired SQLite table is read here.
        let documents = match load_canonical_documents(&paths, installation, codecs).await {
            Ok(documents) => documents,
            Err(error) => {
                let close = db.close().await;
                return Err(match close {
                    Ok(()) => error,
                    Err(close_error) => {
                        StudioProductSchema::<Upgrade>::cleanup_error(close_error).context(error)
                    }
                });
            }
        };
        let (catalog, settings, workspaces) = documents;
        let evaluation_retention = std::sync::Arc::new(Default::default());
        let store = Self {
            db,
            evaluation_retention,
            catalog,
            settings,
            workspaces,
            thread_persistence: persistence,
            attachment_catalogs: Default::default(),
            paths,
            legacy_retirements,
            _memory_home: None,
        };
        store.evaluation_retention.start(store.database()).await;
        Ok(store)
    }

    pub async fn close(&self) -> Result<()> {
        self.evaluation_retention.close().await?;
        Ok(self.db.close_by_ref().await?)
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
    codecs: StorageDocumentCodecs,
) -> Result<(CatalogStore, SettingsStore, WorkspaceStore)> {
    if installation == InstallationState::Existing {
        require_canonical_document(&paths.catalog_file(), "catalog.toml").await?;
        require_canonical_document(&paths.settings_file(), "settings.toml").await?;
        require_canonical_document(&paths.workspaces_file(), "workspaces.toml").await?;
    }
    let catalog = CatalogStore::load(paths.catalog_file(), codecs.catalog).await?;
    let settings = SettingsStore::load(paths.settings_file(), codecs.settings).await?;
    let workspaces = WorkspaceStore::load(paths.workspaces_file(), codecs.workspaces).await?;
    catalog
        .validate_workspace_references(&workspaces)
        .map_err(crate::migration_policy::data_error)?;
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
        return Err(crate::migration_policy::data_error(anyhow::anyhow!(
            "Studio {name} is missing on an existing installation ({})",
            path.display()
        )));
    }
    Ok(())
}
