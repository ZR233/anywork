//! Durable first-input state. Backend launch and operation authorization stay with their drivers.
use super::StudioStartNewThreadResponse;
use super::files::*;
use super::running::StartOutcome;
use crate::records::{SessionDirectoryRecord, ThreadRecord};
use anyhow::{Context, Result, ensure};
use pl_protocol::AgentThreadIdentity;
use pl_studio_protocol::{
    AcpBusinessFailure, AcpComposerReceipt, AcpSessionReference, AcpSessionTarget,
    ComposerAttachmentSource, SessionDraft, StudioError, StudioErrorCode, StudioPromptInput,
};
use pl_studio_storage::{
    paths::StudioPaths, resource_store::FileResourceStore, studio_store::StudioStorage,
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

use pl_studio_protocol::DraftStartRequest;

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
        error: AcpBusinessFailure,
    },
    BackendReady {
        reference: AcpSessionReference,
    },
    Published,
    InputDispatching,
    Settled {
        receipt: Box<StudioStartNewThreadResponse>,
    },
    NativeNeedsInput {
        thread: Box<ThreadRecord>,
        error: StudioError,
    },
    AcpSettled {
        target: AcpSessionTarget,
        receipt: AcpComposerReceipt,
    },
    AcpNeedsInput {
        thread_id: String,
        error: AcpBusinessFailure,
    },
}

