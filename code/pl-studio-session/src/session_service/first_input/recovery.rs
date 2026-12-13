//! Reconcile a durable first input without resubmitting it or opening a cold backend.
use super::{DraftStart, DraftStartState, FirstInputEvidence, SessionGeneration, SessionService};
use crate::session_draft::{Journal, StudioStartNewThreadResponse, StudioSubmitPromptResponse};
use anyhow::{Context, Result, ensure};
use pl_protocol::AgentThreadIdentity;
use pl_studio_protocol::{AgentBackend, StudioError, StudioErrorCode};
use std::sync::Arc;

impl<G: SessionGeneration + FirstInputEvidence> SessionService<G> {
    pub(super) async fn reconcile_draft_start(
        &self,
        start: &Arc<DraftStart>,
        journal: Journal,
    ) -> Result<DraftStartState> {
        if let Some(state) = self.recover_acp_before_input(start, &journal).await? {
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
        self.recover_dispatch(start, journal).await
    }

    // A crash can leave an association durable on either side of directory publication.
    async fn recover_acp_before_input(
        &self,
        start: &Arc<DraftStart>,
        journal: &Journal,
    ) -> Result<Option<DraftStartState>> {
        let known_reference = journal.acp_reference.clone().or_else(|| {
            if !matches!(
                journal.state,
                DraftStartState::BackendOpening | DraftStartState::Published
            ) {
                return None;
            }
            let (session, agent) = self
                .reads
                .directory
                .directory_facts(journal.root.identity.thread_id.as_str())?;
            if session.session_id != journal.root.identity.session_id.as_str()
                || agent.agent_id != journal.root.identity.agent_id.as_str()
            {
                return None;
            }
            match agent.backend {
                AgentBackend::Acp { reference } => Some(reference),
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
            let events = &self.reads.directory;
            if let Some((current, agent)) = events.directory_facts(&thread_id) {
                ensure!(
                    current.session_id == session.session_id
                        && agent.agent_id == journal.root.identity.agent_id.as_str()
                        && matches!(&agent.backend, AgentBackend::Acp { reference: active } if active == reference),
                    "published ACP association differs from the first input journal"
                );
            } else {
                self.reads
                    .canonical()
                    .require_project_thread_admission(&session.workspace_id)?;
                events
                    .commit_directory(pl_studio_storage::studio_store::directory::DirectoryDelta {
                        session_upserts: vec![session.clone()],
                        agent_upserts: vec![crate::records::AgentDirectoryRecord {
                            agent_id: journal.root.identity.agent_id.to_string(),
                            session_id: journal.root.identity.session_id.to_string(),
                            parent_agent_id: None,
                            thread_id: thread_id.clone(),
                            role: pl_studio_config::ROOT_AGENT_ROUTE_KEY.into(),
                            title: None,
                            backend: AgentBackend::Acp {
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
            return Ok(Some(state));
        }
        Ok(None)
    }

    // Dispatch is ambiguous until the original backend can prove acceptance.
    async fn recover_dispatch(
        &self,
        start: &Arc<DraftStart>,
        journal: Journal,
    ) -> Result<DraftStartState> {
        let thread_id = journal.root.identity.thread_id.as_str();
        let Some((session, agent)) = self.reads.directory.directory_facts(thread_id) else {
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
                matches!(&agent.backend, AgentBackend::Acp { reference: active } if active == reference),
                "published ACP association differs from the first input journal"
            );
            if let Some((target, receipt)) = self.reads.read_acp_first_input_receipt(
                &journal.root.identity,
                &journal.request.operation_id,
            )? {
                let state = DraftStartState::AcpSettled { target, receipt };
                start.commit_state(state.clone()).await?;
                return Ok(state);
            }
            return Ok(journal.state);
        }
        let Some(thread) = self.reads.canonical().find_directory_thread(thread_id)? else {
            return Ok(journal.state);
        };
        let accepted = self
            .reads
            .resident_for_thread(thread_id)
            .and_then(|member| member.native_cursor(thread_id, &journal.request.operation_id));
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
                submission: StudioSubmitPromptResponse {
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
        use pl_studio_storage::history::{EventPayloadEnvelope, HistoryDemand, HistoryEventKind};

        let reader = match crate::session_reads::open_native_history(
            &self.reads.storage,
            thread_id,
            false,
            crate::session_reads::open_history_database_read_only(
                &self.reads.storage,
                thread_id,
                self.reads.check_history_format,
            ),
        )
        .await
        {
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

    pub(super) async fn recover_native_before_input(
        &self,
        start: &Arc<DraftStart>,
        identity: &AgentThreadIdentity,
    ) -> Result<Option<DraftStartState>> {
        let Some((session, agent)) = self
            .reads
            .directory
            .directory_facts(identity.thread_id.as_str())
        else {
            return Ok(None);
        };
        ensure!(
            session.session_id == identity.session_id.as_str()
                && session.workspace_id == start.request().workspace_id
                && agent.agent_id == identity.agent_id.as_str()
                && matches!(agent.backend, AgentBackend::Native { .. }),
            "published members cannot repeat first input preparation"
        );
        let thread = self
            .reads
            .canonical()
            .find_directory_thread(identity.thread_id.as_str())?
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
}
