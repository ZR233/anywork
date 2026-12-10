//! 输入提交入口：内容校验、持久资源准备与 core 的原子路由受理。

use anyhow::{Context, Result, bail};
use std::sync::Arc;

use crate::studio::ThreadRecord;

use super::super::{
    SessionCommandOwner, StudioRuntime, StudioSubmitPromptOptions, StudioSubmitPromptRequest,
    StudioSubmitPromptResponse,
};
use super::{UserThreadAction, ensure_thread_not_archived, ensure_user_root_target};

use any_agent::{context::ContextContent, thread::AgentHost};
use pl_model::attachment_delivery::{
    BoundMethods, Cause, FileFacts, FileMethod, Method, MethodFailure, Quote, negotiate,
};
use tokio_util::sync::CancellationToken;

use super::super::composer::source::{PreparedSource, input_fingerprint, sources};
use super::super::session_draft::{DraftStart, DraftStartState};
use crate::studio::store::attachment::authority::{ComposerDestination, FileVersion};
use crate::{
    AttachmentRecord, AttachmentStorage, HostAttachmentAuthorization, MessagePresentation,
    composer::{ComposerChannel, submit},
};

fn ensure_live(cancel: Option<&CancellationToken>) -> Result<()> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(any_agent::thread::ThreadError::Cancelled.into());
    }
    Ok(())
}

impl StudioRuntime {
    /// Atomically submits an immediate prompt to the canonical Thread.
    pub async fn submit_prompt_command(
        &self,
        thread_id: String,
        request: crate::SubmitPromptRequest,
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
        self.session_commands
            .submit_owned_prompt(request, None, None)
            .await
    }

    pub(in crate::studio::runtime) async fn submit_native_draft_input(
        &self,
        request: StudioSubmitPromptRequest,
        start: &Arc<DraftStart>,
    ) -> Result<StudioSubmitPromptResponse> {
        self.session_commands
            .submit_owned_prompt(request, Some(&start.cancellation), Some(start))
            .await
    }

    pub(in crate::studio::runtime) fn ensure_prompt_runtime_ready(&self) -> Result<()> {
        self.session_commands.ensure_prompt_runtime_ready()
    }
}

