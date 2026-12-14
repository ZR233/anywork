use std::future::Future;

use anyhow::{Context, Result, ensure};

use super::StudioRuntime;
use super::composer::source::sources;
use crate::studio::paths::StudioPaths;
use crate::{
    ComposerAttachmentSource, StudioError, StudioErrorCode, ThreadId, ThreadWorkspaceMode,
};
pub use pl_studio_protocol::{
    DraftAcpSelection, DraftAttachment, DraftBackend, SessionDraft, SessionDraftContent,
};
use pl_studio_storage::resource_store::FileResourceStore;

mod migration;
mod native;
mod start;
mod workspace;
pub(super) use pl_studio_session::session_draft::DraftStart;
pub use start::{DraftStartRequest, DraftStartState};
pub(super) use workspace::local_thread_workspace;

#[cfg(test)]
use pl_studio_session::session_draft::{DraftScope, write_json};
use pl_studio_session::session_draft::{
    DraftWorkspaceHost, read_draft_scope, retire_scope_if_matches, validate_path,
};

/// Only keep the resources needed through publication and the first dispatch.
pub(super) struct FirstInputDriver {
    pub(super) commands: std::sync::Arc<super::SessionCommandOwner>,
    pub(super) workspace: DraftWorkspaceAdapter,
    pub(super) ssh_manager: std::sync::Arc<pl_tool::remote::SshManager>,
    pub(super) title_tasks: super::ThreadTitleTasks,
    pub(super) run_export: Option<std::sync::Arc<dyn pl_studio_protocol::run_capture::RunCapture>>,
}

impl StudioRuntime {
    fn first_input_driver(&self) -> FirstInputDriver {
        FirstInputDriver {
            commands: self.session_commands.clone(),
            workspace: DraftWorkspaceAdapter {
                worktrees: self.workspaces.worktrees.clone(),
                recovery: self.workspaces.workspace_recovery.clone(),
            },
            ssh_manager: self.workspaces.ssh_manager.clone(),
            title_tasks: self.title_tasks.clone(),
            run_export: self.lifecycle.run_export.clone(),
        }
    }

    pub async fn add_session_draft_attachments(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
        upload_operation: String,
        inputs: Vec<ComposerAttachmentSource>,
    ) -> Result<SessionDraft> {
        // Keep operation-bound source authorization and reading on the existing transport.
        let operation = self
            .session_commands
            .composer_staging
            .begin(&upload_operation, &inputs)?;
        operation.start(&inputs)?;
        let sources = sources(&operation, &inputs).await?;
        let paths = self.store.product().paths().clone();
        self.sessions()
            .add_session_draft_attachments(
                thread_id,
                expected_revision,
                operation,
                sources.len(),
                move |root, cancellation| async move {
                    retain_draft_attachments(&paths, root, &sources, &cancellation).await
                },
            )
            .await
    }
}

/// Only the physical lease owner and its existing recovery publisher survive into
/// the owned draft publication. No model, connector or whole Runtime lease is kept.
#[derive(Clone)]
pub(in crate::studio::runtime) struct DraftWorkspaceAdapter {
    pub(in crate::studio::runtime) worktrees:
        crate::studio::worktree::worktree_lease::WorktreeLeaseOwner,
    pub(in crate::studio::runtime) recovery: std::sync::Arc<super::lifecycle::WorkspaceRecovery>,
}

impl DraftWorkspaceHost for DraftWorkspaceAdapter {
    fn worktree(&self, owner: &str) -> Option<pl_studio_storage::worktree_lease::WorktreeLease> {
        self.worktrees.get(owner)
    }

    fn preserve_worktree(
        &self,
        lease: pl_studio_storage::worktree_lease::WorktreeLease,
    ) -> futures::future::BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let retained = self
                .worktrees
                .preserve_failed_session_binding(&lease)
                .await?;
            self.recovery
                .settle_session_worktree_failure(
                    &retained.owner_thread_id,
                    Some("The rejected draft was reopened with its worktree retained"),
                )
                .await;
            Ok(())
        })
    }

    fn settle_resources(
        &self,
        owner: &str,
        binding: Option<&crate::studio::worktree::worktree_lease::WorkspaceIdentity>,
        removing: bool,
    ) -> Result<()> {
        self.worktrees
            .settle_rejected_workspace_resources(owner, binding, removing)
    }
}

pub(super) async fn retain_draft_attachments(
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
