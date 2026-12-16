//! Product persistence: the SQLite owner, canonical TOML directory, attachment gate and
//! per-Thread persistence coordinator. Runtime supplies legacy formats and Session projections.

use anyhow::{Context, Result, ensure};
use pl_studio_config::toml_schema::LoadedDocument;
use pl_studio_protocol::{StudioError, StudioErrorCode};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    attachments::{
        AttachmentAuthorization, AttachmentCatalog, AttachmentCatalogHost,
        AttachmentCatalogLocation, AttachmentCatalogStore, AttachmentPublication, LegacyUpgrade,
    },
    catalog::{CatalogDocument, CatalogStore},
    coordinator::ThreadPersistenceCoordinator,
    paths::StudioPaths,
    product_database::ProductDatabase,
    resource_store::FileResourceStore,
    settings::{SettingsDocument, SettingsStore},
    studio_objects::{
        PersistedStudioObject, decode_object, list_deletion_aux, list_objects, load_deletion_aux,
        load_object_row, put_object,
    },
    thread_delete::{DeletePhase, ThreadDeleteOperation},
    workspaces::{WorkspaceStore, WorkspacesDocument},
};

mod catalog;
pub mod directory;
pub(crate) mod evaluation_retention;
mod lifecycle;
mod preparation;
mod project;
pub mod schema;
mod thread_removal;
mod workspace_binding;
mod worktree_leases;
pub use thread_removal::ThreadRemovalTransaction;
#[cfg(feature = "test-support")]
pub use workspace_binding::SavedWorkspaceIdentity;
pub use workspace_binding::WorkspaceBindingFailure;
mod session_layout;
pub use project::ProjectRow;

#[derive(Debug, thiserror::Error)]
#[error("Studio 会话布局迁移失败，已保留原目录")]
pub struct SessionLayoutMigrationFailed {
    #[source]
    pub source: anyhow::Error,
}

type DocumentCodec<T> = fn(&Path, &str) -> Result<LoadedDocument<T>>;
/// The composition root injects only existing explicit migration/decoder policies.
pub struct StorageDocumentCodecs {
    pub catalog: DocumentCodec<CatalogDocument>,
    pub settings: DocumentCodec<SettingsDocument>,
    pub workspaces: DocumentCodec<WorkspacesDocument>,
}

#[derive(Clone)]
pub struct StudioStorage {
    db: ProductDatabase,
    evaluation_retention: Arc<evaluation_retention::EvaluationRetention>,
    catalog: CatalogStore,
    settings: SettingsStore,
    workspaces: WorkspaceStore,
    thread_persistence: ThreadPersistenceCoordinator,
    attachment_catalogs: AttachmentCatalogStore,
    paths: StudioPaths,
    legacy_retirements: Arc<std::collections::BTreeSet<String>>,
    // A test home lives until the last handle releases its databases and resources.
    _memory_home: Option<Arc<tempfile::TempDir>>,
}

impl StudioStorage {
    pub(crate) fn database(&self) -> &DatabaseConnection {
        self.db.connection()
    }

    pub fn paths(&self) -> &StudioPaths {
        &self.paths
    }

    pub fn catalog(&self) -> &CatalogStore {
        &self.catalog
    }

    pub fn settings_store(&self) -> &SettingsStore {
        &self.settings
    }

    pub fn workspaces(&self) -> &WorkspaceStore {
        &self.workspaces
    }

    pub fn thread_persistence(&self) -> &ThreadPersistenceCoordinator {
        &self.thread_persistence
    }

    pub fn has_legacy_retirement(&self, id: &str) -> bool {
        self.legacy_retirements.contains(id)
    }

    #[cfg(feature = "test-support")]
    pub fn attachment_catalogs_for_test(&self) -> &AttachmentCatalogStore {
        &self.attachment_catalogs
    }

    pub async fn load_attachment_catalog<A>(
        &self,
        thread_id: &str,
        prepare: LegacyUpgrade<'_, A>,
    ) -> Result<AttachmentCatalog<A>>
    where
        A: AttachmentAuthorization
            + serde::de::DeserializeOwned
            + serde::Serialize
            + Clone
            + PartialEq
            + Send
            + Sync,
    {
        self.attachment_catalogs
            .load(self, thread_id, prepare)
            .await
    }