impl SessionCommandOwner {
    pub(in crate::studio::runtime) fn submit_owned_prompt<'a>(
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
            self.ensure_first_input_admission(&thread_id, first.map(Arc::as_ref))?;
            validate_prompt_content(&input)?;
            let by_value = input.clone();
            let fingerprint = tokio::task::spawn_blocking(move || {
                input_fingerprint(&by_value.text, &by_value.attachments)
            })
            .await?;
            ensure_live(cancel)?;
            anyhow::ensure!(
                !self.shutdown_latch.is_committed(),
                "Studio is shutting down"
            );
            let initial = self.read_owned_thread(&thread_id).await?;
            ensure_user_root_target(&initial, UserThreadAction::Submit)?;
            ensure_thread_not_archived(&initial, UserThreadAction::Submit)?;
            let _pin = self.residency.pin_many([thread_id.clone()]);
            let operation = self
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
            let (operation, fence, destination) = {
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
                    result = self.prepare_prompt_admission(&thread_id, UserThreadAction::Submit, &input.input_id) => result?,
                };
                ensure_thread_not_archived(&record, UserThreadAction::Submit)?;
                let identity = PromptIdentity {
                    id: input.input_id.clone(),
                    text: input.text.clone(),
                    fingerprint,
                    presentation: options.presentation,
                    has_attachments: !input.attachments.is_empty(),
                };
                if let Some(receipt) = accepted_prompt(&thread, &thread_id, &identity)? {
                    return Ok(receipt);
                }
                // Replays may reference staging consumed by the already accepted input.
                let operation = operation?;
                let route_revision = route_revision(&thread, &record)?;
                if let Some(expected) = options.expected_model_route_revision {
                    validate_route_revision(expected, route_revision)?;
                }
                let config_revision = self.reads.config.native_runtime_revision()?;
                let destination = if input.attachments.is_empty() {
                    None
                } else {
                    Some(self.store.composer_destination(&thread_id)?)
                };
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
                (operation, fence, destination)
            };
            let prepared = async {
                let sources = sources(&operation, &input.attachments).await?;
                if let Some(start) = first {
                    // The retry copy belongs to the session, while admission keeps the
                    // original host locations and upload sources supplied by the caller.
                    start
                        .retain_direct_native_input(&sources, operation.cancellation())
                        .await?;
                }
                let route = tokio::select! {
                    biased;
                    () = operation.cancellation().cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
                    route = fence.session.prepare_native_input(&fence.thread_id, &fence.thread) => route?,
                };
                self.validate_native_fence(&fence).await?;
                let facts: Vec<_> = sources.iter().map(|source| source.facts.clone()).collect();
                let io = NativeIo {
                    fence,
                    route,
                    destination,
                    sources,
                };
                submit(&NativeChannel { studio: self }, &io, &facts).await
            };
            // The publication worker retains ownership once catalog mutation has begun.
            // These cancellation branches stop the preparatory owner and release staged sources.
            tokio::pin!(prepared);
            tokio::select! {
                biased;
                _ = &mut caller_cancelled => { operation.cancellation().cancel(); prepared.await }
                _ = self.shutdown_latch.committed() => { operation.cancellation().cancel(); prepared.await }
                result = &mut prepared => result,
            }
        })
    }

    async fn validate_native_fence(&self, fence: &NativeFence) -> Result<ThreadRecord> {
        self.ensure_prompt_runtime_ready()?;
        anyhow::ensure!(
            !self.shutdown_latch.is_committed(),
            "Studio is shutting down"
        );
        ensure_live(fence.caller_cancel.as_ref())?;
        ensure_live(Some(&fence.operation_cancel))?;
        let thread_id = &fence.thread_id;
        self.validate_prompt_owner(thread_id, &fence.session, &fence.thread)?;
        let record = self.read_owned_thread(thread_id).await?;
        ensure_user_root_target(&record, UserThreadAction::Submit)?;
        ensure_thread_not_archived(&record, UserThreadAction::Submit)?;
        validate_route_revision(
            fence.route_revision,
            route_revision(&fence.thread, &record)?,
        )?;
        validate_route_revision(
            fence.config_revision,
            self.reads.config.native_runtime_revision()?,
        )?;
        Ok(record)
    }

    async fn publish_native_composer(
        &self,
        fence: NativeFence,
        parts: Vec<NativePart>,
    ) -> Result<StudioSubmitPromptResponse> {
        let thread_id = &fence.thread_id;
        let _permit = tokio::select! {
            biased;
            () = fence.operation_cancel.cancelled() => return Err(any_agent::thread::ThreadError::Cancelled.into()),
            permit = fence.session.agent_operation(thread_id) => permit,
        };
        let record = self.validate_native_fence(&fence).await?;
        if let Some(receipt) = accepted_prompt(&fence.thread, thread_id, &fence.identity)? {
            return Ok(receipt);
        }

        let mut context = Vec::new();
        let prompt = &fence.identity.text;
        if !prompt.is_empty() {
            context.push(ContextContent::Text {
                text: prompt.clone().into(),
            });
        }
        let mut attachments = Vec::with_capacity(parts.len());
        let mut authorities = Vec::new();
        let mut uploads = Vec::new();
        for part in parts {
            if let Some(filename) = &part.record.filename {
                context.push(ContextContent::Text {
                    text: format!("Attachment: {filename}").into(),
                });
            }
            context.push(part.content);
            attachments.push(part.record);
            authorities.extend(part.authorities);
            uploads.extend(part.temporary);
        }
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct PromptPayload<'a> {
            text: &'a str,
            input_fingerprint: &'a str,
            presentation: MessagePresentation,
            attachments: &'a [AttachmentRecord],
        }
        let payload = any_agent::context::OpaquePayload::new(
            "pl.studio.prompt",
            2,
            serde_json::to_string(&PromptPayload {
                text: prompt,
                input_fingerprint: &fence.identity.fingerprint,
                presentation: fence.options.presentation,
                attachments: &attachments,
            })?,
        )?;
        if let Some(suggestions) =
            self.thread_factory
                .skill_suggestions(thread_id, prompt, &fence.thread.snapshot())
        {
            context.push(ContextContent::Text {
                text: suggestions.into(),
            });
        }
        // The Thread permit orders publication with route edits and owner retirement.
        ensure_live(fence.caller_cancel.as_ref())?;
        ensure_live(Some(&fence.operation_cancel))?;
        anyhow::ensure!(
            !self.shutdown_latch.is_committed(),
            "Studio is shutting down"
        );
        let publication = match self
            .store
            .record_attachments(thread_id, attachments, authorities)
            .await
        {
            Ok(publication) => publication,
            Err(error) => {
                if error.is::<crate::studio::store::attachment::AttachmentPublicationUncertain>() {
                    for upload in uploads {
                        let _kept = upload.keep();
                    }
                }
                return Err(error);
            }
        };
        let input = any_agent::thread::input::ThreadInput {
            purpose: any_agent::thread::input::InputPurpose::Message,
            id: fence.identity.id.clone(),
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
            self.validate_native_fence(&fence).await?;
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
                for upload in uploads {
                    let _kept = upload.keep();
                }
                drop(publication);
                accepted
            }
            Err(error) => {
                if let Some(publication) = publication
                    && let Err(rollback) = publication.rollback().await
                {
                    return Err(
                        error.context(format!("attachment catalog rollback failed: {rollback:#}"))
                    );
                }
                return Err(error);
            }
        };
        if record.last_user_message_at.is_none() {
            self.finish_session_retry_input(thread_id).await;
        }
        self.directory
            .record_user_message(thread_id, crate::studio::unix_seconds());
        self.residency.touch(thread_id);
        Ok(StudioSubmitPromptResponse {
            thread_id: thread_id.clone(),
            input_id: accepted.input.id,
            cursor: accepted.accepted_sequence,
        })
    }

    pub(in crate::studio::runtime) fn ensure_prompt_runtime_ready(&self) -> Result<()> {
        if !self.runtime_state.snapshot().state.is_ready() {
            bail!("Studio runtime is not ready");
        }
        Ok(())
    }
}

