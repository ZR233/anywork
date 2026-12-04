use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::studio::records::SessionDirectoryRecord;
use crate::studio::worktree::worktree_lease::WorktreeLease;
use crate::studio::{
    StudioStartNewThreadRequest, StudioStartNewThreadResponse, StudioStore,
    StudioSubmitPromptOptions, ThreadPreparationObserver, ThreadPreparationStage, WorkspaceRecord,
};

mod direct;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftStartRequest {
    #[schema(value_type = String)]
    pub thread_id: ThreadId,
    pub workspace_id: String,
    pub expected_revision: u64,
    pub operation_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "phase",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DraftStartState {
    Frozen,
    WorkspacePrepared {
        workspace_path: String,
    },
    Promoted,
    BackendOpening,
    BackendRejected {
        error: crate::AcpBusinessFailure,
    },
    BackendReady {
        reference: crate::AcpSessionReference,
    },
    Published,
    InputDispatching,
    Settled {
        receipt: Box<StudioStartNewThreadResponse>,
    },
    NativeNeedsInput {
        thread: Box<crate::studio::ThreadRecord>,
        error: StudioError,
    },
    AcpSettled {
        target: crate::AcpSessionTarget,
        receipt: crate::AcpComposerReceipt,
    },
    AcpNeedsInput {
        thread_id: String,
        error: crate::AcpBusinessFailure,
    },
}

impl DraftStartState {
    fn is_handoff_terminal(&self) -> bool {
        matches!(
            self,
            Self::Settled { .. }
                | Self::NativeNeedsInput { .. }
                | Self::AcpSettled { .. }
                | Self::AcpNeedsInput { .. }
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Journal {
    request: DraftStartRequest,
    root: FrozenRoot,
    #[serde(default)]
    acp_reference: Option<crate::AcpSessionReference>,
    #[serde(default)]
    acp_session: Option<crate::studio::records::SessionDirectoryRecord>,
    #[serde(default)]
    workspace_path: Option<String>,
    #[serde(default)]
    retry_input_consumed: bool,
    state: DraftStartState,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio::runtime) struct FrozenRoot {
    pub identity: AgentThreadIdentity,
    pub created_at: i64,
    pub delegation: crate::DelegationSettings,
}

impl FrozenRoot {
    /// Write or validate the manifest at the frozen Thread's root, regardless
    /// of how the backend builds its directory record.
    pub(in crate::studio::runtime) async fn prepare_manifest(
        &self,
        store: &StudioStore,
        session: &SessionDirectoryRecord,
    ) -> Result<()> {
        store
            .prepare_root_session_manifest(&self.identity.thread_id, session)
            .await
    }
}

pub(in crate::studio::runtime) struct DraftStart {
    paths: StudioPaths,
    request: DraftStartRequest,
    source: PathBuf,
    target: PathBuf,
    finished: CancellationToken,
    outcome: std::sync::OnceLock<StartOutcome>,
    fingerprint: Option<String>,
    scope_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    pub(in crate::studio::runtime) cancellation: CancellationToken,
}

pub(in crate::studio::runtime) type RunningStarts =
    Arc<Mutex<std::collections::HashMap<ThreadId, Arc<DraftStart>>>>;

type StartOutcome = Result<Box<dyn std::any::Any + Send + Sync>, Arc<anyhow::Error>>;

fn shared_start_error(error: Arc<anyhow::Error>) -> anyhow::Error {
    if let Some(error) = error.downcast_ref::<crate::AcpBusinessFailure>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<StudioError>() {
        return error.clone().into();
    }
    crate::error_mapping::shared_runtime_error(error)
}

enum StartClaim {
    New(RunningStart),
    Existing(Arc<DraftStart>),
}

struct RunningStart {
    running: RunningStarts,
    start: Arc<DraftStart>,
}

impl Drop for RunningStart {
    fn drop(&mut self) {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.start.request.thread_id);
        self.start.finished.cancel();
    }
}

impl DraftStart {
    pub(super) fn bind(paths: StudioPaths, request: DraftStartRequest) -> Result<Self> {
        let source = paths.draft_session_dir(&request.thread_id)?;
        let target = paths
            .session_paths(&request.workspace_id, request.thread_id.as_str())?
            .root()
            .to_owned();
        Ok(Self {
            paths,
            request,
            source,
            target,
            finished: CancellationToken::new(),
            outcome: std::sync::OnceLock::new(),
            fingerprint: None,
            scope_lock: None,
            cancellation: CancellationToken::new(),
        })
    }

    pub(in crate::studio::runtime) async fn update_preparation<T: Send + 'static>(
        self: &Arc<Self>,
        operation: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let _scope = match &self.scope_lock {
            Some(lock) => Some(lock.lock().await),
            None => None,
        };
        let start = self.clone();
        tokio::task::spawn_blocking(move || operation(&start)).await?
    }

    pub(super) fn root(&self) -> Result<&Path> {
        match self.directory_presence()? {
            (true, false) => Ok(&self.source),
            (false, true) => Ok(&self.target),
            _ => Err(StudioError::new(
                StudioErrorCode::Conflict,
                "The first input directories are missing or overlap. Check the saved session draft.",
                false,
            ).into()),
        }
    }

    pub(super) fn directory_presence(&self) -> Result<(bool, bool)> {
        validate_path(&self.paths, &self.source)?;
        validate_path(&self.paths, &self.target)?;
        Ok((self.source.try_exists()?, self.target.try_exists()?))
    }

    fn journal(&self) -> Result<Option<Journal>> {
        let path = self.root()?.join("first-input.json");
        let journal = read_json::<Journal>(&self.paths, &path)?;
        if let Some(journal) = &journal {
            ensure!(
                journal.request == self.request
                    && journal.root.identity == self.read_draft()?.identity,
                StudioError::new(
                    StudioErrorCode::Conflict,
                    "first input identity differs",
                    false
                )
            );
        }
        Ok(journal)
    }

    pub(super) fn is_settled(&self) -> Result<bool> {
        Ok(self
            .journal()?
            .is_some_and(|journal| journal.state.is_handoff_terminal()))
    }

    pub(in crate::studio::runtime) fn is_before_input(&self) -> Result<bool> {
        Ok(self
            .journal()?
            .is_some_and(|journal| matches!(journal.state, DraftStartState::Published)))
    }

    pub(super) fn can_abandon(&self) -> Result<bool> {
        Ok(self.root()? == self.target
            && self.journal()?.is_some_and(|journal| {
                matches!(
                    journal.state,
                    DraftStartState::Promoted
                        | DraftStartState::BackendRejected { .. }
                        | DraftStartState::BackendOpening
                        | DraftStartState::InputDispatching
                )
            }))
    }

    pub(super) fn read_draft(&self) -> Result<SessionDraft> {
        read_draft_at(
            &self.paths,
            &self.root()?.join("draft.json"),
            &self.request.thread_id,
        )
    }

    fn direct_request(&self) -> Result<Option<String>> {
        read_json(&self.paths, &self.root()?.join("direct-input.json"))
    }

    fn retained_input(&self, draft: SessionDraft) -> crate::StudioPromptInput {
        let store = FileResourceStore::new(self.target.join("resources"));
        crate::StudioPromptInput {
            input_id: self.request.operation_id.clone(),
            text: draft.content.text,
            attachments: draft
                .attachments
                .into_iter()
                .map(|attachment| ComposerAttachmentSource::Retained {
                    store: store.clone(),
                    reference: attachment.resource,
                    filename: attachment.filename,
                })
                .collect(),
        }
    }

    fn begin(&self, defaults: crate::DelegationSettings) -> Result<FrozenRoot> {
        self.check_cancelled()?;
        let draft = self.read_draft()?;
        ensure!(
            draft.content.workspace_id.as_deref() == Some(self.request.workspace_id.as_str())
                && draft.revision == self.request.expected_revision,
            StudioError::new(
                StudioErrorCode::StaleRevision,
                "start differs from saved draft",
                false
            )
        );
        let scope = if self.direct_request()?.is_none() {
            let scope = active_scope(&self.paths, &self.request.thread_id)?;
            ensure!(
                !scope.discarding
                    && !scope.reopening
                    && scope
                        .start
                        .as_ref()
                        .is_none_or(|request| request == &self.request),
                StudioError::new(
                    StudioErrorCode::Busy,
                    "another first input operation owns the draft",
                    true
                )
            );
            Some(scope)
        } else {
            None
        };
        if let Some(journal) = self.journal()?.filter(|journal| journal.can_prepare()) {
            return Ok(journal.root);
        }
        let first = Journal {
            request: self.request.clone(),
            root: FrozenRoot {
                identity: draft.identity,
                created_at: crate::studio::ids::unix_seconds(),
                delegation: crate::DelegationSettings {
                    mode: draft.content.delegation_mode.unwrap_or(defaults.mode),
                    preference: draft
                        .content
                        .delegation_preference
                        .unwrap_or(defaults.preference),
                },
            },
            acp_reference: None,
            acp_session: None,
            workspace_path: None,
            retry_input_consumed: false,
            state: DraftStartState::Frozen,
        };
        ensure!(
            self.root()? == self.source,
            "cannot freeze a promoted draft"
        );
        if let Some(mut scope) = scope {
            scope.start = Some(self.request.clone());
            write_json(&self.paths, &self.paths.draft_scope_file()?, &scope)?;
        }
        write_json(&self.paths, &self.source.join("first-input.json"), &first)?;
        Ok(first.root)
    }

    pub(in crate::studio::runtime) fn check_cancelled(&self) -> Result<()> {
        ensure!(
            !self.cancellation.is_cancelled(),
            StudioError::new(
                StudioErrorCode::Cancelled,
                "first input was cancelled",
                false,
            )
        );
        Ok(())
    }

    pub(in crate::studio::runtime) async fn promote(
        self: &Arc<Self>,
        workspace_path: &str,
    ) -> Result<()> {
        let workspace_path = workspace_path.to_owned();
        self.update_preparation(move |start| {
            if let Some(saved) = start.prepared_workspace()? {
                ensure!(saved == workspace_path, "prepared workspace path changed");
            }
            if start.root()? == start.target {
                return start.advance(DraftStartState::Promoted);
            }
            start.advance(DraftStartState::WorkspacePrepared { workspace_path })?;
            let parent = start
                .target
                .parent()
                .context("session directory has no parent")?;
            validate_path(&start.paths, &start.target)?;
            std::fs::create_dir_all(parent)?;
            pl_tool::workspace::move_owned_path(&start.source, &start.target)?;
            start.advance(DraftStartState::Promoted)
        })
        .await
    }

    pub(in crate::studio::runtime) fn prepared_workspace(&self) -> Result<Option<String>> {
        Ok(self.journal()?.and_then(|journal| match journal.state {
            DraftStartState::WorkspacePrepared { workspace_path } => Some(workspace_path),
            _ => journal.workspace_path,
        }))
    }

    pub(in crate::studio::runtime) fn release_unprepared(&self) -> Result<()> {
        if self.direct_request()?.is_some() {
            return Ok(());
        }
        let mut scope = active_scope(&self.paths, &self.request.thread_id)?;
        ensure!(
            scope.start.as_ref() == Some(&self.request)
                && self.root()? == self.source
                && self
                    .journal()?
                    .is_some_and(|journal| journal.is_unprepared()),
            "first input already has workspace obligations"
        );
        std::fs::remove_file(self.source.join("first-input.json"))?;
        scope.start = None;
        write_json(&self.paths, &self.paths.draft_scope_file()?, &scope)
    }

    pub(in crate::studio::runtime) fn release_unprepared_if_frozen(&self) -> Result<()> {
        if self
            .journal()?
            .is_some_and(|journal| journal.is_unprepared())
        {
            self.release_unprepared()?;
        }
        Ok(())
    }

    pub(super) fn can_reopen(&self) -> Result<bool> {
        Ok(self.root()? == self.target
            && self.journal()?.is_some_and(|journal| {
                matches!(journal.state, DraftStartState::BackendRejected { .. })
                    && journal.acp_reference.is_none()
            }))
    }

    pub(super) fn finish_reopen(&self, mut scope: DraftScope) -> Result<SessionDraft> {
        let root = self.root()?;
        let manifest = self
            .paths
            .session_paths(&self.request.workspace_id, self.request.thread_id.as_str())?
            .session_manifest();
        let manifest_name = manifest.file_name().context("session manifest name")?;
        if root == self.target {
            ensure!(
                self.can_reopen()?,
                "first input still has a remote association"
            );
            pl_tool::workspace::move_owned_path(&self.target, &self.source)?;
        }
        remove_if_present(&self.source.join(manifest_name))?;
        remove_if_present(&self.source.join("first-input.json"))?;
        let mut draft = self.read_draft()?;
        if draft.revision == self.request.expected_revision {
            save_edit(&self.paths, &mut draft)?;
        } else {
            ensure!(
                self.request.expected_revision.checked_add(1) == Some(draft.revision),
                "draft revision changed during reopen"
            );
        }
        scope.start = None;
        scope.reopening = false;
        scope.reopen_workspace = None;
        write_json(&self.paths, &self.paths.draft_scope_file()?, &scope)?;
        Ok(draft)
    }

    pub(in crate::studio::runtime) fn advance(&self, state: DraftStartState) -> Result<()> {
        let mut journal = self.journal()?.context("first input journal is missing")?;
        if let DraftStartState::BackendReady { reference } = &state {
            journal.acp_reference = Some(reference.clone());
        }
        if let DraftStartState::WorkspacePrepared { workspace_path } = &state {
            journal.workspace_path = Some(workspace_path.clone());
        }
        journal.state = state;
        write_json(
            &self.paths,
            &self.root()?.join("first-input.json"),
            &journal,
        )
    }

    pub(in crate::studio::runtime) async fn commit_state(
        self: &Arc<Self>,
        state: DraftStartState,
    ) -> Result<()> {
        self.update_preparation(move |start| {
            let terminal = state.is_handoff_terminal();
            start.advance(state)?;
            if terminal {
                start.finish_handoff();
            }
            Ok(())
        })
        .await
    }

    fn finish_handoff(&self) {
        if self.scope_lock.is_some()
            && let Err(error) = retire_scope_if_matches(&self.paths, &self.request)
        {
            // The formal receipt is already durable. Preserve it and allow an exact
            // operation replay to finish the interrupted handoff without resending.
            tracing::warn!(thread_id = %self.request.thread_id,
                operation_id = %self.request.operation_id, %error,
                "Could not persist the completed first input's scope handoff");
        }
    }

    pub(in crate::studio::runtime) fn begin_acp_open(
        &self,
        session: crate::studio::records::SessionDirectoryRecord,
    ) -> Result<()> {
        let mut journal = self.journal()?.context("first input journal is missing")?;
        ensure!(
            matches!(journal.state, DraftStartState::Promoted),
            "ACP draft was not promoted"
        );
        journal.acp_session = Some(session);
        journal.state = DraftStartState::BackendOpening;
        write_json(
            &self.paths,
            &self.root()?.join("first-input.json"),
            &journal,
        )
    }

    pub(in crate::studio::runtime) fn reject_acp_open(
        &self,
        error: crate::AcpBusinessFailure,
    ) -> Result<()> {
        let journal = self.journal()?.context("first input journal is missing")?;
        if matches!(
            journal.state,
            DraftStartState::BackendOpening | DraftStartState::Promoted
        ) && journal.acp_reference.is_none()
        {
            self.advance(DraftStartState::BackendRejected { error })?;
        }
        Ok(())
    }

    pub(in crate::studio::runtime) fn publish_acp(
        &self,
        reference: crate::AcpSessionReference,
    ) -> Result<()> {
        let mut journal = self.journal()?.context("first input journal is missing")?;
        ensure!(
            journal.acp_session.is_some()
                && journal
                    .acp_reference
                    .as_ref()
                    .is_none_or(|existing| existing == &reference),
            "published ACP association differs from the first input journal",
        );
        journal.acp_reference = Some(reference);
        journal.state = DraftStartState::Published;
        write_json(
            &self.paths,
            &self.root()?.join("first-input.json"),
            &journal,
        )
    }
}

impl Journal {
    fn is_unprepared(&self) -> bool {
        match &self.state {
            DraftStartState::Frozen => true,
            DraftStartState::WorkspacePrepared { workspace_path } => {
                std::fs::symlink_metadata(workspace_path)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            }
            _ => false,
        }
    }

