//! Draft product owner: one scope lock, durable edit decisions and shared publication lifetime.
use std::{future::Future, sync::Arc};

use any_agent::context::ResourceReader;
use anyhow::{Context, Result, ensure};
use pl_protocol::{AgentId, AgentThreadIdentity, SessionId, ThreadId};
use pl_studio_protocol::{
    DraftAttachment, SessionDraft, SessionDraftContent, StudioError, StudioErrorCode,
    ThreadWorkspaceMode, WorkspaceKind, new_id,
};
use pl_studio_storage::{
    resource_store::FileResourceStore, studio_store::StudioStorage,
    workspace_identity::WorkspaceIdentity, worktree_lease::WorktreeLease,
};
use tokio_util::sync::CancellationToken;

use super::{DraftStart, DraftStartRequest, RunningStarts, files::*};
use crate::{
    composer_staging::{AttachmentStaging, MAX_COMPOSER_ATTACHMENTS, Operation},
    directory_state::StudioDirectoryState,
};

/// Physical worktree/SSH inspection and settlement only. Session decides whether an
/// attempt can be reopened and whether to retain its workspace or reuse its identity.
/// The lease is the host's existing exact handle, not a second lease registry.
pub trait DraftWorkspaceHost: Send + Sync + 'static {
    fn worktree(&self, owner: &str) -> Option<WorktreeLease>;
    fn preserve_worktree(&self, lease: WorktreeLease)
    -> futures::future::BoxFuture<'_, Result<()>>;
    fn settle_resources(
        &self,
        owner: &str,
        binding: Option<&WorkspaceIdentity>,
        removing: bool,
    ) -> Result<()>;
}

/// Concrete application-scoped draft service. All clones share the supplied runtime
/// handles; this owner creates neither a new cancellation source nor another start map.
#[derive(Clone)]
pub struct SessionDraftService {
    store: StudioStorage,
    directory: StudioDirectoryState,
    draft_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) draft_start: RunningStarts,
    pub(crate) composer_staging: AttachmentStaging,
}

impl SessionDraftService {
    pub fn new(
        store: StudioStorage,
        directory: StudioDirectoryState,
        composer_staging: AttachmentStaging,
    ) -> Self {
        Self {
            store,
            directory,
            draft_lock: Arc::new(tokio::sync::Mutex::new(())),
            draft_start: RunningStarts::default(),
            composer_staging,
        }
    }
    pub(crate) async fn close_publications(&self) {
        self.composer_staging
            .close_and_wait_for_publications()
            .await
    }

    /// The one scope gate used by draft edits, first-input preparation and delete
    /// retirement. First-input callers retain their existing lifecycle → scope order.
    pub fn scope_lock(&self) -> &Arc<tokio::sync::Mutex<()>> {
        &self.draft_lock
    }