#[derive(Clone)]
struct NativeFence {
    thread_id: String,
    thread: AgentHost,
    session: crate::session::SessionRuntime,
    config_revision: u64,
    route_revision: u64,
    identity: PromptIdentity,
    options: StudioSubmitPromptOptions,
    caller_cancel: Option<CancellationToken>,
    operation_cancel: CancellationToken,
    first_input: Option<Arc<DraftStart>>,
}

#[derive(Clone)]
struct PromptIdentity {
    id: String,
    text: String,
    fingerprint: String,
    presentation: MessagePresentation,
    has_attachments: bool,
}

fn accepted_prompt(
    thread: &AgentHost,
    thread_id: &str,
    identity: &PromptIdentity,
) -> Result<Option<StudioSubmitPromptResponse>> {
    let snapshot = thread.snapshot();
    let Some(previous) = snapshot
        .inputs
        .iter()
        .find(|record| record.input.id == identity.id)
    else {
        return Ok(None);
    };
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct AcceptedPrompt {
        text: String,
        input_fingerprint: Option<String>,
        presentation: MessagePresentation,
        attachments: Vec<serde::de::IgnoredAny>,
    }
    let accepted: AcceptedPrompt = serde_json::from_str(previous.input.payload.content())?;
    let same = match accepted.input_fingerprint {
        Some(fingerprint) => fingerprint == identity.fingerprint,
        None => {
            !identity.has_attachments
                && accepted.attachments.is_empty()
                && accepted.text == identity.text
        }
    };
    anyhow::ensure!(
        same && accepted.presentation == identity.presentation,
        "input identity conflicts with an accepted prompt"
    );
    Ok(Some(StudioSubmitPromptResponse {
        thread_id: thread_id.into(),
        input_id: previous.input.id.clone(),
        cursor: previous.accepted_sequence,
    }))
}

