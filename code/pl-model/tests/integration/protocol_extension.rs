use pl_model::{
    completion::{CompletionRequest, Message, MessageContent, MessageRole, SystemPrompt},
    config::{AccountConfig, ModelCatalogId},
    model::{CatalogModel, ModelRequestProfile, ModelTransportProfile},
    protocol::{
        ApiKeyHeaderScheme, InstructionWireRole, ProtocolEndpoint, ProtocolId, ProtocolRegistry,
        discovery::{ModelCatalogQuery, ModelCatalogQueryResult},
    },
    runtime::{ModelInvocationContext, new_with_registry},
};
use pl_model_wire::{
    adapter::Adapter,
    discovery::{DiscoveryPolicy, ModelCatalogQueryError, ParsedCatalogPage, Record},
    provider_error::{
        ClassifiedProviderError, ErrorDecodeError, ProviderErrorInput, ProviderErrorPolicy,
        RetryHint,
    },
};
use pl_protocol::ProviderFailureKind;
use pl_provider_fixture::protocol::chat;
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static EXTENSION: Adapter = Adapter {
    id: ProtocolId::from_static("fixture_openai_derivative"),
    codec: &pl_model_openai_wire::OPENAI_WIRE_CODEC,
    error_policy: &FixtureErrorPolicy,
    api_key_header: ApiKeyHeaderScheme::AuthorizationBearer,
    responses_instruction_role: InstructionWireRole::System,
    discovery: DiscoveryPolicy::COMPATIBLE,
    discovery_query_params: &[],
    discovery_page_token_param: None,
    files: &pl_model_openai_wire::files::OPENAI_FILES,
    file_upload: None,
    hosted_search_label: None,
    on_base_url_override: None,
    prepare_request: Some(|_, profile: &mut ModelRequestProfile| {
        profile
            .body
            .insert("fixture_option".into(), json!("variant"));
    }),
    parse_catalog_page: |bytes| {
        let body: Value =
            serde_json::from_slice(bytes).map_err(|_| ModelCatalogQueryError::Protocol)?;
        let slug = body
            .get("fixtureSlug")
            .and_then(Value::as_str)
            .ok_or(ModelCatalogQueryError::Protocol)?;
        Ok(ParsedCatalogPage {
            records: vec![Record {
                id: slug.into(),
                ..Record::default()
            }],
            next_page_token: None,
        })
    },
};

