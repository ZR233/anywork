//! Native prompt transaction: admission, replay, publication and rollback.
use std::{path::PathBuf, sync::Arc};

use any_agent::{
    context::ContextContent,
    thread::{AgentHost, ThreadSnapshot},
};
use anyhow::{Context, Result};
use futures::future::BoxFuture;
use pl_model::attachment_delivery::{Chosen, FileFacts, negotiate};
use pl_studio_config::ConfigRuntime;
use pl_studio_protocol::{ComposerAttachmentSource, DraftAttachment, SubmitPromptRequest};
use pl_studio_storage::{paths::StudioPaths, records::AttachmentRecord};
use tokio_util::sync::CancellationToken;

use super::{NativeSessionHost, SessionReadLease, SessionService, ShutdownLatch};
use crate::{
    SessionGeneration, SessionTable,
    composer_staging::Operation,
    interaction_command::{UserThreadAction, ensure_thread_not_archived, ensure_user_root_target},
    prompt_input::{
        PromptIdentity, StudioSubmitPromptOptions, StudioSubmitPromptRequest,
        submission_step_limit, validate_prompt_content,
    },
    records::ThreadRecord,
    residency::ThreadResidency,
    session_draft::{DraftStart, DraftStartState, StudioSubmitPromptResponse, write_draft_at},
};

/// Native file and tool capabilities. These ports never admit, execute or replay an input.
pub trait NativePromptHost: Send + Sync {
    /// Freeze the destination with the original member permit held. No file is read here.
    fn freeze_attachment_preparation(
        &self,
        thread_id: &str,
        has_attachments: bool,
        cancel: CancellationToken,
    ) -> Result<Box<dyn NativeAttachmentPreparation>>;
    fn skill_suggestions(
        &self,
        thread_id: &str,
        text: &str,
        thread: &ThreadSnapshot,
    ) -> Option<String>;
}

/// One submission's frozen physical destination and source authorities.
pub trait NativeAttachmentPreparation: Send + Sync {
    fn read_sources<'a>(
        &'a mut self,
        operation: &'a Operation,
        sources: &'a [ComposerAttachmentSource],
    ) -> BoxFuture<'a, Result<Vec<FileFacts>>>;
    fn retain_retry_sources<'a>(
        &'a self,
        paths: &'a StudioPaths,
        destination: PathBuf,
    ) -> BoxFuture<'a, Result<Vec<DraftAttachment>>>;
    fn prepare_batch(
        self: Box<Self>,
        facts: Vec<FileFacts>,
        locations: Vec<Chosen>,
        snapshots: Vec<Chosen>,
    ) -> BoxFuture<'static, Result<NativeAttachmentBatch>>;
}

pub struct NativeAttachmentPart {
    pub record: AttachmentRecord,
    pub content: ContextContent,
}

pub struct NativeAttachmentBatch {
    pub parts: Vec<NativeAttachmentPart>,
    pub write: Box<dyn NativeAttachmentWrite>,
}

/// Publishes the original catalog records with their exact physical authorities.
pub trait NativeAttachmentWrite: Send {
    fn publish<'a>(
        &'a mut self,
        thread_id: &'a str,
        records: Vec<AttachmentRecord>,
    ) -> BoxFuture<'a, Result<Box<dyn NativeAttachmentPublication<'a> + 'a>>>;
}

/// Held across the Core receipt; may retain the catalog gate and pending uploads.
pub trait NativeAttachmentPublication<'a>: Send {
    fn accept(self: Box<Self>);
    fn rollback(self: Box<Self>) -> BoxFuture<'a, Result<()>>;
}

async fn retain_direct_native_input(
    start: &Arc<DraftStart>,
    preparation: &dyn NativeAttachmentPreparation,
) -> Result<()> {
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
    draft.attachments = preparation
        .retain_retry_sources(start.paths(), start.target().join("resources"))
        .await?;
    let start = start.clone();
    tokio::task::spawn_blocking(move || {
        write_draft_at(start.paths(), &start.target().join("draft.json"), &draft)
    })
    .await?
}

