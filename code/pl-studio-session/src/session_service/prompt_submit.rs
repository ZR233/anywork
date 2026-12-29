//! Native prompt transaction: admission, replay, publication and rollback.
use std::{path::PathBuf, sync::Arc};

use any_agent::{
    context::ContextContent,
    thread::{AgentHost, ThreadSnapshot},
};
use anyhow::{Context, Result};
use futures::future::BoxFuture;
use pl_model::attachment_delivery::{FileFacts, negotiate};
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
        PromptIdentity, SessionReferenceCut, StudioSubmitPromptOptions, StudioSubmitPromptRequest,
        submission_step_limit, validate_prompt_content,
    },
    records::ThreadRecord,
    residency::ThreadResidency,
    session_draft::{DraftStart, DraftStartState, StudioSubmitPromptResponse, write_draft_at},
};

/// Native file and tool capabilities. These ports never admit, execute or replay an input.
pub trait NativePromptHost: Send + Sync {
    fn await_prompt_history<'a>(&'a self, thread_id: &'a str) -> BoxFuture<'a, Result<()>>;

    fn freeze_session_references<'a>(
        &'a self,
        thread_id: &'a str,
        snapshot: &'a ThreadSnapshot,
        sources: &'a [String],
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<SessionReferenceCut>>>;

    /// Freeze the destination with the original member permit held. No file is read here.
    fn freeze_attachment_preparation(
        &self,
        thread_id: &str,
        has_attachments: bool,
        cancel: CancellationToken,
    ) -> Result<Box<dyn NativeAttachmentPreparation>>;

    /// Read only explicit user selections from the current binding before publication.
    fn prepare_prompt_skills<'a>(
        &'a self,
        thread_id: &'a str,
        text: &'a str,
        thread: &'a ThreadSnapshot,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<PromptSkills>>;
}

#[derive(Default)]
pub struct PromptSkills {
    pub documents: Vec<pl_tool::skill::SkillDefinition>,
    pub suggestions: Option<String>,
}

