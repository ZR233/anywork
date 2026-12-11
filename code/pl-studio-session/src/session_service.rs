//! Application owner for cold reads, drafts, residency and the single generation table.
use anyhow::Result;
use pl_protocol::ThreadId;
use pl_studio_protocol::{
    DraftAttachment, SessionDraft, SessionDraftContent, StudioThreadDirectoryPage, Thread,
    ThreadDirectoryQuery,
};
use pl_studio_storage::{
    resource_store::FileResourceStore, studio_store::StudioStorage,
    thread_delete::ThreadDeleteOperation,
};
use std::{future::Future, path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;

use crate::{
    SessionGeneration, SessionTable, WeakSessionTable,
    composer_staging::Operation,
    conversation_store::{ConversationRegistry, ConversationStore},
    directory_state::StudioDirectoryState,
    residency::ThreadResidency,
    session_draft::{DraftStartRequest, DraftWorkspaceHost, SessionDraftService},
    session_reads::{RecoveryReadFacts, SessionReads},
};

/// The same admission latch is used by draft commands and the application's exit orchestration.
#[derive(Clone, Default)]
pub struct ShutdownLatch {
    committed: tokio_util::sync::CancellationToken,
}

impl ShutdownLatch {
    pub fn arm(&self) {
        self.committed.cancel();
    }

    pub fn is_committed(&self) -> bool {
        self.committed.is_cancelled()
    }

    pub async fn committed(&self) {
        self.committed.cancelled().await;
    }
}

/// The read lease retains the directory/Storage view but never the generation table.
pub struct SessionReadLease<G: SessionGeneration> {
    directory: StudioDirectoryState,
    storage: StudioStorage,
    recovery: Arc<dyn RecoveryReadFacts + Send>,
    sessions: WeakSessionTable<G>,
}

impl<G: SessionGeneration> SessionReadLease<G> {
    pub fn canonical(&self) -> SessionReads<'_> {
        SessionReads::new(&self.directory, &self.storage, self.recovery.as_ref())
    }

    pub async fn query_threads(
        &self,
        query: &ThreadDirectoryQuery,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<StudioThreadDirectoryPage> {
        self.directory.query_threads(query, cursor, limit).await
    }

    pub fn resident_for_thread(&self, thread_id: &str) -> Option<G> {
        self.sessions
            .upgrade()?
            .resident_for_thread(&self.directory, thread_id)
    }

    pub fn weak_table(&self) -> &WeakSessionTable<G> {
        &self.sessions
    }
}

/// The application's Session service. It alone owns its one table; adapters may lease it
/// for their specific installation/lifecycle work. Reads never materialize a generation.
pub struct SessionService<G: SessionGeneration> {
    reads: Arc<SessionReadLease<G>>,
    table: SessionTable<G>,
    conversations: ConversationRegistry,
    residency: ThreadResidency,
    drafts: SessionDraftService,
    draft_workspaces: Arc<dyn DraftWorkspaceHost>,
    shutdown: ShutdownLatch,
}

impl<G: SessionGeneration> SessionService<G> {
    pub fn new(
        storage: StudioStorage,
        directory: StudioDirectoryState,
        recovery: Arc<dyn RecoveryReadFacts + Send>,
        table: SessionTable<G>,
        conversations: ConversationRegistry,
        drafts: SessionDraftService,
        draft_workspaces: Arc<dyn DraftWorkspaceHost>,
        shutdown: ShutdownLatch,
    ) -> Self {
        Self {
            reads: Arc::new(SessionReadLease {
                directory,
                storage,
                recovery,
                sessions: table.downgrade(),
            }),
            table,
            conversations,
            residency: ThreadResidency::new(),
            drafts,
            draft_workspaces,
            shutdown,
        }
    }

    /// A reader can outlive the runtime without prolonging a physical generation.
    #[doc(hidden)]
    pub fn read_lease(&self) -> &Arc<SessionReadLease<G>> {
        &self.reads
    }

    /// Host installation and scoped retirement still borrow this same table.
    #[doc(hidden)]
    pub fn table(&self) -> &SessionTable<G> {
        &self.table
    }

    #[doc(hidden)]
    pub fn residency(&self) -> &ThreadResidency {
        &self.residency
    }

    #[doc(hidden)]
    pub fn draft_scope_lock(&self) -> &Arc<tokio::sync::Mutex<()>> {
        self.drafts.scope_lock()
    }

    /// Read metadata from the live directory, or from saved catalog only when the row is absent.
    pub async fn read_thread(&self, thread_id: &str) -> Result<Thread> {
        self.reads.canonical().read_thread(thread_id)
    }

    /// Read directory membership across projects without activating any of them.
    pub async fn query_threads(
        &self,
        query: &ThreadDirectoryQuery,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<StudioThreadDirectoryPage> {
        self.reads.query_threads(query, cursor, limit).await
    }

    pub async fn list_threads_page(
        &self,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<StudioThreadDirectoryPage> {
        self.reads
            .directory
            .read_thread_directory_page(cursor, limit)
            .await
    }

    /// Read a registered projection if its current owner still exists. No writer is opened.
    pub fn resident_conversation(&self, thread_id: &str) -> Option<Arc<ConversationStore>> {
        self.conversations.resident(thread_id)
    }

    pub fn session_resources(&self, thread_id: &str) -> Result<FileResourceStore> {
        self.reads.storage.session_resources(thread_id)
    }

    #[doc(hidden)]
    pub async fn run_draft_command<T: Send + 'static>(
        &self,
        command: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        self.drafts
            .run_command(self.shutdown.committed(), command)
            .await
    }

    #[doc(hidden)]
    pub async fn retire_deleted_session_scope(
        &self,
        deletion: &ThreadDeleteOperation,
    ) -> Result<()> {
        self.drafts.retire_deleted_session_scope(deletion).await
    }

    pub async fn get_or_create_session_draft(&self) -> Result<SessionDraft> {
        self.drafts
            .get_or_create_session_draft(self.shutdown.committed(), self.draft_workspaces.clone())
            .await
    }

    pub async fn save_session_draft(
        &self,
        id: ThreadId,
        expected_revision: u64,
        content: SessionDraftContent,
    ) -> Result<SessionDraft> {
        self.drafts
            .save_session_draft(self.shutdown.committed(), id, expected_revision, content)
            .await
    }

    /// The already authorized source is read by its original transport.
    pub async fn add_session_draft_attachments<F>(
        &self,
        id: ThreadId,
        expected_revision: u64,
        operation: Operation,
        count: usize,
        retain: impl FnOnce(PathBuf, CancellationToken) -> F + Send + 'static,
    ) -> Result<SessionDraft>
    where
        F: Future<Output = Result<Vec<DraftAttachment>>> + Send + 'static,
    {
        self.drafts
            .add_session_draft_attachments(
                self.shutdown.committed(),
                id,
                expected_revision,
                operation,
                count,
                retain,
            )
            .await
    }

    pub async fn remove_session_draft_attachment(
        &self,
        id: ThreadId,
        expected_revision: u64,
        attachment_id: String,
    ) -> Result<SessionDraft> {
        self.drafts
            .remove_session_draft_attachment(
                self.shutdown.committed(),
                id,
                expected_revision,
                attachment_id,
            )
            .await
    }

    pub async fn read_session_draft_attachment(
        &self,
        id: ThreadId,
        attachment_id: String,
    ) -> Result<Vec<u8>> {
        self.drafts
            .read_session_draft_attachment(self.shutdown.committed(), id, attachment_id)
            .await
    }

    pub async fn reopen_session_draft(&self, request: DraftStartRequest) -> Result<SessionDraft> {
        self.drafts
            .reopen_session_draft(
                self.shutdown.committed(),
                self.draft_workspaces.clone(),
                request,
            )
            .await
    }

    pub async fn discard_session_draft(&self, id: ThreadId, expected_revision: u64) -> Result<()> {
        self.drafts
            .discard_session_draft(self.shutdown.committed(), id, expected_revision)
            .await
    }
}