    pub async fn publish_attachments<'a, A>(
        &'a self,
        thread_id: &str,
        prepare: LegacyUpgrade<'a, A>,
        records: Vec<crate::records::AttachmentRecord>,
        authorizations: Vec<A>,
    ) -> Result<Option<AttachmentPublication<'a, A>>>
    where
        A: AttachmentAuthorization
            + serde::de::DeserializeOwned
            + serde::Serialize
            + Clone
            + PartialEq
            + Send
            + Sync,
    {
        self.attachment_catalogs
            .publish(self, thread_id, prepare, records, authorizations)
            .await
    }

    pub async fn thread_delete(&self, root: &str) -> Result<Option<ThreadDeleteOperation>> {
        self.db.thread_delete(root).await
    }

    pub async fn thread_deletes(&self) -> Result<Vec<ThreadDeleteOperation>> {
        list_objects(self.database()).await
    }

    pub async fn save_thread_delete(&self, operation: &ThreadDeleteOperation) -> Result<()> {
        operation.validate_owner(&operation.root_id)?;
        put_object(
            self.database(),
            &operation.root_id,
            operation,
            crate::unix_seconds(),
        )
        .await
    }

    pub async fn ensure_delete_read_allowed(&self, thread_id: &str) -> Result<()> {
        ensure!(
            !self
                .thread_deletes()
                .await?
                .iter()
                .any(|operation| operation.phase != DeletePhase::Sealed
                    && operation.thread_ids.iter().any(|id| id == thread_id)),
            StudioError::new(
                StudioErrorCode::Conflict,
                "会话正在永久删除，历史读取已停止；若删除未完成，请从侧栏重试删除",
                false,
            )
        );
        Ok(())
    }

    pub fn session_resources(&self, thread_id: &str) -> Result<FileResourceStore> {
        Ok(self.resources_at(self.session_resources_dir(thread_id)?))
    }

    pub fn resources_at(&self, root: PathBuf) -> FileResourceStore {
        self.thread_persistence.resources_at(root)
    }

    pub fn forget_resources_at(&self, root: &Path) {
        self.thread_persistence.forget_resources_at(root);
    }

    pub fn session_resources_dir(&self, thread_id: &str) -> Result<PathBuf> {
        Ok(self.registered_session_paths(thread_id)?.resources_dir())
    }

    pub fn session_resources_dir_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> Result<PathBuf> {
        Ok(self.session_paths(workspace_id, thread_id)?.resources_dir())
    }

    pub fn session_scratch_dir_for(&self, workspace_id: &str, thread_id: &str) -> Result<PathBuf> {
        Ok(self.session_paths(workspace_id, thread_id)?.temp_dir())
    }
}

/// A FIFO batch of concrete directory deltas and typed persisted worktree leases.
/// Product-object writes still use SQLite transactions, while directory TOML
/// replays are committed independently. Directory deltas are idempotent and
/// already have their own FIFO retry boundary; keeping their fsync outside a
/// product transaction prevents a slow filesystem from holding the shared
/// SQLite connection.
pub enum DirectoryWrite<'a, Lease> {
    Directory(&'a directory::DirectoryDelta),
    WorktreeLease {
        owner_thread_id: &'a str,
        lease: &'a Lease,
    },
}

