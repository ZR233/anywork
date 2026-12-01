use sea_orm::DatabaseConnection;
use std::path::PathBuf;

use crate::history::{HistoryLimits, HistoryStore};
use crate::studio::paths::StudioPaths;
use crate::studio::storage::coordinator::ThreadPersistenceCoordinator;
use crate::studio::storage::{calls::CallsStore, state::StateStore};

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
    db: DatabaseConnection,
    calls: CallsStore,
    catalog: crate::studio::catalog::CatalogStore,
    settings: settings::SettingsStore,
    workspaces: workspaces::WorkspaceStore,
    thread_persistence: ThreadPersistenceCoordinator,
    attachment_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    history_admission: std::sync::Arc<tokio::sync::RwLock<()>>,
    paths: StudioPaths,
    legacy_retirements: std::sync::Arc<std::collections::BTreeSet<String>>,
    // Only the in-memory test store owns a temporary home. Drop recycles it after the
    // database fields above have closed their files.
    _memory_home: Option<std::sync::Arc<tempfile::TempDir>>,
}

pub use error::{SessionLayoutMigrationFailed, StudioDatabaseError};
impl StudioStore {
    /// Prepares an existing Current in memory while preserving the saved document.
    pub(crate) async fn load_current_read_only(
        &self,
        thread: &crate::Thread,
    ) -> anyhow::Result<Option<any_agent::thread::current::ThreadCurrent>> {
        self.state_for(&thread.workspace_id, &thread.id)?
            .load_current_read_only()
            .await
    }

    pub(crate) fn database(&self) -> &DatabaseConnection {
        &self.db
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

    /// 打开一个 Thread 的 history 句柄。
    ///
    /// 冷读（分页、按身份读条目、Turn 页）只读打开**已存在**的库并校验 schema、Thread 与
    /// 数据库身份，绝不创建目录/数据库或执行 schema 变更；只有显式写入（历史 writer 的
    /// commit/reserve 或迁移 export）才会创建并升级它。打开句柄本身不做 IO，用完即随句柄释放，
    /// 因此不存在无界连接缓存，也不会在启动时 eager 建库。
    ///
    /// 该 Thread 已有活跃 writer 持有者时返回**同一个**权威句柄：reader 与 writer 复用同一份
    /// 数据库身份与初始化状态，冷读会等待本句柄 writer 完成建表与 identity meta，而不是在新库
    /// `connect(mode=rwc)` 刚创建文件后就把它当成损坏库。没有活跃持有者时，新打开的句柄立刻
    /// 登记进弱引用表，让并发 reader 与随后的 writer 共用同一初始化锁；最后一位持有者释放后
    /// 弱表回收，不会留下永不过期的强缓存。不存在的库继续读成空且不被创建。
    pub(crate) async fn history(&self, thread_id: &str) -> anyhow::Result<HistoryStore> {
        let session = self.registered_session_paths(thread_id)?;
        self.history_for(session.workspace_id(), thread_id).await
    }

    /// Explicit Workspace + Thread history handle for tests and child prepare before catalog
    /// publication. Cold reads still do not create the database file.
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
        if !tokio::fs::try_exists(&path).await? {
            let state = self.state_for(workspace_id, thread_id)?;
            // Only the named maintenance boundary may import a v2 TOML-only session. The
            // presence of Current prevents import. Its reader owns decoding and validation.
            if !tokio::fs::try_exists(
                session
                    .root()
                    .join(crate::agent_host::current_file::CURRENT_FILE_NAME),
            )
            .await?
                && state.legacy_checkpoint().await?.is_some()
            {
                self.thread_persistence
                    .retire_history_for_upgrade(thread_id)
                    .await?;
                let legacy =
                    crate::studio::storage::history::HistoryStore::open(&path, thread_id).await?;
                let imported = state.legacy_prepare(&legacy).await;
                let closed = legacy.close_for_deletion().await;
                imported?;
                closed?;
            }
        }
        if tokio::fs::try_exists(&path).await? {
            self.upgrade_existing_history(&session, thread_id).await?;
        }
        let opened = HistoryStore::open(&path, thread_id, HistoryLimits::default()).await?;
        Ok(self
            .thread_persistence
            .install_shared_history(thread_id, &opened))
    }

    /// Runs maintenance for a saved conversation without opening a history writer.
    pub(crate) async fn prepare_conversation_history(&self, thread_id: &str) -> anyhow::Result<()> {
        let _maintenance = self.history_admission.write().await;
        self.ensure_delete_read_allowed(thread_id).await?;
        let session = self.registered_session_paths(thread_id)?;
        // Cold metadata reads Current even when History is already current or absent.
        // Prepare it under its own writer admission before exposing the read-only feed.
        self.thread_persistence
            .upgrade_current_for_recovery(thread_id, session.root().to_path_buf())
            .await?;
        if self.thread_persistence.shared_history(thread_id).is_some() {
            return Ok(());
        }
        if tokio::fs::try_exists(session.history_database()).await? {
            self.upgrade_existing_history(&session, thread_id).await?;
        }
        Ok(())
    }

    // Both callers hold the history admission gate, so deletion and writer admission cannot race
    // with checking the source and running the upgrade.
    async fn upgrade_existing_history(
        &self,
        session: &super::paths::SessionPaths,
        thread_id: &str,
    ) -> anyhow::Result<()> {
        let path = session.history_database();
        if crate::history::requires_history_upgrade(&path, thread_id, session.root()).await? {
            self.thread_persistence
                .retire_history_for_upgrade(thread_id)
                .await?;
        }
        crate::history::upgrade_history(&path, thread_id, session.root()).await?;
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
        )
        .with_legacy_calls(self.calls.clone())
        .with_persistence(self.thread_persistence.clone()))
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

    pub(super) fn attachment_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.attachment_lock
    }

    /// Temporary attachment-draft root derived from the canonical Studio layout.
    pub(crate) fn attachment_drafts_dir(&self) -> PathBuf {
        self.paths.attachment_drafts_dir()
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
