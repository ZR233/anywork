use pl_studio_storage::product_database::ProductDatabase;
use sea_orm::DatabaseConnection;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use crate::history::{HistoryLimits, HistoryStore};
use crate::studio::paths::StudioPaths;
use crate::studio::storage::coordinator::ThreadPersistenceCoordinator;
use crate::studio::storage::history_migration::prepare_history;
use crate::studio::storage::{calls::CallsStore, state::StateStore};
use pl_studio_storage::resource_store::FileResourceStore;

pub(crate) mod acp_file_display;
pub(crate) mod agent_close;
pub(crate) mod agent_evaluations;
pub(crate) mod attachment;
pub(in crate::studio) mod catalog;
pub(in crate::studio) mod directory;
mod error;
pub(in crate::studio) mod host_execution;
mod lifecycle;
pub(in crate::studio) mod object;
mod project;
pub(in crate::studio) use project::ProjectRow;
pub(super) mod schema;
pub(in crate::studio) mod session_layout;
pub(in crate::studio) mod settings;
mod thread;
pub(in crate::studio) mod thread_archive;
pub(in crate::studio) mod thread_delete;
pub(crate) mod thread_preparation;
pub(in crate::studio) mod workspaces;

#[derive(Clone)]
pub struct StudioStore {
    db: ProductDatabase,
    calls: CallsStore,
    catalog: crate::studio::catalog::CatalogStore,
    settings: settings::SettingsStore,
    workspaces: workspaces::WorkspaceStore,
    thread_persistence: ThreadPersistenceCoordinator,
    attachment_catalogs: pl_studio_storage::attachments::AttachmentCatalogStore,
    history_admission: std::sync::Arc<tokio::sync::RwLock<()>>,
    paths: StudioPaths,
    session_resource_stores: Arc<Mutex<HashMap<PathBuf, FileResourceStore>>>,
    legacy_retirements: std::sync::Arc<std::collections::BTreeSet<String>>,
    // Only the in-memory test store owns a temporary home. Drop recycles it after the
    // database fields above have closed their files.
    _memory_home: Option<std::sync::Arc<tempfile::TempDir>>,
}

pub use error::{SessionLayoutMigrationFailed, StudioDatabaseError};
impl StudioStore {
    /// Reads current-format Current for this Thread without migrating or consulting History.
    pub(crate) async fn load_current_read_only(
        &self,
        thread: &crate::Thread,
    ) -> anyhow::Result<Option<any_agent::thread::current::ThreadCurrent>> {
        self.state_for(&thread.workspace_id, &thread.id)?
            .load_current()
            .await
    }

    pub(crate) fn database(&self) -> &DatabaseConnection {
        self.db.connection()
    }

    pub(crate) fn paths(&self) -> &StudioPaths {
        &self.paths
    }

    /// 轻量会话目录摘要事实源；首屏/分页/搜索只读取这里。
    pub(in crate::studio) fn catalog(&self) -> &crate::studio::catalog::CatalogStore {
        &self.catalog
    }

    pub(in crate::studio) fn settings_store(&self) -> &settings::SettingsStore {
        &self.settings
    }

    /// Admits or reuses a history writer. Cold queries must use `open_history_reader`.
    pub(crate) async fn history(&self, thread_id: &str) -> anyhow::Result<HistoryStore> {
        let session = self.registered_session_paths(thread_id)?;
        self.history_for(session.workspace_id(), thread_id).await
    }

