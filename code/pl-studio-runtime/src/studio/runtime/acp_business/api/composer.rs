use base64::{Engine, engine::general_purpose::STANDARD};
use pl_model::attachment_delivery::{
    BoundMethods, Cause, FileFacts, FileMethod, Method, MethodFailure, Quote,
};
use tokio_util::sync::CancellationToken;

use crate::{
    AttachmentRecord, AttachmentStorage, HostAttachmentAuthorization,
    composer::{ComposerChannel, submit},
    resource_store::FileResourceStore,
    studio::{
        runtime::composer::source::{PreparedSource, input_fingerprint, sources},
        store::attachment::authority::ComposerDestination,
    },
};

use super::*;

const WIRE_COST: &str = "acp-prompt-wire-bytes";
const WIRE_BUDGET: u64 = 6 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_EMBEDDED_BYTES: u64 = 512 * 1024;
const MAX_PREVIEW_BYTES: u64 = 256 * 1024;
const RECEIPT_WINDOW: usize = 128;

impl StudioRuntime {
    /// Reserves the exact ACP session instance, prepares its attachments, then publishes one prompt.
    pub async fn acp_submit_composer(
        &self,
        target: AcpSessionTarget,
        operation_id: String,
        text: String,
        attachments: Vec<ComposerAttachmentSource>,
    ) -> Result<AcpComposerReceipt, AcpBusinessFailure> {
        let request = AcpSubmitComposerRequest {
            target,
            operation_id,
            text,
            attachments,
        };
        self.submit_acp_composer_request(request)
            .await
            .map_err(|error| match error.downcast::<AcpBusinessFailure>() {
                Ok(failure) => failure,
                Err(_) if self.shutdown_committed() => projection::failure(sdk::Error::Closed),
                Err(error) => projection::preparation(&error.to_string()),
            })
    }

    fn submit_acp_composer_request(
        &self,
        request: AcpSubmitComposerRequest,
    ) -> impl std::future::Future<Output = Result<AcpComposerReceipt>> + Send + '_ {
        Box::pin(async move {
            let AcpSubmitComposerRequest {
                target,
                operation_id,
                text,
                attachments,
            } = request;
            ensure!(
                !text.trim().is_empty() || !attachments.is_empty(),
                "prompt is empty"
            );
            ensure!(
                text.len() <= WIRE_BUDGET as usize / 6,
                "ACP composer text exceeds the submission budget"
            );
            let frozen_text = text.clone();
            let frozen_sources = attachments.clone();
            let fingerprint = tokio::task::spawn_blocking(move || {
                input_fingerprint(&frozen_text, &frozen_sources)
            })
            .await?;
            ensure!(!self.shutdown_committed(), "Studio is shutting down");
            let resources = self.business_resources(&target)?;
            if let Some(receipt) = composer_receipt(&resources, &operation_id, &fingerprint)? {
                return Ok(receipt);
            }
            let operation = self.composer_staging.begin(&operation_id, &attachments)?;
            let destination = self.store.composer_destination(&target.thread_id)?;
            let closing = resources.cancellation.clone();
            let preparation = async {
                let capabilities = tokio::select! {
                    biased;
                    () = operation.cancellation.cancelled() => return Err(projection::failure(sdk::Error::Closed).into()),
                    capabilities = composer_capabilities(&resources) => capabilities?,
                };
                let prepared_sources = sources(&operation, &attachments).await?;
                let facts: Vec<_> = prepared_sources
                    .iter()
                    .map(|source| source.facts.clone())
                    .collect();
                let io = AcpIo {
                    target,
                    operation_id,
                    text,
                    fingerprint,
                    capabilities,
                    destination,
                    sources: prepared_sources,
                    cancellation: operation.cancellation.clone(),
                };
                submit(&AcpChannel { studio: self }, &io, &facts).await
            };
            tokio::pin!(preparation);
            tokio::select! {
                biased;
                _ = self.shutdown_latch.committed() => { operation.cancellation.cancel(); preparation.await }
                _ = closing.cancelled() => { operation.cancellation.cancel(); preparation.await }
                result = &mut preparation => result,
            }
        })
    }
}