fn ensure_live(cancel: Option<&CancellationToken>) -> Result<()> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(any_agent::thread::ThreadError::Cancelled.into());
    }
    Ok(())
}

impl<G: SessionGeneration> SessionService<G> {
    pub async fn submit_prompt_command(
        &self,
        thread_id: String,
        request: SubmitPromptRequest,
    ) -> Result<StudioSubmitPromptResponse> {
        self.submit_prompt(StudioSubmitPromptRequest {
            thread_id,
            input: request.input,
            options: StudioSubmitPromptOptions {
                expected_model_route_revision: Some(request.expected_model_route_revision),
                ..StudioSubmitPromptOptions::default()
            },
        })
        .await
    }

    pub async fn submit_prompt(
        &self,
        request: StudioSubmitPromptRequest,
    ) -> Result<StudioSubmitPromptResponse> {
        self.submit_owned_prompt(request, None, None).await
    }

    pub async fn submit_native_draft_input(
        &self,
        request: StudioSubmitPromptRequest,
        start: &Arc<DraftStart>,
    ) -> Result<StudioSubmitPromptResponse> {
        self.submit_owned_prompt(request, Some(start.cancellation()), Some(start))
            .await
    }

    pub fn submit_owned_prompt<'a>(
        &'a self,
        request: StudioSubmitPromptRequest,
        cancel: Option<&'a CancellationToken>,
        first: Option<&'a Arc<DraftStart>>,
    ) -> impl std::future::Future<Output = Result<StudioSubmitPromptResponse>> + Send + 'a {
        Box::pin(async move {
            let StudioSubmitPromptRequest {
                thread_id,
                input,
                options,
            } = request;
            self.drafts
                .draft_start
                .ensure_first_input_admission(&thread_id, first.map(Arc::as_ref))?;
            validate_prompt_content(&input)?;
            let frozen = input.clone();
            let presentation = options.presentation;
            let identity =
                tokio::task::spawn_blocking(move || PromptIdentity::freeze(&frozen, presentation))
                    .await?;
            ensure_live(cancel)?;
            anyhow::ensure!(!self.shutdown.is_committed(), "Studio is shutting down");
            let initial = self
                .reads
                .canonical()
                .require_directory_thread(&thread_id)?;
            ensure_user_root_target(&initial, UserThreadAction::Submit)?;
            ensure_thread_not_archived(&initial, UserThreadAction::Submit)?;
            let _pin = self.residency.pin_many([thread_id.clone()]);
            let operation = self
                .drafts
                .composer_staging
                .begin(&input.input_id, &input.attachments);
            let caller_cancelled = async {
                if let Some(cancel) = cancel {
                    cancel.cancelled().await
                } else {
                    std::future::pending().await
                }
            };
            tokio::pin!(caller_cancelled);
            let (operation, fence, mut preparation) = {
                let operation_cancelled = async {
                    if let Ok(operation) = &operation {
                        operation.cancellation().cancelled().await
                    } else {
                        std::future::pending().await
                    }
                };
                let (record, thread, session, _permit) = tokio::select! {
                    biased;
                    () = &mut caller_cancelled => return Err(any_agent::thread::ThreadError::Cancelled.into()),
                    () = operation_cancelled => return Err(any_agent::thread::ThreadError::Cancelled.into()),
                    result = async {
                        self.require_prompt_runtime_ready()?;
                        self.prepare_prompt_admission(&thread_id, UserThreadAction::Submit, &input.input_id).await
                    } => result?,
                };
                ensure_thread_not_archived(&record, UserThreadAction::Submit)?;
                if let Some(receipt) = identity.accepted(&thread, &thread_id)? {
                    return Ok(receipt);
                }
                // Replays may reference staging consumed by the already accepted input.
                let operation = operation?;
                let route_revision = route_revision(&thread, &record)?;
                if let Some(expected) = options.expected_model_route_revision {
                    validate_route_revision(expected, route_revision)?;
                }
                let config_revision = self.config.native_runtime_revision()?;
                let preparation = self.prompt_host.freeze_attachment_preparation(
                    &thread_id,
                    !input.attachments.is_empty(),
                    operation.cancellation().clone(),
                )?;
                let fence = NativeFence {
                    thread_id,
                    thread,
                    session,
                    config_revision,
                    route_revision,
                    identity,
                    options,
                    caller_cancel: cancel.cloned(),
                    operation_cancel: operation.cancellation().clone(),
                    first_input: first.cloned(),
                };
                (operation, fence, preparation)
            };
            let prepared = async {
                let facts = preparation
                    .read_sources(&operation, &input.attachments)
                    .await?;
                if let Some(start) = first.filter(|_| !facts.is_empty()) {
                    retain_direct_native_input(start, preparation.as_ref()).await?;
                }
                let route = tokio::select! {
                    biased;
                    () = operation.cancellation().cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
                    route = self.native.prepare_input_model(&fence.session, &fence.thread_id, &fence.thread) => route?,
                };
                let publication = NativePromptPublication {
                    _table: self.table.clone(),
                    reads: self.reads.clone(),
                    native: self.native.clone(),
                    prompt_host: self.prompt_host.clone(),
                    config: self.config.clone(),
                    shutdown: self.shutdown.clone(),
                    residency: self.residency.clone(),
                };
                publication.validate_fence(&fence)?;
                // Negotiate against the exact prepared route before authorizing physical retention.
                let adapters = pl_model::runtime::file_methods_from_route(&route)?;
                let chosen =
                    negotiate(&facts, &adapters, &[]).map_err(anyhow::Error::from_boxed)?;
                let (locations, snapshots) = chosen
                    .into_iter()
                    .partition(|choice| adapters.ordered()[choice.method_index].is_location());
                let batch = preparation
                    .prepare_batch(facts, locations, snapshots)
                    .await?;
                self.drafts
                    .composer_staging
                    .spawn_publication(async move { publication.publish(fence, batch).await })?
                    .await
                    .context("Native Composer publication worker failed")?
            };
            // The publication worker retains ownership once catalog mutation has begun.
            // These cancellation branches stop the preparatory owner and release staged sources.
            tokio::pin!(prepared);
            tokio::select! {
                biased;
                _ = &mut caller_cancelled => { operation.cancellation().cancel(); prepared.await }
                _ = self.shutdown.committed() => { operation.cancellation().cancel(); prepared.await }
                result = &mut prepared => result,
            }
        })
    }
}