#[derive(Clone, Copy)]
enum PromptSource {
    User,
    Relay,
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
        location_slots: Vec<usize>,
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
        self.submit_owned_prompt(request, None, None, PromptSource::User)
            .await
    }

    pub async fn submit_native_draft_input(
        &self,
        request: StudioSubmitPromptRequest,
        start: &Arc<DraftStart>,
    ) -> Result<StudioSubmitPromptResponse> {
        self.submit_owned_prompt(
            request,
            Some(start.cancellation()),
            Some(start),
            PromptSource::User,
        )
        .await
    }

    /// A bot can relay plain text, never a user-only skill invocation.
    pub async fn submit_relayed_prompt(
        &self,
        request: StudioSubmitPromptRequest,
        cancel: &CancellationToken,
    ) -> Result<StudioSubmitPromptResponse> {
        self.submit_owned_prompt(request, Some(cancel), None, PromptSource::Relay)
            .await
    }

    fn submit_owned_prompt<'a>(
        &'a self,
        request: StudioSubmitPromptRequest,
        cancel: Option<&'a CancellationToken>,
        first: Option<&'a Arc<DraftStart>>,
        source: PromptSource,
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
            anyhow::ensure!(
                input.session_references.is_empty()
                    || options.presentation == pl_studio_protocol::MessagePresentation::Visible,
                "session references require a visible Native input"
            );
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
                if let Some(receipt) = accepted_prompt(
                    &self.reads,
                    self.prompt_host.as_ref(),
                    &identity,
                    &thread,
                    &thread_id,
                )
                .await?
                {
                    return Ok(receipt);
                }
                let replay_checked_through = thread.snapshot().input_ordinal;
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
                    replay_checked_through,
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
                // Only materialization depends on the first route. Every file is
                // retained so a later route can renegotiate from the original.
                let adapters = pl_model::runtime::file_methods_from_route(&route)?;
                let locations = negotiate(&facts, &adapters, &[])
                    .map_err(anyhow::Error::from_boxed)?
                    .into_iter()
                    .filter(|choice| adapters.ordered()[choice.method_index].is_location())
                    .map(|choice| choice.slot)
                    .collect();
                // Read from the bound provider outside the member permit and before
                // publishing attachments. Recheck owner and configuration on return.
                let skills = if matches!(source, PromptSource::User)
                    && fence.options.presentation
                        == pl_studio_protocol::MessagePresentation::Visible
                {
                    self.prompt_host
                        .prepare_prompt_skills(
                            &fence.thread_id,
                            fence.identity.text(),
                            &fence.thread.snapshot(),
                            operation.cancellation().clone(),
                        )
                        .await?
                } else {
                    PromptSkills::default()
                };
                let batch = preparation.prepare_batch(locations).await?;
                self.drafts
                    .composer_staging
                    .spawn_publication(
                        async move { publication.publish(fence, batch, skills).await },
                    )?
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
    async fn publish(
        &self,
        fence: NativeFence<G>,
        batch: NativeAttachmentBatch,
        skills: PromptSkills,
    ) -> Result<StudioSubmitPromptResponse> {
        let thread_id = &fence.thread_id;
        let _permit = tokio::select! {
            biased;
            () = fence.operation_cancel.cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
            permit = fence.session.member_operation(thread_id) => permit,
        };
        let record = self.validate_fence(&fence)?;
        if fence.thread.snapshot().input_ordinal != fence.replay_checked_through
            && let Some(receipt) = accepted_prompt(
                &self.reads,
                self.prompt_host.as_ref(),
                &fence.identity,
                &fence.thread,
                thread_id,
            )
            .await?
        {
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
        if let Some(body) = pl_tool::skill::user_skill_instruction(&skills.documents) {
            context.push(ContextContent::Text { text: body.into() });
        }
        let receipts: Vec<_> = skills
            .documents
            .into_iter()
            .map(|doc| doc.summary)
            .collect();
        if let Some(suggestions) = skills.suggestions {
            context.push(ContextContent::Text {
                text: suggestions.into(),
            });
        }
        // The Thread permit orders publication with route edits and owner retirement.
        ensure_live(fence.caller_cancel.as_ref())?;
        ensure_live(Some(&fence.operation_cancel))?;
        anyhow::ensure!(!self.shutdown.is_committed(), "Studio is shutting down");
        let (plain_payload, reference_attachments) = if fence.identity.references().is_empty() {
            (
                Some(
                    fence
                        .identity
                        .prepared_payload(&attachments, &[], &receipts)?,
                ),
                Vec::new(),
            )
        } else {
            (None, attachments.clone())
        };
        let publication = write.publish(thread_id, attachments).await?;
        let driver = any_agent::thread::input::InputDriverOptions {
            max_model_steps: submission_step_limit(
                fence.options.max_model_steps,
                record.parent_thread_id.is_none(),
            ),
        };
        let submission = async {
            self.validate_fence(&fence)?;
            let payload = match plain_payload {
                Some(payload) => payload,
                None => {
                    let snapshot = fence.thread.snapshot();
                    let cuts = self
                        .prompt_host
                        .freeze_session_references(
                            thread_id,
                            &snapshot,
                            fence.identity.references(),
                            &fence.operation_cancel,
                        )
                        .await?;
                    context.push(ContextContent::Text {
                        text: crate::prompt_input::REFERENCE_INPUT_GUIDANCE.into(),
                    });
                    self.validate_fence(&fence)?;
                    fence
                        .identity
                        .prepared_payload(&reference_attachments, &cuts, &receipts)?
                }
            };
            let input = any_agent::thread::input::ThreadInput {
                purpose: any_agent::thread::input::InputPurpose::Message,
                id: fence.identity.id().to_owned(),
                payload,
                context,
            };
            if let Some(start) = &fence.first_input {
                let start = start.clone();
                tokio::task::spawn_blocking(move || {
                    start.advance(DraftStartState::InputDispatching)
                })
                .await??;
            }
            let marker = reference_replay_marker(&fence.thread, &fence.identity)?;
            Ok::<_, anyhow::Error>(
                fence
                    .thread
                    .submit_input_with_extensions(input, Some(driver), marker)
                    .await?,
            )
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
}

fn ensure_live(cancel: Option<&CancellationToken>) -> Result<()> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(any_agent::thread::ThreadError::Cancelled.into());
    }
    Ok(())
}