async fn composer_capabilities(
    resources: &AcpResources,
) -> Result<sdk::schema::PromptCapabilities, AcpBusinessFailure> {
    resources
        .ensure_input_ready()
        .map_err(projection::failure)?;
    if !resources.association_published().await {
        return Err(projection::failure(sdk::Error::NotReady));
    }
    let snapshot = resources
        .session()
        .map_err(|_| projection::failure(sdk::Error::NotReady))?
        .snapshot()
        .await
        .map_err(projection::failure)?;
    if !snapshot.ready || snapshot.closing {
        return Err(projection::failure(sdk::Error::NotReady));
    }
    if snapshot.active_run.is_some() {
        return Err(projection::failure(sdk::Error::Busy));
    }
    Ok(snapshot.capabilities.prompt_capabilities)
}

fn composer_receipt(
    resources: &AcpResources,
    operation: &str,
    fingerprint: &str,
) -> Result<Option<AcpComposerReceipt>> {
    let receipts = resources.composer_receipts.lock().unwrap();
    if let Some((previous, receipt)) = receipts
        .iter()
        .find(|(_, receipt)| receipt.operation_id == operation)
    {
        ensure!(
            previous == fingerprint,
            "ACP composer operation identity conflicts with accepted input"
        );
        return Ok(Some(receipt.clone()));
    }
    Ok(None)
}

struct AcpChannel<'a> {
    studio: &'a StudioRuntime,
}

struct AcpIo {
    target: AcpSessionTarget,
    operation_id: String,
    text: String,
    fingerprint: String,
    capabilities: sdk::schema::PromptCapabilities,
    destination: ComposerDestination,
    sources: Vec<PreparedSource>,
    cancellation: CancellationToken,
}

struct AcpPart {
    content: ContentBlock,
    presentation: AcpSubmittedAttachment,
    authority: Option<HostAttachmentAuthorization>,
    record: Option<AttachmentRecord>,
    temporary: Option<tempfile::TempDir>,
}

impl ComposerChannel for AcpChannel<'_> {
    type Io = AcpIo;
    type Part = AcpPart;
    type Receipt = AcpComposerReceipt;

    fn methods(&self, io: &AcpIo, _: &[FileFacts]) -> Result<BoundMethods<AcpIo, AcpPart>> {
        let text_max_wire = (io.text.len() as u64) * 6;
        BoundMethods::new(
            vec![
                Method::new(AcpInline(io.capabilities.clone())),
                Method::new(AcpLocation),
            ],
            vec![(WIRE_COST, WIRE_BUDGET.saturating_sub(text_max_wire))],
        )
        .map_err(anyhow::Error::from_boxed)
    }

    async fn commit(&self, io: &AcpIo, parts: Vec<AcpPart>) -> Result<AcpComposerReceipt> {
        let studio = self.studio.clone();
        let target = io.target.clone();
        let operation_id = io.operation_id.clone();
        let fingerprint = io.fingerprint.clone();
        let text = io.text.clone();
        let cancellation = io.cancellation.clone();
        let capabilities = io.capabilities.clone();
        self.studio
            .composer_staging
            .spawn_publication(async move {
                let session_id = crate::SessionId::new(target.session_id.clone())?;
                let owner = studio
                    .sessions
                    .get(&session_id)
                    .context("ACP session closed")?;
                let _operation = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(projection::failure(sdk::Error::Closed).into()),
                    permit = owner.agent_operation(&target.thread_id) => permit,
                };
                let resources = studio.business_resources(&target)?;
                if let Some(receipt) = composer_receipt(&resources, &operation_id, &fingerprint)? {
                    return Ok(receipt);
                }
                ensure!(
                    composer_capabilities(&resources).await? == capabilities,
                    "ACP prompt capabilities changed before publication"
                );
                ensure!(
                    !cancellation.is_cancelled() && !studio.shutdown_committed(),
                    "ACP Composer cancelled"
                );

                let mut content = Vec::with_capacity(parts.len() + 1);
                if !text.is_empty() {
                    content.push(ContentBlock::Text(sdk::schema::TextContent::new(
                        text.clone(),
                    )));
                }
                let mut presentation = Vec::with_capacity(parts.len());
                let mut records = Vec::new();
                let mut authorities = Vec::new();
                let mut uploads = Vec::new();
                for part in parts {
                    content.push(part.content);
                    presentation.push(part.presentation);
                    authorities.extend(part.authority);
                    records.extend(part.record);
                    uploads.extend(part.temporary);
                }
                let (host_context, host_state) = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(projection::failure(sdk::Error::Closed).into()),
                    prepared = workflow_host_context(&resources) => prepared?,
                };
                let publication = studio
                    .store
                    .record_attachments(&target.thread_id, records, authorities)
                    .await?;
                let first = studio.acp_first_prompt_reference(&target);
                let run = async {
                    let current_capabilities = tokio::select! {
                        biased;
                        () = cancellation.cancelled() => return Err(projection::failure(sdk::Error::Closed).into()),
                        capabilities = composer_capabilities(&resources) => capabilities?,
                    };
                    ensure!(
                        current_capabilities == capabilities,
                        "ACP prompt capabilities changed before publication"
                    );
                    studio.business_resources(&target)?;
                    if cancellation.is_cancelled() || studio.shutdown_committed() {
                        return Err(projection::failure(sdk::Error::Closed).into());
                    }
                    let run = submit_acp_prompt(
                        &resources,
                        AcpPrompt::PreparedUser {
                            content,
                            host_context,
                            host_state,
                            operation_id: operation_id.clone(),
                        },
                    )
                    .await?;
                    Ok::<_, anyhow::Error>(projection::run(run))
                }
                .await;
                let run = match run {
                    Ok(run) => run,
                    Err(error) => {
                        if let Some(publication) = publication
                            && let Err(rollback) = publication.rollback().await
                        {
                            return Err(error.context(format!(
                                "attachment catalog rollback failed: {rollback:#}"
                            )));
                        }
                        return Err(error);
                    }
                };
                for upload in uploads {
                    let _kept = upload.keep();
                }
                drop(publication);
                record_acp_prompt_title(
                    &resources,
                    &studio.agent_facility.product_events,
                    &target,
                    first,
                    &text,
                )
                .await;
                let receipt = AcpComposerReceipt {
                    operation_id,
                    target_instance: target.instance,
                    run,
                    submitted_presentation: presentation,
                };
                let mut receipts = resources.composer_receipts.lock().unwrap();
                if receipts.len() == RECEIPT_WINDOW {
                    receipts.pop_front();
                }
                receipts.push_back((fingerprint, receipt.clone()));
                Ok(receipt)
            })?
            .await
            .context("ACP Composer publication worker failed")?
    }
}

