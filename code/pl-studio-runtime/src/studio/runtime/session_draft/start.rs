use super::*;

use crate::studio::{
    StudioStartNewThreadRequest, StudioStartNewThreadResponse, StudioSubmitPromptOptions,
    ThreadPreparationObserver,
};

mod direct;
#[cfg(test)]
mod tests;

pub use pl_studio_session::session_draft::{DraftStartRequest, DraftStartState};

impl StudioRuntime {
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
        let driver = self.first_input_driver();
        Box::pin(
            self.session_commands
                .domain
                .submit_session_draft(request, move |start, draft| {
                    Box::pin(driver.submit_frozen_draft(start, draft, observer))
                }),
        )
    }
}

impl FirstInputDriver {
    async fn submit_frozen_draft(
        self,
        start: std::sync::Arc<DraftStart>,
        draft: SessionDraft,
        observer: Option<ThreadPreparationObserver>,
    ) -> Result<DraftStartState> {
        let content = draft.content.clone();
        let input = start.retained_input(draft);
        match content.backend.clone() {
            DraftBackend::Acp { .. } => {
                self.start_acp_draft(start, content, input, observer, Vec::new())
                    .await
            }
            DraftBackend::Native {
                route: Some(route),
                service_tier,
            } => self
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
                        worktree_base_ref: content.worktree_base_ref,
                        options: StudioSubmitPromptOptions::default(),
                        preparation_observer: observer,
                    },
                    start,
                )
                .await
                .map(|response| DraftStartState::Settled {
                    receipt: Box::new(response),
                }),
            DraftBackend::Native { route: None, .. } => {
                Err(StudioError::invalid_argument("a native model route is required").into())
            }
        }
    }
}