fn route_revision(thread: &AgentHost, record: &ThreadRecord) -> Result<u64> {
    let snapshot = thread.snapshot();
    let (route, _) =
        crate::studio::model_route::route_record(&snapshot, record.parent_thread_id.is_some())?
            .context("Thread has no saved model route")?;
    Ok(route.revision)
}

fn validate_route_revision(expected: u64, actual: u64) -> Result<()> {
    if expected != actual {
        return Err(crate::ConfigRuntimeError::StaleRevision { expected, actual }.into());
    }
    Ok(())
}

struct NativeChannel<'a> {
    studio: &'a SessionCommandOwner,
}
struct NativeIo {
    fence: NativeFence,
    route: pl_model::config::ResolvedModelRoute,
    destination: Option<ComposerDestination>,
    sources: Vec<PreparedSource>,
}
struct NativePart {
    record: AttachmentRecord,
    content: ContextContent,
    authorities: Vec<HostAttachmentAuthorization>,
    temporary: Option<tempfile::TempDir>,
}

impl ComposerChannel for NativeChannel<'_> {
    type Io = NativeIo;
    type Part = NativePart;
    type Receipt = StudioSubmitPromptResponse;

    fn methods(
        &self,
        io: &NativeIo,
        facts: &[FileFacts],
    ) -> Result<BoundMethods<NativeIo, NativePart>> {
        // Providers act during inference. At admission the same route quotes decide which
        // representation Studio retains. Preparing these methods only affects local storage.
        let adapters = pl_model::runtime::file_methods_from_route(&io.route)?;
        let chosen = negotiate(facts, &adapters, &[]).map_err(anyhow::Error::from_boxed)?;
        let (locations, snapshots): (Vec<_>, Vec<_>) = chosen
            .into_iter()
            .partition(|choice| adapters.ordered()[choice.method_index].is_location());
        BoundMethods::new(
            vec![
                Method::new(NativeRetention::new(false, snapshots)),
                Method::new(NativeRetention::new(true, locations)),
            ],
            vec![],
        )
        .map_err(anyhow::Error::from_boxed)
    }

    async fn commit(&self, io: &NativeIo, parts: Vec<NativePart>) -> Result<Self::Receipt> {
        let studio = self.studio.clone();
        let fence = io.fence.clone();
        self.studio
            .composer_staging
            .spawn_publication(async move { studio.publish_native_composer(fence, parts).await })?
            .await
            .context("Native Composer publication worker failed")?
    }
}

struct NativeRetention {
    location: bool,
    slots: Vec<usize>,
}

impl NativeRetention {
    fn new(location: bool, choices: Vec<pl_model::attachment_delivery::Chosen>) -> Self {
        Self {
            location,
            slots: choices.into_iter().map(|choice| choice.slot).collect(),
        }
    }
}

impl FileMethod<NativeIo, NativePart> for NativeRetention {
    fn id(&self) -> &'static str {
        if self.location {
            "native-location"
        } else {
            "native-snapshot"
        }
    }
    fn cost_keys(&self) -> &[&'static str] {
        &[]
    }
    fn is_location(&self) -> bool {
        self.location
    }
    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        Ok(self.slots.contains(&file.slot).then_some(Quote {
            preference: 0,
            costs: vec![],
            compatible: vec![],
        }))
    }
    async fn prepare(&self, io: &NativeIo, file: &FileFacts) -> Result<NativePart, MethodFailure> {
        if io.fence.operation_cancel.is_cancelled() {
            return Err(MethodFailure::Cancelled);
        }
        prepare_native_part(io, file, self.location)
            .await
            .map_err(|error| MethodFailure::Failed(error.into_boxed_dyn_error()))
    }
}

