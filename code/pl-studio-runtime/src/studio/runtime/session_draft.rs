use std::future::Future;

use any_agent::context::ResourceReader;
use anyhow::{Context, Result, ensure};

use super::StudioRuntime;
use super::composer::{source::sources, staging::MAX_COMPOSER_ATTACHMENTS};
use crate::studio::ids::new_root_identity;
use crate::studio::paths::StudioPaths;
use crate::{
    AgentThreadIdentity, ComposerAttachmentSource, StudioError, StudioErrorCode, ThreadId,
    ThreadWorkspaceMode,
};
pub use pl_studio_protocol::{
    DraftAcpSelection, DraftAttachment, DraftBackend, SessionDraft, SessionDraftContent,
};
use pl_studio_storage::resource_store::FileResourceStore;

mod migration;
mod start;
pub(super) use pl_studio_session::session_draft::{DraftStart, RunningStarts};
pub(super) use start::retain_direct_native_input;
pub use start::{DraftStartRequest, DraftStartState};

use pl_studio_session::session_draft::write_draft_at;
use pl_studio_session::session_draft::{
    DraftScope, active_scope, finish_discard, load_editable_draft, load_revision, read_draft,
    read_draft_at, read_draft_scope, retire_scope_if_matches, save_edit, validate_path,
    write_draft, write_json,
};