#[derive(Debug)]
struct FixtureErrorPolicy;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureError {
    reason: FixtureReason,
    ticket: String,
    retry_after_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum FixtureReason {
    Busy,
    Quota,
}

impl From<FixtureError> for ClassifiedProviderError {
    fn from(error: FixtureError) -> Self {
        let (kind, retryable) = match error.reason {
            FixtureReason::Busy => (ProviderFailureKind::ServiceBusy, true),
            FixtureReason::Quota => (ProviderFailureKind::Quota, false),
        };
        let mut classified = Self::new(kind, retryable, "fixture provider rejected the request");
        classified.code = Some(error.ticket);
        classified.retry_hint = error.retry_after_ms.map_or(RetryHint::Absent, |millis| {
            RetryHint::Delay(std::time::Duration::from_millis(millis))
        });
        classified
    }
}

impl ProviderErrorPolicy for FixtureErrorPolicy {
    fn decode_error(
        &self,
        input: ProviderErrorInput<'_>,
    ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
        let Some(problem) = input.payload.and_then(|body| body.get("fixtureProblem")) else {
            return Ok(None);
        };
        serde_json::from_value::<FixtureError>(problem.clone())
            .map(|error| Some(error.into()))
            .map_err(ErrorDecodeError::from)
    }
}

#[tokio::test]
async fn registered_error_policy_controls_http_and_stream_failures_without_runtime_branches() {
    let ticket = json!("fixture-only-7001");
    let malformed_ticket = json!({"invalid": "type"});
    for (reason, ticket, stream, should_retry) in [
        ("busy", &ticket, false, true),
        ("quota", &ticket, false, false),
        ("busy", &ticket, true, true),
        ("quota", &ticket, true, false),
        // An undecodable extension error cannot override HTTP 429, even for quota.
        ("busy", &malformed_ticket, false, true),
        ("quota", &malformed_ticket, false, true),
    ] {
        let body = json!({"fixtureProblem": {
            "reason": reason,
            "ticket": ticket,
            "retryAfterMs": if should_retry { 0 } else { 45_000 }
        }});
        let reply = if stream {
            Reply::Sse(vec![body])
        } else {
            Reply::JsonStatus { status: 429, body }
        };
        let mut steps = vec![Step::prompt(
            Protocol::ResponsesHttp,
            "classify fixture",
            0,
            reply,
        )];
        if should_retry {
            steps.push(Step::prompt(
                Protocol::ResponsesHttp,
                "classify fixture",
                1,
                Reply::Sse(responses_text(
                    "recovered",
                    "fixture-final",
                    "fixture-model",
                )),
            ));
        }
        let fixture = FixtureServer::start(steps).await.unwrap();
        let adapters = [&EXTENSION];
        let registry = ProtocolRegistry::new(&adapters).unwrap();
        let endpoint = ProtocolEndpoint::new(EXTENSION.id.clone(), "Fixture", fixture.base_url());
        let mut model = CatalogModel::compatible("fixture-model");
        model
            .spec
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        let runtime = new_with_registry("fixture", endpoint, model, registry).unwrap();
        let request = CompletionRequest::builder()
            .messages(vec![Message {
                role: MessageRole::User,
                content: MessageContent::text("classify fixture"),
                presentation: Default::default(),
                reasoning_content: None,
                tool_calls: None,
                tool_result: None,
                metadata: Default::default(),
            }])
            .build();
        let result = runtime
            .complete(request, ModelInvocationContext::new(Default::default()))
            .await;
        if should_retry {
            assert_eq!(result.unwrap().content.as_deref(), Some("recovered"));
        } else {
            let failure = result.unwrap_err();
            let provider = failure.source.provider_failure_ref().unwrap();
            assert_eq!(provider.kind, ProviderFailureKind::Quota);
            assert_eq!(provider.code.as_deref(), Some("fixture-only-7001"));
            assert!(!provider.retry.is_retryable());
            assert_eq!(provider.reported_wait_ms, Some(45_000));
        }
        assert_eq!(
            fixture.finish().await.unwrap().len(),
            if should_retry { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn extension_policy_keeps_unknown_and_malformed_failures_distinct() {
    for (reply, expected) in [
        (
            Reply::JsonStatus {
                status: 400,
                body: json!({"unrecognized": "failure"}),
            },
            ProviderFailureKind::InvalidRequest,
        ),
        (
            Reply::Sse(vec![json!({"type": "response.failed", "response": {
                "error": {"code": 1000, "message": "unrecognized business code"}
            }})]),
            ProviderFailureKind::Unknown,
        ),
        (
            Reply::JsonStatus {
                status: 400,
                body: json!({"fixtureProblem": {
                    "reason": "busy", "ticket": {"invalid": "type"}
                }}),
            },
            ProviderFailureKind::InvalidRequest,
        ),
        (
            Reply::Sse(vec![json!({"fixtureProblem": {
                "reason": "busy", "ticket": {"invalid": "type"}
            }})]),
            ProviderFailureKind::Protocol,
        ),
    ] {
        let fixture = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            "unknown fixture",
            0,
            reply,
        )])
        .await
        .unwrap();
        let adapters = [&EXTENSION];
        let registry = ProtocolRegistry::new(&adapters).unwrap();
        let endpoint = ProtocolEndpoint::new(EXTENSION.id.clone(), "Fixture", fixture.base_url());
        let mut model = CatalogModel::compatible("fixture-model");
        model
            .spec
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        let runtime = new_with_registry("fixture", endpoint, model, registry).unwrap();
        let request = CompletionRequest::builder()
            .messages(vec![Message {
                role: MessageRole::User,
                content: MessageContent::text("unknown fixture"),
                presentation: Default::default(),
                reasoning_content: None,
                tool_calls: None,
                tool_result: None,
                metadata: Default::default(),
            }])
            .build();
        let failure = runtime
            .complete(request, ModelInvocationContext::new(Default::default()))
            .await
            .unwrap_err();
        let provider = failure.source.provider_failure_ref().unwrap();
        assert_eq!(provider.kind, expected);
        assert!(!provider.retry.is_retryable());
        assert_eq!(fixture.finish().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn a_registered_derivative_owns_its_catalog_and_request_policy() {
    let adapters = [&EXTENSION];
    let registry = ProtocolRegistry::new(&adapters).unwrap();
    let catalog = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", catalog.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = catalog.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(socket.read_u8().await.unwrap());
            assert!(request.len() < 4096);
        }
        assert!(request.starts_with(b"GET /v1/models HTTP/1.1\r\n"));
        let body = r#"{"fixtureSlug":"fixture-model"}"#;
        socket.write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
        ).as_bytes()).await.unwrap();
    });

