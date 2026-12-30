use base64::{Engine, engine::general_purpose::STANDARD};
use pl_model::attachment_delivery::{
    BoundMethods, Cause, FileFacts, FileMethod, Method, MethodFailure, Quote,
};
use pl_studio_session::prompt_input::{
    REFERENCE_INPUT_GUIDANCE, SessionReferenceCut, fingerprint_with_references, reference_ids,
};
use std::sync::Mutex;

use crate::{
    AttachmentRecord, AttachmentStorage, HostAttachmentAuthorization,
    composer::{ComposerChannel, submit},
    studio::{
        runtime::composer::{
            source::{PreparedSource, sources},
            staging::Operation,
        },
        store::attachment::{AttachmentPublicationUncertain, authority::ComposerDestination},
    },
};

use super::*;

const WIRE_COST: &str = "acp-prompt-wire-bytes";
const WIRE_BUDGET: u64 = 6 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_EMBEDDED_BYTES: u64 = 512 * 1024;
const RECEIPT_WINDOW: usize = 128;

/// Owns one Composer submission admitted for a particular ACP instance.
/// Dropping an unused handle releases its staging lease.
pub struct PreparedAcpComposer {
    studio: SessionCommandOwner,
    target: AcpSessionTarget,
    operation_id: String,
    admission: Option<sdk::UserPromptAdmission>,
    state: Mutex<PreparedState>,
}

enum PreparedState {
    Waiting(ComposerAdmission),
    Submitted,
    Cancelled,
}

enum ComposerAdmission {
    Reserved(Arc<Operation>, sdk::UserPromptAdmission),
    Replay((String, AcpComposerReceipt)),
}

impl PreparedAcpComposer {
    /// Read only the receipt for this original operation and target instance. Absence does
    /// not prove that a transport-failed request was not dispatched.
    pub fn accepted_receipt(&self) -> Result<Option<AcpComposerReceipt>, AcpBusinessFailure> {
        self.studio
            .read_acp_composer_receipt(&self.target, &self.operation_id)
    }

    /// Confirms cancellation only while the original operation cannot have sent its prompt.
    pub fn cancel(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if !self
            .admission
            .as_ref()
            .is_some_and(sdk::UserPromptAdmission::cancel)
        {
            return false;
        }
        let previous = std::mem::replace(&mut *state, PreparedState::Cancelled);
        drop(state);
        drop(previous);
        true
    }

    /// Consumes this handle's submission right. Use a fresh handle to replay an accepted input.
    pub async fn submit(
        &self,
        text: String,
        attachments: Vec<ComposerAttachmentSource>,
    ) -> Result<AcpComposerReceipt, AcpBusinessFailure> {
        self.submit_with_expected_run(text, attachments, Vec::new(), None)
            .await
    }

    /// Submits through the same Composer pipeline, optionally replacing the observed run.
    pub async fn submit_with_expected_run(
        &self,
        text: String,
        attachments: Vec<ComposerAttachmentSource>,
        session_references: Vec<crate::SessionReference>,
        expected_active_run: Option<AcpRunId>,
    ) -> Result<AcpComposerReceipt, AcpBusinessFailure> {
        let prepared = {
            let mut state = self.state.lock().unwrap();
            match &*state {
                PreparedState::Cancelled => return Err(projection::failure(sdk::Error::Cancelled)),
                PreparedState::Submitted => return Err(projection::failure(sdk::Error::Stale)),
                PreparedState::Waiting(_) => {}
            }
            let PreparedState::Waiting(prepared) =
                std::mem::replace(&mut *state, PreparedState::Submitted)
            else {
                unreachable!("only a waiting handle can submit");
            };
            prepared
        };
        if let ComposerAdmission::Reserved(operation, _) = &prepared {
            operation.start(&attachments).map_err(composer_failure)?;
        }
        self.studio
            .dispatch_acp_composer(
                AcpSubmitComposerRequest {
                    target: self.target.clone(),
                    operation_id: self.operation_id.clone(),
                    text,
                    attachments,
                    session_references,
                    expected_active_run,
                },
                Some(prepared),
                false,
            )
            .await
            .map_err(composer_failure)
    }
}

