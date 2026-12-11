use std::sync::Arc;

use super::*;
use crate::studio::worktree::worktree_lease::WorktreeLease;
use crate::studio::{
    StudioStartNewThreadRequest, StudioStartNewThreadResponse, StudioSubmitPromptOptions,
    ThreadPreparationObserver, ThreadPreparationStage, WorkspaceRecord,
};

mod direct;
pub(in crate::studio::runtime) use direct::retain_direct_native_input;
#[cfg(test)]
mod tests;

use pl_studio_session::session_draft::{DraftStart, FrozenRoot, Journal, StartClaim};
pub use pl_studio_session::session_draft::{DraftStartRequest, DraftStartState};

impl super::super::SessionCommandOwner {
    pub(in crate::studio::runtime) fn published_draft_start(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Option<DraftStart>> {
        let Some((session, _)) = self.directory.directory_facts(thread_id.as_str()) else {
            return Ok(None);
        };
        if session.archived || session.last_user_message_at.is_some() {
            return Ok(None);
        }
        DraftStart::read_published(self.store.paths(), thread_id, &session.workspace_id)
    }

    pub(in crate::studio::runtime) fn consume_session_retry_input(
        &self,
        thread_id: &ThreadId,
        expected_operation: Option<&str>,
    ) -> Result<()> {
        let Some(start) = self.published_draft_start(thread_id)? else {
            return Ok(());
        };
        start.consume_retry_input(expected_operation)
    }

    pub(in crate::studio::runtime) async fn finish_session_retry_input(&self, thread_id: &str) {
        let studio = self.clone();
        let thread_id = thread_id.to_owned();
        let result = tokio::task::spawn_blocking(move || -> Result<()> {
            studio.consume_session_retry_input(&ThreadId::new(thread_id)?, None)
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::warn!("unable to record consumption of a rejected first input");
        }
    }
}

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

    async fn admit_first_input(
        &self,
        thread_id: &ThreadId,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let admission = self.thread_lifecycle_admission().await?;
        if let Some(deletion) = self.store.thread_delete(thread_id.as_str()).await? {
            use crate::studio::store::thread_delete::DeletePhase;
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
        Ok(admission)
    }

    async fn run_first_input<T: Clone + Send + Sync + 'static>(
        &self,
        start: Arc<DraftStart>,
        command: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let claim = {
            let _admission = self.admit_first_input(&start.request().thread_id).await?;
            self.draft_start.claim(start)?
        };
        claim.run(&self.composer_staging, command).await
    }

    /// The original frozen input of a published session that still needs user input.
    pub async fn read_session_retry_input(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<SessionDraft>> {
        let studio = self.clone();
        tokio::task::spawn_blocking(move || {
            let Some(start) = studio.session_commands.published_draft_start(&thread_id)? else {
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

    pub async fn discard_session_retry_input(
        &self,
        thread_id: ThreadId,
        operation_id: String,
    ) -> Result<()> {
        Self::validate_operation_id(&operation_id)?;
        let studio = self.clone();
        self.run_draft_command(async move {
            tokio::task::spawn_blocking(move || {
                studio
                    .session_commands
                    .consume_session_retry_input(&thread_id, Some(&operation_id))
            })
            .await?
        })
        .await
    }

    /// Requests cancellation of the admitted operation. The journal and its
    /// receipt remain authoritative about whether any side effect occurred.
    pub fn cancel_session_draft_start(&self, request: &DraftStartRequest) -> bool {
        self.draft_start.cancel(request)
    }

    async fn reconcile_draft_start(
        &self,
        start: &Arc<DraftStart>,
        journal: Journal,
    ) -> Result<DraftStartState> {
        let known_reference = journal.acp_reference.clone().or_else(|| {
            if !matches!(
                journal.state,
                DraftStartState::BackendOpening | DraftStartState::Published
            ) {
                return None;
            }
            let (session, agent) = self
                .agent_facility
                .directory_state
                .directory_facts(journal.root.identity.thread_id.as_str())?;
            if session.session_id != journal.root.identity.session_id.as_str()
                || agent.agent_id != journal.root.identity.agent_id.as_str()
            {
                return None;
            }
            match agent.backend {
                crate::AgentBackend::Acp { reference } => Some(reference),
                _ => None,
            }
        });
        if matches!(
            journal.state,
            DraftStartState::BackendOpening
                | DraftStartState::BackendReady { .. }
                | DraftStartState::Published
        ) && let (Some(session), Some(reference)) = (&journal.acp_session, &known_reference)
        {
            let thread_id = journal.root.identity.thread_id.to_string();
            let _admission = self.thread_lifecycle_admission().await?;
            let events = &self.agent_facility.directory_state;
            if let Some((current, agent)) = events.directory_facts(&thread_id) {
                ensure!(
                    current.session_id == session.session_id
                        && agent.agent_id == journal.root.identity.agent_id.as_str()
                        && matches!(&agent.backend, crate::AgentBackend::Acp { reference: active } if active == reference),
                    "published ACP association differs from the first input journal"
                );
            } else {
                self.ensure_project_thread_admission_open(&session.workspace_id)?;
                events
                    .commit_directory(crate::studio::store::directory::DirectoryDelta {
                        session_upserts: vec![session.clone()],
                        agent_upserts: vec![crate::studio::records::AgentDirectoryRecord {
                            agent_id: journal.root.identity.agent_id.to_string(),
                            session_id: journal.root.identity.session_id.to_string(),
                            parent_agent_id: None,
                            thread_id: thread_id.clone(),
                            role: crate::config::ROOT_AGENT_ROUTE_KEY.into(),
                            title: None,
                            backend: crate::AgentBackend::Acp {
                                reference: reference.clone(),
                            },
                            explicitly_closed: false,
                            created_at: session.created_at,
                            updated_at: session.updated_at,
                        }],
                        ..Default::default()
                    })
                    .await?;
            }
            let state = DraftStartState::AcpNeedsInput {
                thread_id,
                error: crate::AcpBusinessFailure {
                    kind: crate::AcpBusinessFailureKind::NotReady,
                    message: "The original ACP session was recovered. Review its configuration before sending the saved input.".into(),
                    rpc_code: None,
                    rpc_data: None,
                    auth_methods: Vec::new(),
                },
            };
            start.publish_acp(reference.clone())?;
            start.commit_state(state.clone()).await?;
            return Ok(state);
        }
        if matches!(journal.state, DraftStartState::Published) {
            return self
                .recover_native_before_input(start, &journal.root.identity)
                .await?
                .context("published first input is missing its native session");
        }
        if !matches!(journal.state, DraftStartState::InputDispatching) {
            if journal.state.is_handoff_terminal() {
                start
                    .update_preparation(|start| {
                        start.finish_handoff();
                        Ok(())
                    })
                    .await?;
            }
            return Ok(journal.state);
        }
        let thread_id = journal.root.identity.thread_id.as_str();
        let Some((session, agent)) = self
            .agent_facility
            .directory_state
            .directory_facts(thread_id)
        else {
            return Ok(journal.state);
        };
        ensure!(
            session.session_id == journal.root.identity.session_id.as_str()
                && agent.agent_id == journal.root.identity.agent_id.as_str()
                && session.workspace_id == journal.request.workspace_id,
            "published first input identity differs from the journal"
        );
        if let Some(reference) = &journal.acp_reference {
            ensure!(
                matches!(&agent.backend, crate::AgentBackend::Acp { reference: active } if active == reference),
                "published ACP association differs from the first input journal"
            );
            if let Some((target, receipt)) = self.session_reads.read_acp_first_input_receipt(
                &journal.root.identity,
                &journal.request.operation_id,
            )? {
                let state = DraftStartState::AcpSettled { target, receipt };
                start.commit_state(state.clone()).await?;
                return Ok(state);
            }
            return Ok(journal.state);
        }
        let Some(thread) = self.find_owned_thread(thread_id)? else {
            return Ok(journal.state);
        };
        let accepted = self.session_of(thread_id).and_then(|session| {
            session.observed_thread(thread_id).and_then(|thread| {
                thread
                    .snapshot()
                    .inputs
                    .iter()
                    .find(|input| input.input.id == journal.request.operation_id)
                    .map(|input| input.accepted_sequence)
            })
        });
        // Current omits the admission fence. A restored input has a zero sequence;
        // recover the original receipt from History even if the input is still pending.
        let accepted = match accepted.filter(|&cursor| cursor != 0) {
            Some(cursor) => Some(cursor),
            None => {
                self.native_acceptance_from_history(thread_id, &journal.request.operation_id)
                    .await?
            }
        };
        let Some(cursor) = accepted else {
            return Ok(journal.state);
        };
        let state = DraftStartState::Settled {
            receipt: Box::new(StudioStartNewThreadResponse {
                thread,
                submission: crate::studio::StudioSubmitPromptResponse {
                    thread_id: thread_id.to_owned(),
                    input_id: journal.request.operation_id,
                    cursor,
                },
            }),
        };
        start.commit_state(state.clone()).await?;
        Ok(state)
    }

    async fn native_acceptance_from_history(
        &self,
        thread_id: &str,
        input_id: &str,
    ) -> Result<Option<u64>> {
        use crate::history::{EventPayloadEnvelope, HistoryDemand, HistoryEventKind};

        let reader = match self.store.open_history_reader(thread_id).await {
            Ok(reader) => reader,
            Err(error)
                if error
                    .downcast_ref::<StudioError>()
                    .is_some_and(|error| error.code == StudioErrorCode::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let result = reader
            .original_for_entity(
                input_id.to_owned(),
                None,
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: 1024 * 1024,
                },
            )
            .await;
        reader.close().await;
        let Some(event) = result? else {
            return Ok(None);
        };
        if event.kind != HistoryEventKind::InputAccepted
            || !matches!(event.source, Some(crate::ChatSourceId::Input { input_id: id }) if id == input_id)
        {
            return Ok(None);
        }
        let envelope: EventPayloadEnvelope = serde_json::from_str(&event.payload_json)?;
        Ok(envelope
            .data
            .get("acceptedSequence")
            .and_then(serde_json::Value::as_u64))
    }

    async fn recover_native_before_input(
        &self,
        start: &Arc<DraftStart>,
        identity: &AgentThreadIdentity,
    ) -> Result<Option<DraftStartState>> {
        let Some((session, agent)) = self
            .agent_facility
            .directory_state
            .directory_facts(identity.thread_id.as_str())
        else {
            return Ok(None);
        };
        ensure!(
            session.session_id == identity.session_id.as_str()
                && session.workspace_id == start.request().workspace_id
                && agent.agent_id == identity.agent_id.as_str()
                && matches!(agent.backend, crate::AgentBackend::Native { .. }),
            "published members cannot repeat first input preparation"
        );
        let thread = self
            .find_owned_thread(identity.thread_id.as_str())?
            .context("published draft thread is unavailable")?;
        let state = DraftStartState::NativeNeedsInput {
            thread: Box::new(thread),
            error: StudioError::new(
                StudioErrorCode::Unavailable,
                "The session was recovered before its first input was dispatched.",
                false,
            ),
        };
        start.commit_state(state.clone()).await?;
        Ok(Some(state))
    }

    pub async fn read_draft_start(
        &self,
        request: DraftStartRequest,
    ) -> Result<Option<DraftStartState>> {
        let mut start = DraftStart::bind(self.store.paths().clone(), request)?;
        start.set_scope_lock(self.sessions().draft_scope_lock().clone());
        let start = Arc::new(start);
        let studio = self.clone();
        self.composer_staging
            .spawn_publication(async move {
                // A read can report an active attempt, but cannot reconcile it while its
                // owner is still responsible for publishing the remote/session result.
                let admission = studio.admit_first_input(&start.request().thread_id).await?;
                let (running, journal) = {
                    let _scope = studio.sessions().draft_scope_lock().lock().await;
                    let running = studio.draft_start.active(&start.request().thread_id);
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
                let _running = match studio.draft_start.claim(start.clone())? {
                    StartClaim::New(owner) => owner,
                    StartClaim::Existing(_) => return Ok(Some(journal.state)),
                };
                drop(admission);
                // An attempt could have advanced the journal before the claim.
                let latest = start.update_preparation(|start| start.journal()).await?;
                match latest {
                    Some(journal) => studio
                        .reconcile_draft_start(&start, journal)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            })?
            .await?
    }

    pub fn submit_session_draft(
        &self,
        request: DraftStartRequest,
        observer: Option<ThreadPreparationObserver>,
    ) -> impl Future<Output = Result<DraftStartState>> + Send + '_ {
        // Callers may construct competing submissions together; keep this full lifecycle
        // future off their inline frame before they store or poll it.
        Box::pin(async move {
            Self::validate_operation_id(&request.operation_id)?;
            let mut start = DraftStart::bind(self.store.paths().clone(), request)?;
            start.set_scope_lock(self.sessions().draft_scope_lock().clone());
            let start = Arc::new(start);
            let studio = self.clone();
            self.run_first_input(start.clone(), async move {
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
                    Err(journal) => return studio.reconcile_draft_start(&start, journal).await,
                };
                if let Some(state) = studio
                    .recover_native_before_input(&start, &draft.identity)
                    .await?
                {
                    return Ok(state);
                }
                let content = draft.content.clone();
                let input = start.retained_input(draft);
                let state = match content.backend.clone() {
                    DraftBackend::Acp { .. } => {
                        studio
                            .start_acp_draft(start.clone(), content, input, observer, Vec::new())
                            .await?
                    }
                    DraftBackend::Native {
                        route: Some(route),
                        service_tier,
                    } => {
                        let response = studio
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
                            .await;
                        match response {
                            Ok(response) => {
                                return Ok(DraftStartState::Settled {
                                    receipt: Box::new(response),
                                });
                            }
                            Err(error) => {
                                let journal = start.clone();
                                let state = tokio::task::spawn_blocking(move || journal.journal())
                                    .await??
                                    .map(|journal| journal.state);
                                if let Some(state @ DraftStartState::NativeNeedsInput { .. }) =
                                    state
                                {
                                    return Ok(state);
                                }
                                return Err(error);
                            }
                        }
                    }
                    DraftBackend::Native { route: None, .. } => {
                        return Err(StudioError::invalid_argument(
                            "a native model route is required",
                        )
                        .into());
                    }
                };
                let persisted = state.clone();
                start.commit_state(persisted).await?;
                Ok(state)
            })
            .await
        })
    }
}