struct NativePromptPublication<G: SessionGeneration> {
    // Keep the original table alive if the caller leaves during publication. The
    // read lease intentionally only holds it weakly, and the fence owns one member.
    _table: SessionTable<G>,
    reads: Arc<SessionReadLease<G>>,
    native: Arc<dyn NativeSessionHost<G>>,
    prompt_host: Arc<dyn NativePromptHost>,
    config: ConfigRuntime,
    shutdown: ShutdownLatch,
    residency: ThreadResidency,
}

impl<G: SessionGeneration> NativePromptPublication<G> {
    fn validate_fence(&self, fence: &NativeFence<G>) -> Result<ThreadRecord> {
        anyhow::ensure!(
            self.native.runtime_is_ready(),
            "Studio runtime is not ready"
        );
        anyhow::ensure!(!self.shutdown.is_committed(), "Studio is shutting down");
        ensure_live(fence.caller_cancel.as_ref())?;
        ensure_live(Some(&fence.operation_cancel))?;
        let thread_id = &fence.thread_id;
        self.reads
            .validate_prompt_owner(thread_id, &fence.session, &fence.thread)?;
        let record = self.reads.canonical().require_directory_thread(thread_id)?;
        ensure_user_root_target(&record, UserThreadAction::Submit)?;
        ensure_thread_not_archived(&record, UserThreadAction::Submit)?;
        validate_route_revision(
            fence.route_revision,
            route_revision(&fence.thread, &record)?,
        )?;
        validate_route_revision(
            fence.config_revision,
            self.config.native_runtime_revision()?,
        )?;
        Ok(record)
    }

