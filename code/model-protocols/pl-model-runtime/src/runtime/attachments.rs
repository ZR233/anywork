//! Builds pure occurrence facts and opens only the streams chosen by the protocol.
use base64::{Engine, engine::general_purpose::STANDARD};
use futures::{StreamExt, future::BoxFuture};
use pl_model_types::context::ResourceReference;
use pl_model_wire::files::{
    CancellationToken, LocationResolver, NativeFileIo, NativeFileSources, VerifiedSource, WirePart,
    attachment_delivery::{
        BoundMethods, Cause, Chosen, FileFacts, MethodFailure, Phase, negotiate, prepare_batch,
    },
};
use pl_protocol::{PureError, Result};
use std::{collections::HashMap, sync::Arc};
use tokio::io::AsyncReadExt;

use super::{
    ModelInvocationContext, ModelRuntime,
    provider_error::{reqwest_body_error_to_pure, reqwest_error_to_pure},
    transport,
};
use crate::completion::{
    AttachmentInput, AttachmentModality, AttachmentSource, CompletionRequest, ContentPart,
    MessageRole, ModelContextItem,
};
use crate::model::{ModelDefinition, ModelModality};

#[derive(Debug)]
pub(super) struct AttachmentPreparationError {
    pub source: PureError,
    pub replay_safe: bool,
    pub cancelled: bool,
}

impl AttachmentPreparationError {
    pub(super) fn before_upload(source: PureError) -> Self {
        Self {
            source,
            replay_safe: true,
            cancelled: false,
        }
    }

    fn from_method(error: MethodFailure) -> Self {
        let (cause, replay_safe) = match error {
            MethodFailure::UnavailableBeforeSend(error) | MethodFailure::Failed(error) => {
                (error, true)
            }
            MethodFailure::UnknownEffect(error) => (error, false),
            MethodFailure::Cancelled => {
                return Self {
                    source: PureError::LlmError("attachment preparation cancelled".into()),
                    replay_safe: false,
                    cancelled: true,
                };
            }
        };
        let mut source = match cause.downcast::<PureError>() {
            Ok(error) => *error,
            Err(error) => PureError::Io(std::io::Error::other(error)),
        };
        if let PureError::Provider(failure) = &mut source {
            failure.context.stage = pl_protocol::ProviderFailureStage::Attachment;
            failure.context.recovery = pl_protocol::ProviderRecovery::None;
        }
        Self {
            source,
            replay_safe,
            cancelled: false,
        }
    }
}

pub(super) fn cause_to_pure(cause: Cause) -> PureError {
    match cause.downcast::<PureError>() {
        Ok(error) => *error,
        Err(error) => PureError::ConfigError(error.to_string()),
    }
}

#[derive(Clone, Copy)]
struct SourceSlot {
    input: usize,
    tool_output: bool,
}

struct Occurrences {
    facts: Vec<FileFacts>,
    locations: Vec<(usize, usize)>,
    sources: Vec<SourceSlot>,
}

impl Occurrences {
    fn collect(
        request: &CompletionRequest,
        resolver: Option<&dyn LocationResolver>,
    ) -> Result<Self> {
        let mut by_id = HashMap::new();
        let mut metadata = Vec::with_capacity(request.attachments.len());
        for (index, input) in request.attachments.iter().enumerate() {
            if by_id.insert(input.attachment_id.as_str(), index).is_some() {
                return Err(config("duplicate attachment identity"));
            }
            metadata.push(source_facts(input, resolver)?);
        }
        let last_user = request.input.iter().rposition(|item| {
            item.as_message()
                .is_some_and(|message| message.role == MessageRole::User)
        });
        let current: std::collections::HashSet<_> = request
            .attachment_first_send_items
            .as_deref()
            .unwrap_or(last_user.as_slice())
            .iter()
            .copied()
            .collect();
        let mut used = vec![false; metadata.len()];
        let mut result = Self {
            facts: Vec::new(),
            locations: Vec::new(),
            sources: Vec::new(),
        };
        for (position, item) in request.input.iter().enumerate() {
            let phase = if current.contains(&position) {
                Phase::FirstSend
            } else {
                Phase::Replay
            };
            let mut add =
                |part, id: &str, modality, mime: &str, tool_output, dimensions| -> Result<()> {
                    let Some(&index) = by_id.get(id) else {
                        return Err(config("attachment occurrence has no source"));
                    };
                    let mut fact = metadata[index].clone();
                    if fact.modality != modality || fact.media_type.as_deref() != Some(mime) {
                        return Err(config(
                            "attachment occurrence conflicts with source metadata",
                        ));
                    }
                    used[index] = true;
                    fact.slot = result.facts.len();
                    fact.phase = phase;
                    fact.dimensions = dimensions;
                    result.facts.push(fact);
                    result.locations.push((position, part));
                    result.sources.push(SourceSlot {
                        input: index,
                        tool_output,
                    });
                    Ok(())
                };
            if let ModelContextItem::ToolMedia { items } = item {
                for (index, item) in items.iter().enumerate() {
                    let media = &item.attachment;
                    add(
                        index * 2 + 1,
                        &media.id,
                        media.modality,
                        &media.media_type,
                        false,
                        media.width.zip(media.height),
                    )?;
                }
            } else if let Some(message) = item.as_message() {
                for (index, part) in message.content.parts.iter().enumerate() {
                    if let ContentPart::Attachment {
                        attachment_id,
                        modality,
                        media_type,
                        ..
                    } = part
                    {
                        add(
                            index,
                            attachment_id,
                            *modality,
                            media_type,
                            message.role == MessageRole::Tool,
                            None,
                        )?;
                    }
                }
            }
        }
        if used.contains(&false) {
            return Err(config("unreferenced attachment input"));
        }
        Ok(result)
    }
}