impl super::StudioAcpHandle<'_> {
    pub fn read_composer_receipt(
        self,
        target: &AcpSessionTarget,
        operation_id: &str,
    ) -> Result<Option<AcpComposerReceipt>, AcpBusinessFailure> {
        self.runtime
            .session_commands
            .read_acp_composer_receipt(target, operation_id)
    }

    pub fn prepare_composer(
        self,
        target: AcpSessionTarget,
        operation_id: String,
    ) -> Result<PreparedAcpComposer, AcpBusinessFailure> {
        self.runtime
            .session_commands
            .prepare_acp_composer(target, operation_id)
    }

    /// Reserves the exact ACP session instance, prepares its attachments, then publishes one prompt.
    pub async fn submit_composer(
        self,
        target: AcpSessionTarget,
        operation_id: String,
        text: String,
        attachments: Vec<ComposerAttachmentSource>,
    ) -> Result<AcpComposerReceipt, AcpBusinessFailure> {
        self.submit_composer_request(AcpSubmitComposerRequest {
            target,
            operation_id,
            text,
            attachments,
            session_references: Vec::new(),
            expected_active_run: None,
        })
        .await
    }

    /// Product entry for idle submission or replacement of the run observed in the snapshot.
    /// Replays an accepted operation by input identity without reapplying its run precondition.
    pub async fn submit_composer_request(
        self,
        request: AcpSubmitComposerRequest,
    ) -> Result<AcpComposerReceipt, AcpBusinessFailure> {
        self.runtime
            .session_commands
            .acp_submit_composer_request(request)
            .await
    }
}

impl SessionCommandOwner {
    /// Reads an original accepted operation in its qualified member without reserving
    /// a new submission. A missing/expired receipt is not proof of non-dispatch.
    pub fn read_acp_composer_receipt(
        &self,
        target: &AcpSessionTarget,
        operation_id: &str,
    ) -> Result<Option<AcpComposerReceipt>, AcpBusinessFailure> {
        let resources = self.business_resources(target)?;
        Ok(composer_receipt(&resources, operation_id).map(|(_, receipt)| receipt))
    }

    /// Registers the desktop/SDK operation before handing out its submit and cancel endpoint.
    pub fn prepare_acp_composer(
        &self,
        target: AcpSessionTarget,
        operation_id: String,
    ) -> Result<PreparedAcpComposer, AcpBusinessFailure> {
        if self.domain.shutdown_committed() {
            return Err(projection::failure(sdk::Error::Closed));
        }
        let resources = self.business_resources(&target)?;
        let prepared = self
            .reserve_acp_composer(&resources, &operation_id, None)
            .map_err(composer_failure)?;
        let admission = match &prepared {
            ComposerAdmission::Reserved(_, admission) => Some(admission.clone()),
            ComposerAdmission::Replay(_) => None,
        };
        Ok(PreparedAcpComposer {
            studio: self.clone(),
            target,
            operation_id,
            admission,
            state: Mutex::new(PreparedState::Waiting(prepared)),
        })
    }

    fn reserve_acp_composer(
        &self,
        resources: &AcpResources,
        operation_id: &str,
        attachments: Option<&[ComposerAttachmentSource]>,
    ) -> Result<ComposerAdmission> {
        // Publication stores its receipt before releasing its stage. Hold the
        // receipt lock through reservation so a replay cannot reserve a new stage.
        let receipts = resources.composer_receipts.lock().unwrap();
        if let Some(receipt) = receipts
            .iter()
            .find(|(_, receipt)| receipt.operation_id == operation_id)
        {
            return Ok(ComposerAdmission::Replay(receipt.clone()));
        }
        let (operation, admission) =
            self.composer_staging
                .begin_backend(operation_id, attachments, |cancellation| {
                    let admission = pl_acp::session::UserPromptAdmission::new(cancellation);
                    let cancel = admission.clone();
                    (admission, Box::new(move || cancel.cancel()))
                })?;
        Ok(ComposerAdmission::Reserved(Arc::new(operation), admission))
    }

