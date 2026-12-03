use sha2::{Digest, Sha256};

use super::*;

impl StudioRuntime {
    /// Starts a root Thread with its first input without owning the desktop composer scope.
    pub async fn start_new_thread(
        &self,
        mut request: StudioStartNewThreadRequest,
    ) -> Result<StudioStartNewThreadResponse> {
        crate::studio::runtime::prompt_runner::validate_prompt_content(&request.input)?;
        let owner = serde_json::to_vec(&(&request.workspace_id, &request.input.input_id))?;
        let id = format!("thread-direct-{}", hex::encode(Sha256::digest(owner)));
        let identity = AgentThreadIdentity {
            // Direct CLI history and run exports retain their existing root identity contract.
            session_id: crate::SessionId::new(&id)?,
            agent_id: crate::AgentId::new(&id)?,
            parent_agent_id: None,
            thread_id: ThreadId::new(id)?,
        };
        let start = Arc::new(DraftStart::bind(
            self.store.paths().clone(),
            DraftStartRequest {
                thread_id: identity.thread_id.clone(),
                workspace_id: request.workspace_id.clone(),
                expected_revision: 0,
                operation_id: request.input.input_id.clone(),
            },
        )?);
        let fingerprint = request_fingerprint(&request)?;
        let studio = self.clone();
        self.run_draft_command(async move {
            *studio
                .draft_start
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(start.clone());
            let _running = RunningStart(studio.draft_start.clone());
            let worker = start.clone();
            let existing = tokio::task::spawn_blocking(move || {
                if !worker.target.try_exists()? {
                    validate_path(&worker.paths, &worker.source)?;
                    std::fs::create_dir_all(&worker.source)?;
                }
                let root = worker.root()?;
                if let Some(saved) = worker.direct_request()? {
                    ensure!(
                        saved == fingerprint,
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
                    write_json(&worker.paths, &root.join("direct-input.json"), &fingerprint)?;
                }
                if let Some(journal) = worker.journal()?.filter(|journal| !journal.can_prepare()) {
                    return Ok::<_, anyhow::Error>(Err(journal));
                }
                Ok(Ok(read_json::<DraftDocument>(
                    &worker.paths,
                    &root.join("draft.json"),
                )?
                .is_some()))
            })
            .await??;
            let exists = match existing {
                Ok(exists) => exists,
                Err(journal) => {
                    return direct_result(studio.reconcile_draft_start(&start, journal).await?);
                }
            };
            if let Some(state) = studio.recover_native_before_input(&start, &identity)? {
                return direct_result(state);
            }
            if !exists {
                let attachments = if request.input.attachments.is_empty() {
                    Vec::new()
                } else {
                    let operation = studio
                        .composer_staging
                        .begin(&request.input.input_id, &request.input.attachments)?;
                    operation.start(&request.input.attachments)?;
                    let sources = sources(&operation, &request.input.attachments).await?;
                    retain_draft_attachments(
                        &start.paths,
                        start.source.join("resources"),
                        sources,
                        &operation.cancellation,
                    )
                    .await?
                };
                let draft = SessionDraft {
                    identity,
                    revision: 0,
                    content: SessionDraftContent {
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
                    },
                    attachments,
                    active_start: None,
                };
                let paths = start.paths.clone();
                tokio::task::spawn_blocking(move || write_draft(&paths, &draft)).await??;
            }
            let journal = start.clone();
            let draft = tokio::task::spawn_blocking(move || journal.read_draft()).await??;
            request.input = start.retained_input(draft);
            studio.start_native_thread(request, start).await
        })
        .await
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
    use ComposerAttachmentSource::*;
    use serde_json::json;

    let attachments = request
        .input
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
        .collect::<Vec<_>>();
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