fn config(message: &str) -> PureError {
    PureError::ConfigError(message.into())
}

fn source_facts(
    input: &AttachmentInput,
    resolver: Option<&dyn LocationResolver>,
) -> Result<FileFacts> {
    if input.attachment_id.is_empty()
        || input.media_type.is_empty()
        || input.media_type.len() > 256
        || input.filename.as_ref().is_some_and(|name| name.len() > 512)
    {
        return Err(config("invalid attachment identity or metadata length"));
    }
    let (bytes, has_safe_url) = match &input.source {
        AttachmentSource::Bytes { bytes } => (Some(bytes.len() as u64), false),
        AttachmentSource::Base64 { base64 } => {
            if !base64.len().is_multiple_of(4) {
                return Err(config("invalid attachment Base64 length"));
            }
            let padding = if base64.ends_with("==") {
                2
            } else if base64.ends_with('=') {
                1
            } else {
                0
            };
            (Some((base64.len() as u64 / 4) * 3 - padding), false)
        }
        AttachmentSource::Resource { reference, .. } => {
            reference
                .validate()
                .map_err(|error| config(&error.to_string()))?;
            if reference.media_type() != input.media_type {
                return Err(config("resource media type differs from attachment"));
            }
            (Some(reference.byte_len()), false)
        }
        AttachmentSource::Url { url } => {
            let parsed = reqwest::Url::parse(url).map_err(|_| config("invalid attachment URL"))?;
            if url.len() > 2048
                || !matches!(parsed.scheme(), "http" | "https")
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                return Err(config(
                    "attachment URL must be bounded HTTP(S) without credentials",
                ));
            }
            (None, true)
        }
        AttachmentSource::Location => (None, false),
    };
    let location = resolver
        .map(|resolver| resolver.availability(&input.attachment_id))
        .unwrap_or_default();
    Ok(FileFacts {
        slot: 0,
        phase: Phase::Replay,
        source_id: input.attachment_id.as_str().into(),
        modality: input.modality,
        media_type: Some(input.media_type.as_str().into()),
        bytes,
        dimensions: None,
        has_safe_url,
        may_disclose_location: location.may_disclose,
        has_readable_location: location.readable,
    })
}

struct FileSources {
    client: reqwest::Client,
    model: ModelDefinition,
    inputs: Vec<AttachmentInput>,
    slots: Vec<SourceSlot>,
}

impl NativeFileSources for FileSources {
    fn input(&self, slot: usize) -> &AttachmentInput {
        &self.inputs[self.slots[slot].input]
    }
    fn is_tool_output(&self, slot: usize) -> bool {
        self.slots[slot].tool_output
    }
    fn open(
        &self,
        slot: usize,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, std::result::Result<VerifiedSource, MethodFailure>> {
        Box::pin(async move {
            let input = self.input(slot);
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => Err(MethodFailure::Cancelled),
                result = self.open_source(input, cancellation.clone()) => result.map_err(|error| MethodFailure::Failed(Box::new(error))),
            }
        })
    }
}

