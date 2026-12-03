use sha2::{Digest, Sha256};

use super::*;
use crate::studio::runtime::composer::source::PreparedSource;

struct DirectStartInput {
    draft: SessionDraft,
    fingerprint: String,
}

impl DraftStart {
    pub(in crate::studio::runtime) async fn retain_direct_native_input(
        self: &Arc<Self>,
        sources: &[PreparedSource],
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<()> {
        if sources.is_empty() {
            return Ok(());
        }
        let start = self.clone();
        let Some(mut draft) = tokio::task::spawn_blocking(move || {
            if start.direct_request()?.is_none() {
                return Ok::<_, anyhow::Error>(None);
            }
            Ok(Some(start.read_draft()?))
        })
        .await??
        else {
            return Ok(());
        };
        draft.attachments = retain_draft_attachments(
            &self.paths,
            self.target.join("resources"),
            sources,
            cancellation,
        )
        .await?;
        let start = self.clone();
        tokio::task::spawn_blocking(move || {
            write_draft_at(&start.paths, &start.target.join("draft.json"), &draft)
        })
        .await?
    }
}

impl StudioRuntime {
    /// Starts a root Thread with its first input without owning the desktop composer scope.
    pub async fn start_new_thread(
        &self,
        request: StudioStartNewThreadRequest,
    ) -> Result<StudioStartNewThreadResponse> {
        let content = SessionDraftContent {
            workspace_id: Some(request.workspace_id.clone()),
            workspace_mode: request.workspace_mode,
            mode: request.mode.clone(),
            delegation_mode: request.delegation_mode,
            delegation_preference: request.delegation_preference,
            backend: DraftBackend::Native {
                route: Some(request.route.clone()),
                service_tier: request.service_tier.clone(),
            },
            text: request.input.text.clone(),
        };
        let (start, seed) =
            self.bind_direct_start(content, &request.input, request_fingerprint(&request)?)?;
        let start = Arc::new(start);
        let studio = self.clone();
        self.run_draft_command(async move {
            let _running = studio.claim_first_input(start.clone());
            let draft = match studio.load_direct_start(&start, seed, None).await? {
                Ok(draft) => draft,
                Err(journal) => {
                    return direct_result(studio.reconcile_draft_start(&start, journal).await?);
                }
            };
            if let Some(state) = studio.recover_native_before_input(&start, &draft.identity)? {
                return direct_result(state);
            }
            studio.start_native_thread(request, start).await
        })
        .await
    }

    /// Starts ACP with text and command-line selections decoded against the real peer response.
    pub async fn start_acp_thread(
        &self,
        request: crate::StudioStartAcpThreadRequest,
    ) -> Result<DraftStartState> {
        let content = SessionDraftContent {
            workspace_id: Some(request.workspace_id),
            text: request.input.text.clone(),
            backend: DraftBackend::Acp {
                account_id: request.account_id,
                expected_connection_revision: request.expected_connection_revision,
                selections: Vec::new(),
                legacy_mode: None,
            },
            ..Default::default()
        };
        let frozen = serde_json::to_vec(&(
            &content,
            attachment_fingerprint(&request.input),
            &request.config,
        ))?;
        let (mut start, seed) =
            self.bind_direct_start(content, &request.input, hex::encode(Sha256::digest(frozen)))?;
        start.cancellation = request.cancellation;
        let start = Arc::new(start);
        let studio = self.clone();
        self.run_draft_command(async move {
            let _running = studio.claim_first_input(start.clone());
            let draft = match studio
                .load_direct_start(&start, seed, Some(&request.input))
                .await?
            {
                Ok(draft) => draft,
                Err(journal) => return studio.reconcile_draft_start(&start, journal).await,
            };
            let content = draft.content.clone();
            let input = start.retained_input(draft);
            let outcome = studio
                .start_acp_draft(start.clone(), content, input, None, request.config)
                .await?;
            let persisted = outcome.clone();
            tokio::task::spawn_blocking(move || start.advance(persisted)).await??;
            Ok(outcome)
        })
        .await
    }

    fn bind_direct_start(
        &self,
        content: SessionDraftContent,
        input: &crate::StudioPromptInput,
        fingerprint: String,
    ) -> Result<(DraftStart, DirectStartInput)> {
        crate::studio::runtime::prompt_runner::validate_prompt_content(input)?;
        let workspace_id = content
            .workspace_id
            .clone()
            .context("direct first input workspace is missing")?;
        let owner = serde_json::to_vec(&(&workspace_id, &input.input_id))?;
        let id = format!("thread-direct-{}", hex::encode(Sha256::digest(owner)));
        let identity = AgentThreadIdentity {
            // Direct CLI history and run exports retain their existing root identity contract.
            session_id: crate::SessionId::new(&id)?,
            agent_id: crate::AgentId::new(&id)?,
            parent_agent_id: None,
            thread_id: ThreadId::new(id)?,
        };
        let start = DraftStart::bind(
            self.store.paths().clone(),
            DraftStartRequest {
                thread_id: identity.thread_id.clone(),
                workspace_id,
                expected_revision: 0,
                operation_id: input.input_id.clone(),
            },
        )?;
        Ok((
            start,
            DirectStartInput {
                fingerprint,
                draft: SessionDraft {
                    identity,
                    revision: 0,
                    content,
                    attachments: Vec::new(),
                    active_start: None,
                },
            },
        ))
    }

