use sha2::{Digest, Sha256};

use super::*;
use pl_studio_session::session_draft::bind_direct_start;

impl StudioRuntime {
    /// Starts a root Thread with its first input without owning the desktop composer scope.
    pub async fn start_new_thread(
        &self,
        request: StudioStartNewThreadRequest,
    ) -> Result<StudioStartNewThreadResponse> {
        let content = SessionDraftContent {
            workspace_id: Some(request.workspace_id.clone()),
            workspace_mode: request.workspace_mode,
            worktree_base_ref: request.worktree_base_ref.clone(),
            mode: request.mode.clone(),
            delegation_mode: request.delegation_mode,
            delegation_preference: request.delegation_preference,
            backend: DraftBackend::Native {
                route: Some(request.route.clone()),
                service_tier: request.service_tier.clone(),
            },
            text: request.input.text.clone(),
            session_references: request.input.session_references.clone(),
        };
        let (start, seed) = bind_direct_start(
            self.store.product().paths().clone(),
            content,
            &request.input,
            request_fingerprint(&request)?,
        )?;
        let driver = self.first_input_driver();
        let state = self
            .session_commands
            .domain
            .submit_direct_start(
                start,
                seed,
                |_| async { Ok(Vec::new()) },
                move |start, _| {
                    Box::pin(async move {
                        let receipt = driver.start_native_thread(request, start).await?;
                        Ok(DraftStartState::Settled {
                            receipt: Box::new(receipt),
                        })
                    })
                },
            )
            .await?;
        direct_result(state)
    }

    /// Starts ACP with text and command-line selections decoded against the real peer response.
    pub async fn start_acp_thread(
        &self,
        request: crate::StudioStartAcpThreadRequest,
    ) -> Result<DraftStartState> {
        anyhow::ensure!(
            request.input.session_references.is_empty(),
            StudioError::invalid_argument("ACP does not support session references")
        );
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
        let (mut start, seed) = bind_direct_start(
            self.store.product().paths().clone(),
            content,
            &request.input,
            hex::encode(Sha256::digest(frozen)),
        )?;
        start.set_cancellation(request.cancellation);
        let driver = self.first_input_driver();
        let staging = self.session_commands.composer_staging.clone();
        self.session_commands
            .domain
            .submit_direct_start(
                start,
                seed,
                move |start| async move {
                    let input = request.input;
                    if input.attachments.is_empty() {
                        return Ok(Vec::new());
                    }
                    let operation = staging.begin(&input.input_id, &input.attachments)?;
                    operation.start(&input.attachments)?;
                    let prepared = sources(&operation, &input.attachments).await?;
                    retain_draft_attachments(
                        start.paths(),
                        start.source().join("resources"),
                        &prepared,
                        operation.cancellation(),
                    )
                    .await
                },
                move |start, draft| {
                    Box::pin(async move {
                        let content = draft.content.clone();
                        let input = start.retained_input(draft);
                        driver
                            .start_acp_draft(start, content, input, None, request.config)
                            .await
                    })
                },
            )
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
    let reference_ids =
        pl_studio_session::prompt_input::reference_ids(&request.input.session_references)?;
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
        &request.worktree_base_ref,
        request.options.presentation,
        request.options.expected_model_route_revision,
        request.options.max_model_steps,
    ))?;
    let mut digest = Sha256::new();
    digest.update(request);
    // Do not change the signature of existing, reference-free direct requests.
    if !reference_ids.is_empty() {
        digest.update(serde_json::to_vec(&reference_ids)?);
    }
    Ok(hex::encode(digest.finalize()))
}

fn attachment_fingerprint(input: &crate::StudioPromptInput) -> Vec<serde_json::Value> {
    use ComposerAttachmentSource::*;
    use serde_json::json;

    input
        .attachments
        .iter()
        .map(|source| match source {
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
