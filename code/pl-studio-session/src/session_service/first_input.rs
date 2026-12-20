//! First input is one durable operation across desktop, direct starts and recovery.
//! A reader can take over reconciliation only after the original publisher releases its claim.
mod recovery;

enum Origin {
    Desktop,
    Direct,
}

use crate::{
    SessionGeneration, SessionService,
    session_draft::{DraftStart, DraftStartRequest, DraftStartState, StartClaim},
};
use anyhow::{Result, ensure};
use pl_protocol::{AgentThreadIdentity, ThreadId};
use pl_studio_protocol::{
    AcpComposerReceipt, AcpSessionTarget, DraftBackend, SessionDraft, StudioError, StudioErrorCode,
};
use std::{future::Future, sync::Arc};

// Keep backend preparation futures out of the caller and publication task frames.
type FirstInputFuture = futures::future::BoxFuture<'static, Result<DraftStartState>>;

/// Live evidence tied to the exact resident session generation. An absent
/// receipt is inconclusive and never authorizes another dispatch.
pub trait FirstInputEvidence: Send + Sync + 'static {
    fn acp_receipt(
        &self,
        identity: &AgentThreadIdentity,
        operation: &str,
    ) -> Result<Option<(AcpSessionTarget, AcpComposerReceipt)>>;
    fn native_cursor(&self, thread: &str, operation: &str) -> Option<u64>;
}

impl<G: SessionGeneration + FirstInputEvidence> SessionService<G> {
    pub fn cancel_session_draft_start(&self, request: &DraftStartRequest) -> bool {
        self.drafts.draft_start.cancel(request)
    }

    pub async fn claim_first_input(&self, start: Arc<DraftStart>) -> Result<StartClaim> {
        let _guard = self.admit_first_input(&start.request().thread_id).await?;
        self.drafts.draft_start.claim(start)
    }

    async fn admit_first_input(
        &self,
        thread_id: &ThreadId,
    ) -> Result<(
        tokio::sync::OwnedRwLockReadGuard<()>,
        pl_lifecycle::KeyedMutexGuard<String>,
    )> {
        let admission = self.thread_lifecycle_admission().await?;
        let root_lock = self.lock_root(thread_id.as_str()).await;
        if let Some(deletion) = self.reads.storage.thread_delete(thread_id.as_str()).await? {
            use pl_studio_storage::thread_delete::DeletePhase;
            return Err(if matches!(
                deletion.phase,
                DeletePhase::DataDeleted | DeletePhase::Published
            ) {
                StudioError::not_found("session")
            } else {
                StudioError::new(
                    StudioErrorCode::Busy,
                    "Session deletion is in progress",
                    true,
                )
            }
            .into());
        }
        Ok((admission, root_lock))
    }

    async fn run_first_input(
        &self,
        start: Arc<DraftStart>,
        command: FirstInputFuture,
    ) -> Result<DraftStartState> {
        let claim = self.claim_first_input(start).await?;
        claim.run(&self.drafts.composer_staging, command).await
    }