impl DraftStartState {
    pub fn is_handoff_terminal(&self) -> bool {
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
pub struct Journal {
    pub request: DraftStartRequest,
    pub root: FrozenRoot,
    #[serde(default)]
    pub acp_reference: Option<AcpSessionReference>,
    #[serde(default)]
    pub acp_session: Option<SessionDirectoryRecord>,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub retry_input_consumed: bool,
    pub state: DraftStartState,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FrozenRoot {
    pub identity: AgentThreadIdentity,
    pub created_at: i64,
    pub delegation: pl_protocol::DelegationSettings,
}

impl FrozenRoot {
    /// Write or validate the manifest at the frozen Thread's root, regardless
    /// of how the backend builds its directory record.
    pub async fn prepare_manifest(
        &self,
        store: &StudioStorage,
        session: &SessionDirectoryRecord,
    ) -> Result<()> {
        store
            .prepare_root_session_manifest(self.identity.thread_id.as_str(), session)
            .await
    }
}

pub struct DraftStart {
    paths: StudioPaths,
    request: DraftStartRequest,
    source: PathBuf,
    target: PathBuf,
    pub(super) finished: CancellationToken,
    pub(super) outcome: std::sync::OnceLock<StartOutcome>,
    pub fingerprint: Option<String>,
    scope_lock: Option<Arc<tokio::sync::Mutex<()>>>,
    cancellation: CancellationToken,
}

impl DraftStart {
    pub fn bind(paths: StudioPaths, request: DraftStartRequest) -> Result<Self> {
        let source = paths.draft_session_dir(request.thread_id.as_str())?;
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

    pub fn request(&self) -> &DraftStartRequest {
        &self.request
    }
    pub fn paths(&self) -> &StudioPaths {
        &self.paths
    }
    pub fn source(&self) -> &Path {
        &self.source
    }
    pub fn target(&self) -> &Path {
        &self.target
    }
    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    pub fn set_scope_lock(&mut self, lock: Arc<tokio::sync::Mutex<()>>) {
        self.scope_lock = Some(lock);
    }

    pub(super) fn set_fingerprint(&mut self, fingerprint: String) {
        self.fingerprint = Some(fingerprint);
    }

    pub fn set_cancellation(&mut self, cancellation: CancellationToken) {
        self.cancellation = cancellation;
    }

    pub async fn update_preparation<T: Send + 'static>(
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

    pub fn root(&self) -> Result<&Path> {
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

    pub fn directory_presence(&self) -> Result<(bool, bool)> {
        validate_path(&self.paths, &self.source)?;
        validate_path(&self.paths, &self.target)?;
        Ok((self.source.try_exists()?, self.target.try_exists()?))
    }

    pub fn journal(&self) -> Result<Option<Journal>> {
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

    pub fn is_settled(&self) -> Result<bool> {
        Ok(self
            .journal()?
            .is_some_and(|journal| journal.state.is_handoff_terminal()))
    }

    pub fn is_before_input(&self) -> Result<bool> {
        Ok(self
            .journal()?
            .is_some_and(|journal| matches!(journal.state, DraftStartState::Published)))
    }

    pub fn can_abandon(&self) -> Result<bool> {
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

    pub fn read_draft(&self) -> Result<SessionDraft> {
        read_draft_at(
            &self.paths,
            &self.root()?.join("draft.json"),
            &self.request.thread_id,
        )
    }

    pub fn direct_request(&self) -> Result<Option<String>> {
        read_json(&self.paths, &self.root()?.join("direct-input.json"))
    }

    pub fn retained_input(&self, draft: SessionDraft) -> StudioPromptInput {
        let store = FileResourceStore::new(self.target.join("resources"));
        // One shared path text for the whole batch; the consumer rebuilds its own handle.
        let store_root = Arc::new(store.root().to_path_buf());
        StudioPromptInput {
            input_id: self.request.operation_id.clone(),
            text: draft.content.text,
            session_references: draft.content.session_references,
            attachments: draft
                .attachments
                .into_iter()
                .map(|attachment| ComposerAttachmentSource::Retained {
                    store_root: store_root.clone(),
                    reference: attachment.resource,
                    filename: attachment.filename,
                })
                .collect(),
        }
    }

    pub fn begin(&self, defaults: pl_protocol::DelegationSettings) -> Result<FrozenRoot> {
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
            let (scope_path, scope) = resolve_active_scope(
                &self.paths,
                &self.request.thread_id,
                Some(&self.request.workspace_id),
            )?;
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
            Some((scope_path, scope))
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
                created_at: crate::unix_seconds(),
                delegation: pl_protocol::DelegationSettings {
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
        if let Some((scope_path, mut scope)) = scope {
            scope.start = Some(self.request.clone());
            write_json(&self.paths, &scope_path, &scope)?;
        }
        write_json(&self.paths, &self.source.join("first-input.json"), &first)?;
        Ok(first.root)
    }

    pub fn check_cancelled(&self) -> Result<()> {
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

    pub async fn promote(self: &Arc<Self>, workspace_path: &str) -> Result<()> {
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

    pub fn prepared_workspace(&self) -> Result<Option<String>> {
        Ok(self.journal()?.and_then(|journal| match journal.state {
            DraftStartState::WorkspacePrepared { workspace_path } => Some(workspace_path),
            _ => journal.workspace_path,
        }))
    }

    pub fn release_unprepared(&self) -> Result<()> {
        if self.direct_request()?.is_some() {
            return Ok(());
        }
        let (scope_path, mut scope) = resolve_active_scope(
            &self.paths,
            &self.request.thread_id,
            Some(&self.request.workspace_id),
        )?;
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
        write_json(&self.paths, &scope_path, &scope)
    }

    pub fn release_unprepared_if_frozen(&self) -> Result<()> {
        if self
            .journal()?
            .is_some_and(|journal| journal.is_unprepared())
        {
            self.release_unprepared()?;
        }
        Ok(())
    }

    pub fn can_reopen(&self) -> Result<bool> {
        Ok(self.root()? == self.target
            && self.journal()?.is_some_and(|journal| {
                matches!(journal.state, DraftStartState::BackendRejected { .. })
                    && journal.acp_reference.is_none()
            }))
    }

    pub fn finish_reopen(
        &self,
        scope_path: &std::path::Path,
        mut scope: DraftScope,
    ) -> Result<SessionDraft> {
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
        write_json(&self.paths, scope_path, &scope)?;
        Ok(draft)
    }

    pub fn advance(&self, state: DraftStartState) -> Result<()> {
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

    pub async fn commit_state(self: &Arc<Self>, state: DraftStartState) -> Result<()> {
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

    pub fn finish_handoff(&self) {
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

    pub fn begin_acp_open(&self, session: SessionDirectoryRecord) -> Result<()> {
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

    pub fn reject_acp_open(&self, error: AcpBusinessFailure) -> Result<()> {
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

    pub fn publish_acp(&self, reference: AcpSessionReference) -> Result<()> {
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

    pub fn can_prepare(&self) -> bool {
        matches!(
            self.state,
            DraftStartState::Frozen
                | DraftStartState::WorkspacePrepared { .. }
                | DraftStartState::Promoted
                | DraftStartState::BackendRejected { .. }
        )
    }
}

impl DraftStart {
    /// Recover only a journal that belongs to the published Session/Thread pair.
    /// The caller still qualifies the directory's archived/first-message state.
    pub fn read_published(
        paths: &StudioPaths,
        thread_id: &pl_protocol::ThreadId,
        workspace_id: &str,
    ) -> Result<Option<Self>> {
        let root = paths.session_paths(workspace_id, thread_id.as_str())?;
        let Some(journal) = read_json::<Journal>(paths, &root.root().join("first-input.json"))?
        else {
            return Ok(None);
        };
        ensure!(
            journal.request.thread_id == *thread_id && journal.request.workspace_id == workspace_id,
            "the first input does not belong to this published session"
        );
        Self::bind(paths.clone(), journal.request).map(Some)
    }

    /// Records user consumption of the frozen retry input without reconstructing or resending it.
    pub fn consume_retry_input(&self, expected_operation: Option<&str>) -> Result<()> {
        let Some(mut journal) = self.journal()? else {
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
                &self.paths,
                &self.root()?.join("first-input.json"),
                &journal,
            )?;
        }
        Ok(())
    }

    /// Under the original draft scope lock, repair only an unowned scope whose journal was never created.
    pub fn read_or_clear_unowned_claim(&self, active: bool) -> Result<Option<Journal>> {
        let journal = self.journal()?;
        if !active
            && journal.is_none()
            && self.root()? == self.source
            && let Some((path, mut scope)) = find_active_scope(
                &self.paths,
                &self.request.thread_id,
                Some(&self.request.workspace_id),
            )?
            && scope.start.as_ref() == Some(&self.request)
            && !scope.reopening
        {
            scope.start = None;
            write_json(&self.paths, &path, &scope)?;
        }
        Ok::<_, anyhow::Error>(journal)
    }
}
