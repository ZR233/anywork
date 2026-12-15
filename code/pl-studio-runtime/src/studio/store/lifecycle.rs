use anyhow::Result;
use std::path::Path;

use super::StudioStore;
use super::schema::LegacyAgentCloseCodec;

#[cfg(test)]
use crate::studio::paths::StudioPaths;

fn document_codecs() -> pl_studio_storage::studio_store::StorageDocumentCodecs {
    pl_studio_storage::studio_store::StorageDocumentCodecs {
        catalog: pl_studio_migration::catalog::schema::load_document,
        settings: pl_studio_migration::settings::migration::load_document,
        workspaces: pl_studio_migration::workspaces::schema::load_document,
    }
}

impl StudioStore {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::prepare_database(path.as_ref()).await
    }

    pub async fn open_memory() -> Result<Self> {
        Ok(Self::from_product(
            pl_studio_storage::studio_store::StudioStorage::open_memory::<LegacyAgentCloseCodec>(
                document_codecs(),
                super::super::storage::coordinator::new_storage_coordinator(),
            )
            .await?,
        ))
    }

    pub(crate) async fn prepare_database(path: &Path) -> Result<Self> {
        Self::open_product(path, false).await
    }

    pub(in crate::studio) async fn prepare_fresh_layout(path: &Path) -> Result<Self> {
        Self::open_product(path, true).await
    }

    async fn open_product(path: &Path, fresh: bool) -> Result<Self> {
        Ok(Self::from_product(
            pl_studio_storage::studio_store::StudioStorage::open::<LegacyAgentCloseCodec>(
                path,
                fresh,
                document_codecs(),
                super::super::storage::coordinator::new_storage_coordinator(),
            )
            .await?,
        ))
    }
}

#[cfg(test)]
mod major_version_storage_tests {
    use super::*;
    use anyhow::Context;
    use pl_studio_storage::sqlite_file::sqlite_family_paths;

    #[tokio::test]
    async fn existing_installation_requires_both_databases_before_any_creation() -> Result<()> {
        for missing_calls in [false, true] {
            let temp = tempfile::tempdir()?;
            let paths = StudioPaths::from_home(temp.path().to_owned());
            let store = StudioStore::prepare_database(&paths.database()).await?;
            let calls =
                pl_studio_statistics::ledger::calls::CallsStore::prepare(&paths.calls_database())
                    .await?;
            calls.close().await?;
            store.product().close().await?;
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
        // The reopen below runs on an existing installation, which requires both databases;
        // keep the missing-catalog fault as the admission error under test.
        pl_studio_statistics::ledger::calls::CallsStore::prepare(&paths.calls_database())
            .await?
            .close()
            .await?;
        assert!(store.product().catalog().sessions().is_empty());
        assert!(store.product().catalog().agents().is_empty());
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