    pub(in crate::studio::runtime) async fn acp_submit_composer_request(
        &self,
        request: AcpSubmitComposerRequest,
    ) -> Result<AcpComposerReceipt, AcpBusinessFailure> {
        self.dispatch_acp_composer(request, None, false)
            .await
            .map_err(composer_failure)
    }

    pub(super) async fn submit_acp_first_composer(
        &self,
        request: AcpSubmitComposerRequest,
    ) -> Result<AcpComposerReceipt, AcpBusinessFailure> {
        self.dispatch_acp_composer(request, None, true)
            .await
            .map_err(composer_failure)
    }

    fn dispatch_acp_composer(
        &self,
        request: AcpSubmitComposerRequest,
        prepared: Option<ComposerAdmission>,
        initial: bool,
    ) -> impl std::future::Future<Output = Result<AcpComposerReceipt>> + Send + '_ {
        Box::pin(async move {
            let AcpSubmitComposerRequest {
                target,
                operation_id,
                text,
                attachments,
                session_references,
                expected_active_run,
            } = request;
            let ids: Vec<String> = reference_ids(&session_references)?
                .into_iter()
                .map(str::to_owned)
                .collect();
            ensure!(
                !text.trim().is_empty() || !attachments.is_empty() || !ids.is_empty(),
                "prompt is empty"
            );
            ensure!(
                text.len() <= WIRE_BUDGET as usize / 6,
                "ACP composer text exceeds the submission budget"
            );
            ensure!(
                !self.domain.shutdown_committed(),
                projection::failure(sdk::Error::Closed)
            );
            let resources = self.business_resources(&target)?;
            let prepared = prepared.map_or_else(
                || self.reserve_acp_composer(&resources, &operation_id, Some(&attachments)),
                Ok,
            );
            let cancelled = async {
                match &prepared {
                    Ok(ComposerAdmission::Reserved(operation, _)) => {
                        operation.cancellation().cancelled().await
                    }
                    _ => std::future::pending().await,
                }
            };
            let fingerprint = tokio::select! {
                biased;
                () = cancelled => return Err(projection::failure(sdk::Error::Cancelled).into()),
                () = self.domain.closing() => return Err(projection::failure(sdk::Error::Closed).into()),
                () = resources.cancellation.cancelled() => return Err(projection::failure(sdk::Error::Closed).into()),
                fingerprint = async {
                    #[cfg(test)]
                    resources.composer_prepare_pause.reach(&target.thread_id).await;
                    let frozen_text = text.clone();
                    let frozen_sources = attachments.clone();
                    let frozen_ids = ids.clone();
                    tokio::task::spawn_blocking(move || fingerprint_with_references(&frozen_text, &frozen_sources, &frozen_ids)).await
                } => fingerprint?,
            };
            let (operation, admission) = match prepared {
                Ok(ComposerAdmission::Reserved(operation, admission)) => (operation, admission),
                Ok(ComposerAdmission::Replay(receipt)) => {
                    return matching_receipt(receipt, &fingerprint);
                }
                Err(error) => {
                    // An original publication can finish while an HTTP retry fingerprints its input.
                    return match composer_receipt(&resources, &operation_id) {
                        Some(receipt) => matching_receipt(receipt, &fingerprint),
                        None => Err(error),
                    };
                }
            };
            let _cancel_on_drop = SubmissionWaiter(admission.clone());
            let destination = self.store.composer_destination(&target.thread_id)?;
            let closing = resources.cancellation.clone();
            let preparation = async {
                let capabilities = tokio::select! {
                    biased;
                    () = operation.cancellation().cancelled() => return Err(projection::failure(sdk::Error::Cancelled).into()),
                    capabilities = composer_capabilities(&resources, initial, expected_active_run) => capabilities?,
                };
                let cuts = if ids.is_empty() {
                    Vec::new()
                } else {
                    ensure!(
                        resources.references.get().is_some()
                            && resources.host_mcp_summary().injected,
                        AcpBusinessFailure {
                            kind: AcpBusinessFailureKind::Unsupported,
                            ..projection::preparation(
                                "Session references require a desktop ACP root with Studio Host MCP enabled"
                            )
                        }
                    );
                    self.thread_factory
                        .reference_history()?
                        .freeze_sources(&target.thread_id, true, &ids, operation.cancellation())
                        .await
                        .map_err(|error| {
                            if operation.cancellation().is_cancelled() {
                                return projection::failure(sdk::Error::Cancelled);
                            }
                            AcpBusinessFailure {
                                kind: AcpBusinessFailureKind::InvalidOption,
                                ..projection::preparation(&format!("{error:#}"))
                            }
                        })?
                };
                let prepared_sources = sources(&operation, &attachments).await?;
                let facts: Vec<_> = prepared_sources
                    .iter()
                    .map(|source| source.facts.clone())
                    .collect();
                let io = AcpIo {
                    reference_block: reference_block(&cuts)?,
                    cuts,
                    target,
                    operation_id,
                    text,
                    fingerprint,
                    initial,
                    expected_active_run,
                    capabilities,
                    destination,
                    sources: prepared_sources,
                    operation: operation.clone(),
                    admission: admission.clone(),
                };
                submit(&AcpChannel { studio: self }, &io, &facts).await
            };
            tokio::pin!(preparation);
            tokio::select! {
                biased;
                _ = self.domain.closing() => { admission.cancel(); preparation.await }
                _ = closing.cancelled() => { admission.cancel(); preparation.await }
                result = &mut preparation => result,
            }
        })
    }
}

