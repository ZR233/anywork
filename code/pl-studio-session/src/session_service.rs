//! Application owner for cold reads, drafts, residency and the single generation table.
mod archive_command;
pub use archive_command::{
    ArchiveAdmission, ArchiveCommandHost, ArchiveGeneration, ArchiveThreadCommandReply,
    StudioArchiveThreadResult, archive_native_work_busy,
};
mod continuation;
mod first_input;
pub use first_input::FirstInputEvidence;
mod delete_command;
pub(crate) use delete_command::unresolved_removal;
pub use delete_command::{
    DeleteGeneration, DeleteHost, DeleteStage, DeleteThreadCommandReply, PrivateDeletionError,
    StudioDeleteThreadResult, deletion_close_reason, deletion_reason, deletion_step,
};
mod lifecycle;
pub use lifecycle::RenameThreadCommandReply;
mod prompt;
mod prompt_submit;
use anyhow::{Context, Result};
pub use lifecycle::{ThreadArchiveSelection, ThreadDeletePublication};
use pl_protocol::ThreadId;
use pl_studio_protocol::{
    CommandEffectPoint, DraftAttachment, SessionDraft, SessionDraftContent, StopThreadRequest,
    StopThreadResponse, StudioError, StudioErrorCode, StudioErrorReason, StudioThreadDirectoryPage,
    Thread, ThreadDirectoryQuery,
};
use pl_studio_storage::{
    history::{HistoryReader, HistoryTurnHead},
    studio_store::StudioStorage,
    thread_delete::ThreadDeleteOperation,
};
pub use prompt_submit::{
    NativeAttachmentBatch, NativeAttachmentPart, NativeAttachmentPreparation,
    NativeAttachmentPublication, NativeAttachmentWrite, NativePromptHost, PromptSkills,
};
use std::{future::Future, path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;

use crate::{
    SessionGeneration, SessionTable, ThreadAssemblyError, WeakSessionTable,
    command_receipts::{command_receipt, resource_stamp, validate_operation_id},
    composer_staging::Operation,
    conversation_store::ConversationRegistry,
    directory_state::StudioDirectoryState,
    interaction_command::{UserThreadAction, ensure_thread_not_archived, ensure_user_root_target},
    records::ThreadRecord,
    residency::ThreadResidency,
    session_draft::{DraftStartRequest, DraftWorkspaceHost, SessionDraftService},
    session_reads::{
        ColdHistoryFormatCheck, NativeActivationRoute, RecoveryReadFacts, SessionReads,
        open_history_database_read_only,
    },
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
    check_history_format: Option<ColdHistoryFormatCheck>,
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

    /// Inspect a live generation without materializing a cold one. A first ACP
    /// association may still be pending and therefore have no published row.
    pub fn resident_session(&self, id: &crate::SessionId) -> Option<G> {
        self.sessions.upgrade()?.get(id)
    }

    pub fn published_member(&self, id: &str) -> Result<Option<crate::records::DirectoryMember>> {
        self.directory.directory_member(id)
    }

    pub fn published_facts(
        &self,
        id: &str,
    ) -> Option<(
        crate::records::SessionDirectoryRecord,
        crate::records::AgentDirectoryRecord,
    )> {
        self.directory.directory_facts(id)
    }

    pub fn directory_row(
        &self,
        id: &str,
    ) -> Result<Option<pl_studio_protocol::SessionDirectoryRow>> {
        Ok(self.directory.read_thread_metadata(id, "")?.row)
    }

    pub fn directory_member_identity(
        &self,
        id: &str,
    ) -> Option<pl_studio_protocol::AgentThreadIdentity> {
        self.directory
            .agent_execution_identity(id)
            .map(|(identity, _, _)| identity)
    }

    pub async fn open_history_reader(&self, id: &str, protocol: u32) -> Result<HistoryReader> {
        self.canonical()
            .open_history_reader(
                id,
                protocol,
                open_history_database_read_only(&self.storage, id, self.check_history_format),
            )
            .await
    }

    pub async fn read_history_turn(
        &self,
        id: &str,
        head: HistoryTurnHead,
    ) -> Result<pl_studio_protocol::Turn> {
        self.canonical()
            .read_history_turn(
                id,
                head,
                open_history_database_read_only(&self.storage, id, self.check_history_format),
            )
            .await
    }

    pub fn weak_table(&self) -> &WeakSessionTable<G> {
        &self.sessions
    }
}

/// Physical Native assembly and its existing recovery/observation publication. Session
/// chooses the identity, ancestry, admission order and whether a member may be retired.
pub trait NativeSessionHost<G>: Send + Sync {
    /// Observe the application's existing readiness publication, without changing it.
    fn runtime_is_ready(&self) -> bool;
    /// Prepare the saved route's native model and instruction package for this exact Core.
    /// The caller keeps the member operation permit and owns all revision/admission checks.
    fn prepare_input_model<'a>(
        &'a self,
        generation: &'a G,
        id: &'a str,
        thread: &'a any_agent::thread::AgentHost,
    ) -> futures::future::BoxFuture<'a, Result<pl_model::config::ResolvedModelRoute>>;
    fn activate<'a>(
        &'a self,
        generation: G,
        identity: crate::members::ThreadActivation,
    ) -> futures::future::BoxFuture<'a, Result<any_agent::thread::AgentHost, ThreadAssemblyError>>;
    fn report_workspace_failure<'a>(
        &'a self,
        record: Thread,
        failure: &'a anyhow::Error,
    ) -> futures::future::BoxFuture<'a, ()>;
    fn reconcile_saved_children<'a>(
        &'a self,
        root: &'a str,
    ) -> futures::future::BoxFuture<'a, Result<()>>;
}

