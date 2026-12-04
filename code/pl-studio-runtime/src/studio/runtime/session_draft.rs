use std::{future::Future, path::Path};

use any_agent::context::{ResourceReader, ResourceReference};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::StudioRuntime;
use super::composer::{source::sources, staging::MAX_COMPOSER_ATTACHMENTS};
use crate::resource_store::FileResourceStore;
use crate::studio::ids::new_root_identity;
use crate::studio::paths::StudioPaths;
use crate::{
    AgentThreadIdentity, ComposerAttachmentSource, DelegationMode, DelegationPreference,
    NewThreadModelRoute, SessionConfigId, SessionConfigOptionValue, SessionModeId, StudioError,
    StudioErrorCode, ThreadId, ThreadWorkspaceMode,
};

mod migration;
mod start;
pub(super) use start::{DraftStart, RunningStarts};
pub use start::{DraftStartRequest, DraftStartState};

const DRAFT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDraft {
    #[schema(value_type = Object)]
    pub identity: AgentThreadIdentity,
    pub revision: u64,
    pub content: SessionDraftContent,
    pub attachments: Vec<DraftAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_start: Option<DraftStartRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftAttachment {
    pub id: String,
    pub filename: String,
    #[schema(value_type = Object)]
    pub resource: ResourceReference,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDraftContent {
    pub workspace_id: Option<String>,
    pub workspace_mode: ThreadWorkspaceMode,
    #[schema(value_type = String)]
    pub mode: crate::mode::ThreadModeId,
    pub delegation_mode: Option<DelegationMode>,
    pub delegation_preference: Option<DelegationPreference>,
    pub backend: DraftBackend,
    pub text: String,
}

impl Default for SessionDraftContent {
    fn default() -> Self {
        Self {
            workspace_id: None,
            workspace_mode: ThreadWorkspaceMode::Local,
            mode: crate::mode::ThreadModeId::auto(),
            delegation_mode: None,
            delegation_preference: None,
            backend: DraftBackend::Native {
                route: None,
                service_tier: None,
            },
            text: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DraftBackend {
    Native {
        route: Option<NewThreadModelRoute>,
        service_tier: Option<String>,
    },
    Acp {
        account_id: String,
        expected_connection_revision: u64,
        selections: Vec<DraftAcpSelection>,
        #[schema(value_type = Option<String>)]
        legacy_mode: Option<SessionModeId>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftAcpSelection {
    #[schema(value_type = String)]
    pub id: SessionConfigId,
    #[schema(value_type = Object)]
    pub value: SessionConfigOptionValue,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DraftDocument {
    schema_version: u32,
    draft: SessionDraft,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DraftScope {
    thread_id: ThreadId,
    discarding: bool,
    #[serde(default)]
    reopening: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reopen_workspace: Option<crate::studio::worktree::worktree_lease::WorkspaceIdentity>,
    #[serde(default)]
    start: Option<DraftStartRequest>,
}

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
                let root = paths.draft_session_dir(&draft.identity.thread_id)?;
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
                .product_events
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
                .draft_session_dir(&draft.identity.thread_id)?
                .join("resources");
            draft.attachments.extend(
                retain_draft_attachments(&paths, root, &sources, &operation.cancellation).await?,
            );
            ensure!(
                !operation.cancellation.is_cancelled(),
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
                    Some(_) => read_paths.draft_session_dir(&thread_id)?,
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
                .product_events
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
                            .draft_start
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .contains_key(&request.thread_id),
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
                                .product_events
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
                let root = paths.draft_session_dir(&draft.identity.thread_id)?;
                crate::studio::store::session_layout::safe_path(&paths, &root).await?;
                let resources = FileResourceStore::new(root.join("resources"));
                let cancellation = tokio_util::sync::CancellationToken::new();
                for attachment in &mut draft.attachments {
                    let file = original
                        .verified_file(attachment.resource.clone(), cancellation.clone())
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
                .product_events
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
                    !running
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .contains_key(&thread_id),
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

fn load_editable_draft(
    paths: &StudioPaths,
    thread_id: &ThreadId,
    revision: u64,
) -> Result<SessionDraft> {
    let scope = active_scope(paths, thread_id)?;
    if scope.discarding || scope.start.is_some() {
        return Err(StudioError::new(
            StudioErrorCode::Conflict,
            "session draft is not editable",
            false,
        )
        .into());
    }
    load_revision(paths, thread_id, revision)
}

fn save_edit(paths: &StudioPaths, draft: &mut SessionDraft) -> Result<()> {
    draft.revision = draft
        .revision
        .checked_add(1)
        .context("draft revision exhausted")?;
    write_draft(paths, draft)
}

fn remove_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn finish_discard(paths: &StudioPaths, scope: &Path, thread_id: &ThreadId) -> Result<()> {
    let root = paths.draft_session_dir(thread_id)?;
    validate_path(paths, &root)?;
    match std::fs::remove_dir_all(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    std::fs::remove_file(scope)?;
    Ok(())
}

// The existing JSON slot stores either an active scope or null. Replace it atomically
// so successful handoff has the same durability as saving an editable draft.
fn read_draft_scope(paths: &StudioPaths) -> Result<Option<DraftScope>> {
    Ok(read_json::<Option<DraftScope>>(paths, &paths.draft_scope_file()?)?.flatten())
}

fn retire_scope_if_matches(paths: &StudioPaths, request: &DraftStartRequest) -> Result<()> {
    if read_draft_scope(paths)?.is_some_and(|scope| {
        scope.thread_id == request.thread_id && scope.start.as_ref() == Some(request)
    }) {
        write_json(
            paths,
            &paths.draft_scope_file()?,
            &Option::<DraftScope>::None,
        )?;
    }
    Ok(())
}

fn active_scope(paths: &StudioPaths, thread_id: &ThreadId) -> Result<DraftScope> {
    read_draft_scope(paths)?
        .filter(|scope| scope.thread_id == *thread_id)
        .ok_or_else(|| {
            StudioError::new(
                StudioErrorCode::Conflict,
                "session draft is no longer active",
                false,
            )
            .into()
        })
}

fn load_revision(
    paths: &StudioPaths,
    thread_id: &ThreadId,
    expected_revision: u64,
) -> Result<SessionDraft> {
    let draft = read_draft(paths, thread_id)?;
    if draft.revision != expected_revision {
        return Err(StudioError::new(
            StudioErrorCode::StaleRevision,
            "session draft revision changed",
            false,
        )
        .into());
    }
    Ok(draft)
}

fn validate_path(paths: &StudioPaths, path: &Path) -> Result<()> {
    use pl_tool::workspace::path_safety::{PathSafetyError, validate_path_for_write};
    validate_path_for_write(paths.home(), path).map_err(|error| {
        let classification = match &error {
            PathSafetyError::OutsideRoot { .. } | PathSafetyError::LinkOrReparse { .. } => {
                StudioError::new(
                    StudioErrorCode::Conflict,
                    "The saved draft path is unsafe",
                    false,
                )
            }
            PathSafetyError::Io { .. } => StudioError::storage(),
        };
        anyhow::Error::new(error).context(classification)
    })
}

fn read_json<T: DeserializeOwned>(paths: &StudioPaths, path: &Path) -> Result<Option<T>> {
    validate_path(paths, path)?;
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .with_context(|| format!("could not decode draft state at {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn write_json<T: Serialize>(paths: &StudioPaths, path: &Path, value: &T) -> Result<()> {
    validate_path(paths, path)?;
    let parent = path.parent().context("draft document has no parent")?;
    std::fs::create_dir_all(parent)?;
    pl_tool::workspace::write_file_atomically_in_existing_directory(
        path,
        &serde_json::to_vec(value)?,
    )?;
    Ok(())
}

fn read_draft(paths: &StudioPaths, thread_id: &ThreadId) -> Result<SessionDraft> {
    let path = paths.draft_session_dir(thread_id)?.join("draft.json");
    read_draft_at(paths, &path, thread_id)
}

fn read_draft_at(paths: &StudioPaths, path: &Path, thread_id: &ThreadId) -> Result<SessionDraft> {
    let document = read_json::<DraftDocument>(paths, path)?
        .context("active session draft document is missing")?;
    ensure!(
        document.schema_version == DRAFT_SCHEMA_VERSION,
        "unsupported session draft schema"
    );
    ensure!(
        document.draft.identity.thread_id == *thread_id
            && document.draft.identity.parent_agent_id.is_none(),
        "session draft identity does not match its scope pointer"
    );
    Ok(document.draft)
}

fn write_draft(paths: &StudioPaths, draft: &SessionDraft) -> Result<()> {
    write_draft_at(
        paths,
        &paths
            .draft_session_dir(&draft.identity.thread_id)?
            .join("draft.json"),
        draft,
    )
}

fn write_draft_at(paths: &StudioPaths, file: &Path, draft: &SessionDraft) -> Result<()> {
    let document = DraftDocument {
        schema_version: DRAFT_SCHEMA_VERSION,
        draft: draft.clone(),
    };
    write_json(paths, file, &document)
}
