//! Every registered account template and bundled model is exercised over loopback.

#[path = "support/provider_inventory.rs"]
mod provider_inventory;

use std::collections::BTreeSet;

use pl_model::{
    completion::{
        CompletionRequest, Message, MessageContent, MessageRole, ModelContextItem, SystemPrompt,
        ToolCallKind, ToolResultReceipt, ToolResultRecord, ToolSpec,
    },
    model::{CatalogModel, ModelModality, ProtocolModel},
    protocol::{
        ConnectionMode, ProtocolEndpoint, WireApi,
        discovery::{ModelCatalogQuery, ModelCatalogQueryError, ModelCatalogQueryResult},
    },
    runtime::{ModelInvocationContext, binding_cache_namespace, new_with_account_id},
};
use pl_protocol::ProviderFailureKind as Kind;
use pl_provider_fixture::providers::{
    ANSWER, Behavior, Dialect, Operation, ProviderServer, TOKEN, TOOL_NAME, TOOL_RESULT,
};
use serde_json::json;

use provider_inventory::{Deployment, deployments, provider_set};

const PROMPT: &str = "Text to keep out of fixture evidence";

#[tokio::test]
async fn registered_models_complete_on_every_supported_transport_and_discover_through_their_account()
 {
    let deployments = deployments(Behavior::Text);
    let fixture = ProviderServer::start(provider_set(&deployments), None)
        .await
        .unwrap();
    let mut expected_requests = Vec::new();
    for deployment in &deployments {
        discover(&fixture, deployment).await;
        for (model, wire) in deployment.models.iter().zip(&deployment.provider.models) {
            for &operation in &wire.operations {
                expected_requests.push((
                    deployment.provider.id.as_str(),
                    wire.id.as_str(),
                    operation,
                ));
                let label = format!("{} / {} / {operation:?}", deployment.provider.id, wire.id);
                let endpoint = endpoint(&fixture, deployment);
                if operation == Operation::Images {
                    let images = pl_model_openai::images::ImagesClient::new(endpoint).unwrap();
                    let image = images
                        .generate(pl_model_openai::images::ImageGenerationRequest {
                            model: wire.id.clone(),
                            prompt: PROMPT.into(),
                            background: pl_model_openai::images::ImageGenerationBackground::Opaque,
                        })
                        .await
                        .unwrap_or_else(|error| panic!("{label}: {error}"));
                    assert_eq!(image.media_type, "image/png", "{label}");
                    let image = image::load_from_memory(&image.bytes).unwrap();
                    assert_eq!((image.width(), image.height()), (1, 1), "{label}");
                    continue;
                }
                let expected_usage = match &model.spec.binding.request.protocol {
                    ProtocolModel::Responses(_) => Some(11),
                    ProtocolModel::GeminiGenerateContent(_) => Some(12),
                    ProtocolModel::ChatCompletions(options)
                        if deployment.provider.dialect == Dialect::MiniMax
                            || options.include_usage =>
                    {
                        Some(12)
                    }
                    ProtocolModel::ChatCompletions(_) => None,
                };
                let model = with_operation(model, operation);
                let client = new_with_account_id(&deployment.provider.id, endpoint, model).unwrap();
                let result = client
                    .complete(request(), ModelInvocationContext::default())
                    .await
                    .unwrap_or_else(|error| panic!("{label}: {error:?}"));
                assert_eq!(result.content.as_deref(), Some(ANSWER), "{label}");
                assert!(result.tool_calls.is_empty(), "{label}");
                assert_eq!(
                    result.accounting.usage.input_tokens, expected_usage,
                    "{label}"
                );
                if deployment.provider.dialect == Dialect::MiniMax {
                    assert_eq!(
                        result.accounting.usage.cache_read_tokens,
                        Some(4),
                        "{label}"
                    );
                    assert_eq!(result.accounting.usage.reasoning_tokens, Some(3), "{label}");
                }
            }
        }
    }
    let report = fixture.shutdown().await.unwrap();
    report.verify().unwrap();
    let mut actual_requests = report
        .requests
        .iter()
        .filter_map(|record| {
            Some((
                record.provider.as_deref()?,
                record.model.as_deref()?,
                record.operation?,
            ))
        })
        .collect::<Vec<_>>();
    actual_requests.sort_unstable();
    expected_requests.sort_unstable();
    assert_eq!(actual_requests, expected_requests);
    let evidence = serde_json::to_string(&report).unwrap();
    assert!(!evidence.contains(TOKEN) && !evidence.contains(PROMPT));
}

