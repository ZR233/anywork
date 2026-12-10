use pl_studio_storage::studio_store::StudioStorage;
use std::path::PathBuf;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};

use crate::history::HistoryStore;
use crate::studio::storage::history_migration::prepare_history;
use crate::studio::storage::state::{StateStore, state_store};

pub(crate) mod acp_file_display;
pub(crate) mod agent_close;

pub(crate) mod attachment;

pub(in crate::studio) mod directory;
mod error;
pub(in crate::studio) mod host_execution;
mod lifecycle;
pub(in crate::studio) mod object;
pub(in crate::studio) use pl_studio_storage::studio_store::ProjectRow;
pub(super) mod schema;
pub(in crate::studio) mod session_layout;
pub(in crate::studio) mod settings;
mod thread;
pub(in crate::studio) mod thread_archive;
pub(in crate::studio) mod thread_delete;
pub(crate) mod thread_preparation;
pub(in crate::studio) mod workspaces;

// Session's weak projection registry remains local. The product state and all its write gates
// are held by StudioStorage, never duplicated here.
use crate::studio::conversation_store::ConversationStore;

#[derive(Clone)]
pub struct StudioStore {
    product: StudioStorage,
    conversations: Arc<Mutex<BTreeMap<String, Weak<ConversationStore>>>>,
}

impl std::ops::Deref for StudioStore {
    type Target = StudioStorage;

    fn deref(&self) -> &Self::Target {
        &self.product
    }
}

pub use error::{SessionLayoutMigrationFailed, StudioDatabaseError};
impl StudioStore {
    /// The product persistence owner behind this handle; directory write-behind commits use it
    /// directly instead of routing through this session-projection handle.
    pub(crate) fn product(&self) -> &StudioStorage {
        &self.product
    }

    /// Reads current-format Current for this Thread without migrating or consulting History.
    pub(crate) async fn load_current_read_only(
        &self,
        thread: &crate::Thread,
    ) -> anyhow::Result<Option<any_agent::thread::current::ThreadCurrent>> {
        self.state_for(&thread.workspace_id, &thread.id)?
            .load_current()
            .await
    }

    fn from_product(product: StudioStorage) -> Self {
        Self {
            product,
            conversations: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn database(&self) -> &sea_orm::DatabaseConnection {
        self.product.database_for_test()
    }

    fn active_conversation(&self, thread_id: &str) -> Option<Arc<ConversationStore>> {
        let mut conversations = self
            .conversations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = conversations.get(thread_id).and_then(Weak::upgrade);
        if active.is_none() {
            conversations.remove(thread_id);
        }
        active
    }

    pub(in crate::studio) fn forget_deleted_persistence(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<()> {
        self.thread_persistence().forget_deleted(thread_id, || {
            self.conversations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(thread_id);
        })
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
        self.thread_persistence()
            .open_history_writer(
                thread_id,
                || self.ensure_delete_read_allowed(thread_id),
                async {
                    let session = self.session_paths(workspace_id, thread_id)?;
                    let path = session.history_database();
                    Box::pin(prepare_history(
                        &path,
                        session.root(),
                        thread_id,
                        #[cfg(feature = "history-migration")]
                        self.thread_persistence(),
                    ))
                    .await?;
                    Ok(path)
                },
            )
            .await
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
        let _maintenance = self.thread_persistence().history_maintenance().await;
        self.ensure_delete_read_allowed(thread_id).await?;
        let session = self.session_paths(workspace_id, thread_id)?;
        prepare_history(&session.history_database(), session.root(), thread_id).await
    }

    /// Runs maintenance for a saved conversation without opening a history writer.
    pub(crate) async fn prepare_conversation_history(&self, thread_id: &str) -> anyhow::Result<()> {
        let _maintenance = self.thread_persistence().history_maintenance().await;
        self.ensure_delete_read_allowed(thread_id).await?;
        let session = self.registered_session_paths(thread_id)?;
        // A History-disabled build must reject before Current maintenance can write.
        #[cfg(not(feature = "history-migration"))]
        prepare_history(&session.history_database(), session.root(), thread_id).await?;
        // Cold metadata reads Current even when History is already current or absent.
        // Prepare it under its own writer admission before exposing the read-only feed.
        self.thread_persistence()
            .upgrade_current_for_recovery(thread_id, session.root().to_path_buf())
            .await?;
        #[cfg(feature = "history-migration")]
        if self
            .thread_persistence()
            .shared_history(thread_id)
            .is_none()
        {
            Box::pin(prepare_history(
                &session.history_database(),
                session.root(),
                thread_id,
                self.thread_persistence(),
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
        pl_studio_session::session_reads::open_native_history(
            self.product(),
            thread_id,
            false,
            self.open_history_database_read_only(thread_id),
        )
        .await
    }

    pub(crate) async fn open_committed_history_reader(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<crate::history::HistoryReader> {
        pl_studio_session::session_reads::open_native_history(
            self.product(),
            thread_id,
            true,
            self.open_history_database_read_only(thread_id),
        )
        .await
    }

    pub(in crate::studio) async fn open_history_database_read_only(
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

    #[cfg(test)]
    pub(in crate::studio) fn observed_conversation_store_for_test(
        &self,
        id: &str,
    ) -> Option<Arc<ConversationStore>> {
        self.conversations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .and_then(Weak::upgrade)
    }

    pub(crate) async fn conversation_store(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<std::sync::Arc<crate::studio::conversation_store::ConversationStore>> {
        if let Some(active) = self.active_conversation(thread_id) {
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
        if let Some(active) = self.active_conversation(thread_id) {
            return Ok(active);
        }
        let state = self.state_for(workspace_id, thread_id)?;
        let session = crate::studio::conversation_store::ConversationStore::new(
            self.history_for(workspace_id, thread_id).await?,
            state,
            self.thread_persistence().clone(),
        )?;
        let mut conversations = self
            .conversations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = conversations.get(thread_id).and_then(Weak::upgrade) {
            return Ok(active);
        }
        conversations.retain(|_, session| session.strong_count() > 0);
        conversations.insert(thread_id.to_owned(), Arc::downgrade(&session));
        Ok(session)
    }

    pub(crate) fn state_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<StateStore> {
        Ok(state_store(
            self.session_paths(workspace_id, thread_id)?
                .root()
                .to_path_buf(),
            thread_id,
        ))
    }

    pub(in crate::studio) async fn deletion_storage_admission(
        &self,
    ) -> tokio::sync::RwLockWriteGuard<'_, ()> {
        self.thread_persistence().history_maintenance().await
    }

    /// 一条 ACP 接入专属的空探测工作目录；只由稳定接入 ID 派生，不使用用户项目。
    pub(crate) fn acp_probe_dir(&self, account_id: &str) -> anyhow::Result<PathBuf> {
        self.paths().acp_probe_dir(account_id)
    }

    /// 官方 ACP server 安装根；下载/staging/已发布安装共用同一产品路径入口。
    pub(crate) fn acp_servers_root(&self) -> PathBuf {
        self.paths().acp_servers_root()
    }
}