    /// `closing` must observe the host's existing shutdown-committed latch. Admission
    /// races that same signal, then transfers its owned scope guard to the existing
    /// staging publication task; cancellation of the waiter cannot interrupt commit.
    pub async fn run_command<T: Send + 'static>(
        &self,
        closing: impl Future<Output = ()> + Send,
        command: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let admission = tokio::select! {
            biased;
            () = closing => return Err(StudioError::new(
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

    pub async fn retire_deleted_session_scope(
        &self,
        deletion: &pl_studio_storage::thread_delete::ThreadDeleteOperation,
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
            let root_id = ThreadId::new(root)?;
            let workspace_hint = member.as_ref().map(|(workspace, _, _)| workspace.as_str());
            let Some((_, scope)) = find_active_scope(&paths, &root_id, workspace_hint)? else {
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

    pub async fn get_or_create_session_draft(
        &self,
        closing: impl Future<Output = ()> + Send,
        host: Arc<dyn DraftWorkspaceHost>,
    ) -> Result<SessionDraft> {
        self.get_or_create_session_draft_for_workspace(None, closing, host)
            .await
    }

    pub async fn get_or_create_session_draft_for_workspace(
        &self,
        workspace_id: Option<String>,
        closing: impl Future<Output = ()> + Send,
        host: Arc<dyn DraftWorkspaceHost>,
    ) -> Result<SessionDraft> {
        let workspace_id = workspace_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        let paths = self.store.paths().clone();
        let studio = self.clone();
        self.run_command(closing, async move {
            let scope_path = paths.draft_scope_file_for_workspace(workspace_id.as_deref())?;
            let initial_paths = paths.clone();
            let initial_scope_path = scope_path.clone();
            let active = tokio::task::spawn_blocking(move || {
                read_draft_scope_at(&initial_paths, &initial_scope_path)
            })
            .await??;
            let active = match active {
                Some(scope) if scope.reopening => {
                    let request = scope
                        .start
                        .clone()
                        .context("reopening draft lacks its original operation")?;
                    let start = DraftStart::bind(paths.clone(), request)?;
                    return studio
                        .finish_reopening_draft(host.as_ref(), start, scope_path, scope)
                        .await;
                }
                active => active,
            };
            tokio::task::spawn_blocking(move || {
                let scope = scope_path;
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
                let content = SessionDraftContent {
                    workspace_id,
                    ..SessionDraftContent::default()
                };
                let draft = SessionDraft {
                    identity: new_root_identity()?,
                    revision: 0,
                    content,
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
        closing: impl Future<Output = ()> + Send,
        thread_id: ThreadId,
        expected_revision: u64,
        mut content: SessionDraftContent,
    ) -> Result<SessionDraft> {
        if let Some(workspace_id) = &content.workspace_id {
            let project = self
                .directory
                .project_snapshot()
                .await
                .into_iter()
                .find(|project| &project.id == workspace_id)
                .context("selected Project not found")?;
            if project.kind == WorkspaceKind::Standalone {
                content.workspace_mode = ThreadWorkspaceMode::Local;
            }
        }
        // 起始引用只描述 `worktree` 会话的创建点；`local` 模式没有该事实。
        if content.workspace_mode == ThreadWorkspaceMode::Local {
            content.worktree_base_ref = None;
        }
        let paths = self.store.paths().clone();
        self.run_command(closing, async move {
            tokio::task::spawn_blocking(move || {
                let (scope_path, _) = resolve_active_scope(&paths, &thread_id, None)?;
                let mut draft = load_editable_draft(&paths, &thread_id, expected_revision)?;
                // 工作区专属 scope 草案的 workspace_id 不可通过普通 save 改写，避免 scope 指针与草案内容漂移。
                if scope_path != paths.draft_scope_file()?
                    && draft.content.workspace_id.is_some()
                    && draft.content.workspace_id != content.workspace_id
                {
                    return Err(StudioError::new(
                        StudioErrorCode::Conflict,
                        "session draft workspace cannot be changed",
                        false,
                    )
                    .into());
                }
                // 切换工作区模式后，上一次选择的起始引用不再是本次会话的事实。
                if draft.content.workspace_mode != content.workspace_mode {
                    content.worktree_base_ref = None;
                }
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

    /// Source authorization and original-byte retention stay with the transport. Session
    /// owns edit admission, attachment limits, revision CAS and the durable publication.
    pub async fn add_session_draft_attachments<F>(
        &self,
        closing: impl Future<Output = ()> + Send,
        thread_id: ThreadId,
        expected_revision: u64,
        operation: Operation,
        source_count: usize,
        retain: impl FnOnce(std::path::PathBuf, CancellationToken) -> F + Send + 'static,
    ) -> Result<SessionDraft>
    where
        F: Future<Output = Result<Vec<DraftAttachment>>> + Send,
    {
        let paths = self.store.paths().clone();
        self.run_command(closing, async move {
            let read_paths = paths.clone();
            let mut draft = tokio::task::spawn_blocking(move || {
                load_editable_draft(&read_paths, &thread_id, expected_revision)
            })
            .await??;
            if source_count == 0 {
                return Ok(draft);
            }
            ensure!(
                draft.attachments.len().saturating_add(source_count) <= MAX_COMPOSER_ATTACHMENTS,
                StudioError::invalid_argument("too many draft attachments")
            );
            let root = paths
                .draft_session_dir(draft.identity.thread_id.as_str())?
                .join("resources");
            let retained = retain(root, operation.cancellation().clone()).await?;
            ensure!(
                retained.len() == source_count,
                "draft attachment retention count changed"
            );
            ensure!(
                !operation.cancellation().is_cancelled(),
                "draft attachment upload cancelled"
            );
            draft.attachments.extend(retained);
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
        closing: impl Future<Output = ()> + Send,
        thread_id: ThreadId,
        expected_revision: u64,
        attachment_id: String,
    ) -> Result<SessionDraft> {
        let paths = self.store.paths().clone();
        self.run_command(closing, async move {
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
        closing: impl Future<Output = ()> + Send,
        thread_id: ThreadId,
        attachment_id: String,
    ) -> Result<Vec<u8>> {
        let paths = self.store.paths().clone();
        let store = self.store.clone();
        self.run_command(closing, async move {
            let read_paths = paths.clone();
            let (root, reference) = tokio::task::spawn_blocking(move || -> Result<_> {
                let active = resolve_active_scope(&read_paths, &thread_id, None)
                    .ok()
                    .map(|(_, scope)| scope)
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
            pl_studio_storage::session_layout::safe_path(&paths, &root).await?;
            let bytes = FileResourceStore::new(root)
                .read(reference, tokio_util::sync::CancellationToken::new())
                .await?;
            Ok(bytes.to_vec())
        })
        .await
    }

    /// Reopens the input of an explicitly rejected attempt without removing its workspace.
    pub async fn reopen_session_draft(
        &self,
        closing: impl Future<Output = ()> + Send,
        host: Arc<dyn DraftWorkspaceHost>,
        request: DraftStartRequest,
    ) -> Result<SessionDraft> {
        let studio = self.clone();
        self.run_command(closing, async move {
            let paths = studio.store.paths().clone();
            let project = studio
                .directory
                .project_snapshot()
                .await
                .into_iter()
                .find(|project| project.id == request.workspace_id);
            let (start, scope_path, mut scope, lease, draft) = tokio::task::spawn_blocking({
                let studio = studio.clone();
                let host = host.clone();
                let paths = paths.clone();
                move || {
                    let (scope_path, scope) = resolve_active_scope(
                        &paths,
                        &request.thread_id,
                        Some(&request.workspace_id),
                    )?;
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
                        return Ok((start, scope_path, scope, None, None));
                    }
                    let draft = start.read_draft()?;
                    let lease = host.worktree(request.thread_id.as_str());
                    ensure!(
                        draft.revision == request.expected_revision
                            && start.can_reopen()?
                            && studio
                                .directory
                                .directory_facts(request.thread_id.as_str())
                                .is_none()
                            && (draft.content.workspace_mode == ThreadWorkspaceMode::Worktree || lease.is_none()),
                        StudioError::new(
                            StudioErrorCode::Conflict,
                            "first input still owns workspace or session resources",
                            false
                        )
                    );
                    Ok::<_, anyhow::Error>((start, scope_path, scope, lease, Some(draft)))
                }
            })
            .await??;

            if scope.reopening {
                return studio
                    .finish_reopening_draft(host.as_ref(), start, scope_path, scope)
                    .await;
            }
            let binding = if lease.is_none() && let Some(project) = project.filter(|project| project.kind == WorkspaceKind::Project) {
                match studio.rejected_draft_workspace(host.as_ref(), &start, project.ssh_alias.is_some(), scope.thread_id.as_str()).await {
                    Ok(binding) => Some(binding),
                    Err(error) => {
                        tracing::warn!(%error, "preserving the rejected ACP workspace while reopening input");
                        None
                    }
                }
            } else { None };
            if binding.is_none() {
                if let Some(lease) = lease {
                    host.preserve_worktree(lease).await?;
                }
                // Keep the original workspace and publish a new editable draft
                // after copying its verified attachment resources.
                let mut draft = draft.context("rejected draft is missing")?;
                let original = FileResourceStore::new(start.root()?.join("resources"));
                draft.identity = new_root_identity()?;
                let root = paths.draft_session_dir(draft.identity.thread_id.as_str())?;
                pl_studio_storage::session_layout::safe_path(&paths, &root).await?;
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
                    write_json(&paths, &scope_path, &scope)?;
                    Ok(draft)
                })
                .await?;
            }
            let reopen_scope_path = scope_path.clone();
            let scope = tokio::task::spawn_blocking(move || {
                scope.reopening = true;
                scope.reopen_workspace = binding.flatten();
                write_json(&paths, &reopen_scope_path, &scope)?;
                Ok::<_, anyhow::Error>(scope)
            })
            .await??;
            studio
                .finish_reopening_draft(host.as_ref(), start, scope_path, scope)
                .await
        })
        .await
    }

    async fn rejected_draft_workspace(
        &self,
        host: &dyn DraftWorkspaceHost,
        start: &DraftStart,
        remote: bool,
        owner: &str,
    ) -> Result<Option<WorkspaceIdentity>> {
        use pl_studio_storage::workspace_identity::WorkspaceEndpoint;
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
        host.settle_resources(owner, binding.as_ref(), false)?;
        Ok(binding)
    }

    async fn finish_reopening_draft(
        &self,
        host: &dyn DraftWorkspaceHost,
        start: DraftStart,
        scope_path: std::path::PathBuf,
        scope: DraftScope,
    ) -> Result<SessionDraft> {
        let owner = scope.thread_id.as_str();
        ensure!(
            self.directory.directory_facts(owner).is_none() && host.worktree(owner).is_none(),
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
        host.settle_resources(owner, scope.reopen_workspace.as_ref(), true)?;
        if let Some(identity) = stored {
            self.store
                .clear_rejected_workspace_identity(owner, &identity)
                .await?;
        }
        start
            .update_preparation(move |start| start.finish_reopen(&scope_path, scope))
            .await
    }

    pub async fn discard_session_draft(
        &self,
        closing: impl Future<Output = ()> + Send,
        thread_id: ThreadId,
        expected_revision: u64,
    ) -> Result<()> {
        let paths = self.store.paths().clone();
        let running = self.draft_start.clone();
        self.run_command(closing, async move {
            tokio::task::spawn_blocking(move || {
                ensure!(
                    !running.is_active(&thread_id),
                    StudioError::new(StudioErrorCode::Busy, "first input is running", true)
                );
                let (path, mut scope) = resolve_active_scope(&paths, &thread_id, None)?;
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

/// Allocate the same root Session/Agent/Thread identity used by every Studio backend.
/// Keep both the generation order and the existing prefix-based ID algorithm.
pub fn new_root_identity() -> Result<AgentThreadIdentity> {
    Ok(AgentThreadIdentity {
        session_id: SessionId::new(new_id("session"))?,
        agent_id: AgentId::new(new_id("agent"))?,
        parent_agent_id: None,
        thread_id: ThreadId::new(new_id("thread"))?,
    })
}