    fn bind_start(&self, request: DraftStartRequest) -> Result<Arc<DraftStart>> {
        let mut start = DraftStart::bind(self.reads.storage.paths().clone(), request)?;
        start.set_scope_lock(self.draft_scope_lock().clone());
        Ok(Arc::new(start))
    }
    pub async fn read_draft_start(
        self: &Arc<Self>,
        request: DraftStartRequest,
    ) -> Result<Option<DraftStartState>> {
        let start = self.bind_start(request)?;
        let service = self.clone();
        self.drafts
            .composer_staging
            .spawn_publication(async move {
                // A read can report an active attempt, but cannot reconcile it while its
                // owner is still responsible for publishing the remote/session result.
                let admission = service
                    .admit_first_input(&start.request().thread_id)
                    .await?;
                let (running, journal) = {
                    let _scope = service.draft_scope_lock().lock().await;
                    let running = service
                        .drafts
                        .draft_start
                        .active(&start.request().thread_id);
                    let storage = start.clone();
                    let active = running.is_some();
                    let journal = tokio::task::spawn_blocking(move || {
                        storage.read_or_clear_unowned_claim(active)
                    })
                    .await??;
                    (running, journal)
                };
                if let Some(running) = running {
                    ensure!(
                        running.request() == start.request(),
                        StudioError::new(
                            StudioErrorCode::Busy,
                            "another first input is running",
                            true
                        )
                    );
                    return Ok(Some(
                        journal.map_or(DraftStartState::Frozen, |journal| journal.state),
                    ));
                }
                let Some(journal) = journal else {
                    return Ok(None);
                };
                if journal.can_prepare() {
                    return Ok(Some(journal.state));
                }
                let _running = match service.drafts.draft_start.claim(start.clone())? {
                    StartClaim::New(owner) => owner,
                    StartClaim::Existing(_) => return Ok(Some(journal.state)),
                };
                drop(admission);
                // An attempt could have advanced the journal before the claim.
                let latest = start.update_preparation(|start| start.journal()).await?;
                match latest {
                    Some(journal) => service
                        .reconcile_draft_start(&start, journal)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            })?
            .await?
    }

    /// Direct starts share the same publication and recovery rules without taking
    /// the desktop draft scope. Only ACP retains attachment originals before opening.
    pub async fn submit_direct_start<A>(
        self: &Arc<Self>,
        start: DraftStart,
        seed: crate::session_draft::DirectStartInput,
        attachments: impl FnOnce(Arc<DraftStart>) -> A + Send + 'static,
        dispatch: impl FnOnce(Arc<DraftStart>, SessionDraft) -> FirstInputFuture + Send + 'static,
    ) -> Result<DraftStartState>
    where
        A: Future<Output = Result<Vec<pl_studio_protocol::DraftAttachment>>> + Send + 'static,
    {
        let start = Arc::new(start);
        let service = self.clone();
        self.run_first_input(
            start.clone(),
            Box::pin(async move {
                let (mut draft, new) = match start.load_direct_start(seed).await? {
                    Ok(loaded) => loaded,
                    Err(journal) => return service.reconcile_draft_start(&start, journal).await,
                };
                if new {
                    draft.attachments = attachments(start.clone()).await?;
                    let paths = start.paths().clone();
                    draft = tokio::task::spawn_blocking(move || {
                        crate::session_draft::write_draft(&paths, &draft)?;
                        Ok::<_, anyhow::Error>(draft)
                    })
                    .await??;
                }
                service
                    .dispatch_first_input(start, draft, Origin::Direct, dispatch)
                    .await
            }),
        )
        .await
    }

    pub async fn submit_session_draft(
        self: &Arc<Self>,
        request: DraftStartRequest,
        dispatch: impl FnOnce(Arc<DraftStart>, SessionDraft) -> FirstInputFuture + Send + 'static,
    ) -> Result<DraftStartState> {
        crate::command_receipts::validate_operation_id(&request.operation_id)?;
        let start = self.bind_start(request)?;
        let service = self.clone();
        self.run_first_input(
            start.clone(),
            Box::pin(async move {
                let draft = match start
                    .update_preparation(|storage| {
                        if let Some(journal) = storage.journal()?
                            && !journal.can_prepare()
                        {
                            return Ok::<_, anyhow::Error>(Err(journal));
                        }
                        Ok(Ok(storage.read_draft()?))
                    })
                    .await?
                {
                    Ok(draft) => draft,
                    Err(journal) => {
                        return service.reconcile_draft_start(&start, journal).await;
                    }
                };
                service
                    .dispatch_first_input(start, draft, Origin::Desktop, dispatch)
                    .await
            }),
        )
        .await
    }

    async fn dispatch_first_input(
        &self,
        start: Arc<DraftStart>,
        draft: SessionDraft,
        origin: Origin,
        dispatch: impl FnOnce(Arc<DraftStart>, SessionDraft) -> FirstInputFuture,
    ) -> Result<DraftStartState> {
        let native = matches!(draft.content.backend, DraftBackend::Native { .. });
        // Desktop drafts can still point at a published Native identity after a restart.
        // Direct ACP starts have no desktop scope and use their saved association alone.
        if (native || matches!(origin, Origin::Desktop))
            && let Some(state) = self
                .recover_native_before_input(&start, &draft.identity)
                .await?
        {
            return Ok(state);
        }
        match dispatch(start.clone(), draft).await {
            Ok(state) => {
                // Native publishes its receipt alongside the original submission.
                if !native {
                    start.commit_state(state.clone()).await?;
                }
                Ok(state)
            }
            Err(error) if native && matches!(origin, Origin::Desktop) => {
                // Desktop offers the frozen input for editing. Direct callers receive the error.
                let state = tokio::task::spawn_blocking(move || start.journal())
                    .await??
                    .map(|j| j.state);
                match state {
                    Some(state @ DraftStartState::NativeNeedsInput { .. }) => Ok(state),
                    _ => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }
}

impl<G: SessionGeneration + FirstInputEvidence> super::SessionReadLease<G> {
    /// A receipt lookup never activates a cold member or prolongs a retired session.
    pub fn read_acp_first_input_receipt(
        &self,
        identity: &AgentThreadIdentity,
        operation: &str,
    ) -> Result<Option<(AcpSessionTarget, AcpComposerReceipt)>> {
        let Some(session) = self
            .weak_table()
            .upgrade()
            .and_then(|table| table.get(&identity.session_id))
        else {
            return Ok(None);
        };
        session.acp_receipt(identity, operation)
    }
}