    let endpoint = ProtocolEndpoint::new(EXTENSION.id.clone(), "Derived", base);
    let mut account =
        AccountConfig::from_bundled_catalog(endpoint, ModelCatalogId::new("xai").unwrap(), vec![]);
    let query = ModelCatalogQuery::for_account_with_registry(&account, registry).unwrap();
    let ModelCatalogQueryResult::Updated { models, .. } = query.execute(None).await.unwrap() else {
        panic!("expected a fresh catalog");
    };
    account.set_model_catalog_overlay(models).unwrap();
    server.await.unwrap();

    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "fixture prompt",
        0,
        Reply::Sse(responses_text(
            "provider result",
            "fixture-attempt",
            "fixture-model",
        )),
    )])
    .await
    .unwrap();
    let model = account
        .effective_catalog_with_registry(None, registry)
        .unwrap()
        .into_iter()
        .find(|entry| entry.model.spec.metadata.model_id == "fixture-model")
        .expect("discovered model must be usable")
        .model;
    let mut endpoint = account.to_endpoint_with_registry(registry).unwrap();
    endpoint.base_url = fixture.base_url();
    let runtime = new_with_registry("fixture", endpoint, model, registry).unwrap();
    let request = CompletionRequest::builder()
        .system_prompt(SystemPrompt::new("trusted instruction"))
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text("fixture prompt"),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build();
    let response = runtime
        .complete(request, ModelInvocationContext::new(Default::default()))
        .await
        .unwrap();
    assert_eq!(response.content.as_deref(), Some("provider result"));
    let records = fixture.finish().await.unwrap();
    assert_eq!(records[0].body["input"][0]["role"], "system");
    assert_eq!(records[0].body["fixture_option"], "variant");
}

#[test]
fn protocol_config_preserves_unknown_ids_until_assembly() {
    let endpoint = ProtocolEndpoint::new(
        EXTENSION.id.clone(),
        "Unregistered",
        "https://fixture.invalid",
    );
    let original =
        AccountConfig::from_explicit_models(endpoint, vec![CatalogModel::compatible("fixture")]);
    let account: AccountConfig =
        serde_json::from_value(serde_json::to_value(&original).unwrap()).unwrap();
    assert_eq!(account.protocol.as_str(), "fixture_openai_derivative");
    assert!(
        account
            .to_endpoint()
            .unwrap_err()
            .to_string()
            .contains("unregistered model protocol")
    );
    assert!(ProtocolRegistry::new(&[&EXTENSION, &EXTENSION]).is_err());
}