struct SubmissionWaiter(sdk::UserPromptAdmission);

impl Drop for SubmissionWaiter {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn reference_block(cuts: &[SessionReferenceCut]) -> Result<Option<ContentBlock>> {
    if cuts.is_empty() {
        return Ok(None);
    }
    let ids = cuts
        .iter()
        .map(|cut| &cut.reference.thread_id)
        .collect::<Vec<_>>();
    let mut block = sdk::schema::TextContent::new(format!(
        "Session references: {}",
        serde_json::to_string(&ids)?
    ));
    let references = cuts.iter().map(|cut| &cut.reference).collect::<Vec<_>>();
    block.meta = Some(serde_json::Map::from_iter([(
        "anywork.dev/sessionReferences".to_owned(),
        serde_json::to_value(references)?,
    )]));
    Ok(Some(ContentBlock::Text(block)))
}

fn composer_failure(error: anyhow::Error) -> AcpBusinessFailure {
    if let Some(error) = error.downcast_ref::<AttachmentPublicationUncertain>() {
        let mut failure = projection::preparation(&error.to_string());
        failure.kind = AcpBusinessFailureKind::Publication;
        return failure;
    }
    if matches!(
        error.downcast_ref::<any_agent::thread::ThreadError>(),
        Some(any_agent::thread::ThreadError::Cancelled)
    ) {
        return projection::failure(sdk::Error::Cancelled);
    }
    error
        .downcast::<AcpBusinessFailure>()
        .unwrap_or_else(|error| projection::preparation(&format!("{error:#}")))
}

async fn composer_capabilities(
    resources: &AcpResources,
    initial: bool,
    expected_active_run: Option<AcpRunId>,
) -> Result<sdk::schema::PromptCapabilities, AcpBusinessFailure> {
    if initial {
        ensure_first_input_open(resources)?;
    } else {
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
    }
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
    if expected_active_run.is_none() && snapshot.active_run.is_some() {
        return Err(projection::failure(sdk::Error::Busy));
    }
    Ok(snapshot.capabilities.prompt_capabilities)
}

fn ensure_first_input_open(resources: &AcpResources) -> Result<(), AcpBusinessFailure> {
    if resources.cancellation.is_cancelled() {
        return Err(projection::failure(sdk::Error::Closed));
    }
    Ok(())
}

pub(super) fn composer_receipt(
    resources: &AcpResources,
    operation: &str,
) -> Option<(String, AcpComposerReceipt)> {
    resources
        .composer_receipts
        .lock()
        .unwrap()
        .iter()
        .find(|(_, receipt)| receipt.operation_id == operation)
        .cloned()
}

fn matching_receipt(
    (previous, receipt): (String, AcpComposerReceipt),
    fingerprint: &str,
) -> Result<AcpComposerReceipt> {
    ensure!(
        previous == fingerprint,
        "ACP composer operation identity conflicts with accepted input"
    );
    Ok(receipt)
}

struct AcpChannel<'a> {
    studio: &'a SessionCommandOwner,
}