async fn prepare_native_part(
    io: &NativeIo,
    file: &FileFacts,
    location: bool,
) -> Result<NativePart> {
    let source = &io.sources[file.slot];
    let destination = io
        .destination
        .as_ref()
        .context("attachment destination was not prepared")?;
    let media_type = if location {
        source.original_media_type
    } else {
        file.media_type
            .as_deref()
            .context("attachment MIME missing")?
    };
    let thread_id = &io.fence.thread_id;
    let cancel = &io.fence.operation_cancel;
    let store = destination.resource_store.clone();
    let (storage, content, authorities, temporary) = if location {
        let prepared = source.location(destination, thread_id, cancel).await?;
        prepared.note(destination.remote)?;
        let storage = source.position_storage(&prepared, &store).await?;
        let content = pl_model::runtime::location_attachment_content(
            source.id.clone(),
            media_type.into(),
            file.modality,
        )?;
        (
            storage,
            content,
            vec![prepared.authorization],
            prepared.temporary,
        )
    } else {
        let reference = source.retain(&store, cancel.clone()).await?;
        let storage = AttachmentStorage::Snapshot {
            resource_id: reference.id().into(),
            byte_size: reference.byte_len(),
        };
        let mut authorities: Vec<_> = source
            .host_authorization(&destination.session_id, thread_id)?
            .into_iter()
            .collect();
        if destination.remote {
            // A later model can use the exact retained bytes even if the user's
            // original Host file has moved. This authority names the archive only.
            let path = tokio::fs::canonicalize(destination.resources.join(
                pl_studio_storage::resource_store::resource_key(reference.id())?,
            ))
            .await?;
            let version = FileVersion::read(&tokio::fs::File::open(&path).await?).await?;
            authorities.push(HostAttachmentAuthorization::new(
                &destination.session_id,
                thread_id,
                &source.id,
                path,
                source.filename.clone(),
                &version,
            )?);
        }
        let content = pl_model::runtime::attachment_content(reference, file.modality)?;
        (storage, content, authorities, None)
    };
    Ok(NativePart {
        record: source.record(thread_id, storage)?,
        content,
        authorities,
        temporary,
    })
}

fn submission_step_limit(
    requested: Option<std::num::NonZeroU32>,
    is_root: bool,
) -> any_agent::thread::ModelStepLimit {
    use any_agent::thread::ModelStepLimit;
    let policy = if is_root {
        ModelStepLimit::Unlimited
    } else {
        crate::studio::thread_factory::StudioThreadFactory::CHILD_MODEL_STEP_LIMIT
    };
    match (policy, requested) {
        (policy, None) => policy,
        (ModelStepLimit::Unlimited, Some(limit)) => ModelStepLimit::Limited(limit),
        (ModelStepLimit::Limited(policy), Some(limit)) => {
            ModelStepLimit::Limited(policy.min(limit))
        }
    }
}

pub(in crate::studio::runtime) fn validate_prompt_content(
    input: &crate::StudioPromptInput,
) -> Result<()> {
    super::super::composer::staging::validate_operation_id(&input.input_id)?;
    if input.text.trim().is_empty() && input.attachments.is_empty() {
        bail!("prompt is empty");
    }
    Ok(())
}

#[cfg(test)]
mod budget_tests {
    use super::submission_step_limit;
    use any_agent::thread::ModelStepLimit;
    use std::num::NonZeroU32;

    #[test]
    fn explicit_submission_budget_tightens_without_loosening_child_policy() {
        let short = NonZeroU32::new(3).unwrap();
        let large = NonZeroU32::new(1000).unwrap();
        let child_policy =
            crate::studio::thread_factory::StudioThreadFactory::CHILD_MODEL_STEP_LIMIT;
        assert_eq!(submission_step_limit(None, true), ModelStepLimit::Unlimited);
        assert_eq!(submission_step_limit(None, false), child_policy);
        assert_eq!(
            submission_step_limit(Some(short), true),
            ModelStepLimit::Limited(short)
        );
        assert_eq!(
            submission_step_limit(Some(short), false),
            ModelStepLimit::Limited(short)
        );
        assert_eq!(submission_step_limit(Some(large), false), child_policy);
    }
}