#[test]
fn responses_native_context_keeps_its_persisted_shape() {
    use pl_model::completion::ModelContextItem;

    let old = json!({"type":"responses","item":{
        "kind":"reasoning",
        "value":{"type":"reasoning","id":"fixture","encrypted_content":"unchanged"}
    }});
    let item: ModelContextItem = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(serde_json::to_value(item).unwrap(), old);
}

#[test]
fn hosted_search_retains_both_storage_and_descriptor_labels() {
    use pl_model::{
        config::account_service_capabilities_descriptor,
        protocol::{ProtocolServiceCapabilities, providers::deepseek},
    };

    let mut capabilities = ProtocolServiceCapabilities::default();
    capabilities.web_search.hosted_dialect = deepseek::HOSTED_SEARCH_DIALECT;
    let encoded = serde_json::to_value(&capabilities).unwrap();
    assert_eq!(
        encoded["web_search"]["hosted_dialect"],
        "deep_seek_responses"
    );
    let decoded: ProtocolServiceCapabilities = serde_json::from_value(encoded).unwrap();
    let descriptor = account_service_capabilities_descriptor(&decoded);
    assert_eq!(descriptor.web_search.hosted_dialect, "deepseek_responses");
}

mod file_extension {
    use super::*;
    use pl_model::attachment_delivery::{
        BoundMethods, Cause, FileFacts, FileMethod, Method, MethodFailure, Quote,
    };
    use pl_model::completion::{
        AttachmentInput, AttachmentModality, AttachmentSource, ContentPart,
    };
    use pl_model::files::{
        CancellationToken, FileUploadFailure, FileUploadService, LocationAvailability,
        LocationResolver, NativeFileIo, ProtocolFiles, UploadFailureOutcome, UploadedFile,
        WirePart, streaming_body,
    };
    use pl_model::model::{
        MediaRepresentation, MediaWireFormat, ModelInputCapability, ModelInputSource,
        ModelMediaInputProfile, ModelModality,
    };
    use pl_model::protocol::{FileUploadCapability, WireApi};
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    const UPLOADED: &[u8] = b"custom upload bytes";
    static UPLOAD: FileUploadService = FileUploadService {
        id: FileUploadCapability::from_static("fixture_chat_files"),
        cache_revision: "fixture-chat-1",
        upload: |request| {
            Box::pin(async move {
                let length = request.source.byte_len();
                let form = reqwest::multipart::Form::new()
                    .text("purpose", "custom_extract")
                    .part(
                        "file",
                        reqwest::multipart::Part::stream_with_length(
                            streaming_body(request.source),
                            length,
                        )
                        .file_name("fixture.bin")
                        .mime_str("application/octet-stream")
                        .unwrap(),
                    );
                let response = request
                    .client
                    .post(format!("{}/files", request.endpoint.base_url))
                    .multipart(form)
                    .send()
                    .await
                    .map_err(|source| FileUploadFailure {
                        outcome: UploadFailureOutcome::Unknown,
                        source: pl_model::PureError::HttpError(source.to_string()),
                    })?;
                let value: Value = response.error_for_status().unwrap().json().await.unwrap();
                Ok(Some(UploadedFile {
                    id: value["id"].as_str().unwrap().into(),
                    expires_at: request.now + 3600,
                }))
            })
        },
    };

    const fn adapter(id: ProtocolId) -> Adapter {
        Adapter {
            id,
            codec: &pl_model_openai_wire::OPENAI_WIRE_CODEC,
            error_policy: &FixtureErrorPolicy,
            api_key_header: ApiKeyHeaderScheme::AuthorizationBearer,
            responses_instruction_role: InstructionWireRole::System,
            discovery: DiscoveryPolicy::COMPATIBLE,
            discovery_query_params: &[],
            discovery_page_token_param: None,
            files: &FixtureFiles,
            file_upload: Some(&UPLOAD),
            prepare_request: None,
            hosted_search_label: None,
            on_base_url_override: None,
            parse_catalog_page: |_| unreachable!("catalog is not used"),
        }
    }

