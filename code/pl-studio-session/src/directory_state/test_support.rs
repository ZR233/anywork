//! Real product-storage fixtures for the directory owner tests.

use std::path::Path;

use anyhow::Result;
use pl_studio_storage::coordinator::ThreadPersistenceCoordinator;
use pl_studio_storage::current_file::LegacyCurrentCodec;
use pl_studio_storage::studio_store::schema::LegacyAgentCloseUpgrade;
use pl_studio_storage::studio_store::{StorageDocumentCodecs, StudioStorage};
use pl_studio_storage::worktree_lease::WorktreeLease;

/// Directory fixtures own no legacy AgentClose rows, so no historical upgrade runs.
struct NoHistoricalCloseRows;

impl LegacyAgentCloseUpgrade for NoHistoricalCloseRows {
    async fn upgrade(_db: &impl sea_orm::ConnectionTrait) -> Result<()> {
        Ok(())
    }
}

/// The physical lease rule belongs to the runtime worktree owner; directory fixtures carry no
/// physical worktree, so they admit every embedded close lease.
pub(crate) fn validate_lease(_lease: &WorktreeLease) -> Result<()> {
    Ok(())
}

fn directory_key(_path: &Path) -> std::io::Result<String> {
    Ok("pl-studio-session-directory-fixture".into())
}

fn legacy_current() -> LegacyCurrentCodec {
    use pl_studio_migration::current;
    LegacyCurrentCodec {
        schema_version: current::schema_version,
        recognizes: current::is_legacy,
        decode: current::decode_legacy,
    }
}

fn document_codecs() -> StorageDocumentCodecs {
    StorageDocumentCodecs {
        catalog: pl_studio_migration::catalog::schema::load_document,
        settings: pl_studio_migration::settings::migration::load_document,
        workspaces: pl_studio_migration::workspaces::schema::load_document,
    }
}

pub(crate) async fn open_storage(path: &Path) -> Result<StudioStorage> {
    StudioStorage::open::<NoHistoricalCloseRows>(
        path,
        false,
        document_codecs(),
        ThreadPersistenceCoordinator::new(directory_key, legacy_current()),
    )
    .await
}
