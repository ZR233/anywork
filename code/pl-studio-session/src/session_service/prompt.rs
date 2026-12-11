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
}
impl<G: SessionGeneration> SessionService<G> {
    pub fn consume_session_retry_input(
        &self,
        thread_id: &ThreadId,
        expected_operation: Option<&str>,
    ) -> Result<()> {
        self.reads
            .consume_session_retry_input(thread_id, expected_operation)
    }

    pub async fn finish_session_retry_input(&self, thread_id: &str) {
        let reads = Arc::clone(&self.reads);
        let thread_id = thread_id.to_owned();
        let result = tokio::task::spawn_blocking(move || -> Result<()> {
            reads.consume_session_retry_input(&ThreadId::new(thread_id)?, None)
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::warn!("unable to record consumption of a rejected first input");
        }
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

    /// Record an accepted Native input after the Core receipt and any attachment finalization.
    pub async fn record_native_prompt_accepted(&self, thread_id: &str, first: bool) {
        if first {
            self.finish_session_retry_input(thread_id).await;
        }
        self.reads
            .directory
            .record_user_message(thread_id, crate::unix_seconds());
        self.residency.touch(thread_id);
    }
}
