use std::future::Future;

use anyhow::{Context, Result, ensure};

use super::StudioRuntime;
use super::composer::source::sources;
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
#[cfg(test)]
use pl_studio_session::session_draft::{DraftScope, write_json};
use pl_studio_session::session_draft::{
    DraftWorkspaceHost, read_draft_scope, retire_scope_if_matches, validate_path, write_draft,
};

impl StudioRuntime {
    async fn run_draft_command<T: Send + 'static>(
        &self,
        command: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        self.session_drafts
            .run_command(self.shutdown_latch.committed(), command)
            .await
    }

    pub(in crate::studio::runtime) async fn retire_deleted_session_scope(
        &self,
        deletion: &crate::studio::store::thread_delete::ThreadDeleteOperation,
    ) -> Result<()> {
        self.session_drafts
            .retire_deleted_session_scope(deletion)
            .await
    }

    pub async fn get_or_create_session_draft(&self) -> Result<SessionDraft> {
        self.session_drafts
            .get_or_create_session_draft(
                self.shutdown_latch.committed(),
                self.draft_workspace_adapter(),
            )
            .await
    }

    pub async fn save_session_draft(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
        content: SessionDraftContent,
    ) -> Result<SessionDraft> {
        self.session_drafts
            .save_session_draft(
                self.shutdown_latch.committed(),
                thread_id,
                expected_revision,
                content,
            )
            .await
    }

    pub async fn add_session_draft_attachments(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
        upload_operation: String,
        inputs: Vec<ComposerAttachmentSource>,
    ) -> Result<SessionDraft> {
        // Keep operation-bound source authorization and reading on the existing transport.
        let operation = self.composer_staging.begin(&upload_operation, &inputs)?;
        operation.start(&inputs)?;
        let sources = sources(&operation, &inputs).await?;
        let paths = self.store.paths().clone();
        self.session_drafts
            .add_session_draft_attachments(
                self.shutdown_latch.committed(),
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

    pub async fn remove_session_draft_attachment(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
        attachment_id: String,
    ) -> Result<SessionDraft> {
        self.session_drafts
            .remove_session_draft_attachment(
                self.shutdown_latch.committed(),
                thread_id,
                expected_revision,
                attachment_id,
            )
            .await
    }

    pub async fn read_session_draft_attachment(
        &self,
        thread_id: ThreadId,
        attachment_id: String,
    ) -> Result<Vec<u8>> {
        self.session_drafts
            .read_session_draft_attachment(
                self.shutdown_latch.committed(),
                thread_id,
                attachment_id,
            )
            .await
    }

    pub async fn reopen_session_draft(&self, request: DraftStartRequest) -> Result<SessionDraft> {
        self.session_drafts
            .reopen_session_draft(
                self.shutdown_latch.committed(),
                self.draft_workspace_adapter(),
                request,
            )
            .await
    }

    pub async fn discard_session_draft(
        &self,
        thread_id: ThreadId,
        expected_revision: u64,
    ) -> Result<()> {
        self.session_drafts
            .discard_session_draft(
                self.shutdown_latch.committed(),
                thread_id,
                expected_revision,
            )
            .await
    }

    fn draft_workspace_adapter(&self) -> DraftWorkspaceAdapter {
        DraftWorkspaceAdapter {
            worktrees: self.agent_facility.worktrees.clone(),
            recovery: self.workspace_recovery.clone(),
        }
    }
}

/// Only the physical lease owner and its existing recovery publisher survive into
/// the owned draft publication. No model, connector or whole Runtime lease is kept.
#[derive(Clone)]
struct DraftWorkspaceAdapter {
    worktrees: crate::studio::worktree::worktree_lease::WorktreeLeaseOwner,
    recovery: std::sync::Arc<super::lifecycle::WorkspaceRecovery>,
}

impl DraftWorkspaceHost for DraftWorkspaceAdapter {
    type Lease = crate::studio::worktree::worktree_lease::WorktreeLease;

    fn worktree(&self, owner: &str) -> Option<Self::Lease> {
        self.worktrees.get(owner)
    }

    async fn preserve_worktree(&self, lease: Self::Lease) -> Result<()> {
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