struct AcpIo {
    reference_block: Option<ContentBlock>,
    cuts: Vec<SessionReferenceCut>,
    target: AcpSessionTarget,
    operation_id: String,
    text: String,
    fingerprint: String,
    initial: bool,
    expected_active_run: Option<AcpRunId>,
    capabilities: sdk::schema::PromptCapabilities,
    destination: ComposerDestination,
    sources: Vec<PreparedSource>,
    operation: Arc<Operation>,
    admission: sdk::UserPromptAdmission,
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
        let mut text_max_wire = (io.text.len() as u64) * 6;
        if let Some(block) = &io.reference_block {
            text_max_wire += serde_json::to_vec(block)?.len() as u64;
            ensure!(
                text_max_wire <= WIRE_BUDGET,
                "ACP references exceed the submission budget"
            );
        }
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
        let cuts = io.cuts.clone();
        let reference_block = io.reference_block.clone();
        let operation = io.operation.clone();
        let admission = io.admission.clone();
        let capabilities = io.capabilities.clone();
        let initial = io.initial;
        let expected_active_run = io.expected_active_run;
        self.studio
            .composer_staging
            .spawn_publication(async move {
                let cancellation = operation.cancellation();
                let session_id = crate::SessionId::new(target.session_id.clone())?;
                let owner = studio
                    .domain.table()
                    .get(&session_id)
                    .context("ACP session closed")?;
                let resources = studio.business_resources(&target)?;
                // Do not queue another publication behind a replacement waiting for
                // a peer response. The SDK owner still decides which run can be replaced.
                let _publication = resources
                    .try_hold_prompt_publication()
                    .map_err(projection::failure)?;
                let mut agent_operation = Some(tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(projection::failure(sdk::Error::Cancelled).into()),
                    () = resources.cancellation.cancelled() => return Err(projection::failure(sdk::Error::Closed).into()),
                    permit = owner.agent_operation(&target.thread_id) => permit,
                });
                studio.business_resources(&target)?;
                if let Some(receipt) = composer_receipt(&resources, &operation_id) {
                    return matching_receipt(receipt, &fingerprint);
                }
                studio.ensure_acp_input_not_explicitly_closed(&target.thread_id).await?;
                ensure!(
                    composer_capabilities(&resources, initial, expected_active_run).await? == capabilities,
                    "ACP prompt capabilities changed before publication"
                );
                ensure!(!cancellation.is_cancelled(), projection::failure(sdk::Error::Cancelled));
                ensure!(!studio.domain.shutdown_committed(), projection::failure(sdk::Error::Closed));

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
                content.extend(reference_block);
                let (mut host_context, host_state) = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return Err(projection::failure(sdk::Error::Cancelled).into()),
                    prepared = turn_host_context(&resources) => prepared?,
                };
                if !cuts.is_empty() {
                    host_context.push(ContentBlock::Text(
                        sdk::schema::TextContent::new(REFERENCE_INPUT_GUIDANCE).annotations(
                            sdk::schema::Annotations::new().audience(vec![sdk::schema::Role::Assistant]),
                        ),
                    ));
                }
                let publication = match studio.store.record_attachments(&target.thread_id, records, authorities).await {
                    Ok(publication) => publication,
                    Err(error) => {
                        if error.is::<AttachmentPublicationUncertain>() {
                            for upload in uploads {
                                let _kept = upload.keep();
                            }
                        }
                        return Err(error);
                    }
                };
                let first = studio.acp_first_prompt_reference(&target);
                let run = async {
                    let current_capabilities = tokio::select! {
                        biased;
                        () = cancellation.cancelled() => return Err(projection::failure(sdk::Error::Cancelled).into()),
                        capabilities = composer_capabilities(&resources, initial, expected_active_run) => capabilities?,
                    };
                    ensure!(
                        current_capabilities == capabilities,
                        "ACP prompt capabilities changed before publication"
                    );
                    studio.business_resources(&target)?;
                    if studio.domain.shutdown_committed() {
                        admission.cancel();
                    }
                    if expected_active_run.is_some() {
                        // Close must be able to take the lifecycle gate while the old
                        // response is pending. Keep the publication/catalog guards until
                        // the SDK admits the new prompt or the publication rolls back.
                        drop(agent_operation.take());
                    }
                    #[cfg(test)]
                    resources.composer_submit_pause.reach(&target.thread_id).await;
                    let run = submit_acp_prompt(
                        &resources,
                        AcpPrompt::PreparedUser {
                            cuts,
                            content,
                            host_context,
                            host_state,
                            operation_id: operation_id.clone(),
                            admission,
                            expected_active_run,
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
                            // The catalog may still reference these files if restoration failed.
                            for upload in uploads {
                                let _kept = upload.keep();
                            }
                            let mut failure = composer_failure(error);
                            tracing::error!(
                                thread_id = %target.thread_id,
                                original_kind = ?failure.kind,
                                %rollback,
                                "ACP Composer attachment catalog rollback failed"
                            );
                            failure.message = format!(
                                "{:?}: {}\nAttachment catalog rollback failed: {rollback:#}",
                                failure.kind, failure.message,
                            );
                            failure.kind = AcpBusinessFailureKind::Publication;
                            return Err(failure.into());
                        }
                        return Err(error);
                    }
                };
                for upload in uploads {
                    let _kept = upload.keep();
                }
                drop(publication);
                if first.is_some() {
                    studio.domain.finish_session_retry_input(&target.thread_id).await;
                }
                record_acp_prompt_title(
                    &resources,
                    &studio.directory,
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
        if io.operation.cancellation().is_cancelled() {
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
        if io.operation.cancellation().is_cancelled() {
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
    let record = source
        .archive(
            &io.destination,
            &io.target.thread_id,
            io.operation.cancellation(),
        )
        .await?;
    let authority = if io.destination.remote {
        Some(
            io.destination
                .archive_authority(&record, io.operation.cancellation())
                .await?,
        )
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
            preview_attachment_id: image.then(|| record.id.clone()),
            domain: None,
            location: None,
        },
        authority,
        record: Some(record),
        temporary: None,
    })
}

async fn prepare_location(io: &AcpIo, file: &FileFacts) -> Result<AcpPart> {
    let source = &io.sources[file.slot];
    let media = source.original_media_type;
    let record = source
        .archive(
            &io.destination,
            &io.target.thread_id,
            io.operation.cancellation(),
        )
        .await?;
    let location = io
        .destination
        .working_copy(&record, io.operation.cancellation())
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
    let preview_attachment_id = matches!(
        record.storage,
        AttachmentStorage::Retained {
            preview: Some(_),
            ..
        }
    )
    .then(|| source.id.clone());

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
            preview_attachment_id,
            domain: Some(location.domain),
            location: Some(display_path),
        },
    })
}