struct AcpInline(sdk::schema::PromptCapabilities);
struct AcpLocation;

fn can_inline(file: &FileFacts, caps: &sdk::schema::PromptCapabilities) -> bool {
    match file.modality {
        crate::AttachmentModality::Image => caps.image,
        crate::AttachmentModality::Video => false,
        crate::AttachmentModality::File => caps.embedded_context,
    }
}

impl FileMethod<AcpIo, AcpPart> for AcpInline {
    fn id(&self) -> &'static str {
        "acp-inline"
    }
    fn cost_keys(&self) -> &[&'static str] {
        &[WIRE_COST]
    }
    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        let image = file.modality == crate::AttachmentModality::Image;
        let maximum = if image {
            MAX_IMAGE_BYTES
        } else {
            MAX_EMBEDDED_BYTES
        };
        let Some(bytes) = file
            .bytes
            .filter(|bytes| *bytes <= maximum && can_inline(file, &self.0))
        else {
            return Ok(None);
        };
        let wire = if file.media_type.as_deref() == Some("text/plain") {
            bytes * 6
        } else {
            bytes.div_ceil(3) * 4
        };
        Ok(Some(Quote {
            preference: 0,
            costs: vec![(WIRE_COST, wire + 1024)],
            compatible: vec![],
        }))
    }
    async fn prepare(&self, io: &AcpIo, file: &FileFacts) -> Result<AcpPart, MethodFailure> {
        if io.cancellation.is_cancelled() {
            return Err(MethodFailure::Cancelled);
        }
        prepare_inline(io, file)
            .await
            .map_err(|error| MethodFailure::Failed(error.into_boxed_dyn_error()))
    }
}

impl FileMethod<AcpIo, AcpPart> for AcpLocation {
    fn id(&self) -> &'static str {
        "acp-location"
    }
    fn cost_keys(&self) -> &[&'static str] {
        &[WIRE_COST]
    }
    fn is_location(&self) -> bool {
        true
    }
    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        Ok(
            (file.may_disclose_location && file.has_readable_location).then_some(Quote {
                preference: 1,
                costs: vec![(WIRE_COST, 8 * 1024)],
                compatible: vec![],
            }),
        )
    }
    async fn prepare(&self, io: &AcpIo, file: &FileFacts) -> Result<AcpPart, MethodFailure> {
        if io.cancellation.is_cancelled() {
            return Err(MethodFailure::Cancelled);
        }
        prepare_location(io, file)
            .await
            .map_err(|error| MethodFailure::Failed(error.into_boxed_dyn_error()))
    }
}