    async fn publish(
        &self,
        fence: NativeFence<G>,
        batch: NativeAttachmentBatch,
    ) -> Result<StudioSubmitPromptResponse> {
        let thread_id = &fence.thread_id;
        let _permit = tokio::select! {
            biased;
            () = fence.operation_cancel.cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
            permit = fence.session.member_operation(thread_id) => permit,
        };
        let record = self.validate_fence(&fence)?;
        if let Some(receipt) = fence.identity.accepted(&fence.thread, thread_id)? {
            return Ok(receipt);
        }

        let mut context = Vec::new();
        let prompt = fence.identity.text();
        if !prompt.is_empty() {
            context.push(ContextContent::Text {
                text: prompt.to_owned().into(),
            });
        }
        let NativeAttachmentBatch { parts, mut write } = batch;
        let mut attachments = Vec::with_capacity(parts.len());
        for part in parts {
            if let Some(filename) = &part.record.filename {
                context.push(ContextContent::Text {
                    text: format!("Attachment: {filename}").into(),
                });
            }
            context.push(part.content);
            attachments.push(part.record);
        }
        let payload = fence.identity.payload(&attachments)?;
        if let Some(suggestions) =
            self.prompt_host
                .skill_suggestions(thread_id, prompt, &fence.thread.snapshot())
        {
            context.push(ContextContent::Text {
                text: suggestions.into(),
            });
        }
        // The Thread permit orders publication with route edits and owner retirement.
        ensure_live(fence.caller_cancel.as_ref())?;
        ensure_live(Some(&fence.operation_cancel))?;
        anyhow::ensure!(!self.shutdown.is_committed(), "Studio is shutting down");
        let publication = write.publish(thread_id, attachments).await?;
        let input = any_agent::thread::input::ThreadInput {
            purpose: any_agent::thread::input::InputPurpose::Message,
            id: fence.identity.id().to_owned(),
            payload,
            context,
        };
        let driver = any_agent::thread::input::InputDriverOptions {
            max_model_steps: submission_step_limit(
                fence.options.max_model_steps,
                record.parent_thread_id.is_none(),
            ),
        };
        let submission = async {
            self.validate_fence(&fence)?;
            if let Some(start) = &fence.first_input {
                let start = start.clone();
                tokio::task::spawn_blocking(move || {
                    start.advance(DraftStartState::InputDispatching)
                })
                .await??;
            }
            Ok::<_, anyhow::Error>(fence.thread.submit_input(input, Some(driver)).await?)
        }
        .await;
        let accepted = match submission {
            Ok(accepted) => {
                publication.accept();
                accepted
            }
            Err(error) => {
                if let Err(rollback) = publication.rollback().await {
                    return Err(
                        error.context(format!("attachment catalog rollback failed: {rollback:#}"))
                    );
                }
                return Err(error);
            }
        };
        if record.last_user_message_at.is_none() {
            self.reads.finish_session_retry_input(thread_id).await;
        }
        self.reads
            .directory
            .record_user_message(thread_id, crate::unix_seconds());
        self.residency.touch(thread_id);
        Ok(StudioSubmitPromptResponse {
            thread_id: thread_id.clone(),
            input_id: accepted.input.id,
            cursor: accepted.accepted_sequence,
        })
    }
}

struct NativeFence<G> {
    thread_id: String,
    thread: AgentHost,
    session: G,
    config_revision: u64,
    route_revision: u64,
    identity: PromptIdentity,
    options: StudioSubmitPromptOptions,
    caller_cancel: Option<CancellationToken>,
    operation_cancel: CancellationToken,
    first_input: Option<Arc<DraftStart>>,
}

fn route_revision(thread: &AgentHost, record: &ThreadRecord) -> Result<u64> {
    let snapshot = thread.snapshot();
    let (route, _) =
        crate::model_route::route_record(&snapshot, record.parent_thread_id.is_some())?
            .context("Thread has no saved model route")?;
    Ok(route.revision)
}

fn validate_route_revision(expected: u64, actual: u64) -> Result<()> {
    if expected != actual {
        return Err(
            pl_studio_config::ConfigRuntimeError::StaleRevision { expected, actual }.into(),
        );
    }
    Ok(())
}
