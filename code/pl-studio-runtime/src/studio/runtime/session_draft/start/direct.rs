use sha2::{Digest, Sha256};

use super::*;
use crate::studio::runtime::composer::source::PreparedSource;
use pl_studio_session::session_draft::{DirectStartInput, bind_direct_start};

pub(in crate::studio::runtime) async fn retain_direct_native_input(
    start: &Arc<DraftStart>,
    sources: &[PreparedSource],
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    if sources.is_empty() {
        return Ok(());
    }
    let draft_reader = start.clone();
    let Some(mut draft) = tokio::task::spawn_blocking(move || {
        if draft_reader.direct_request()?.is_none() {
            return Ok::<_, anyhow::Error>(None);
        }
        Ok(Some(draft_reader.read_draft()?))
    })
    .await??
    else {
        return Ok(());
    };
    draft.attachments = retain_draft_attachments(
        start.paths(),
        start.target().join("resources"),
        sources,
        cancellation,
    )
    .await?;
    let start = start.clone();
    tokio::task::spawn_blocking(move || {
        write_draft_at(start.paths(), &start.target().join("draft.json"), &draft)
    })
    .await?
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
        let (start, seed) = bind_direct_start(
            self.store.product().paths().clone(),
            content,
            &request.input,
            request_fingerprint(&request)?,
        )?;
        let start = Arc::new(start);
        let studio = self.clone();
        self.run_first_input(start.clone(), async move {
            let draft = match studio.load_direct_start(&start, seed, None).await? {
                Ok(draft) => draft,
                Err(journal) => {
                    return direct_result(studio.reconcile_draft_start(&start, journal).await?);
                }
            };
            if let Some(state) = studio
                .recover_native_before_input(&start, &draft.identity)
                .await?
            {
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
        let (mut start, seed) = bind_direct_start(
            self.store.product().paths().clone(),
            content,
            &request.input,
            hex::encode(Sha256::digest(frozen)),
        )?;
        start.set_cancellation(request.cancellation);
        let start = Arc::new(start);
        let studio = self.clone();
        self.run_first_input(start.clone(), async move {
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
            start.commit_state(persisted).await?;
            Ok(outcome)
        })
        .await
    }

    async fn load_direct_start(
        &self,
        start: &Arc<DraftStart>,
        seed: DirectStartInput,
        retain_before_open: Option<&crate::StudioPromptInput>,
    ) -> Result<std::result::Result<SessionDraft, Journal>> {
        let existing = start.load_direct_start(seed).await?;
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
                    start.paths(),
                    start.source().join("resources"),
                    &sources,
                    operation.cancellation(),
                )
                .await?;
            }
            let paths = start.paths().clone();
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