/// Scoped admission permit holding the shared shutdown gate and one workspace's mutex.
pub struct WorkspaceLifecyclePermit {
    _shutdown: tokio::sync::OwnedRwLockReadGuard<()>,
    _workspace: pl_lifecycle::KeyedMutexGuard<String>,
}

/// The application's Session service. It alone owns its one table; adapters may lease it
/// for their specific installation/lifecycle work. Reads never materialize a generation.
pub struct SessionService<G: SessionGeneration> {
    owner_epoch: String,
    reads: Arc<SessionReadLease<G>>,
    table: SessionTable<G>,
    conversations: ConversationRegistry,
    residency: ThreadResidency,
    residency_wake: Arc<tokio::sync::Notify>,
    residency_tasks: tokio_util::task::TaskTracker,
    residency_started: std::sync::atomic::AtomicBool,
    drafts: SessionDraftService,
    draft_workspaces: Arc<dyn DraftWorkspaceHost>,
    shutdown_gate: Arc<tokio::sync::RwLock<()>>,
    workspace_locks: pl_lifecycle::KeyedMutex<String>,
    root_locks: pl_lifecycle::KeyedMutex<String>,
    shutdown: ShutdownLatch,
    native: Arc<dyn NativeSessionHost<G>>,
    prompt_host: Arc<dyn NativePromptHost>,
    config: pl_studio_config::ConfigRuntime,
    current_store: fn(PathBuf, &str) -> crate::conversation_store::StateStore,
}

/// Application assembly supplies already-existing domain and physical resources.
pub struct SessionServiceInputs<G: SessionGeneration> {
    pub owner_epoch: String,
    pub storage: StudioStorage,
    pub directory: StudioDirectoryState,
    pub recovery: Arc<dyn RecoveryReadFacts + Send>,
    pub table: SessionTable<G>,
    pub conversations: ConversationRegistry,
    pub drafts: SessionDraftService,
    pub draft_workspaces: Arc<dyn DraftWorkspaceHost>,
    pub shutdown: ShutdownLatch,
    pub native: Arc<dyn NativeSessionHost<G>>,
    pub prompt_host: Arc<dyn NativePromptHost>,
    pub config: pl_studio_config::ConfigRuntime,
    pub current_store: fn(PathBuf, &str) -> crate::conversation_store::StateStore,
    pub check_history_format: Option<ColdHistoryFormatCheck>,
}