    async fn load_direct_start(
        &self,
        start: &Arc<DraftStart>,
        seed: DirectStartInput,
        retain_before_open: Option<&crate::StudioPromptInput>,
    ) -> Result<std::result::Result<SessionDraft, Journal>> {
        start.check_cancelled()?;
        let worker = start.clone();
        let existing = tokio::task::spawn_blocking(move || {
            if !worker.target.try_exists()? {
                validate_path(&worker.paths, &worker.source)?;
                std::fs::create_dir_all(&worker.source)?;
            }
            let root = worker.root()?;
            if let Some(saved) = worker.direct_request()? {
                ensure!(
                    saved == seed.fingerprint,
                    StudioError::new(
                        StudioErrorCode::Conflict,
                        "first input request content changed",
                        false
                    )
                );
            } else {
                ensure!(
                    root == worker.source,
                    "direct first input ownership is missing"
                );
                write_json(
                    &worker.paths,
                    &root.join("direct-input.json"),
                    &seed.fingerprint,
                )?;
            }
            if let Some(journal) = worker.journal()?.filter(|journal| !journal.can_prepare()) {
                return Ok::<_, anyhow::Error>(Err(journal));
            }
            if read_json::<DraftDocument>(&worker.paths, &root.join("draft.json"))?.is_some() {
                Ok(Ok((worker.read_draft()?, false)))
            } else {
                Ok(Ok((seed.draft, true)))
            }
        })
        .await??;
        let (mut draft, new) = match existing {
            Ok(existing) => existing,
            Err(journal) => return Ok(Err(journal)),
        };
        if new {
            if let Some(input) = retain_before_open.filter(|input| !input.attachments.is_empty()) {
                let operation = self
                    .composer_staging
                    .begin(&input.input_id, &input.attachments)?;
                operation.start(&input.attachments)?;
                let sources = sources(&operation, &input.attachments).await?;
                draft.attachments = retain_draft_attachments(
                    &start.paths,
                    start.source.join("resources"),
                    &sources,
                    &operation.cancellation,
                )
                .await?;
            }
            let paths = start.paths.clone();
            draft = tokio::task::spawn_blocking(move || {
                write_draft(&paths, &draft)?;
                Ok::<_, anyhow::Error>(draft)
            })
            .await??;
        }
        Ok(Ok(draft))
    }
}

fn direct_result(state: DraftStartState) -> Result<StudioStartNewThreadResponse> {
    match state {
        DraftStartState::Settled { receipt } => Ok(*receipt),
        DraftStartState::NativeNeedsInput { error, .. } => Err(error.into()),
        _ => Err(StudioError::new(
            StudioErrorCode::Unavailable,
            "first input result has not been reconciled",
            false,
        )
        .into()),
    }
}

fn request_fingerprint(request: &StudioStartNewThreadRequest) -> Result<String> {
    let attachments = attachment_fingerprint(&request.input);
    let request = serde_json::to_vec(&(
        &request.title,
        &request.input.text,
        attachments,
        &request.mode,
        &request.route,
        &request.service_tier,
        request.delegation_mode,
        request.delegation_preference,
        request.workspace_mode,
        request.options.presentation,
        request.options.expected_model_route_revision,
        request.options.max_model_steps,
    ))?;
    Ok(hex::encode(Sha256::digest(request)))
}

fn attachment_fingerprint(input: &crate::StudioPromptInput) -> Vec<serde_json::Value> {
    use ComposerAttachmentSource::*;
    use serde_json::json;

    input
        .attachments
        .iter()
        .map(|source| match source {
            SourceRef { source_ref } => json!(["sourceRef", source_ref]),
            LocalFile {
                path,
                security_bookmark,
            } => json!([
                "localFile",
                hex::encode(path.as_os_str().as_encoded_bytes()),
                security_bookmark
                    .as_ref()
                    .map(|bytes| hex::encode(Sha256::digest(bytes)))
            ]),
            Bytes { filename, bytes } => {
                json!(["bytes", filename, hex::encode(Sha256::digest(bytes))])
            }
            RemoteUrl { url, filename } => json!(["remoteUrl", url, filename]),
            Retained {
                reference,
                filename,
                ..
            } => json!(["retained", reference, filename]),
        })
        .collect()
}