async fn discover(fixture: &ProviderServer, deployment: &Deployment) {
    let mut account = deployment.template.account.clone();
    account.base_url = fixture.endpoint(&deployment.provider.id).unwrap();
    account.bearer_token = Some(TOKEN.into());
    account.bearer_token_env = None;
    let query = ModelCatalogQuery::for_account(&account);
    if !deployment.provider.discovery {
        assert!(
            matches!(query, Err(ModelCatalogQueryError::Unsupported)),
            "{}",
            deployment.provider.id
        );
        return;
    }
    let query = query.unwrap_or_else(|error| panic!("{}: {error}", deployment.provider.id));
    let result = query
        .execute(None)
        .await
        .unwrap_or_else(|error| panic!("{}: {error}", deployment.provider.id));
    let ModelCatalogQueryResult::Updated { models, .. } = result else {
        panic!("fixture discovery always publishes the current inventory");
    };
    let actual = models
        .iter()
        .map(|model| model.spec.metadata.model_id.as_str())
        .collect::<BTreeSet<_>>();
    let expected = deployment
        .models
        .iter()
        .map(|model| model.spec.metadata.model_id.as_str())
        .collect::<BTreeSet<_>>();
    assert_eq!(actual, expected, "{}", deployment.provider.id);
    if deployment.provider.dialect == Dialect::Gemini && models.len() > 1 {
        assert_eq!(
            fixture
                .report()
                .requests
                .iter()
                .filter(|record| {
                    record.provider.as_deref() == Some(deployment.provider.id.as_str())
                        && record.operation == Some(Operation::Models)
                })
                .count(),
            2,
            "Gemini discovery follows the fixture's next page token"
        );
    }
}

#[tokio::test]
async fn registered_error_envelopes_are_classified_and_credentials_are_redacted() {
    let deployments = deployments(Behavior::ProviderError);
    let fixture = ProviderServer::start(provider_set(&deployments), None)
        .await
        .unwrap();
    let mut dialects = Vec::new();
    for deployment in &deployments {
        let dialect = deployment.provider.dialect;
        if dialects.contains(&dialect) {
            continue;
        }
        dialects.push(dialect);
        let model = deployment
            .models
            .iter()
            .find(|model| {
                model
                    .spec
                    .capabilities
                    .output
                    .contains(&pl_model::model::ModelModality::Text)
            })
            .unwrap();
        let client = new_with_account_id(
            &deployment.provider.id,
            endpoint(&fixture, deployment),
            with_http(model),
        )
        .unwrap();
        let error = client
            .complete(request(), ModelInvocationContext::default())
            .await
            .expect_err(&deployment.provider.id);
        let failure = error
            .source
            .provider_failure_ref()
            .expect("typed provider failure");
        let (kind, code) = match dialect {
            Dialect::OpenAi => (Kind::Quota, Some("insufficient_quota")),
            Dialect::OpenAiCompatible => (Kind::Authentication, Some("invalid_api_key")),
            Dialect::DeepSeek => (Kind::Quota, None),
            Dialect::Glm => (Kind::Quota, Some("1113")),
            Dialect::MiMo => (Kind::ContentBlocked, None),
            Dialect::MiniMax => (Kind::Quota, Some("1008")),
            Dialect::Xai => (Kind::Authorization, None),
            Dialect::Gemini | Dialect::VertexAi => (Kind::Quota, Some("429")),
        };
        assert_eq!(
            failure.kind, kind,
            "{}: {failure:?}",
            deployment.provider.id
        );
        assert_eq!(failure.code.as_deref(), code, "{}", deployment.provider.id);
        assert!(!failure.retry.is_retryable(), "{}", deployment.provider.id);
        assert!(
            !format!("{error:?}").contains(TOKEN),
            "{}",
            deployment.provider.id
        );
        assert_eq!(
            failure.context.request_id.as_deref(),
            Some("fixture-provider-request")
        );
    }
    fixture.shutdown().await.unwrap().verify().unwrap();
}