    fn can_prepare(&self) -> bool {
        matches!(
            self.state,
            DraftStartState::Frozen
                | DraftStartState::WorkspacePrepared { .. }
                | DraftStartState::Promoted
                | DraftStartState::BackendRejected { .. }
        )
    }
}

impl StudioRuntime {
    /// Freeze the exact draft revision before preparing its business workspace.
    /// Any returned worktree lease is durable; the backend's execution owner
    /// confirms activation separately. Promotion has its own progress boundary.
    pub(in crate::studio::runtime) async fn prepare_first_input_workspace(
        &self,
        draft: &Arc<DraftStart>,
        defaults: crate::DelegationSettings,
        project: &WorkspaceRecord,
        mode: ThreadWorkspaceMode,
        report: &(impl Fn(ThreadPreparationStage, Option<&str>, Option<&str>) + Send + Sync),
    ) -> Result<(FrozenRoot, String, Option<WorktreeLease>)> {
        let root = draft
            .update_preparation(move |start| start.begin(defaults))
            .await?;
        let started = std::time::Instant::now();
        let (path, lease) = self
            .prepare_first_workspace(
                project,
                root.identity.thread_id.as_str(),
                mode,
                report,
                draft,
            )
            .await?;
        tracing::debug!(target: "thread_preparation", stage = "workspace", elapsed_ms = started.elapsed().as_millis() as u64, "completed");
        Ok((root, path, lease))
    }

