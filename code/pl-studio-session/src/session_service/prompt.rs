//! Product accounting for the first input and its original retry journal.
use super::{SessionDraft, SessionGeneration, SessionReadLease, SessionService, ThreadId};
use crate::session_draft::{DraftStart, DraftStartState};
use anyhow::Result;
use std::sync::Arc;

impl<G: SessionGeneration> SessionReadLease<G> {
    fn published_draft_start(&self, thread_id: &ThreadId) -> Result<Option<DraftStart>> {
        let Some((session, _)) = self.directory.directory_facts(thread_id.as_str()) else {
            return Ok(None);
        };
        if session.archived || session.last_user_message_at.is_some() {
            return Ok(None);
        }
        DraftStart::read_published(self.storage.paths(), thread_id, &session.workspace_id)
    }

    fn consume_session_retry_input(
        &self,
        thread_id: &ThreadId,
        expected_operation: Option<&str>,
    ) -> Result<()> {
        let Some(start) = self.published_draft_start(thread_id)? else {
            return Ok(());
        };
        start.consume_retry_input(expected_operation)
    }
    pub(super) async fn finish_session_retry_input(self: &Arc<Self>, thread_id: &str) {
        let reads = Arc::clone(self);
        let thread_id = thread_id.to_owned();
        let result = tokio::task::spawn_blocking(move || -> Result<()> {
            reads.consume_session_retry_input(&ThreadId::new(thread_id)?, None)
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::warn!("unable to record consumption of a rejected first input");
        }
    }
}
impl<G: SessionGeneration> SessionService<G> {
    /// Discard only the frozen input for the named attempt, under the same scope
    /// lock and tracked publication as editing the draft.
    pub async fn discard_session_retry_input(
        &self,
        thread_id: ThreadId,
        operation_id: String,
    ) -> Result<()> {
        crate::command_receipts::validate_operation_id(&operation_id)?;
        let reads = self.reads.clone();
        self.drafts
            .run_command(self.shutdown.committed(), async move {
                tokio::task::spawn_blocking(move || {
                    reads.consume_session_retry_input(&thread_id, Some(&operation_id))
                })
                .await?
            })
            .await
    }

    pub async fn finish_session_retry_input(&self, thread_id: &str) {
        self.reads.finish_session_retry_input(thread_id).await;
    }

    /// Read the frozen first input only while a published root still needs user input.
    pub async fn read_session_retry_input(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<SessionDraft>> {
        let reads = Arc::clone(&self.reads);
        tokio::task::spawn_blocking(move || {
            let Some(start) = reads.published_draft_start(&thread_id)? else {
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
}