impl StudioStorage {
    pub async fn write_directory_batch<'a, Lease: PersistedStudioObject + 'a>(
        &self,
        batch: &[DirectoryWrite<'a, Lease>],
    ) -> Result<()> {
        let mut index = 0;
        while index < batch.len() {
            match &batch[index] {
                DirectoryWrite::Directory(delta) => {
                    // The directory owner has its own idempotent write boundary.
                    // Do not keep the product SQLite connection checked out while
                    // workspace/session manifests and TOML stores fsync.
                    self.persist_directory_summaries(delta).await?;
                    index += 1;
                }
                DirectoryWrite::WorktreeLease { .. } => {
                    // Preserve the original FIFO/atomic boundary for contiguous
                    // lease entries, but never let a directory fsync sit inside it.
                    let transaction = self.database().begin().await?;
                    while index < batch.len() {
                        let DirectoryWrite::WorktreeLease {
                            owner_thread_id,
                            lease,
                        } = &batch[index]
                        else {
                            break;
                        };
                        put_object(&transaction, owner_thread_id, *lease, crate::unix_seconds())
                            .await?;
                        index += 1;
                    }
                    transaction.commit().await?;
                }
            }
        }
        Ok(())
    }

    pub fn evaluations(&self) -> crate::agent_evaluations::AgentEvaluations<'_> {
        crate::agent_evaluations::AgentEvaluations::with_retention(
            self.database(),
            &self.evaluation_retention,
        )
    }

    pub fn acp_file_displays(
        &self,
        rewrite: Option<crate::acp_file_display::RewriteLegacyResources>,
    ) -> crate::acp_file_display::AcpFileDisplays<
        '_,
        impl Fn(&str) -> Result<PathBuf> + Send + Sync + '_,
    > {
        crate::acp_file_display::AcpFileDisplays::new(
            self.database(),
            |id| self.session_resources_dir(id),
            rewrite,
        )
    }

    pub fn host_execution(&self) -> crate::host_execution::HostExecutionStore<'_> {
        crate::host_execution::HostExecutionStore::new(&self.db, self.paths().home())
    }

    pub async fn load_product_object<T: PersistedStudioObject>(
        &self,
        owner: &str,
    ) -> Result<Option<T>> {
        load_object_row::<T>(self.database(), owner)
            .await?
            .map(decode_object)
            .transpose()
    }

    pub async fn list_product_objects<T: PersistedStudioObject>(&self) -> Result<Vec<T>> {
        list_objects(self.database()).await
    }

    pub async fn load_deletion_archive<T: PersistedStudioObject>(
        &self,
        owner: &str,
    ) -> Result<Option<T>> {
        load_deletion_aux(self.database(), owner).await
    }

    pub async fn list_deletion_archives<T: PersistedStudioObject>(&self) -> Result<Vec<T>> {
        list_deletion_aux(self.database()).await
    }

    pub async fn save_product_object<T: PersistedStudioObject>(
        &self,
        owner: &str,
        object: &T,
    ) -> Result<()> {
        put_object(self.database(), owner, object, crate::unix_seconds()).await
    }

    pub async fn commit_agent_close<T: PersistedStudioObject>(
        &self,
        owner: &str,
        record: &T,
    ) -> Result<()> {
        record.validate_owner(owner)?;
        let tx = self.database().begin().await?;
        put_object(&tx, owner, record, crate::unix_seconds()).await?;
        tx.commit().await?;
        Ok(())
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn database_for_test(&self) -> &DatabaseConnection {
        self.database()
    }
}

impl AttachmentCatalogHost for StudioStorage {
    fn catalog_location(&self, thread_id: &str) -> Result<AttachmentCatalogLocation> {
        let session = self.registered_session_paths(thread_id)?;
        Ok(AttachmentCatalogLocation {
            thread_id: session.thread_id().to_owned(),
            root: session.root().to_path_buf(),
            path: session.attachments_catalog(),
            resources: session.resources_dir(),
            data_home: self.paths.home().to_path_buf(),
        })
    }

    fn catalog_session_id(&self, thread_id: &str) -> Result<String> {
        Ok(self
            .catalog()
            .agent_by_thread(thread_id)
            .context("unknown Thread")?
            .session_id)
    }
}

async fn load_legacy_retirements(
    db: &DatabaseConnection,
) -> Result<std::collections::BTreeSet<String>> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Sqlite,
        "SELECT owner_id FROM studio_objects
         WHERE owner_kind='thread' AND object_kind='agentRetirement'",
    ))
    .await?
    .into_iter()
    .map(|row| row.try_get("", "owner_id").map_err(Into::into))
    .collect()
}