async fn accepted_prompt<G: SessionGeneration>(
    reads: &SessionReadLease<G>,
    host: &dyn NativePromptHost,
    identity: &PromptIdentity,
    thread: &AgentHost,
    thread_id: &str,
) -> Result<Option<StudioSubmitPromptResponse>> {
    let snapshot = thread.snapshot();
    let protected = snapshot.extensions.contains_key(REFERENCE_REPLAY_MARKER);
    let requires_history = protected || !identity.references().is_empty();
    if let Some(receipt) = identity.accepted(thread, thread_id, requires_history)? {
        return Ok(Some(receipt));
    }
    // A permanent host bit is installed in the very same commit as the first
    // referenced input. Threads without any referenced admissions use the old
    // no-SQL path for normal inputs. Once set it also protects *removed* refs.
    if !requires_history || (!protected && snapshot.input_ordinal == 0) {
        return Ok(None);
    }
    let known_admission = snapshot
        .inputs
        .iter()
        .any(|entry| entry.input.id == identity.id())
        || snapshot
            .terminal_inputs
            .iter()
            .any(|entry| entry.id == identity.id());
    drop(snapshot);
    // Resolve absence only behind the original member's durable observation
    // barrier. A handed-off but unwritten original is not proof of a new ID.
    host.await_prompt_history(thread_id).await?;
    use pl_studio_storage::history::{HISTORY_PROTOCOL_VERSION, HistoryDemand, HistoryEventKind};
    let reader = match reads
        .open_history_reader(thread_id, HISTORY_PROTOCOL_VERSION)
        .await
    {
        Ok(reader) => reader,
        Err(error)
            if !known_admission
                && !protected
                && error
                    .downcast_ref::<pl_studio_protocol::StudioError>()
                    .is_some_and(|error| {
                        error.code == pl_studio_protocol::StudioErrorCode::NotFound
                    }) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let result = reader
        .original_for_entity(
            identity.id().to_owned(),
            None,
            HistoryDemand {
                max_rows: 1,
                max_bytes: 1024 * 1024,
            },
        )
        .await;
    reader.close().await;
    let Some(event) = result? else {
        anyhow::ensure!(
            !known_admission || identity.references().is_empty(),
            "previously accepted input is not yet available in History"
        );
        return Ok(None);
    };
    anyhow::ensure!(
        event.kind == HistoryEventKind::InputAccepted
            && matches!(&event.source, Some(crate::ChatSourceId::Input { input_id }) if input_id == identity.id()),
        "previously accepted input has no matching History original"
    );
    let envelope: pl_studio_storage::history::EventPayloadEnvelope =
        serde_json::from_str(&event.payload_json)?;
    if let Some(receipt) = identity.accepted_reference_receipt(thread_id, &envelope.data)? {
        return Ok(Some(receipt));
    }
    anyhow::ensure!(
        identity.references().is_empty(),
        "input identity conflicts with an accepted prompt"
    );
    Ok(None)
}

const REFERENCE_REPLAY_MARKER: &str = "studio.reference-input-replay";

fn reference_replay_marker(
    thread: &AgentHost,
    identity: &PromptIdentity,
) -> Result<Vec<any_agent::thread::extensions::ExtensionMutation>> {
    if identity.references().is_empty()
        || thread
            .snapshot()
            .extensions
            .contains_key(REFERENCE_REPLAY_MARKER)
    {
        return Ok(Vec::new());
    }
    Ok(vec![
        any_agent::thread::extensions::ExtensionMutation::Put {
            id: REFERENCE_REPLAY_MARKER.into(),
            expected_revision: None,
            payload: any_agent::context::OpaquePayload::new(
                "pl.studio.reference-input-replay",
                1,
                "true",
            )?,
        },
    ])
}

struct NativeFence<G> {
    thread_id: String,
    thread: AgentHost,
    session: G,
    config_revision: u64,
    route_revision: u64,
    identity: PromptIdentity,
    replay_checked_through: u64,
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