impl<G: SessionGeneration> SessionService<G> {
    pub fn new(inputs: SessionServiceInputs<G>) -> Self {
        let SessionServiceInputs {
            owner_epoch,
            storage,
            directory,
            recovery,
            table,
            conversations,
            drafts,
            draft_workspaces,
            shutdown,
            native,
            prompt_host,
            config,
            current_store,
            check_history_format,
        } = inputs;
        Self {
            owner_epoch,
            reads: Arc::new(SessionReadLease {
                directory,
                storage,
                recovery,
                sessions: table.downgrade(),
                check_history_format,
            }),
            table,
            conversations,
            residency: ThreadResidency::new(),
            residency_wake: Arc::new(tokio::sync::Notify::new()),
            residency_tasks: tokio_util::task::TaskTracker::new(),
            residency_started: std::sync::atomic::AtomicBool::new(false),
            shutdown_gate: Arc::new(tokio::sync::RwLock::new(())),
            workspace_locks: pl_lifecycle::KeyedMutex::new(),
            root_locks: pl_lifecycle::KeyedMutex::new(),
            drafts,
            draft_workspaces,
            shutdown,
            native,
            prompt_host,
            config,
            current_store,
        }
    }

    /// 触发后台受监督的驻留淘汰 worker（合并唤醒，不阻塞调用方，不与调用方取消耦合）。
    pub fn trigger_residency_eviction(&self) {
        if self.shutdown.is_committed() || self.residency.over_capacity().is_empty() {
            return;
        }
        if !self
            .residency_started
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            let residency = self.residency.clone();
            let reads = Arc::clone(&self.reads);
            let draft_workspaces = Arc::clone(&self.draft_workspaces);
            let shutdown = self.shutdown.clone();
            let wake = Arc::clone(&self.residency_wake);
            self.residency_tasks.spawn(async move {
                loop {
                    let notified = wake.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if shutdown.is_committed() {
                        break;
                    }
                    evict_over_capacity(&residency, &reads, &draft_workspaces, &shutdown).await;
                    if shutdown.is_committed() {
                        break;
                    }
                    tokio::select! {
                        biased;
                        () = shutdown.committed() => break,
                        () = &mut notified => {},
                    }
                }
            });
        }
        self.residency_wake.notify_one();
    }

    /// 淘汰超出 LRU 容量且已保存的空闲驻留 actor；未保存时保留内存。
    pub async fn enforce_residency_limit(&self) {
        evict_over_capacity(
            &self.residency,
            &self.reads,
            &self.draft_workspaces,
            &self.shutdown,
        )
        .await;
    }

    /// Restore the owner without global lifecycle admission, then take its own input permit.
    pub async fn prepare_prompt_admission(
        &self,
        id: &str,
        action: UserThreadAction,
        input_id: &str,
    ) -> Result<(
        ThreadRecord,
        any_agent::thread::AgentHost,
        G,
        tokio::sync::OwnedMutexGuard<()>,
    )> {
        self.require_prompt_runtime_ready()?;
        let started = std::time::Instant::now();
        let thread = tokio::select! {
            biased;
            () = self.shutdown.committed() => anyhow::bail!("Studio runtime is closing"),
            thread = self.ensure_thread_owner(id) => thread?,
        };
        let operation_started = std::time::Instant::now();
        let session = self
            .reads
            .resident_for_thread(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        let permit = tokio::select! {
            biased;
            () = self.shutdown.committed() => anyhow::bail!("Studio runtime is closing"),
            permit = session.member_operation(id) => permit,
        };
        tracing::debug!(
            target: "prompt_submission",
            thread_id = id,
            input_id,
            ?action,
            owner_ready_us = operation_started.duration_since(started).as_micros() as u64,
            operation_wait_us = operation_started.elapsed().as_micros() as u64,
            "prompt thread admission acquired"
        );
        let record = self.reads.require_user_root(id, action)?;
        self.validate_prompt_owner(id, &session, &thread)?;
        Ok((record, thread, session, permit))
    }

    pub fn require_prompt_runtime_ready(&self) -> Result<()> {
        anyhow::ensure!(
            self.native.runtime_is_ready(),
            "Studio runtime is not ready"
        );
        Ok(())
    }

    /// Product activation follows saved ancestry and shares the single Thread assembler.
    #[tracing::instrument(target = "thread_preparation", level = "debug", skip_all, fields(thread_id = id))]
    pub async fn ensure_thread_owner(&self, id: &str) -> Result<any_agent::thread::AgentHost> {
        tracing::debug!(
            target: "conversation_work",
            thread_id = id,
            execution_activation = 1,
            "execution owner requested"
        );
        if let Some(session) = self.reads.resident_for_thread(id)
            && let Some(thread) = session.native_thread(id)
        {
            self.require_execution_owner(id, &session)?;
            self.residency.touch(id);
            return Ok(thread);
        }
        let requested_activation = self.reads.canonical().native_activation_identity(id)?;
        // This operation already borrows the owner. Retain only the residency owner, not
        // another full owner clone, across activation/recovery awaits.
        let _activation_pin = self.residency.pin_many([id.to_owned()]);
        let ancestry = self.reads.canonical().native_activation_route(
            requested_activation,
            |id| {
                self.reads
                    .resident_for_thread(id)
                    .and_then(|session| session.native_thread(id))
                    .is_some()
            },
            |identity| {
                self.table
                    .materialize(&identity.session_id)?
                    .retain_directory_identity(identity)
            },
        )?;
        for NativeActivationRoute { identity, record } in ancestry {
            let activated_id = identity.id().to_owned();
            let session = self.table.materialize(&identity.agent.session_id)?;
            // The assembler owns/coalesces preparation. Its waiter need not inline that
            // state alongside the ancestry records and residency protection.
            let assembler_started = std::time::Instant::now();
            tracing::debug!(target: "thread_preparation", thread_id = %activated_id, stage = "assembler", "starting");
            if let Err(error) = self.native.activate(session, identity).await {
                let failure = anyhow::Error::from(error);
                if record.workspace_mode == pl_studio_protocol::ThreadWorkspaceMode::Worktree {
                    self.native
                        .report_workspace_failure(record.into(), &failure)
                        .await;
                }
                return Err(failure);
            }
            tracing::debug!(target: "thread_preparation", thread_id = %activated_id, stage = "assembler", elapsed_ms = assembler_started.elapsed().as_millis() as u64, "completed");
            self.residency.touch(&activated_id);
        }
        // 主会话载入/恢复时就地核对它自己的子成员：中断事实与待决摘要只在各自保存的检查点里
        // 读取并投影到目录，不激活成员、不重建工作区、不发模型请求（design/17）。
        let restored_root = self.reads.canonical().require_directory_thread(id)?;
        if restored_root.parent_thread_id.is_none() {
            self.native.reconcile_saved_children(id).await?;
        }
        self.residency.touch(id);
        self.trigger_residency_eviction();
        let session = self
            .reads
            .resident_for_thread(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?;
        let thread = session
            .native_thread(id)
            .context("Thread activation did not publish its owner")?;
        self.require_execution_owner(id, &session)?;
        Ok(thread)
    }

    // Both hot and newly published owners must still be executable. Internal
    // activation may target children, unlike user input admission below.
    fn require_execution_owner(&self, id: &str, session: &G) -> Result<()> {
        let reads = self.reads.canonical();
        let record = reads.require_directory_thread(id)?;
        reads.require_member_execution(&record.id, &record.workspace_id)?;
        session.require_member_execution_open(id)?;
        Ok(())
    }

    pub fn validate_prompt_owner(
        &self,
        id: &str,
        session: &G,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<()> {
        self.reads.validate_prompt_owner(id, session, thread)
    }

    /// Stops exactly the observed execution of a Thread the user may access.
    ///
    /// The target may be the main session or one member of its agent list: both entries name the
    /// execution they observed, so this does not stop whatever happens to run now. Accepting the
    /// stop pauses the queue and forms the continuation point the interruption leaves behind; the
    /// receipt only proves acceptance, so callers observe the execution leaving the canonical
    /// snapshot before treating the stop as effective.
    ///
    /// # Errors
    /// Rejects an archived target, a stale execution identity and a closed owner.
    pub async fn stop_thread(
        &self,
        thread_id: String,
        request: StopThreadRequest,
    ) -> Result<StopThreadResponse> {
        validate_operation_id(&request.operation_id)?;
        let record = self
            .reads
            .canonical()
            .require_directory_thread(&thread_id)?;
        ensure_thread_not_archived(&record, UserThreadAction::Stop)?;
        let Some(thread) = self
            .reads
            .resident_for_thread(&thread_id)
            .and_then(|session| session.native_thread(&thread_id))
        else {
            // A cold Thread owns no execution, so the observed identity cannot be current.
            return Err(stale_identity(
                StudioErrorReason::StaleExecution,
                "The observed execution is no longer current; reload before stopping",
                serde_json::json!({
                    "threadId": thread_id,
                    "expectedExecutionId": request.expected_execution_id,
                }),
            ));
        };
        let stopped = thread
            .interrupt_execution(request.expected_execution_id.clone())
            .await
            .map_err(|error| match error {
                any_agent::thread::ThreadError::InvalidIdentity => stale_identity(
                    StudioErrorReason::StaleExecution,
                    "The observed execution is no longer current; reload before stopping",
                    serde_json::json!({
                        "threadId": thread_id,
                        "expectedExecutionId": request.expected_execution_id,
                    }),
                ),
                error => anyhow::Error::new(error),
            })?;
        let revision = thread.snapshot().commit_sequence;
        let mut receipt = command_receipt(
            request.operation_id,
            stopped,
            vec![resource_stamp(
                &self.owner_epoch,
                format!("thread-execution:{thread_id}"),
                revision,
            )],
            CommandEffectPoint::Immediate,
            false,
        );
        // The cancellation request was accepted; the target execution and its cleanup must still
        // settle before the stop is effective.
        receipt.effective = false;
        receipt.requires_identity_observation = true;
        Ok(StopThreadResponse {
            thread_id,
            execution_id: request.expected_execution_id,
            stopped,
            receipt,
        })
    }

    /// Seal Session creation and all current generation execution gates before awaiting
    /// Runtime lifecycle work. Does not cancel preparations or close reliable writers.
    pub fn seal_admission(&self) {
        self.shutdown.arm();
        self.drafts.composer_staging.close();
        self.table.seal_admission();
    }

    /// Close actual retained generations and concurrently drain owned draft/input publications.
    /// The application holds its lifecycle permit before invoking this operation.
    pub async fn shutdown(&self) -> crate::shutdown::SessionShutdownReport {
        let (generations, ()) =
            tokio::join!(self.table.join_closes(), self.drafts.close_publications());
        crate::shutdown::SessionShutdownReport::from_generations(generations)
    }

    #[doc(hidden)]
    pub fn session_for_roots(&self, roots: &[String]) -> Result<G, ThreadAssemblyError> {
        let id = crate::session_reads::session_for_roots(&self.reads.directory, roots)?;
        self.table.materialize(&id)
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

    /// Abort queued admissions when the host seals the session table.
    ///
    /// Takes a shared read guard on `shutdown_gate` so independent workspaces and sessions
    /// run concurrently while shutdown's [`Self::wait_for_lifecycle`] still waits for every
    /// admitted operation to finish cleanly.
    pub async fn thread_lifecycle_admission(
        &self,
    ) -> Result<tokio::sync::OwnedRwLockReadGuard<()>> {
        let guard = tokio::select! {
            biased;
            () = self.shutdown.committed() => anyhow::bail!("Studio runtime is closing"),
            guard = self.shutdown_gate.clone().read_owned() => guard,
        };
        anyhow::ensure!(!self.shutdown.is_committed(), "Studio runtime is closing");
        Ok(guard)
    }

    /// Serializes lifecycle mutations within a single workspace while keeping distinct workspaces
    /// completely concurrent.
    pub async fn workspace_lifecycle_admission(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceLifecyclePermit> {
        let shutdown = self.thread_lifecycle_admission().await?;
        let workspace = tokio::select! {
            biased;
            () = self.shutdown.committed() => anyhow::bail!("Studio runtime is closing"),
            guard = self.workspace_locks.lock(workspace_id.to_owned()) => guard,
        };
        anyhow::ensure!(!self.shutdown.is_committed(), "Studio runtime is closing");
        Ok(WorkspaceLifecyclePermit {
            _shutdown: shutdown,
            _workspace: workspace,
        })
    }

    /// Serializes cleanup and commits for one workspace without blocking unrelated workspaces.
    pub async fn serialize_workspace_change<F: Future>(
        &self,
        workspace_id: &str,
        operation: F,
    ) -> F::Output {
        let _shutdown = self.shutdown_gate.read().await;
        let _workspace = self.workspace_locks.lock(workspace_id.to_owned()).await;
        operation.await
    }

    /// Runs cleanup/commit work inside the shared shutdown gate without blocking unrelated sessions.
    pub async fn serialize_directory_change<F: Future>(&self, operation: F) -> F::Output {
        let _guard = self.shutdown_gate.read().await;
        operation.await
    }

    /// Shutdown waits for all admitted lifecycle operations and any background residency eviction
    /// even after new admission has closed.
    pub async fn wait_for_lifecycle(&self) -> tokio::sync::RwLockWriteGuard<'_, ()> {
        self.residency_wake.notify_waiters();
        self.residency_tasks.close();
        self.residency_tasks.wait().await;
        self.shutdown_gate.write().await
    }

    pub(super) async fn lock_workspace(
        &self,
        workspace_id: &str,
    ) -> pl_lifecycle::KeyedMutexGuard<String> {
        self.workspace_locks.lock(workspace_id.to_owned()).await
    }

    pub(super) async fn lock_root(&self, root_id: &str) -> pl_lifecycle::KeyedMutexGuard<String> {
        self.root_locks.lock(root_id.to_owned()).await
    }

    pub fn owner_epoch(&self) -> &str {
        &self.owner_epoch
    }

    pub fn shutdown_committed(&self) -> bool {
        self.shutdown.is_committed()
    }

    pub async fn closing(&self) {
        self.shutdown.committed().await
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

    /// Opens immutable Native History; no Current read, activation or writer flush.
    pub async fn open_history_reader(&self, id: &str, protocol: u32) -> Result<HistoryReader> {
        self.reads.open_history_reader(id, protocol).await
    }

    pub async fn read_history_turn(
        &self,
        id: &str,
        head: HistoryTurnHead,
    ) -> Result<pl_studio_protocol::Turn> {
        self.reads.read_history_turn(id, head).await
    }

    #[doc(hidden)]
    pub fn forget_deleted_persistence(&self, id: &str) -> Result<()> {
        self.conversations
            .forget_deleted(self.reads.storage.thread_persistence(), id)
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

    pub async fn get_or_create_session_draft_for_workspace(
        &self,
        workspace_id: Option<String>,
    ) -> Result<SessionDraft> {
        self.drafts
            .get_or_create_session_draft_for_workspace(
                workspace_id,
                self.shutdown.committed(),
                self.draft_workspaces.clone(),
            )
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

async fn evict_over_capacity<G: SessionGeneration>(
    residency: &ThreadResidency,
    reads: &Arc<SessionReadLease<G>>,
    draft_workspaces: &Arc<dyn DraftWorkspaceHost>,
    shutdown: &ShutdownLatch,
) {
    let candidates = residency.over_capacity();
    if candidates.is_empty() {
        return;
    }
    for thread_id in candidates {
        if shutdown.is_committed() {
            break;
        }
        if residency.is_pinned(&thread_id)
            || draft_workspaces.worktree(&thread_id).is_some_and(|lease| {
                lease.state != pl_studio_storage::worktree_lease::WorktreeLeaseState::Cleaned
            })
        {
            continue;
        }
        let Some(session) = reads.resident_for_thread(&thread_id) else {
            continue;
        };
        match session.evict_idle_native(&thread_id).await {
            Ok(true) => {
                residency.remove(&thread_id);
            }
            Ok(false) => residency.touch(&thread_id),
            Err(error) => {
                tracing::warn!(%thread_id, %error, "idle Thread eviction failed; owner retained")
            }
        }
    }
}

fn stale_identity(
    reason: StudioErrorReason,
    message: &'static str,
    extra: serde_json::Value,
) -> anyhow::Error {
    anyhow::Error::new(
        StudioError::new(StudioErrorCode::Conflict, message, false).with_reason(reason, extra),
    )
}

impl<G: SessionGeneration> SessionReadLease<G> {
    // Always reread: preparation can span a directory change. The root check
    // also rejects archived Threads with the action-specific typed reason.
    fn require_user_root(&self, id: &str, action: UserThreadAction) -> Result<ThreadRecord> {
        let record = self.canonical().require_directory_thread(id)?;
        ensure_user_root_target(&record, action)?;
        Ok(record)
    }

    fn validate_prompt_owner(
        &self,
        id: &str,
        session: &G,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<()> {
        let current = self
            .resident_for_thread(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        if session.incarnation() != current.incarnation()
            || !session
                .native_thread(id)
                .is_some_and(|owner| owner.same_instance(thread))
        {
            return Err(ThreadAssemblyError::Closed.into());
        }
        session.require_member_execution_open(id)?;
        Ok(())
    }
}

/// Only user roots reach this check. Read the saved selector, never the live provider.
fn root_route_revision(
    snapshot: &any_agent::thread::ThreadSnapshot,
    expected: Option<u64>,
) -> Result<u64> {
    let route = crate::model_route::saved(snapshot)?.context("Thread has no saved model route")?;
    if let Some(expected) = expected {
        validate_revision(expected, route.revision)?;
    }
    Ok(route.revision)
}

fn validate_revision(expected: u64, actual: u64) -> Result<()> {
    if expected != actual {
        return Err(
            pl_studio_config::ConfigRuntimeError::StaleRevision { expected, actual }.into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::root_route_revision;
    use crate::model_route::{MODEL_ROUTE_EXTENSION, encode};
    use any_agent::thread::{ThreadSnapshot, extensions::ExtensionRecord};
    use pl_model::config::{AccountId, ModelRouteConfig};

    #[test]
    fn root_route_revision_requires_saved_route_and_rechecks_frozen_revision() {
        let mut snapshot = ThreadSnapshot::default();
        assert!(root_route_revision(&snapshot, None).is_err());
        let model = ModelRouteConfig {
            account_id: AccountId::new("saved").unwrap(),
            model_id: "model".into(),
            effort: None,
        };
        snapshot.extensions.insert(
            MODEL_ROUTE_EXTENSION.into(),
            ExtensionRecord {
                revision: 7,
                payload: encode(&model.into()).unwrap(),
            },
        );
        let frozen = root_route_revision(&snapshot, None).unwrap();
        assert_eq!(frozen, 7);
        assert_eq!(root_route_revision(&snapshot, Some(frozen)).unwrap(), 7);
        snapshot
            .extensions
            .get_mut(MODEL_ROUTE_EXTENSION)
            .unwrap()
            .revision = 8;
        let error = root_route_revision(&snapshot, Some(frozen)).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<pl_studio_config::ConfigRuntimeError>(),
            Some(pl_studio_config::ConfigRuntimeError::StaleRevision {
                expected: 7,
                actual: 8
            })
        ));
    }
}
