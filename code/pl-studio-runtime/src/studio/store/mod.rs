use pl_studio_storage::studio_store::StudioStorage;

use crate::history::HistoryStore;
use crate::studio::storage::history_migration::prepare_history;
use crate::studio::storage::state::{StateStore, state_store};

pub(crate) mod acp_file_display;
pub(crate) mod agent_close;

pub(crate) mod attachment;

pub(in crate::studio) mod host_execution;
mod lifecycle;
pub(in crate::studio) use pl_studio_storage::studio_store::ProjectRow;
pub(super) mod schema;
pub(in crate::studio) mod settings;
mod thread;
pub(in crate::studio) mod thread_archive;
pub(crate) mod thread_preparation;
pub(in crate::studio) mod workspaces;

// Session's weak projection registry remains local. The product state and all its write gates
// are held by StudioStorage, never duplicated here.
use pl_studio_session::conversation_store::{ConversationRegistry, ConversationStore};

#[derive(Clone)]
pub struct StudioStore {
    product: StudioStorage,
    conversations: ConversationRegistry,
}

pub use pl_studio_storage::product_database::StudioDatabaseError;
pub use pl_studio_storage::studio_store::SessionLayoutMigrationFailed;
impl StudioStore {
    /// The product persistence owner behind this handle; directory write-behind commits use it
    /// directly instead of routing through this session-projection handle.
    pub(crate) fn product(&self) -> &StudioStorage {
        &self.product
    }

    pub(crate) fn conversation_registry(&self) -> &ConversationRegistry {
        &self.conversations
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

    /// Admits or reuses a history writer. Cold queries must use `open_history_reader`.
    pub(crate) async fn history(&self, thread_id: &str) -> anyhow::Result<HistoryStore> {
        let session = self.product().registered_session_paths(thread_id)?;
        self.history_for(session.workspace_id(), thread_id).await
    }

    /// Writer admission for an explicit Workspace + Thread, including unpublished child Threads.
    pub(crate) async fn history_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<HistoryStore> {
        self.product()
            .thread_persistence()
            .open_history_writer(
                thread_id,
                || self.product().ensure_delete_read_allowed(thread_id),
                async {
                    let session = self.product().session_paths(workspace_id, thread_id)?;
                    let path = session.history_database();
                    Box::pin(prepare_history(
                        &path,
                        session.root(),
                        thread_id,
                        #[cfg(feature = "history-migration")]
                        self.product().thread_persistence(),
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
        let session = self.product().session_paths(workspace_id, thread_id)?;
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
        let _maintenance = self
            .product()
            .thread_persistence()
            .history_maintenance()
            .await;
        self.product().ensure_delete_read_allowed(thread_id).await?;
        let session = self.product().session_paths(workspace_id, thread_id)?;
        prepare_history(&session.history_database(), session.root(), thread_id).await
    }

    /// Runs maintenance for a saved conversation without opening a history writer.
    pub(crate) async fn prepare_conversation_history(&self, thread_id: &str) -> anyhow::Result<()> {
        let _maintenance = self
            .product()
            .thread_persistence()
            .history_maintenance()
            .await;
        self.product().ensure_delete_read_allowed(thread_id).await?;
        let session = self.product().registered_session_paths(thread_id)?;
        // A History-disabled build must reject before Current maintenance can write.
        #[cfg(not(feature = "history-migration"))]
        prepare_history(&session.history_database(), session.root(), thread_id).await?;
        // Cold metadata reads Current even when History is already current or absent.
        // Prepare it under its own writer admission before exposing the read-only feed.
        self.product()
            .thread_persistence()
            .upgrade_current_for_recovery(thread_id, session.root().to_path_buf())
            .await?;
        #[cfg(feature = "history-migration")]
        if self
            .product()
            .thread_persistence()
            .shared_history(thread_id)
            .is_none()
        {
            Box::pin(prepare_history(
                &session.history_database(),
                session.root(),
                thread_id,
                self.product().thread_persistence(),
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

    async fn open_history_database_read_only(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<crate::history::HistoryReader> {
        pl_studio_session::session_reads::open_history_database_read_only(
            self.product(),
            thread_id,
            cold_history_format_check(),
        )
        .await
    }

    /// The caller already holds the coordinator's History replacement fence.
    pub(in crate::studio) async fn open_fenced_history_reader(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<crate::history::HistoryReader> {
        self.product().ensure_delete_read_allowed(thread_id).await?;
        if let Some(shared) = self
            .product()
            .thread_persistence()
            .shared_history(thread_id)
        {
            return Ok(shared.reader());
        }
        self.open_history_database_read_only(thread_id).await
    }

    #[cfg(test)]
    pub(in crate::studio) fn observed_conversation_store_for_test(
        &self,
        id: &str,
    ) -> Option<std::sync::Arc<ConversationStore>> {
        self.conversations.resident(id)
    }

    pub(crate) async fn conversation_store(
        &self,
        thread_id: &str,
    ) -> anyhow::Result<std::sync::Arc<ConversationStore>> {
        if let Some(active) = self.conversations.resident(thread_id) {
            return Ok(active);
        }
        let paths = self.product().registered_session_paths(thread_id)?;
        self.conversation_store_for(paths.workspace_id(), thread_id)
            .await
    }

    pub(crate) async fn conversation_store_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<std::sync::Arc<ConversationStore>> {
        self.conversations
            .open(
                thread_id,
                self.product().thread_persistence(),
                || self.state_for(workspace_id, thread_id),
                self.history_for(workspace_id, thread_id),
            )
            .await
    }

    pub(crate) fn state_for(
        &self,
        workspace_id: &str,
        thread_id: &str,
    ) -> anyhow::Result<StateStore> {
        Ok(state_store(
            self.product()
                .session_paths(workspace_id, thread_id)?
                .root()
                .to_path_buf(),
            thread_id,
        ))
    }
}

/// Only the cropped build needs to distinguish a missing current History DB from an
/// unsupported legacy format. The enabled build still never migrates from a cold reader.
pub(in crate::studio) fn cold_history_format_check()
-> Option<pl_studio_session::session_reads::ColdHistoryFormatCheck> {
    #[cfg(feature = "history-migration")]
    {
        None
    }
    #[cfg(not(feature = "history-migration"))]
    {
        Some(|path, root, id| Box::pin(prepare_history(path, root, id)))
    }
}