    /// Writer admission for an explicit Workspace + Thread, including unpublished child Threads.
    pub(crate) async fn history_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<HistoryStore> {
        self.ensure_delete_read_allowed(thread_id).await?;
        if let Some(shared) = self.thread_persistence.shared_history(thread_id) {
            return Ok(shared);
        }
        let _maintenance = self.history_admission.write().await;
        self.ensure_delete_read_allowed(thread_id).await?;
        if let Some(shared) = self.thread_persistence.shared_history(thread_id) {
            return Ok(shared);
        }
        let session = self.session_paths(workspace_id, thread_id)?;
        let path = session.history_database();
        Box::pin(prepare_history(
            &path,
            session.root(),
            thread_id,
            #[cfg(feature = "history-migration")]
            &self.thread_persistence,
        ))
        .await?;
        let opened = HistoryStore::open(&path, thread_id, HistoryLimits::default()).await?;
        Ok(self
            .thread_persistence
            .install_shared_history(thread_id, &opened))
    }

    /// Recovery only enters writer admission if there is a saved History.
    pub(crate) async fn prepare_history_for_recovery(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<bool> {
        // First-input preparation already owns validated Workspace/Thread paths.
        // Its directory entry is committed only after the open succeeds.
        let session = self.session_paths(workspace_id, thread_id)?;
        if !tokio::fs::try_exists(session.history_database()).await? {
            pl_studio_migration::history::inspect_history(
                &session.history_database(),
                thread_id,
                session.root(),
            )
            .await?;
            if tokio::fs::try_exists(session.root().join("state.toml")).await? {
                anyhow::bail!(
                    "legacy TOML checkpoint in {} requires upgrading through an earlier release; original files preserved",
                    session.root().display()
                );
            }
            return Ok(false);
        }
        // Writer admission revalidates the source under its own gate.
        drop(self.history_for(workspace_id, thread_id).await?);
        Ok(true)
    }

    #[cfg(not(feature = "history-migration"))]
    pub(crate) async fn require_history_migration_available(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<()> {
        let _maintenance = self.history_admission.write().await;
        self.ensure_delete_read_allowed(thread_id).await?;
        let session = self.session_paths(workspace_id, thread_id)?;
        prepare_history(&session.history_database(), session.root(), thread_id).await
    }

    /// Runs maintenance for a saved conversation without opening a history writer.
    pub(crate) async fn prepare_conversation_history(&self, thread_id: &str) -> anyhow::Result<()> {
        let _maintenance = self.history_admission.write().await;
        self.ensure_delete_read_allowed(thread_id).await?;
        let session = self.registered_session_paths(thread_id)?;
        // A History-disabled build must reject before Current maintenance can write.
        #[cfg(not(feature = "history-migration"))]
        prepare_history(&session.history_database(), session.root(), thread_id).await?;
        // Cold metadata reads Current even when History is already current or absent.
        // Prepare it under its own writer admission before exposing the read-only feed.
        self.thread_persistence
            .upgrade_current_for_recovery(thread_id, session.root().to_path_buf())
            .await?;
        #[cfg(feature = "history-migration")]
        if self.thread_persistence.shared_history(thread_id).is_none() {
            Box::pin(prepare_history(
                &session.history_database(),
                session.root(),
                thread_id,
                &self.thread_persistence,
            ))
            .await?;
        }
        Ok(())
    }

    /// Opens an existing history without preparing or migrating storage.
    pub(crate) async fn open_history_reader(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<crate::history::HistoryReader> {
        self.ensure_delete_read_allowed(thread_id).await?;
        if let Some(history) = self.thread_persistence.shared_history(thread_id) {
            return Ok(history.reader());
        }
        let _maintenance = self.history_admission.write().await;
        if let Some(history) = self.thread_persistence.shared_history(thread_id) {
            return Ok(history.reader());
        }
        self.open_history_database_read_only(thread_id).await
    }

    pub(crate) async fn open_committed_history_reader(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<crate::history::HistoryReader> {
        let _maintenance = self.history_admission.write().await;
        self.open_history_database_read_only(thread_id).await
    }

    async fn open_history_database_read_only(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<crate::history::HistoryReader> {
        self.ensure_delete_read_allowed(thread_id).await?;
        let paths = self.registered_session_paths(thread_id)?;
        let path = paths.history_database();
        // Keep missing-with-journal distinct from NotFound in cold feeds, too.
        #[cfg(not(feature = "history-migration"))]
        prepare_history(&path, paths.root(), thread_id).await?;
        if !tokio::fs::try_exists(&path).await? {
            return Err(crate::StudioError::new(
                crate::StudioErrorCode::NotFound,
                "Thread history database does not exist",
                false,
            )
            .into());
        }
        crate::history::HistoryStore::open_reader(
            path,
            thread_id,
            crate::history::HistoryLimits::default(),
        )
        .await
        .map_err(anyhow::Error::from)
    }

    pub(crate) async fn conversation_store(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<std::sync::Arc<crate::studio::conversation_store::ConversationStore>> {
        if let Some(active) = self.thread_persistence.conversation_store(thread_id) {
            return Ok(active);
        }
        let paths = self.registered_session_paths(thread_id)?;
        self.conversation_store_for(paths.workspace_id(), thread_id)
            .await
    }

    pub(crate) async fn conversation_store_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<std::sync::Arc<crate::studio::conversation_store::ConversationStore>> {
        if let Some(active) = self.thread_persistence.conversation_store(thread_id) {
            return Ok(active);
        }
        let state = self.state_for(workspace_id, thread_id)?;
        let session = crate::studio::conversation_store::ConversationStore::new(
            self.history_for(workspace_id, thread_id).await?,
            state,
            self.thread_persistence.clone(),
        )?;
        Ok(self
            .thread_persistence
            .install_conversation_store(thread_id, session))
    }

    pub(crate) fn state_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<StateStore> {
        Ok(StateStore::new(
            self.session_paths(workspace_id, thread_id)?
                .root()
                .to_path_buf(),
            thread_id,
        ))
    }

    pub(crate) fn calls(&self) -> &CallsStore {
        &self.calls
    }

    pub(crate) fn thread_persistence(&self) -> &ThreadPersistenceCoordinator {
        &self.thread_persistence
    }

    pub(in crate::studio) async fn deletion_storage_admission(
        &self,
    ) -> tokio::sync::RwLockWriteGuard<'_, ()> {
        self.history_admission.write().await
    }

    /// 一条 ACP 接入专属的空探测工作目录；只由稳定接入 ID 派生，不使用用户项目。
    pub(crate) fn acp_probe_dir(&self, account_id: &str) -> anyhow::Result<PathBuf> {
        self.paths.acp_probe_dir(account_id)
    }

    /// 官方 ACP server 安装根；下载/staging/已发布安装共用同一产品路径入口。
    pub(crate) fn acp_servers_root(&self) -> PathBuf {
        self.paths.acp_servers_root()
    }

    /// 每会话资源（工具持久化媒体等）根目录；与附件 blob 根同属一个会话目录。
    pub(crate) fn session_resources(&self, thread_id: &str) -> anyhow::Result<FileResourceStore> {
        Ok(self.resources_at(self.session_resources_dir(thread_id)?))
    }

    pub(crate) fn resources_at(&self, root: PathBuf) -> FileResourceStore {
        let mut stores = self
            .session_resource_stores
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        stores
            .entry(root.clone())
            .or_insert_with(|| FileResourceStore::new(root))
            .clone()
    }

    pub(crate) fn forget_resources_at(&self, root: &std::path::Path) {
        self.session_resource_stores
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(root);
    }

    pub(crate) fn session_resources_dir(&self, thread_id: &str) -> anyhow::Result<PathBuf> {
        Ok(self.registered_session_paths(thread_id)?.resources_dir())
    }

    pub(crate) fn session_resources_dir_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<PathBuf> {
        Ok(self.session_paths(workspace_id, thread_id)?.resources_dir())
    }

    pub(crate) fn session_scratch_dir_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<PathBuf> {
        Ok(self.session_paths(workspace_id, thread_id)?.temp_dir())
    }
}

// Legacy Task persistence tests were removed with the fixed Task runtime.