    static FILE_EXTENSION: Adapter =
        adapter(ProtocolId::from_static("fixture_custom_file_protocol"));
    static DUPLICATE_SERVICE: Adapter =
        adapter(ProtocolId::from_static("fixture_conflicting_file_protocol"));

    #[derive(Debug)]
    struct FixtureFiles;

    impl ProtocolFiles for FixtureFiles {
        fn bind(
            &self,
            endpoint: &ProtocolEndpoint,
            model: &CatalogModel,
        ) -> pl_model::Result<BoundMethods<NativeFileIo, WirePart>> {
            assert_eq!(endpoint.service_capabilities.files, UPLOAD.id);
            assert_eq!(model.spec.binding.api(), WireApi::ChatCompletions);
            BoundMethods::new(
                vec![
                    Method::new(Delivery::Upload),
                    Method::new(Delivery::Inline),
                    Method::new(Delivery::Location),
                ],
                vec![("fixture.wire", 256)],
            )
            .map_err(|error| pl_model::PureError::ConfigError(error.to_string()))
        }
    }

    enum Delivery {
        Upload,
        Inline,
        Location,
    }

    impl FileMethod<NativeFileIo, WirePart> for Delivery {
        fn id(&self) -> &'static str {
            match self {
                Self::Upload => "fixture.upload",
                Self::Inline => "fixture.inline",
                Self::Location => "fixture.location",
            }
        }
        fn is_location(&self) -> bool {
            matches!(self, Self::Location)
        }
        fn cost_keys(&self) -> &[&'static str] {
            &["fixture.wire"]
        }
        fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
            let applies = match self {
                Self::Upload => {
                    file.media_type.as_deref() == Some("application/octet-stream")
                        && file.bytes.is_some()
                }
                Self::Inline => {
                    file.media_type.as_deref() == Some("text/plain") && file.bytes.is_some()
                }
                Self::Location => file.may_disclose_location && file.has_readable_location,
            };
            Ok(applies.then_some(Quote {
                preference: 0,
                costs: vec![("fixture.wire", 80)],
                compatible: vec![],
            }))
        }
        async fn prepare(
            &self,
            io: &NativeFileIo,
            file: &FileFacts,
        ) -> Result<WirePart, MethodFailure> {
            let part = match self {
                Self::Upload => {
                    json!({"type":"fixture_handle", "handle":io.upload(file, &UPLOAD, "custom_extract").await?})
                }
                Self::Inline => {
                    json!({"type":"fixture_octets", "octets":io.read_inline(file).await?})
                }
                Self::Location => {
                    json!({"type":"fixture_location", "location":io.location(file).await?})
                }
            };
            Ok(WirePart::new(
                file.slot,
                WireApi::ChatCompletions,
                part.as_object().unwrap().clone(),
            ))
        }
    }

    #[derive(Debug)]
    struct Resolver;

    impl LocationResolver for Resolver {
        fn availability(&self, source_id: &str) -> LocationAvailability {
            let allowed = source_id == "location";
            LocationAvailability {
                may_disclose: allowed,
                readable: allowed,
            }
        }
        fn resolve<'a>(
            &'a self,
            file: &'a FileFacts,
            _: CancellationToken,
        ) -> futures::future::BoxFuture<'a, Result<String, MethodFailure>> {
            Box::pin(async move {
                assert_eq!(&*file.source_id, "location");
                Ok("authorized fixture location".into())
            })
        }
    }

    #[test]
    fn a_registry_cannot_bind_two_providers_to_the_same_upload_service_id() {
        let adapters = [&FILE_EXTENSION, &DUPLICATE_SERVICE];
        assert!(
            ProtocolRegistry::new(&adapters)
                .unwrap_err()
                .to_string()
                .contains(UPLOAD.id.as_str())
        );
    }

    #[tokio::test]
    async fn an_unlisted_chat_protocol_sends_its_custom_upload_inline_and_location_parts() {
        let upload = Step::exact(
            Protocol::Files,
            json!({"purpose":"custom_extract", "file": {
                "filename":"fixture.bin", "mime_type":"application/octet-stream", "sha256":hex::encode(Sha256::digest(UPLOADED)), "purpose_precedes_file":true,
            }}),
            Reply::Json(json!({"id":"fixture-handle"})),
        );
        let inference = Step::prompt(
            Protocol::Chat,
            "dispatch fixture files",
            1,
            Reply::Sse(vec![
                chat::chunk(
                    "fixture-chat",
                    Some("fixture-model"),
                    Some(0),
                    &chat::Answer {
                        assistant_role: true,
                        content: Some("<final>done</final>"),
                        ..Default::default()
                    },
                ),
                chat::finish(
                    "fixture-chat",
                    Some("fixture-model"),
                    Some(0),
                    chat::Finish::Stop,
                ),
            ]),
        );
        let fixture = FixtureServer::start(vec![upload, inference]).await.unwrap();
        let adapters = [&FILE_EXTENSION];
        let registry = ProtocolRegistry::new(&adapters).unwrap();
        let mut endpoint = ProtocolEndpoint::new(
            FILE_EXTENSION.id.clone(),
            "Fixture files",
            fixture.base_url(),
        );
        endpoint.service_capabilities.files = UPLOAD.id.clone();
        let mut model = CatalogModel::compatible("fixture-model");
        model
            .spec
            .capabilities
            .input
            .push(ModelInputCapability::media(
                ModelModality::File,
                vec![ModelInputSource::Local],
            ));
        model
            .spec
            .binding
            .request
            .media
            .push(ModelMediaInputProfile {
                modality: ModelModality::File,
                wire: MediaWireFormat::ChatFileUrl,
                first_send: vec![MediaRepresentation::DataUrl],
                replay: vec![MediaRepresentation::DataUrl],
            });
        let runtime = new_with_registry("fixture", endpoint, model, registry).unwrap();
        let attachments = vec![
            (
                "upload",
                "application/octet-stream",
                AttachmentSource::Bytes {
                    bytes: UPLOADED.into(),
                },
            ),
            (
                "inline",
                "text/plain",
                AttachmentSource::Bytes {
                    bytes: b"Hi".as_slice().into(),
                },
            ),
            ("location", "video/mp4", AttachmentSource::Location),
        ]
        .into_iter()
        .map(|(id, media, source)| AttachmentInput {
            attachment_id: id.into(),
            modality: if id == "location" {
                AttachmentModality::Video
            } else {
                AttachmentModality::File
            },
            media_type: media.into(),
            filename: None,
            source,
        })
        .collect::<Vec<_>>();
        let mut parts = vec![ContentPart::Text {
            text: "dispatch fixture files".into(),
        }];
        parts.extend(
            attachments
                .iter()
                .map(|attachment| ContentPart::Attachment {
                    attachment_id: attachment.attachment_id.clone(),
                    modality: attachment.modality,
                    media_type: attachment.media_type.clone(),
                    filename: None,
                }),
        );
        let request = CompletionRequest::builder()
            .messages(vec![Message {
                role: MessageRole::User,
                content: MessageContent::new(parts),
                presentation: Default::default(),
                reasoning_content: None,
                tool_calls: None,
                tool_result: None,
                metadata: Default::default(),
            }])
            .attachments(attachments)
            .build();
        let context = ModelInvocationContext::new(Default::default())
            .with_location_resolver(Arc::new(Resolver));
        runtime.complete(request, context).await.unwrap();
        let records = fixture.finish().await.unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(
            &records[1].body["messages"][0]["content"],
            &json!([
                {"type":"text", "text":"dispatch fixture files"},
                {"type":"fixture_handle", "handle":"fixture-handle"},
                {"type":"fixture_octets", "octets":[72,105]},
                {"type":"fixture_location", "location":"authorized fixture location"}
            ])
        );
    }
}