#[tokio::test]
async fn provider_specific_tool_arguments_and_signed_replay_round_trip() {
    let deployments = deployments(Behavior::ToolRoundTrip);
    let fixture = ProviderServer::start(provider_set(&deployments), None)
        .await
        .unwrap();
    for (provider, api, mode) in [
        ("openai", WireApi::Responses, ConnectionMode::WebSocket),
        (
            "zhipu-coding-plan",
            WireApi::Responses,
            ConnectionMode::Http,
        ),
        (
            "gemini",
            WireApi::GeminiGenerateContent,
            ConnectionMode::Http,
        ),
        (
            "vertex-ai",
            WireApi::GeminiGenerateContent,
            ConnectionMode::Http,
        ),
        ("minimax", WireApi::ChatCompletions, ConnectionMode::Http),
    ] {
        let deployment = deployments
            .iter()
            .find(|deployment| deployment.provider.id == provider)
            .unwrap();
        let model = deployment
            .models
            .iter()
            .find(|model| {
                model.spec.binding.api() == api
                    && model.spec.capabilities.supports_function_calling()
            })
            .unwrap();
        let mut model = model.clone();
        assert!(
            model
                .spec
                .binding
                .supported_connection_modes
                .contains(&mode)
        );
        model.spec.binding.default_connection_mode = mode;
        let mut endpoint = endpoint(&fixture, deployment);
        let mut request = request();
        let policy = if provider == "openai" {
            endpoint
                .service_capabilities
                .responses_tools
                .programmatic_tool_calling = true;
            request.tools.push(ToolSpec::ProgrammaticToolCalling);
            pl_model::completion::ToolCallPolicy::DirectAndProgrammatic
        } else {
            pl_model::completion::ToolCallPolicy::DirectOnly
        };
        let client = new_with_account_id(provider, endpoint, model).unwrap();
        let tool = pl_agent_tool::ToolDefinition::json(
            TOOL_NAME,
            "Look up fixture targets",
            json!({"type":"object","properties":{"targets":{"type":"array","items":{"type":"string"}}},"required":["targets"]}),
        ).unwrap().with_output_schema(json!({"type":"string"})).unwrap();
        request
            .tools
            .push(pl_model::completion::tool_definition_to_spec(&tool, policy));
        let context = ModelInvocationContext::default();
        let response = client
            .complete(request.clone(), context.clone())
            .await
            .unwrap_or_else(|error| panic!("{provider}: {error:?}"));
        let [call] = response.tool_calls.as_slice() else {
            panic!("{provider}: expected one fixture tool call");
        };
        assert_eq!(call.name, TOOL_NAME, "{provider}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&call.payload_text()).unwrap(),
            json!({"targets":["one","two"]}),
            "{provider}"
        );
        let isolation = binding_cache_namespace(provider, client.endpoint());
        request
            .append_response_from(&response, Some(&isolation))
            .unwrap();
        append_result(&mut request, call);
        let response = client
            .complete(request, context)
            .await
            .unwrap_or_else(|error| panic!("{provider}: {error:?}"));
        assert_eq!(response.content.as_deref(), Some(ANSWER), "{provider}");
    }
    let report = fixture.shutdown().await.unwrap();
    report.verify().unwrap();
    assert_eq!(
        report
            .requests
            .iter()
            .filter(|record| {
                record.provider.as_deref() == Some("openai")
                    && record.operation == Some(Operation::ResponsesWebSocket)
                    && record.model.is_some()
                    && record.status == 200
            })
            .count(),
        2
    );
}

fn request() -> CompletionRequest {
    CompletionRequest::builder()
        .system_prompt(SystemPrompt::new("Respond to the test prompt"))
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text(PROMPT),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build()
}

fn endpoint(fixture: &ProviderServer, deployment: &Deployment) -> ProtocolEndpoint {
    let mut account = deployment.template.account.clone();
    account.base_url = fixture.endpoint(&deployment.provider.id).unwrap();
    account.bearer_token = Some(TOKEN.into());
    account.bearer_token_env = None;
    account.to_endpoint().unwrap()
}