impl StudioRuntime {
    async fn run_draft_command<T: Send + 'static>(
        &self,
        command: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let admission = tokio::select! {
            biased;
            () = self.shutdown_latch.committed() => return Err(StudioError::new(
                StudioErrorCode::RuntimeStopped, "Studio runtime is closing", false,
            ).into()),
            guard = self.draft_lock.clone().lock_owned() => guard,
        };
        self.composer_staging
            .spawn_publication(async move {
                let _admission = admission;
                command.await
            })?
            .await?
    }

    pub(in crate::studio::runtime) async fn retire_deleted_session_scope(
        &self,
        deletion: &crate::studio::store::thread_delete::ThreadDeleteOperation,
    ) -> Result<()> {
        let _scope = self.draft_lock.lock().await;
        let paths = self.store.paths().clone();
        let root = deletion.root_id.clone();
        let member = deletion
            .members
            .iter()
            .find(|member| member.identity.thread_id == root)
            .map(|member| {
                (
                    member.identity.workspace_id.clone(),
                    member.host_session.clone(),
                    member.host_removal_started || member.host_deleted,
                )
            });
        tokio::task::spawn_blocking(move || {
            let Some(scope) =
                read_draft_scope(&paths)?.filter(|scope| scope.thread_id.as_str() == root)
            else {
                return Ok(());
            };
            let conflict = || {
                StudioError::new(
                    StudioErrorCode::Conflict,
                    "The active draft does not match the session being deleted",
                    false,
                )
            };
            ensure!(!scope.discarding && !scope.reopening, conflict());
            let request = scope
                .start
                .filter(|request| request.thread_id == scope.thread_id)
                .ok_or_else(conflict)?;
            let (workspace, host_session, removal_started) = member.ok_or_else(conflict)?;
            ensure!(request.workspace_id == workspace, conflict());
            let start = DraftStart::bind(paths.clone(), request.clone())?;
            let (source, target) = start.directory_presence()?;
            ensure!(!source && (target || removal_started), conflict());
            if target {
                ensure!(start.root()? == host_session, conflict());
                start.is_settled()?; // Check the journal's operation and identity even if still in flight.
                let draft = start.read_draft()?;
                ensure!(
                    draft.content.workspace_id.as_deref() == Some(&workspace)
                        && draft.revision == request.expected_revision,
                    conflict()
                );
            }
            retire_scope_if_matches(&paths, &request)
        })
        .await?
    }

    pub async fn get_or_create_session_draft(&self) -> Result<SessionDraft> {
        let paths = self.store.paths().clone();
        let studio = self.clone();
        self.run_draft_command(async move {
            let initial_paths = paths.clone();
            let active =
                tokio::task::spawn_blocking(move || read_draft_scope(&initial_paths)).await??;
            let active = match active {
                Some(scope) if scope.reopening => {
                    let request = scope
                        .start
                        .clone()
                        .context("reopening draft lacks its original operation")?;
                    let start = DraftStart::bind(paths.clone(), request)?;
                    return studio.finish_reopening_draft(start, scope).await;
                }
                active => active,
            };
            tokio::task::spawn_blocking(move || {
                let scope = paths.draft_scope_file()?;
                if let Some(active) = active {
                    if !active.discarding {
                        if let Some(request) = active.start {
                            let start = DraftStart::bind(paths.clone(), request.clone())?;
                            if start.is_settled()? {
                                retire_scope_if_matches(&paths, &request)?;
                            } else {
                                let mut draft = start.read_draft()?;
                                draft.active_start = Some(request);
                                return Ok(draft);
                            }
                        } else {
                            return read_draft(&paths, &active.thread_id);
                        }
                    } else {
                        finish_discard(&paths, &scope, &active.thread_id)?;
                    }
                }
                let draft = SessionDraft {
                    identity: new_root_identity()?,
                    revision: 0,
                    content: SessionDraftContent::default(),
                    attachments: Vec::new(),
                    active_start: None,
                };
                let root = paths.draft_session_dir(draft.identity.thread_id.as_str())?;
                validate_path(&paths, &root)?;
                let parent = root.parent().context("draft directory has no parent")?;
                std::fs::create_dir_all(parent)?;
                std::fs::create_dir(&root)?;
                write_draft(&paths, &draft)?;
                // A directory sync can fail after the pointer is already visible. Leave
                // the complete document in place even when confirmation of the write fails.
                write_json(
                    &paths,
                    &scope,
                    &DraftScope {
                        thread_id: draft.identity.thread_id.clone(),
                        discarding: false,
                        reopening: false,
                        reopen_workspace: None,
                        start: None,
                    },
                )?;
                Ok(draft)
            })
            .await?
        })
        .await
    }

    pub async fn save_session_draft(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
        mut content: SessionDraftContent,
    ) -> Result<SessionDraft> {
        if let Some(workspace_id) = &content.workspace_id {
            let project = self
                .agent_facility
                .directory_state
                .project_snapshot()
                .await
                .into_iter()
                .find(|project| &project.id == workspace_id)
                .context("selected Project not found")?;
            if project.kind == crate::WorkspaceKind::Standalone {
                content.workspace_mode = ThreadWorkspaceMode::Local;
            }
        }
        let paths = self.store.paths().clone();
        self.run_draft_command(async move {
            tokio::task::spawn_blocking(move || {
                let mut draft = load_editable_draft(&paths, &thread_id, expected_revision)?;
                if draft.content != content {
                    draft.content = content;
                    save_edit(&paths, &mut draft)?;
                }
                Ok(draft)
            })
            .await?
        })
        .await
    }

    pub async fn add_session_draft_attachments(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
        upload_operation: String,
        inputs: Vec<ComposerAttachmentSource>,
    ) -> Result<SessionDraft> {
        let paths = self.store.paths().clone();
        // Resolve operation-bound upload references through the existing transport.
        let operation = self.composer_staging.begin(&upload_operation, &inputs)?;
        operation.start(&inputs)?;
        let sources = sources(&operation, &inputs).await?;
        self.run_draft_command(async move {
            let read_paths = paths.clone();
            let mut draft = tokio::task::spawn_blocking(move || {
                load_editable_draft(&read_paths, &thread_id, expected_revision)
            })
            .await??;
            if sources.is_empty() {
                return Ok(draft);
            }
            ensure!(
                draft.attachments.len().saturating_add(sources.len()) <= MAX_COMPOSER_ATTACHMENTS,
                StudioError::invalid_argument("too many draft attachments")
            );
            let root = paths
                .draft_session_dir(draft.identity.thread_id.as_str())?
                .join("resources");
            draft.attachments.extend(
                retain_draft_attachments(&paths, root, &sources, operation.cancellation()).await?,
            );
            ensure!(
                !operation.cancellation().is_cancelled(),
                "draft attachment upload cancelled"
            );
            tokio::task::spawn_blocking(move || {
                save_edit(&paths, &mut draft)?;
                Ok(draft)
            })
            .await?
        })
        .await
    }

    pub async fn remove_session_draft_attachment(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
        attachment_id: String,
    ) -> Result<SessionDraft> {
        let paths = self.store.paths().clone();
        self.run_draft_command(async move {
            tokio::task::spawn_blocking(move || {
                let mut draft = load_editable_draft(&paths, &thread_id, expected_revision)?;
                let previous_len = draft.attachments.len();
                // The immutable blob can still be shared by another occurrence. Its
                // lifetime is owned by the whole draft directory.
                draft
                    .attachments
                    .retain(|attachment| attachment.id != attachment_id);
                if draft.attachments.len() != previous_len {
                    save_edit(&paths, &mut draft)?;
                }
                Ok(draft)
            })
            .await?
        })
        .await
    }

    pub async fn read_session_draft_attachment(
        &self,
        thread_id: ThreadId,
        attachment_id: String,
    ) -> Result<Vec<u8>> {
        let paths = self.store.paths().clone();
        let store = self.store.clone();
        self.run_draft_command(async move {
            let read_paths = paths.clone();
            let (root, reference) = tokio::task::spawn_blocking(move || -> Result<_> {
                let active = read_draft_scope(&read_paths)?
                    .filter(|scope| !scope.discarding && scope.thread_id == thread_id);
                let root = match active {
                    Some(DraftScope {
                        start: Some(request),
                        ..
                    }) => DraftStart::bind(read_paths.clone(), request)?
                        .root()?
                        .to_owned(),
                    Some(_) => read_paths.draft_session_dir(thread_id.as_str())?,
                    None => store
                        .registered_session_paths(thread_id.as_str())?
                        .root()
                        .to_owned(),
                };
                let draft = read_draft_at(&read_paths, &root.join("draft.json"), &thread_id)?;
                let attachment = draft
                    .attachments
                    .into_iter()
                    .find(|attachment| attachment.id == attachment_id)
                    .ok_or_else(|| StudioError::not_found("draft attachment"))?;
                Ok((root.join("resources"), attachment.resource))
            })
            .await??;
            crate::studio::store::session_layout::safe_path(&paths, &root).await?;
            let bytes = FileResourceStore::new(root)
                .read(reference, tokio_util::sync::CancellationToken::new())
                .await?;
            Ok(bytes.to_vec())
        })
        .await
    }

    /// Reopens the input of an explicitly rejected attempt without removing its workspace.
    pub async fn reopen_session_draft(&self, request: DraftStartRequest) -> Result<SessionDraft> {
        let studio = self.clone();
        self.run_draft_command(async move {
            let paths = studio.store.paths().clone();
            let project = studio
                .agent_facility
                .directory_state
                .project_snapshot()
                .await
                .into_iter()
                .find(|project| project.id == request.workspace_id);
            let (start, mut scope, lease, draft) = tokio::task::spawn_blocking({
                let studio = studio.clone();
                let paths = paths.clone();
                move || {
                    let scope = active_scope(&paths, &request.thread_id)?;
                    let start = DraftStart::bind(paths, request.clone())?;
                    ensure!(
                        !scope.discarding && scope.start.as_ref() == Some(&request),
                        StudioError::new(
                            StudioErrorCode::StaleRevision,
                            "first input changed",
                            false
                        )
                    );
                    ensure!(
                        !studio
                            .draft_start.is_active(&request.thread_id),
                        StudioError::new(StudioErrorCode::Busy, "first input is running", true)
                    );
                    if scope.reopening {
                        return Ok((start, scope, None, None));
                    }
                    let draft = start.read_draft()?;
                    let lease = studio
                        .agent_facility
                        .worktrees
                        .get(request.thread_id.as_str());
                    ensure!(
                        draft.revision == request.expected_revision
                            && start.can_reopen()?
                            && studio
                                .agent_facility
                                .directory_state
                                .directory_facts(request.thread_id.as_str())
                                .is_none()
                            && (draft.content.workspace_mode == ThreadWorkspaceMode::Worktree || lease.is_none()),
                        StudioError::new(
                            StudioErrorCode::Conflict,
                            "first input still owns workspace or session resources",
                            false
                        )
                    );
                    Ok::<_, anyhow::Error>((start, scope, lease, Some(draft)))
                }
            })
            .await??;

            if scope.reopening {
                return studio.finish_reopening_draft(start, scope).await;
            }
            let binding = if lease.is_none() && let Some(project) = project.filter(|project| project.kind == crate::WorkspaceKind::Project) {
                match studio.rejected_draft_workspace(&start, project.ssh_alias.is_some(), scope.thread_id.as_str()).await {
                    Ok(binding) => Some(binding),
                    Err(error) => {
                        tracing::warn!(%error, "preserving the rejected ACP workspace while reopening input");
                        None
                    }
                }
            } else { None };
            if binding.is_none() {
                if let Some(lease) = lease {
                    let retained = studio.agent_facility.worktrees.preserve_failed_session_binding(&lease).await?;
                    studio.settle_session_worktree_failure(
                        &retained.owner_thread_id, Some("The rejected draft was reopened with its worktree retained"),
                    ).await;
                }
                // Keep the original workspace and publish a new editable draft
                // after copying its verified attachment resources.
                let mut draft = draft.context("rejected draft is missing")?;
                let original = FileResourceStore::new(start.root()?.join("resources"));
                draft.identity = new_root_identity()?;
                let root = paths.draft_session_dir(draft.identity.thread_id.as_str())?;
                crate::studio::store::session_layout::safe_path(&paths, &root).await?;
                let resources = FileResourceStore::new(root.join("resources"));
                let cancellation = tokio_util::sync::CancellationToken::new();
                for attachment in &mut draft.attachments {
                    let file = original
                        .open_file(attachment.resource.clone(), cancellation.clone())
                        .await?;
                    let media = attachment.resource.media_type().to_owned();
                    attachment.resource = resources
                        .retain_open_file(file, media, cancellation.clone())
                        .await?;
                }
                return tokio::task::spawn_blocking(move || {
                    save_edit(&paths, &mut draft)?;
                    scope.thread_id = draft.identity.thread_id.clone();
                    scope.start = None;
                    write_json(&paths, &paths.draft_scope_file()?, &scope)?;
                    Ok(draft)
                })
                .await?;
            }
            let scope = tokio::task::spawn_blocking(move || {
                scope.reopening = true;
                scope.reopen_workspace = binding.flatten();
                write_json(&paths, &paths.draft_scope_file()?, &scope)?;
                Ok::<_, anyhow::Error>(scope)
            })
            .await??;
            studio.finish_reopening_draft(start, scope).await
        })
        .await
    }

    async fn rejected_draft_workspace(
        &self,
        start: &DraftStart,
        remote: bool,
        owner: &str,
    ) -> Result<Option<crate::studio::worktree::worktree_lease::WorkspaceIdentity>> {
        use crate::studio::worktree::worktree_lease::WorkspaceEndpoint;
        let binding = self.store.workspace_identity(owner).await?;
        if let Some(binding) = &binding {
            ensure!(
                if remote {
                    matches!(binding.endpoint, WorkspaceEndpoint::Ssh { .. })
                } else {
                    binding.endpoint == WorkspaceEndpoint::Local
                        && start.prepared_workspace()?.as_deref() == Some(binding.root.as_str())
                },
                "the rejected attempt's workspace binding could not be confirmed"
            );
        }
        self.agent_facility
            .worktrees
            .settle_rejected_workspace_resources(owner, binding.as_ref(), false)?;
        Ok(binding)
    }

    async fn finish_reopening_draft(
        &self,
        start: DraftStart,
        scope: DraftScope,
    ) -> Result<SessionDraft> {
        let owner = scope.thread_id.as_str();
        ensure!(
            self.agent_facility
                .directory_state
                .directory_facts(owner)
                .is_none()
                && self.agent_facility.worktrees.get(owner).is_none(),
            "a published session or worktree owns the rejected attempt"
        );
        let start = std::sync::Arc::new(start);
        let stored = self.store.workspace_identity(owner).await?;
        ensure!(
            stored
                .as_ref()
                .is_none_or(|identity| scope.reopen_workspace.as_ref() == Some(identity)),
            "draft recovery cannot verify its previous workspace identity"
        );
        self.agent_facility
            .worktrees
            .settle_rejected_workspace_resources(owner, scope.reopen_workspace.as_ref(), true)?;
        if let Some(identity) = stored {
            self.store
                .clear_rejected_workspace_identity(owner, &identity)
                .await?;
        }
        start
            .update_preparation(move |start| start.finish_reopen(scope))
            .await
    }

    pub async fn discard_session_draft(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
    ) -> Result<()> {
        let paths = self.store.paths().clone();
        let running = self.draft_start.clone();
        self.run_draft_command(async move {
            tokio::task::spawn_blocking(move || {
                ensure!(
                    !running.is_active(&thread_id),
                    StudioError::new(StudioErrorCode::Busy, "first input is running", true)
                );
                let mut scope = active_scope(&paths, &thread_id)?;
                let path = paths.draft_scope_file()?;
                if !scope.discarding {
                    if let Some(request) = scope.start {
                        let start = DraftStart::bind(paths.clone(), request)?;
                        ensure!(
                            start.read_draft()?.revision == expected_revision,
                            StudioError::new(
                                StudioErrorCode::StaleRevision,
                                "draft revision changed",
                                false
                            )
                        );
                        ensure!(
                            start.can_abandon()?,
                            StudioError::new(
                                StudioErrorCode::Busy,
                                "first input cannot be abandoned at this stage",
                                true
                            )
                        );
                        // The original operation and its files may still be needed to
                        // reconcile side effects. Abandon the scope, not the session.
                        std::fs::remove_file(&path)?;
                        return Ok(());
                    }
                    load_revision(&paths, &thread_id, expected_revision)?;
                    scope.discarding = true;
                    write_json(&paths, &path, &scope)?;
                }
                finish_discard(&paths, &path, &thread_id)
            })
            .await?
        })
        .await
    }
}

async fn retain_draft_attachments(
    paths: &StudioPaths,
    root: std::path::PathBuf,
    sources: &[super::composer::source::PreparedSource],
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Vec<DraftAttachment>> {
    crate::studio::store::session_layout::safe_path(paths, &root).await?;
    let resources = FileResourceStore::new(root);
    let mut attachments = Vec::with_capacity(sources.len());
    for source in sources {
        let resource = source
            .retain_draft_original(&resources, cancellation.clone())
            .await?;
        attachments.push(DraftAttachment {
            id: source.id.clone(),
            filename: source.filename.clone(),
            resource,
        });
    }
    Ok(attachments)
}
