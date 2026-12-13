use std::sync::Arc;

use super::*;
use crate::studio::worktree::worktree_lease::WorktreeLease;
use crate::studio::{
    StudioStartNewThreadRequest, StudioStartNewThreadResponse, StudioSubmitPromptOptions,
    ThreadPreparationObserver, ThreadPreparationStage, WorkspaceRecord,
};

mod direct;
#[cfg(test)]
mod tests;

use pl_studio_session::session_draft::{DraftStart, FrozenRoot};
pub use pl_studio_session::session_draft::{DraftStartRequest, DraftStartState};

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

    /// The original frozen input of a published session that still needs user input.
    pub async fn discard_session_retry_input(
        &self,
        thread_id: ThreadId,
        operation_id: String,
    ) -> Result<()> {
        self.sessions()
            .discard_session_retry_input(thread_id, operation_id)
            .await
    }

    /// Requests cancellation of the admitted operation. The journal and its
    /// receipt remain authoritative about whether any side effect occurred.
    pub fn cancel_session_draft_start(&self, request: &DraftStartRequest) -> bool {
        self.session_commands
            .domain
            .cancel_session_draft_start(request)
    }

    pub async fn read_draft_start(
        &self,
        request: DraftStartRequest,
    ) -> Result<Option<DraftStartState>> {
        self.session_commands.domain.read_draft_start(request).await
    }

    pub fn submit_session_draft(
        &self,
        request: DraftStartRequest,
        observer: Option<ThreadPreparationObserver>,
    ) -> impl Future<Output = Result<DraftStartState>> + Send + '_ {
        let studio = self.clone();
        Box::pin(self.session_commands.domain.submit_session_draft(
            request,
            move |start, draft| async move {
                let content = draft.content.clone();
                let input = start.retained_input(draft);
                match content.backend.clone() {
                    DraftBackend::Acp { .. } => {
                        studio
                            .start_acp_draft(start.clone(), content, input, observer, Vec::new())
                            .await
                    }
                    DraftBackend::Native {
                        route: Some(route),
                        service_tier,
                    } => studio
                        .start_native_thread(
                            StudioStartNewThreadRequest {
                                workspace_id: start.request().workspace_id.clone(),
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
                        .await
                        .map(|response| DraftStartState::Settled {
                            receipt: Box::new(response),
                        }),
                    DraftBackend::Native { route: None, .. } => Err(StudioError::invalid_argument(
                        "a native model route is required",
                    )
                    .into()),
                }
            },
        ))
    }
}