fn with_operation(model: &CatalogModel, operation: Operation) -> CatalogModel {
    let mut model = model.clone();
    model.spec.binding.default_connection_mode = match operation {
        Operation::ResponsesWebSocket => ConnectionMode::WebSocket,
        _ => ConnectionMode::Http,
    };
    model
}

fn with_http(model: &CatalogModel) -> CatalogModel {
    let mut model = model.clone();
    assert!(
        model
            .spec
            .binding
            .supported_connection_modes
            .contains(&ConnectionMode::Http)
    );
    model.spec.binding.default_connection_mode = ConnectionMode::Http;
    model
}

fn append_result(request: &mut CompletionRequest, call: &pl_model::completion::ToolCall) {
    request.input.push(ModelContextItem::ToolResult {
        message: Message {
            role: MessageRole::Tool,
            content: MessageContent::text(TOOL_RESULT),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: Some(ToolResultRecord {
                item_id: call.id.clone(),
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                kind: ToolCallKind::Function,
                data: None,
            }),
            metadata: Default::default(),
        },
        receipt: ToolResultReceipt {
            call_id: call.call_id.clone(),
            tool_name: call.name.clone(),
            arguments_hash: "fixture-arguments".into(),
            result_hash: "fixture-result".into(),
            total_bytes: TOOL_RESULT.len() as u64,
            visible_bytes: TOOL_RESULT.len() as u64,
            truncated: false,
            artifacts: Vec::new(),
            continuation: None,
            reused_from_call_id: None,
        },
    });
}

#[tokio::test]
async fn strict_routes_reject_malformed_requests_without_exposing_their_contents() {
    let deployments = deployments(Behavior::ToolRoundTrip);
    let fixture = ProviderServer::start(provider_set(&deployments), None)
        .await
        .unwrap();
    let gemini = fixture.endpoint("gemini").unwrap();
    let model = &deployments
        .iter()
        .find(|item| item.provider.id == "gemini")
        .unwrap()
        .provider
        .models[0];
    let action = format!("{gemini}/models/{}:streamGenerateContent", model.id);
    let client = reqwest::Client::new();
    let good_body = json!({"contents":[{"role":"user","parts":[{"text":PROMPT}]}]});
    let chat = fixture.endpoint("openai-compatible").unwrap();
    let openai = fixture.endpoint("openai").unwrap();
    let response_model = &deployments
        .iter()
        .find(|item| item.provider.id == "openai")
        .unwrap()
        .provider
        .models[0]
        .id;
    let deepseek = fixture.endpoint("deepseek").unwrap();
    let cases = [
        (
            client.post(format!("{openai}/responses")).bearer_auth(TOKEN)
                .json(&json!({
                    "model":response_model, "input":PROMPT, "stream":true,
                    "tools":[{"type":"programmatic_tool_calling"},
                        {"type":"function","name":TOOL_NAME,"parameters":{"type":"object"},
                         "allowed_callers":["direct","programmatic"]}]
                })),
            400,
        ),
        (
            client.post(format!("{deepseek}/tools/search")).bearer_auth(TOKEN)
                .json(&json!({"query":PROMPT,"count":51,"need_content":false})),
            400,
        ),
        (
            client.post(format!("{deepseek}/tools/fetch")).bearer_auth(TOKEN)
                .json(&json!({"url":"https://untrusted-id@example.com/private"})),
            400,
        ),
        (
            client
                .post(format!("{action}?alt=sse"))
                .bearer_auth(TOKEN)
                .json(&good_body),
            401,
        ),
        (
            client
                .post(&action)
                .header("x-goog-api-key", TOKEN)
                .json(&good_body),
            400,
        ),
        (
            client
                .post(format!("{action}?alt=sse"))
                .header("x-goog-api-key", TOKEN)
                .json(&json!({"model":PROMPT,"contents":[]})),
            400,
        ),
        (
            client
                .post(format!(
                    "{gemini}/models/untrusted-id:streamGenerateContent?alt=sse"
                ))
                .header("x-goog-api-key", TOKEN)
                .json(&good_body),
            404,
        ),
        (
            client.post(format!("{chat}/chat/completions")).bearer_auth(TOKEN)
                .json(&json!({"model":"fixture-openai-compatible-chat", "messages": []})),
            400,
        ),
        (
            client.post(format!("{openai}/responses")).bearer_auth(TOKEN)
                .json(&json!({"model":response_model, "input":PROMPT, "messages":[{"role":"user","content":PROMPT}]})),
            400,
        ),
        (
            client.post(format!("{action}?alt=sse")).header("x-goog-api-key", TOKEN)
                .json(&json!({"contents":[]})),
            400,
        ),
        (
            client.post(format!("{openai}/responses")).bearer_auth(TOKEN)
                .json(&json!({
                    "model":response_model,
                    "tools":[{"type":"function","name":TOOL_NAME,"parameters":{"type":"object"}}],
                    "input":[
                        {"type":"function_call_output","call_id":"fixture-tool-call","output":TOOL_RESULT},
                        {"type":"function_call","call_id":"fixture-tool-call","name":TOOL_NAME,"arguments":"{}"}
                    ]
                })),
            400,
        ),
    ];
    let expected_requests = cases.len();
    for (request, expected) in cases {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), expected);
        let body = response.text().await.unwrap();
        assert!(!body.contains(PROMPT) && !body.contains(TOKEN) && !body.contains("untrusted-id"));
    }
    let report = fixture.shutdown().await.unwrap();
    assert_eq!(report.requests.len(), expected_requests);
    assert!(report.requests.iter().all(|request| request.rejected));
    assert!(report.verify().is_err());
    let evidence = serde_json::to_string(&report).unwrap();
    assert!(
        !evidence.contains(PROMPT)
            && !evidence.contains(TOKEN)
            && !evidence.contains("untrusted-id")
    );
}