    async fn admit_first_input(
        &self,
        thread_id: &ThreadId,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let admission = self.thread_lifecycle_admission().await?;
        if let Some(deletion) = self.store.thread_delete(thread_id.as_str()).await? {
            use crate::studio::store::thread_delete::DeletePhase;
            return Err(if matches!(
                deletion.phase,
                DeletePhase::DataDeleted | DeletePhase::Published
            ) {
                StudioError::not_found("session")
            } else {
                StudioError::new(
                    StudioErrorCode::Busy,
                    "Session deletion is in progress",
                    true,
                )
            }
            .into());
        }
        Ok(admission)
    }

    fn claim_first_input(&self, start: Arc<DraftStart>) -> Result<StartClaim> {
        use std::collections::hash_map::Entry;
        let mut running = self
            .draft_start
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match running.entry(start.request.thread_id.clone()) {
            Entry::Occupied(entry) => {
                let current = entry.get();
                ensure!(
                    current.request == start.request,
                    StudioError::new(
                        StudioErrorCode::Busy,
                        "another first input is running",
                        true,
                    )
                );
                ensure!(
                    current.fingerprint == start.fingerprint,
                    StudioError::new(
                        StudioErrorCode::Conflict,
                        "first input request content changed",
                        false,
                    )
                );
                Ok(StartClaim::Existing(current.clone()))
            }
            Entry::Vacant(entry) => {
                entry.insert(start.clone());
                Ok(StartClaim::New(RunningStart {
                    running: self.draft_start.clone(),
                    start,
                }))
            }
        }
    }