impl FileSources {
    async fn open_source(
        &self,
        input: &AttachmentInput,
        cancellation: CancellationToken,
    ) -> Result<VerifiedSource> {
        let limits = self
            .model
            .extra
            .capabilities
            .input_capability(match input.modality {
                AttachmentModality::Image => ModelModality::Image,
                AttachmentModality::Video => ModelModality::Video,
                AttachmentModality::File => ModelModality::File,
            })
            .map(|cap| &cap.limits);
        let maximum = limits
            .and_then(|limits| limits.max_bytes)
            .unwrap_or(32 * 1024 * 1024)
            .min(128 * 1024 * 1024);
        let source = match &input.source {
            AttachmentSource::Bytes { bytes } => buffer_source(input, bytes.clone())?,
            AttachmentSource::Base64 { base64 } => {
                if (base64.len() as u64 / 4) * 3 > maximum + 2 {
                    return Err(config("encoded attachment exceeds size limits"));
                }
                let bytes = STANDARD
                    .decode(base64)
                    .map_err(|_| config("invalid attachment Base64"))?;
                buffer_source(input, bytes.into())?
            }
            AttachmentSource::Url { url } => {
                buffer_source(input, self.download(url, maximum).await?)?
            }
            AttachmentSource::Resource { reference, access } => access
                .open_stream(reference, cancellation)
                .await
                .map_err(|error| PureError::Io(std::io::Error::other(error)))?,
            AttachmentSource::Location => {
                return Err(config("location attachments do not grant access to bytes"));
            }
        };
        if source.byte_len() > maximum {
            return Err(config("attachment exceeds size limits"));
        }
        if input.modality != AttachmentModality::Image {
            return Ok(source);
        }

        // Probe only a bounded header and prepend it to the same lease used for delivery.
        let reference = ResourceReference::new(
            input.attachment_id.clone(),
            source.digest().into(),
            source.byte_len(),
            input.media_type.clone(),
        )
        .map_err(|error| config(&error.to_string()))?;
        let mut reader = source.into_reader();
        let mut prefix = Vec::new();
        (&mut reader)
            .take(256 * 1024)
            .read_to_end(&mut prefix)
            .await?;
        let image = image::ImageReader::new(std::io::Cursor::new(&prefix)).with_guessed_format()?;
        if image
            .format()
            .is_none_or(|format| format.to_mime_type() != input.media_type)
        {
            return Err(config("attachment MIME does not match image bytes"));
        }
        let (width, height) = image
            .into_dimensions()
            .map_err(|error| config(&error.to_string()))?;
        if limits.is_some_and(|limits| {
            limits.max_width.is_some_and(|max| width > max)
                || limits.max_height.is_some_and(|max| height > max)
        }) {
            return Err(config("attachment image dimensions exceed model limits"));
        }
        Ok(VerifiedSource::from_verified_reader(
            reference,
            std::io::Cursor::new(prefix).chain(reader),
        ))
    }