#[tokio::test]
async fn provider_services_offer_search_fetch_upload_and_account_usage() {
    use pl_model::{
        completion::{AttachmentInput, AttachmentModality, AttachmentSource, ContentPart},
        runtime::openai_search::{
            ExternalWebAccess, SearchAllowedCaller, SearchEndpoint, SearchRequest, SearchSettings,
            WebSearchClient,
        },
    };
    use pl_model_openai_deepseek::tools::{
        FetchRequest, SearchRequest as DeepSeekSearch, ToolsClient,
    };

    let deployments = deployments(Behavior::Text);
    let fixture = ProviderServer::start(provider_set(&deployments), None)
        .await
        .unwrap();
    let openai = deployments
        .iter()
        .find(|deployment| deployment.provider.id == "openai")
        .unwrap();
    let mut openai_endpoint = endpoint(&fixture, openai);
    let search = WebSearchClient::new(&SearchEndpoint {
        base_url: openai_endpoint.base_url.clone(),
        bearer_token: Some(TOKEN.into()),
        http_headers: None,
    })
    .unwrap();
    let result = search
        .search(&SearchRequest {
            id: "fixture-search-session".into(),
            model: "fixture-search-model".into(),
            input: None,
            commands: serde_json::from_value(json!({"search_query":[{"q":"fixture search"}]}))
                .unwrap(),
            settings: SearchSettings {
                user_location: None,
                search_context_size: None,
                filters: None,
                allowed_callers: vec![SearchAllowedCaller::Direct],
                external_web_access: ExternalWebAccess::Boolean(false),
            },
            max_output_tokens: None,
        })
        .await
        .unwrap();
    assert_eq!(
        result.output,
        "Search result from the local provider fixture."
    );

    openai_endpoint.service_capabilities.remote_compaction =
        openai.template.service_capabilities.remote_compaction;
    let model = openai
        .models
        .iter()
        .find(|model| model.spec.binding.api() == WireApi::Responses)
        .unwrap()
        .clone();
    let runtime = new_with_account_id("openai", openai_endpoint, model).unwrap();
    let checkpoint = runtime
        .compaction()
        .expect("registered remote compaction")
        .checkpoint(request(), ModelInvocationContext::default())
        .await
        .unwrap();
    assert!(matches!(
        checkpoint.item,
        ModelContextItem::Compaction { encrypted_content } if encrypted_content == "fixture-provider-checkpoint"
    ));

    let deployment = deployments
        .iter()
        .find(|deployment| deployment.provider.id == "deepseek")
        .unwrap();
    let mut endpoint = endpoint(&fixture, deployment);
    let tools = ToolsClient::new(&endpoint, Default::default()).unwrap();
    let search = tools
        .search(
            &DeepSeekSearch {
                query: PROMPT.into(),
            },
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        search.sources[0].url,
        "https://fixture.test/provider-search-result"
    );
    let fetched = tools
        .fetch(
            &FetchRequest {
                url: search.sources[0].url.clone(),
            },
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        fetched.title.as_deref(),
        Some("Local fixture search result")
    );

    // Explicitly grant the local test endpoint the same upload method as the canonical account.
    endpoint.service_capabilities.files = deployment.template.service_capabilities.files.clone();
    let model = deployment
        .models
        .iter()
        .find(|model| {
            model
                .spec
                .capabilities
                .supports_input_modality(ModelModality::File)
        })
        .unwrap()
        .clone();
    let client = new_with_account_id("deepseek", endpoint, model).unwrap();
    let mut request = request();
    let mut message = request.input.pop().unwrap().as_message().unwrap().clone();
    message.content.parts.push(ContentPart::Attachment {
        attachment_id: "fixture-pdf".into(),
        modality: AttachmentModality::File,
        media_type: "application/pdf".into(),
        filename: Some("fixture.pdf".into()),
    });
    request.input.push(message.into());
    request.attachments.push(AttachmentInput {
        attachment_id: "fixture-pdf".into(),
        modality: AttachmentModality::File,
        media_type: "application/pdf".into(),
        filename: Some("fixture.pdf".into()),
        source: AttachmentSource::Bytes {
            bytes: std::sync::Arc::from(b"%PDF-1.4\nfixture\n".as_slice()),
        },
    });
    let reply = client
        .complete(request, ModelInvocationContext::default())
        .await
        .unwrap();
    assert_eq!(reply.content.as_deref(), Some(ANSWER));

    // MiniMax's production client permits account queries only on its official regional hosts.
    // Check the loopback wire without overriding that client-side admission decision.
    let http = reqwest::Client::new();
    for (provider, path, field, expected) in [
        (
            "minimax",
            "account/query_balance",
            "/available_amount",
            json!("12.50"),
        ),
        (
            "minimax-cn",
            "account/query_balance",
            "/available_amount",
            json!("12.50"),
        ),
        (
            "minimax-m-plan",
            "v1/token_plan/remains",
            "/model_remains/0/current_interval_remaining_percent",
            json!(75.0),
        ),
        (
            "minimax-cn-m-plan",
            "v1/token_plan/remains",
            "/model_remains/0/current_interval_remaining_percent",
            json!(75.0),
        ),
    ] {
        let base = fixture.endpoint(provider).unwrap();
        let root = base.strip_suffix("/v1").unwrap();
        let response: serde_json::Value = http
            .get(format!("{root}/{path}"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(response.pointer(field), Some(&expected), "{provider}");
    }
    let upload = reqwest::multipart::Form::new()
        .text("purpose", "video_understanding")
        .part(
            "file",
            reqwest::multipart::Part::bytes(vec![1, 2, 3])
                .file_name("clip.mp4")
                .mime_str("video/mp4")
                .unwrap(),
        );
    let base = fixture.endpoint("minimax").unwrap();
    let receipt: serde_json::Value = http
        .post(format!("{base}/files/upload"))
        .bearer_auth(TOKEN)
        .multipart(upload)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(receipt["file"]["file_id"], 101);

    let evidence = fixture.shutdown().await.unwrap();
    evidence.verify().unwrap();
    assert!(evidence.requests.iter().any(|record| {
        record.provider.as_deref() == Some("deepseek")
            && record.operation == Some(Operation::Upload)
    }));
    assert!(evidence.requests.iter().any(|record| {
        record.provider.as_deref() == Some("minimax") && record.operation == Some(Operation::Upload)
    }));
}