async fn prepare_inline(io: &AcpIo, file: &FileFacts) -> Result<AcpPart> {
    use sdk::schema::{
        BlobResourceContents, EmbeddedResource, EmbeddedResourceResource, ImageContent,
        TextResourceContents,
    };
    let source = &io.sources[file.slot];
    let media = file
        .media_type
        .as_deref()
        .context("attachment MIME missing")?;
    let bytes = source.bytes().await?;
    let image = file.modality == crate::AttachmentModality::Image;
    let content = if image {
        ContentBlock::Image(ImageContent::new(STANDARD.encode(&bytes), media))
    } else {
        let uri = format!("anywork-attachment:{}", source.id);
        let embedded = match (media, std::str::from_utf8(&bytes)) {
            ("text/plain", Ok(text)) => EmbeddedResourceResource::TextResourceContents(
                TextResourceContents::new(text, uri).mime_type(media.to_owned()),
            ),
            _ => EmbeddedResourceResource::BlobResourceContents(
                BlobResourceContents::new(STANDARD.encode(&bytes), uri).mime_type(media.to_owned()),
            ),
        };
        ContentBlock::Resource(EmbeddedResource::new(embedded))
    };
    let record = if image && bytes.len() as u64 <= MAX_PREVIEW_BYTES {
        let store = FileResourceStore::new(io.destination.resources.clone());
        let reference = store.retain_bytes(bytes, media).await?;
        let hash = reference
            .content_digest()
            .strip_prefix("sha256:")
            .context("invalid preview digest")?;
        Some(source.record(
            &io.target.thread_id,
            AttachmentStorage::Snapshot {
                storage_path: format!("resources/{hash}"),
                content_sha256: hash.into(),
                byte_size: reference.byte_len(),
            },
        )?)
    } else {
        None
    };
    Ok(AcpPart {
        content,
        presentation: AcpSubmittedAttachment {
            slot: file.slot,
            filename: source.filename.clone(),
            media_type: media.into(),
            delivery: AcpAttachmentDelivery::Direct,
            fallback_reason: None,
            preview_attachment_id: record.as_ref().map(|record| record.id.clone()),
            domain: None,
            location: None,
        },
        authority: source.host_authorization(&io.destination.session_id, &io.target.thread_id)?,
        record,
        temporary: None,
    })
}

async fn prepare_location(io: &AcpIo, file: &FileFacts) -> Result<AcpPart> {
    let source = &io.sources[file.slot];
    let media = source.original_media_type;
    let location = source
        .location(&io.destination, &io.target.thread_id, &io.cancellation)
        .await?;
    let annotations = sdk::schema::Annotations::new().audience(vec![sdk::schema::Role::Assistant]);
    // ACP runs on the host. Only a path within its verified local workspace can be linked
    // by file URI. SSH business workspace bindings do not establish that visibility.
    let link = if io.destination.remote {
        None
    } else {
        let root = tokio::fs::canonicalize(&io.destination.execution_root).await?;
        location
            .authorization
            .path
            .starts_with(root)
            .then(|| url::Url::from_file_path(&location.authorization.path).ok())
            .flatten()
    };
    let (delivery, content) = if let Some(link) = link {
        (
            AcpAttachmentDelivery::LocationLink,
            ContentBlock::ResourceLink(
                sdk::schema::ResourceLink::new(&source.filename, link.to_string())
                    .mime_type(media.to_owned())
                    .annotations(annotations),
            ),
        )
    } else {
        (
            AcpAttachmentDelivery::LocationText,
            ContentBlock::Text(
                sdk::schema::TextContent::new(location.note(io.destination.remote)?)
                    .annotations(annotations),
            ),
        )
    };
    let reason = if !can_inline(file, &io.capabilities) {
        AcpAttachmentFallbackReason::Unsupported
    } else if file.bytes.is_none() {
        AcpAttachmentFallbackReason::UnsafeInlineSource
    } else {
        AcpAttachmentFallbackReason::Budget
    };
    let display_path = location
        .authorization
        .path
        .to_str()
        .context("attachment path is not valid Unicode")?
        .to_owned();
    let record = source.record(&io.target.thread_id, source.position_storage(&location))?;
    Ok(AcpPart {
        content,
        authority: Some(location.authorization),
        record: Some(record),
        temporary: location.temporary,
        presentation: AcpSubmittedAttachment {
            slot: file.slot,
            filename: source.filename.clone(),
            media_type: media.into(),
            delivery,
            fallback_reason: Some(reason),
            preview_attachment_id: None,
            domain: Some(location.domain),
            location: Some(display_path),
        },
    })
}