    async fn download(&self, url: &str, maximum: u64) -> Result<Arc<[u8]>> {
        let response = transport::checked(
            self.client
                .get(url)
                .timeout(super::transport_policy::FINITE_REQUEST_TIMEOUT)
                .send()
                .await
                .map_err(reqwest_error_to_pure)?,
        )
        .await?;
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(reqwest_body_error_to_pure)?;
            if (bytes.len() as u64)
                .checked_add(chunk.len() as u64)
                .is_none_or(|len| len > maximum)
            {
                return Err(config("downloaded attachment exceeds model limits"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes.into())
    }
}

fn buffer_source(input: &AttachmentInput, bytes: Arc<[u8]>) -> Result<VerifiedSource> {
    VerifiedSource::from_bytes(input.attachment_id.clone(), input.media_type.clone(), bytes)
        .map_err(|error| config(&error.to_string()))
}

impl ModelRuntime {
    /// Quotes explicit occurrence facts against the policy frozen for this model binding.
    pub fn negotiate_files(&self, files: &[FileFacts]) -> Result<Vec<Chosen>> {
        negotiate(files, &self.files, &[]).map_err(cause_to_pure)
    }

    /// The same ordered file method table used to prepare actual inference requests.
    pub fn file_methods(&self) -> &BoundMethods<NativeFileIo, WirePart> {
        &self.files
    }

    pub(super) fn validate_file_plan(&self, request: &CompletionRequest) -> Result<()> {
        if !request.attachments.is_empty() {
            let occurrences = Occurrences::collect(request, self.location_resolver.as_deref())?;
            self.negotiate_files(&occurrences.facts)?;
        }
        Ok(())
    }

    pub(super) async fn prepare_file_parts(
        &self,
        request: &mut CompletionRequest,
        context: &ModelInvocationContext,
    ) -> std::result::Result<(), AttachmentPreparationError> {
        let resolver = context
            .location_resolver
            .clone()
            .or_else(|| self.location_resolver.clone());
        let occurrences = Occurrences::collect(request, resolver.as_deref())
            .map_err(AttachmentPreparationError::before_upload)?;
        let io = NativeFileIo {
            endpoint: self.endpoint.clone(),
            model: self.model.clone(),
            client: self.http_client.clone(),
            sources: Arc::new(FileSources {
                client: self.http_client.clone(),
                model: self.model.clone(),
                inputs: request.attachments.clone(),
                slots: occurrences.sources,
            }),
            uploads: context.session.uploaded_files.clone(),
            fingerprint: self.attachment_fingerprint(),
            now: self
                .clock
                .unix_seconds()
                .map_err(AttachmentPreparationError::before_upload)?,
            cancellation: context.cancellation.clone().unwrap_or_default(),
            location_resolver: resolver,
        };
        let parts = prepare_batch(&io, &occurrences.facts, &self.files)
            .await
            .map_err(AttachmentPreparationError::from_method)?;
        let mut prepared = std::collections::BTreeMap::new();
        for (expected, part) in parts.into_iter().enumerate() {
            if part.slot() != expected {
                return Err(AttachmentPreparationError::before_upload(config(
                    "protocol returned mismatched attachment slot",
                )));
            }
            prepared.insert(occurrences.locations[expected], part);
        }
        request.wire_parts = prepared;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::completion::AttachmentModality;
    use crate::model::ModelTransportProfile;
    use crate::runtime::ModelSession;
    use pl_model_wire::files::{FileUploadFailure, FileUploadService, UploadFailureOutcome};
    use pl_protocol::{ProviderFailure, ProviderFailureKind, RetryDisposition};
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
    use serde_json::json;
    use sha2::{Digest, Sha256};

    const FILE: &[u8] = b"fixture attachment";
    static LOOPBACK_UPLOAD: FileUploadService = FileUploadService {
        id: pl_model_wire::protocol::FileUploadCapability::from_static("loopback-upload"),
        cache_revision: "loopback",
        upload: |request| {
            Box::pin(async move {
                // The fixture owns submission outcome. The Runtime only consumes the typed result.
                let mut body = b"--fixture\r\nContent-Disposition: form-data; name=\"purpose\"\r\n\r\nuser_data\r\n--fixture\r\nContent-Disposition: form-data; name=\"file\"; filename=\"fixture.txt\"\r\nContent-Type: text/plain\r\n\r\n".to_vec();
                request
                    .source
                    .into_reader()
                    .read_to_end(&mut body)
                    .await
                    .unwrap();
                body.extend_from_slice(b"\r\n--fixture--\r\n");
                let response = request
                    .client
                    .post(format!("{}/files", request.endpoint.base_url))
                    .header("content-type", "multipart/form-data; boundary=fixture")
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                let status = response.status().as_u16();
                if status == 200 {
                    let record: serde_json::Value = response.json().await.unwrap();
                    return Ok(Some(pl_model_wire::files::UploadedFile {
                        id: record["id"].as_str().unwrap().into(),
                        expires_at: request.now + 3600,
                    }));
                }
                let (kind, outcome) = match status {
                    429 => (
                        ProviderFailureKind::RateLimit,
                        UploadFailureOutcome::Rejected,
                    ),
                    503 => (
                        ProviderFailureKind::ServiceBusy,
                        UploadFailureOutcome::Unknown,
                    ),
                    _ => panic!("unexpected fixture response {status}"),
                };
                let mut failure = ProviderFailure::new(
                    kind,
                    "upload refused by fixture",
                    RetryDisposition::Retryable {
                        retry_after_ms: Some(0),
                    },
                )
                .with_retry_deadline(std::time::Instant::now());
                failure.http_status = Some(status);
                Err(FileUploadFailure {
                    source: failure.into(),
                    outcome,
                })
            })
        },
    };

    fn file_response(reply: Reply) -> Step {
        Step::exact(
            Protocol::Files,
            json!({"purpose":"user_data", "file":{
                "filename":"fixture.txt", "mime_type":"text/plain", "sha256":hex::encode(Sha256::digest(FILE)), "purpose_precedes_file":true,
            }}),
            reply,
        )
    }

    fn attachment_runtime(
        base_url: String,
        slug: &str,
        transport: ModelTransportProfile,
    ) -> crate::runtime::ModelRuntime {
        use crate::model::{
            MediaRepresentation, MediaWireFormat, ModelInputCapability, ModelInputSource,
            ModelMediaInputProfile,
        };
        let mut endpoint = pl_model_openai::endpoint::endpoint(Some(base_url));
        endpoint.service_capabilities.files = LOOPBACK_UPLOAD.id.clone();
        let mut model = ModelDefinition::compatible(slug);
        model
            .extra
            .capabilities
            .input
            .push(ModelInputCapability::media(
                ModelModality::File,
                vec![ModelInputSource::Local],
            ));
        model.extra.binding.set_transport(transport);
        model.extra.binding.request.media = vec![ModelMediaInputProfile {
            modality: ModelModality::File,
            wire: MediaWireFormat::ResponsesInputFile,
            first_send: vec![MediaRepresentation::ProviderFile],
            replay: vec![MediaRepresentation::ProviderFile],
        }];
        crate::runtime::ModelRuntime::bind_with_files(
            "fixture",
            endpoint,
            model,
            &pl_model_openai_wire::OPENAI_WIRE_CODEC,
            pl_model_openai::adapter::ADAPTER.error_policy,
            &pl_model_openai_wire::files::OpenAiFiles::with_upload(
                &LOOPBACK_UPLOAD,
                |_| "user_data",
            ),
        )
        .unwrap()
    }

    #[test]
    fn upload_scope_tracks_the_file_endpoint_and_headers() {
        let runtime = attachment_runtime(
            "https://files.example/v1".into(),
            "model",
            ModelTransportProfile::responses_http(),
        );
        let original = runtime.attachment_fingerprint();
        let mut target = runtime.clone();
        target
            .model
            .extra
            .binding
            .set_transport(ModelTransportProfile::chat_completions_http());
        assert_eq!(target.attachment_fingerprint(), original);

        let mut target = runtime.clone();
        target.account_id = "different-account".into();
        assert_ne!(target.attachment_fingerprint(), original);

        let mut target = runtime.clone();
        target.endpoint.base_url = "https://other.example/v1".into();
        assert_ne!(target.attachment_fingerprint(), original);

        let mut target = runtime.clone();
        target.endpoint.bearer_token = Some("different-credential".into());
        assert_ne!(target.attachment_fingerprint(), original);

        let mut target = runtime;
        target
            .model
            .extra
            .binding
            .request
            .headers
            .insert("x-tenant".into(), "different-tenant".into());
        assert_ne!(target.attachment_fingerprint(), original);
    }

    fn attachment_request(prompt: &str) -> CompletionRequest {
        use crate::completion::{ContentPart, Message, MessageContent, MessageRole};
        CompletionRequest::builder()
            .messages(vec![Message {
                role: MessageRole::User,
                content: MessageContent::new(vec![
                    ContentPart::Text {
                        text: prompt.into(),
                    },
                    ContentPart::Attachment {
                        attachment_id: "file".into(),
                        modality: AttachmentModality::File,
                        media_type: "text/plain".into(),
                        filename: Some("fixture.txt".into()),
                    },
                ]),
                presentation: Default::default(),
                reasoning_content: None,
                tool_calls: None,
                tool_result: None,
                metadata: Default::default(),
            }])
            .attachments(vec![AttachmentInput {
                attachment_id: "file".into(),
                modality: AttachmentModality::File,
                media_type: "text/plain".into(),
                filename: Some("fixture.txt".into()),
                source: AttachmentSource::Bytes {
                    bytes: Arc::from(FILE),
                },
            }])
            .build()
    }

    #[tokio::test]
    async fn unknown_upload_refuses_another_post_after_model_or_connection_switch() {
        use crate::runtime::{
            ModelInvocationContext, ModelRecoveryStopReason, invocation::InvocationReport,
        };
        let rejection = || {
            file_response(Reply::HttpError {
                status: 503,
                code: "server_error".into(),
                message: "unknown upload outcome".into(),
            })
        };
        let fixture = FixtureServer::start(vec![rejection(), rejection().optional()])
            .await
            .unwrap();
        let runtime = attachment_runtime(
            fixture.base_url(),
            "model",
            ModelTransportProfile::responses_http(),
        );
        let session = ModelSession::default();
        let mut report = InvocationReport::default();
        let error = runtime
            .complete_with_report(
                attachment_request("inspect"),
                ModelInvocationContext::new(session.clone()),
                &mut report,
            )
            .await
            .unwrap_err();
        let upstream = error.source.provider_failure_ref().unwrap();
        assert_eq!(upstream.kind, ProviderFailureKind::ServiceBusy);
        assert!(upstream.retry.is_retryable());
        assert_eq!(report.stop, Some(ModelRecoveryStopReason::SideEffects));
        for (slug, transport) in [
            ("model", ModelTransportProfile::responses_http()),
            ("other-model", ModelTransportProfile::responses_http()),
            ("model", ModelTransportProfile::responses_websocket()),
        ] {
            let target = attachment_runtime(fixture.base_url(), slug, transport);
            let mut report = InvocationReport::default();
            let error = target
                .complete_with_report(
                    attachment_request("inspect"),
                    ModelInvocationContext::new(session.clone()),
                    &mut report,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(error.source.as_ref(), PureError::HttpError(message) if message.contains("previous attachment upload outcome is unknown")),
                "{slug}: {error:?}",
            );
            assert_eq!(report.stop, Some(ModelRecoveryStopReason::SideEffects));
        }
        session.close().await.unwrap();
        assert_eq!(fixture.finish().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn ready_upload_is_reused_after_model_and_connection_switches() {
        let fixture = FixtureServer::start(vec![
            file_response(Reply::Json(json!({"id":"file-shared"}))),
            Step::prompt(
                Protocol::ResponsesHttp,
                "first",
                1,
                Reply::Sse(responses_text("first answer", "a", "model")),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                "new model",
                2,
                Reply::Sse(responses_text("second answer", "b", "other-model")),
            ),
            Step::prompt(
                Protocol::ResponsesWebSocket,
                "new connection",
                3,
                Reply::WebSocket(responses_text("third answer", "c", "other-model")),
            ),
        ])
        .await
        .unwrap();
        let session = ModelSession::default();
        for (slug, transport, prompt, answer) in [
            (
                "model",
                ModelTransportProfile::responses_http(),
                "first",
                "first answer",
            ),
            (
                "other-model",
                ModelTransportProfile::responses_http(),
                "new model",
                "second answer",
            ),
            (
                "other-model",
                ModelTransportProfile::responses_websocket(),
                "new connection",
                "third answer",
            ),
        ] {
            let response = attachment_runtime(fixture.base_url(), slug, transport)
                .complete(
                    attachment_request(prompt),
                    ModelInvocationContext::new(session.clone()),
                )
                .await
                .unwrap();
            assert_eq!(response.content.as_deref(), Some(answer));
        }
        session.close().await.unwrap();
        let seen = fixture.finish().await.unwrap();
        assert_eq!(seen.len(), 4);
        assert!(seen[0].path.ends_with("/files"));
        for request in &seen[1..] {
            assert_eq!(
                request.body["input"][0]["content"][1]["file_id"],
                "file-shared"
            );
        }
    }

    #[tokio::test]
    async fn rejected_upload_shares_the_inference_retry_budget_and_keeps_the_ready_file() {
        use crate::runtime::{
            ModelInvocationContext, ModelRecoveryStopReason, invocation::InvocationReport,
        };
        let mut steps = (0..4)
            .map(|_| {
                file_response(Reply::HttpError {
                    status: 429,
                    code: "rate_limit_exceeded".into(),
                    message: "confirmed rejection".into(),
                })
            })
            .collect::<Vec<_>>();
        steps.push(file_response(Reply::Json(json!({"id":"file-once"}))));
        for index in 5..7 {
            steps.push(Step::prompt(Protocol::ResponsesHttp, "inspect", index, Reply::Sse(vec![json!({
                "type":"error", "error":{"code":"upstream_error", "message":"retryable", "retry_after_ms":0},
            })])));
        }
        steps.push(Step::prompt(
            Protocol::ResponsesHttp,
            "next",
            7,
            Reply::Sse(responses_text("complete", "success", "model")),
        ));
        let fixture = FixtureServer::start(steps).await.unwrap();
        let runtime = attachment_runtime(
            fixture.base_url(),
            "model",
            ModelTransportProfile::responses_http(),
        );
        let session = ModelSession::default();
        let mut report = InvocationReport::default();
        let error = runtime
            .complete_with_report(
                attachment_request("inspect"),
                ModelInvocationContext::new(session.clone()),
                &mut report,
            )
            .await
            .unwrap_err();
        assert!(
            error
                .source
                .provider_failure_ref()
                .unwrap()
                .retry
                .is_retryable()
        );
        assert_eq!(report.stop, Some(ModelRecoveryStopReason::BudgetExhausted));
        assert_eq!(report.retry, Some(5));
        let response = runtime
            .complete(
                attachment_request("next"),
                ModelInvocationContext::new(session.clone()),
            )
            .await
            .unwrap();
        assert_eq!(response.content.as_deref(), Some("complete"));
        assert_eq!(response.orchestration.transport_attempts, 1);
        session.close().await.unwrap();
        let seen = fixture.finish().await.unwrap();
        assert_eq!(seen.len(), 8);
        assert_eq!(
            seen.iter()
                .filter(|request| request.path.ends_with("/files"))
                .count(),
            5
        );
        for request in &seen[5..] {
            assert_eq!(
                request.body["input"][0]["content"][1]["file_id"],
                "file-once"
            );
        }
    }

    static INCOMPLETE_UPLOAD: FileUploadService = FileUploadService {
        id: pl_model_wire::protocol::FileUploadCapability::from_static("incomplete-upload"),
        cache_revision: "fixture",
        upload: |_| {
            Box::pin(async {
                let mut failure = ProviderFailure::new(
                    ProviderFailureKind::Transport,
                    "response body closed",
                    RetryDisposition::Retryable {
                        retry_after_ms: None,
                    },
                );
                failure.http_status = Some(200);
                Err(FileUploadFailure {
                    source: failure.into(),
                    outcome: UploadFailureOutcome::Unknown,
                })
            })
        },
    };

    #[tokio::test]
    async fn successful_upload_status_with_incomplete_body_keeps_the_pending_identity() {
        let bytes: Arc<[u8]> = Arc::from(b"file contents".as_slice());
        let model = ModelDefinition::compatible("fixture");
        let endpoint =
            pl_model_openai::endpoint::compatible_endpoint("fixture", "http://127.0.0.1");
        let client = reqwest::Client::new();
        let session = ModelSession::default();
        let input = AttachmentInput {
            attachment_id: "file-1".into(),
            modality: AttachmentModality::File,
            media_type: "text/plain".into(),
            filename: None,
            source: AttachmentSource::Bytes {
                bytes: bytes.clone(),
            },
        };
        let request = CompletionRequest::builder()
            .attachments(vec![input])
            .build();
        let sources = FileSources {
            client: client.clone(),
            model: model.clone(),
            inputs: request.attachments,
            slots: vec![SourceSlot {
                input: 0,
                tool_output: false,
            }],
        };
        let io = NativeFileIo {
            endpoint,
            model,
            client,
            sources: Arc::new(sources),
            uploads: session.uploaded_files.clone(),
            fingerprint: 1,
            now: 0,
            cancellation: Default::default(),
            location_resolver: None,
        };
        let facts = FileFacts {
            slot: 0,
            source_id: "file-1".into(),
            modality: AttachmentModality::File,
            phase: Phase::FirstSend,
            media_type: Some("text/plain".into()),
            bytes: Some(bytes.len() as u64),
            dimensions: None,
            has_safe_url: false,
            may_disclose_location: false,
            has_readable_location: false,
        };
        let error = AttachmentPreparationError::from_method(
            io.upload(&facts, &INCOMPLETE_UPLOAD, "fixture")
                .await
                .unwrap_err(),
        );
        let failure = error.source.provider_failure_ref().unwrap();
        assert_eq!(failure.http_status, Some(200));
        assert_eq!(
            failure.retry,
            RetryDisposition::Retryable {
                retry_after_ms: None
            }
        );
        assert!(!error.replay_safe);
        let repeated = AttachmentPreparationError::from_method(
            io.upload(&facts, &INCOMPLETE_UPLOAD, "fixture")
                .await
                .unwrap_err(),
        );
        assert!(
            matches!(repeated.source, PureError::HttpError(message) if message.contains("outcome is unknown"))
        );
    }
}