    async fn run_first_input<T: Clone + Send + Sync + 'static>(
        &self,
        start: Arc<DraftStart>,
        command: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let claim = {
            let _admission = self.admit_first_input(&start.request.thread_id).await?;
            self.claim_first_input(start)?
        };
        match claim {
            StartClaim::New(owner) => {
                self.composer_staging
                    .spawn_publication(async move {
                        match command.await {
                            Ok(value) => {
                                let shared: Box<dyn std::any::Any + Send + Sync> =
                                    Box::new(value.clone());
                                let _ = owner.start.outcome.set(Ok(shared));
                                Ok(value)
                            }
                            Err(error) => {
                                let error = Arc::new(error);
                                let _ = owner.start.outcome.set(Err(error.clone()));
                                Err(shared_start_error(error))
                            }
                        }
                    })?
                    .await?
            }
            StartClaim::Existing(attempt) => {
                attempt.finished.cancelled().await;
                match attempt
                    .outcome
                    .get()
                    .context("first input owner stopped before returning its result")?
                {
                    Ok(value) => value
                        .downcast_ref::<T>()
                        .cloned()
                        .context("first input result type changed"),
                    Err(error) => Err(shared_start_error(error.clone())),
                }
            }
        }
    }

    /// The original frozen input of a published session that still needs user input.
    pub async fn read_session_retry_input(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<SessionDraft>> {
        let studio = self.clone();
        tokio::task::spawn_blocking(move || {
            let Some(start) = studio.published_draft_start(&thread_id)? else {
                return Ok(None);
            };
            let Some(journal) = start.journal()? else {
                return Ok(None);
            };
            if journal.retry_input_consumed
                || !matches!(
                    journal.state,
                    DraftStartState::NativeNeedsInput { .. }
                        | DraftStartState::AcpNeedsInput { .. }
                )
            {
                return Ok(None);
            }
            let mut draft = start.read_draft()?;
            draft.active_start = Some(journal.request);
            Ok(Some(draft))
        })
        .await?
    }

    fn published_draft_start(&self, thread_id: &ThreadId) -> Result<Option<DraftStart>> {
        let Some((session, _)) = self
            .agent_facility
            .product_events
            .directory_facts(thread_id.as_str())
        else {
            return Ok(None);
        };
        if session.archived || session.last_user_message_at.is_some() {
            return Ok(None);
        }
        let paths = self.store.paths();
        let root = paths.session_paths(&session.workspace_id, thread_id.as_str())?;
        let Some(journal) = read_json::<Journal>(paths, &root.root().join("first-input.json"))?
        else {
            return Ok(None);
        };
        ensure!(
            journal.request.thread_id == *thread_id
                && journal.request.workspace_id == session.workspace_id,
            "the first input does not belong to this published session"
        );
        DraftStart::bind(paths.clone(), journal.request).map(Some)
    }

    pub async fn discard_session_retry_input(
        &self,
        thread_id: ThreadId,
        operation_id: String,
    ) -> Result<()> {
        Self::validate_operation_id(&operation_id)?;
        let studio = self.clone();
        self.run_draft_command(async move {
            tokio::task::spawn_blocking(move || {
                studio.consume_session_retry_input(&thread_id, Some(&operation_id))
            })
            .await?
        })
        .await
    }

    fn consume_session_retry_input(
        &self,
        thread_id: &ThreadId,
        expected_operation: Option<&str>,
    ) -> Result<()> {
        let Some(start) = self.published_draft_start(thread_id)? else {
            return Ok(());
        };
        let Some(mut journal) = start.journal()? else {
            return Ok(());
        };
        ensure!(
            expected_operation.is_none_or(|operation| journal.request.operation_id == operation),
            StudioError::new(
                StudioErrorCode::StaleRevision,
                "the original input operation changed",
                false
            )
        );
        if !journal.retry_input_consumed
            && matches!(
                journal.state,
                DraftStartState::NativeNeedsInput { .. } | DraftStartState::AcpNeedsInput { .. }
            )
        {
            journal.retry_input_consumed = true;
            write_json(
                &start.paths,
                &start.root()?.join("first-input.json"),
                &journal,
            )?;
        }
        Ok(())
    }

    pub(in crate::studio::runtime) async fn finish_session_retry_input(&self, thread_id: &str) {
        let studio = self.clone();
        let thread_id = thread_id.to_owned();
        let result = tokio::task::spawn_blocking(move || -> Result<()> {
            studio.consume_session_retry_input(&ThreadId::new(thread_id)?, None)
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::warn!("unable to record consumption of a rejected first input");
        }
    }

    pub(in crate::studio::runtime) fn ensure_first_input_admission(
        &self,
        thread_id: &str,
        first: Option<&DraftStart>,
    ) -> Result<()> {
        let running = self
            .draft_start
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        ensure!(
            !running
                .values()
                .find(|start| start.request.thread_id.as_str() == thread_id)
                .is_some_and(|start| {
                    !first.is_some_and(|first| std::ptr::eq(first, start.as_ref()))
                }),
            StudioError::new(
                StudioErrorCode::Busy,
                "first input is being submitted",
                true
            )
        );
        Ok(())
    }

    /// Requests cancellation of the admitted operation. The journal and its
    /// receipt remain authoritative about whether any side effect occurred.
    pub fn cancel_session_draft_start(&self, request: &DraftStartRequest) -> bool {
        let running = self
            .draft_start
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(start) = running
            .get(&request.thread_id)
            .filter(|start| &start.request == request)
        else {
            return false;
        };
        start.cancellation.cancel();
        true
    }

    async fn reconcile_draft_start(
        &self,
        start: &Arc<DraftStart>,
        journal: Journal,
    ) -> Result<DraftStartState> {
        let known_reference = journal.acp_reference.clone().or_else(|| {
            if !matches!(
                journal.state,
                DraftStartState::BackendOpening | DraftStartState::Published
            ) {
                return None;
            }
            let (session, agent) = self
                .agent_facility
                .product_events
                .directory_facts(journal.root.identity.thread_id.as_str())?;
            if session.session_id != journal.root.identity.session_id.as_str()
                || agent.agent_id != journal.root.identity.agent_id.as_str()
            {
                return None;
            }
            match agent.backend {
                crate::AgentBackend::Acp { reference } => Some(reference),
                _ => None,
            }
        });
        if matches!(
            journal.state,
            DraftStartState::BackendOpening
                | DraftStartState::BackendReady { .. }
                | DraftStartState::Published
        ) && let (Some(session), Some(reference)) = (&journal.acp_session, &known_reference)
        {
            let thread_id = journal.root.identity.thread_id.to_string();
            let _admission = self.thread_lifecycle_admission().await?;
            let events = &self.agent_facility.product_events;
            if let Some((current, agent)) = events.directory_facts(&thread_id) {
                ensure!(
                    current.session_id == session.session_id
                        && agent.agent_id == journal.root.identity.agent_id.as_str()
                        && matches!(&agent.backend, crate::AgentBackend::Acp { reference: active } if active == reference),
                    "published ACP association differs from the first input journal"
                );
            } else {
                self.ensure_project_thread_admission_open(&session.workspace_id)?;
                events
                    .commit_directory(crate::studio::store::directory::DirectoryDelta {
                        session_upserts: vec![session.clone()],
                        agent_upserts: vec![crate::studio::records::AgentDirectoryRecord {
                            agent_id: journal.root.identity.agent_id.to_string(),
                            session_id: journal.root.identity.session_id.to_string(),
                            parent_agent_id: None,
                            thread_id: thread_id.clone(),
                            role: crate::config::ROOT_AGENT_ROUTE_KEY.into(),
                            title: None,
                            backend: crate::AgentBackend::Acp {
                                reference: reference.clone(),
                            },
                            explicitly_closed: false,
                            created_at: session.created_at,
                            updated_at: session.updated_at,
                        }],
                        ..Default::default()
                    })
                    .await?;
            }
            let state = DraftStartState::AcpNeedsInput {
                thread_id,
                error: crate::AcpBusinessFailure {
                    kind: crate::AcpBusinessFailureKind::NotReady,
                    message: "The original ACP session was recovered. Review its configuration before sending the saved input.".into(),
                    rpc_code: None,
                    rpc_data: None,
                    auth_methods: Vec::new(),
                },
            };
            start.publish_acp(reference.clone())?;
            start.commit_state(state.clone()).await?;
            return Ok(state);
        }
        if matches!(journal.state, DraftStartState::Published) {
            return self
                .recover_native_before_input(start, &journal.root.identity)
                .await?
                .context("published first input is missing its native session");
        }
        if !matches!(journal.state, DraftStartState::InputDispatching) {
            if journal.state.is_handoff_terminal() {
                start
                    .update_preparation(|start| {
                        start.finish_handoff();
                        Ok(())
                    })
                    .await?;
            }
            return Ok(journal.state);
        }
        let thread_id = journal.root.identity.thread_id.as_str();
        let Some((session, agent)) = self
            .agent_facility
            .product_events
            .directory_facts(thread_id)
        else {
            return Ok(journal.state);
        };
        ensure!(
            session.session_id == journal.root.identity.session_id.as_str()
                && agent.agent_id == journal.root.identity.agent_id.as_str()
                && session.workspace_id == journal.request.workspace_id,
            "published first input identity differs from the journal"
        );
        if let Some(reference) = &journal.acp_reference {
            ensure!(
                matches!(&agent.backend, crate::AgentBackend::Acp { reference: active } if active == reference),
                "published ACP association differs from the first input journal"
            );
            if let Some((target, receipt)) = self.read_acp_first_input_receipt(
                &journal.root.identity,
                &journal.request.operation_id,
            )? {
                let state = DraftStartState::AcpSettled { target, receipt };
                start.commit_state(state.clone()).await?;
                return Ok(state);
            }
            return Ok(journal.state);
        }
        let Some(thread) = self.find_owned_thread(thread_id)? else {
            return Ok(journal.state);
        };
        let accepted = self.session_of(thread_id).and_then(|session| {
            session.observed_thread(thread_id).and_then(|thread| {
                thread
                    .snapshot()
                    .inputs
                    .iter()
                    .find(|input| input.input.id == journal.request.operation_id)
                    .map(|input| input.accepted_sequence)
            })
        });
        let accepted = match accepted {
            Some(cursor) => Some(cursor),
            None => self
                .store
                .load_current_read_only(&crate::Thread::from(thread.clone()))
                .await?
                .and_then(|current| {
                    current
                        .state
                        .inputs
                        .iter()
                        .find(|record| record.input.id == journal.request.operation_id)
                        .map(|record| record.accepted_sequence)
                }),
        };
        let accepted = match accepted {
            Some(cursor) => Some(cursor),
            None => {
                self.native_acceptance_from_history(thread_id, &journal.request.operation_id)
                    .await?
            }
        };
        let Some(cursor) = accepted else {
            return Ok(journal.state);
        };
        let state = DraftStartState::Settled {
            receipt: Box::new(StudioStartNewThreadResponse {
                thread,
                submission: crate::studio::StudioSubmitPromptResponse {
                    thread_id: thread_id.to_owned(),
                    input_id: journal.request.operation_id,
                    cursor,
                },
            }),
        };
        start.commit_state(state.clone()).await?;
        Ok(state)
    }

    async fn native_acceptance_from_history(
        &self,
        thread_id: &str,
        input_id: &str,
    ) -> Result<Option<u64>> {
        use crate::history::{EventPayloadEnvelope, HistoryDemand, HistoryEventKind};

        let reader = match self.store.open_history_reader(thread_id).await {
            Ok(reader) => reader,
            Err(error)
                if error
                    .downcast_ref::<StudioError>()
                    .is_some_and(|error| error.code == StudioErrorCode::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let result = reader
            .original_for_entity(
                input_id.to_owned(),
                None,
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: 1024 * 1024,
                },
            )
            .await;
        reader.close().await;
        let Some(event) = result? else {
            return Ok(None);
        };
        if event.kind != HistoryEventKind::InputAccepted
            || !matches!(event.source, Some(crate::ChatSourceId::Input { input_id: id }) if id == input_id)
        {
            return Ok(None);
        }
        let envelope: EventPayloadEnvelope = serde_json::from_str(&event.payload_json)?;
        Ok(envelope
            .data
            .get("acceptedSequence")
            .and_then(serde_json::Value::as_u64))
    }

    async fn recover_native_before_input(
        &self,
        start: &Arc<DraftStart>,
        identity: &AgentThreadIdentity,
    ) -> Result<Option<DraftStartState>> {
        let Some((session, agent)) = self
            .agent_facility
            .product_events
            .directory_facts(identity.thread_id.as_str())
        else {
            return Ok(None);
        };
        ensure!(
            session.session_id == identity.session_id.as_str()
                && session.workspace_id == start.request.workspace_id
                && agent.agent_id == identity.agent_id.as_str()
                && matches!(agent.backend, crate::AgentBackend::Native { .. }),
            "published members cannot repeat first input preparation"
        );
        let thread = self
            .find_owned_thread(identity.thread_id.as_str())?
            .context("published draft thread is unavailable")?;
        let state = DraftStartState::NativeNeedsInput {
            thread: Box::new(thread),
            error: StudioError::new(
                StudioErrorCode::Unavailable,
                "The session was recovered before its first input was dispatched.",
                false,
            ),
        };
        start.commit_state(state.clone()).await?;
        Ok(Some(state))
    }

    pub async fn read_draft_start(
        &self,
        request: DraftStartRequest,
    ) -> Result<Option<DraftStartState>> {
        let mut start = DraftStart::bind(self.store.paths().clone(), request)?;
        start.scope_lock = Some(self.draft_lock.clone());
        let start = Arc::new(start);
        let studio = self.clone();
        self.composer_staging
            .spawn_publication(async move {
                // A read can report an active attempt, but cannot reconcile it while its
                // owner is still responsible for publishing the remote/session result.
                let admission = studio.admit_first_input(&start.request.thread_id).await?;
                let (running, journal) = {
                    let _scope = studio.draft_lock.lock().await;
                    let running = studio
                        .draft_start
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(&start.request.thread_id)
                        .cloned();
                    let storage = start.clone();
                    let active = running.is_some();
                    let journal = tokio::task::spawn_blocking(move || {
                        let journal = storage.journal()?;
                        if !active && journal.is_none() && storage.root()? == storage.source {
                            let path = storage.paths.draft_scope_file()?;
                            if let Some(mut scope) = read_draft_scope(&storage.paths)?
                                && scope.start.as_ref() == Some(&storage.request)
                                && !scope.reopening
                            {
                                scope.start = None;
                                write_json(&storage.paths, &path, &scope)?;
                            }
                        }
                        Ok::<_, anyhow::Error>(journal)
                    })
                    .await??;
                    (running, journal)
                };
                if let Some(running) = running {
                    ensure!(
                        running.request == start.request,
                        StudioError::new(
                            StudioErrorCode::Busy,
                            "another first input is running",
                            true
                        )
                    );
                    return Ok(Some(
                        journal.map_or(DraftStartState::Frozen, |journal| journal.state),
                    ));
                }
                let Some(journal) = journal else {
                    return Ok(None);
                };
                if journal.can_prepare() {
                    return Ok(Some(journal.state));
                }
                let _running = match studio.claim_first_input(start.clone())? {
                    StartClaim::New(owner) => owner,
                    StartClaim::Existing(_) => return Ok(Some(journal.state)),
                };
                drop(admission);
                // An attempt could have advanced the journal before the claim.
                let latest = start.update_preparation(|start| start.journal()).await?;
                match latest {
                    Some(journal) => studio
                        .reconcile_draft_start(&start, journal)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            })?
            .await?
    }

    pub async fn submit_session_draft(
        &self,
        request: DraftStartRequest,
        observer: Option<ThreadPreparationObserver>,
    ) -> Result<DraftStartState> {
        Self::validate_operation_id(&request.operation_id)?;
        let mut start = DraftStart::bind(self.store.paths().clone(), request)?;
        start.scope_lock = Some(self.draft_lock.clone());
        let start = Arc::new(start);
        let studio = self.clone();
        self.run_first_input(start.clone(), async move {
            let draft = match start
                .update_preparation(|storage| {
                    if let Some(journal) = storage.journal()?
                        && !journal.can_prepare()
                    {
                        return Ok::<_, anyhow::Error>(Err(journal));
                    }
                    Ok(Ok(storage.read_draft()?))
                })
                .await?
            {
                Ok(draft) => draft,
                Err(journal) => return studio.reconcile_draft_start(&start, journal).await,
            };
            if let Some(state) = studio
                .recover_native_before_input(&start, &draft.identity)
                .await?
            {
                return Ok(state);
            }
            let content = draft.content.clone();
            let input = start.retained_input(draft);
            let state = match content.backend.clone() {
                DraftBackend::Acp { .. } => {
                    studio
                        .start_acp_draft(start.clone(), content, input, observer, Vec::new())
                        .await?
                }
                DraftBackend::Native {
                    route: Some(route),
                    service_tier,
                } => {
                    let response = studio
                        .start_native_thread(
                            StudioStartNewThreadRequest {
                                workspace_id: start.request.workspace_id.clone(),
                                title: None,
                                input,
                                mode: content.mode,
                                route,
                                service_tier,
                                delegation_mode: content.delegation_mode,
                                delegation_preference: content.delegation_preference,
                                workspace_mode: content.workspace_mode,
                                options: StudioSubmitPromptOptions::default(),
                                preparation_observer: observer,
                            },
                            start.clone(),
                        )
                        .await;
                    match response {
                        Ok(response) => {
                            return Ok(DraftStartState::Settled {
                                receipt: Box::new(response),
                            });
                        }
                        Err(error) => {
                            let journal = start.clone();
                            let state = tokio::task::spawn_blocking(move || journal.journal())
                                .await??
                                .map(|journal| journal.state);
                            if let Some(state @ DraftStartState::NativeNeedsInput { .. }) = state {
                                return Ok(state);
                            }
                            return Err(error);
                        }
                    }
                }
                DraftBackend::Native { route: None, .. } => {
                    return Err(
                        StudioError::invalid_argument("a native model route is required").into(),
                    );
                }
            };
            let persisted = state.clone();
            start.commit_state(persisted).await?;
            Ok(state)
        })
        .await
    }
}
