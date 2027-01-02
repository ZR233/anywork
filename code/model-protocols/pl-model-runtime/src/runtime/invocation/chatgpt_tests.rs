use super::*;
use crate::completion::{Message, MessageContent, MessageRole, ToolCallKind};
use crate::completion::{SystemPrompt, ToolSpec};

use crate::runtime::ModelSession;
use crate::runtime::invocation_context::InvocationPurpose;
use pl_model_auth::chatgpt::{
    ChatGptAuthError, ChatGptCredentialRecord, ChatGptCredentialState, ChatGptCredentialStorage,
    ChatGptSession,
};
use serde_json::json;
use std::sync::Arc;

struct NoCredentialIo;
impl ChatGptCredentialStorage for NoCredentialIo {
    fn load(&self) -> std::result::Result<ChatGptCredentialRecord, ChatGptAuthError> {
        panic!("wire preparation must not read credentials")
    }
    fn persist(
        &self,
        _: &str,
        _: &ChatGptCredentialRecord,
    ) -> std::result::Result<(), ChatGptAuthError> {
        panic!("wire preparation must not write credentials")
    }
}

pub(in crate::runtime) fn fixture() -> (tempfile::TempDir, ModelRuntime) {
    fixture_for(true)
}

pub(in crate::runtime) fn fixture_for(subscription: bool) -> (tempfile::TempDir, ModelRuntime) {
    use pl_model_wire::protocol::chatgpt::{ChatGptAvailability, ChatGptSubscription};
    let temp = tempfile::tempdir().unwrap();
    let mut endpoint = pl_model_openai::endpoint::endpoint(None);
    if subscription {
        let record = ChatGptCredentialRecord {
            schema_version: 2,
            credential_generation: "wire-generation".into(),
            issued_client_id: "issued-wire-client".into(),
            account: Some(pl_model_auth::chatgpt::ChatGptAccountInfo {
                issuer: "https://auth.openai.com".into(),
                subject: "wire-subject".into(),
                issued_client_id: "issued-wire-client".into(),
                email: None,
                granted_scopes: vec!["chatgpt.tokens.use.direct".into()],
            }),
            state: ChatGptCredentialState::Connected,
            ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            access_token: Some("synthetic-access".into()),
            refresh_token: Some("synthetic-refresh".into()),
            id_token: Some("synthetic-id".into()),
            expires_at: Some(i64::MAX),
            earliest_refresh_at: None,
            refresh_in_flight: false,
        };
        let availability = ChatGptAvailability::default();
        availability
            .publish_catalog(
                record.issued_client_id.clone(),
                record.credential_generation.clone(),
                [("fixture-model".into(), true)].into(),
            )
            .unwrap();
        endpoint.service_capabilities.chatgpt_subscription = Some(ChatGptSubscription::new(
            record.issued_client_id.clone(),
            record.credential_generation.clone(),
            availability,
            true,
        ));
        endpoint.service_capabilities.files = Default::default();
        endpoint.service_capabilities.image_generation = None;
        endpoint.service_capabilities.web_search.standalone = None;
        endpoint
            .service_capabilities
            .responses_tools
            .programmatic_tool_calling = false;
        endpoint.authorization = Some(pl_model_wire::authorization::EndpointAuthorization::new(
            ChatGptSession::new(
                &record,
                Arc::new(NoCredentialIo),
                temp.path().join("must-not-lock"),
            )
            .unwrap(),
        ));
    }
    let mut info = crate::model::CatalogModel::compatible("fixture-model");
    info.spec.binding.set_transport(if subscription {
        pl_model_wire::protocol::chatgpt::transport_profile()
    } else {
        crate::model::ModelTransportProfile::responses_http()
    });
    info.spec.binding.request = crate::model::ModelRequestProfile::responses();
    info.spec.capabilities.tools.function_calling = true;
    info.spec.capabilities.tools.custom_tools = true;
    info.spec.capabilities.tools.freeform_tools = true;
    info.spec.capabilities.reasoning = true;
    (
        temp,
        ModelRuntime::bind_with_files(
            "wire",
            endpoint,
            info,
            &pl_model_openai_wire::OPENAI_WIRE_CODEC,
            pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
            &pl_model_openai_wire::files::OpenAiFiles::new(),
        )
        .unwrap(),
    )
}

fn message(role: MessageRole, text: &str) -> Message {
    Message {
        role,
        content: MessageContent::text(text),
        presentation: Default::default(),
        reasoning_content: None,
        tool_calls: None,
        tool_result: None,
        metadata: Default::default(),
    }
}

pub(in crate::runtime) fn catalog(
    mut entry: serde_json::Value,
    previous: Option<&[crate::model::CatalogModel]>,
) -> Vec<crate::model::CatalogModel> {
    entry["visibility"] = json!("list");
    let records = pl_model_openai_wire::catalog::chatgpt_records(
        &serde_json::to_vec(&json!({"models":[entry]})).unwrap(),
    )
    .unwrap();
    pl_model_wire::discovery::models(
        records,
        &crate::config::ModelCatalogDiscovery {
            transport: crate::model::ModelTransportProfile::responses_http(),
        },
        pl_model_openai::adapter::CATALOG,
        previous,
        &[],
    )
    .unwrap()
}

#[test]
fn service_tiers_catalog_presence_names_and_defaults() {
    for (tiers, default, candidates, names, expected_default) in [
        (
            json!([{"id":"priority","name":"Fast","description":{"ignored":true},"wire":{"set":[{"path":"model","value":"must-not-apply"}]}}, {"id":"ultrafast","name":"Ultrafast"}]),
            "ultrafast",
            vec!["priority", "ultrafast"],
            vec![("priority", "Fast"), ("ultrafast", "Ultrafast")],
            Some("ultrafast"),
        ),
        (
            json!([{"id":"ultrafast"}]),
            "priority",
            vec!["ultrafast"],
            vec![],
            None,
        ),
        (
            json!([{"id":"priority","name":"  "}]),
            "priority",
            vec!["priority"],
            vec![],
            Some("priority"),
        ),
        (
            json!([{"id":"priority","name":" Fast "}]),
            "priority",
            vec!["priority"],
            vec![("priority", " Fast ")],
            Some("priority"),
        ),
        (
            json!([{"id":" priority ","name":"Fast"}]),
            " priority ",
            vec![" priority "],
            vec![(" priority ", "Fast")],
            Some(" priority "),
        ),
        (json!([]), "priority", vec![], vec![], None),
    ] {
        let models = catalog(
            json!({"slug":"fixture-model","service_tiers":tiers,"default_service_tier":default}),
            None,
        );
        let tier = models[0]
            .spec
            .parameters
            .iter()
            .find(|p| p.name == "service_tier");
        if candidates.is_empty() {
            assert!(tier.is_none());
            continue;
        }
        let tier = tier.unwrap();
        assert_eq!(tier.candidates, candidates);
        assert_eq!(tier.default.as_deref(), expected_default);
        assert_eq!(
            tier.candidate_display_names,
            names
                .into_iter()
                .map(|(id, name)| (id.into(), name.into()))
                .collect()
        );
        for id in &tier.candidates {
            assert_eq!(
                tier.wire[id].set,
                vec![crate::model::WireAssignment {
                    path: "service_tier".into(),
                    value: json!(id)
                }]
            );
        }
    }
    let missing = catalog(
        json!({"slug":"fixture-model","additional_speed_tiers":["priority"]}),
        None,
    );
    assert!(
        missing[0]
            .spec
            .parameters
            .iter()
            .all(|p| p.name != "service_tier")
    );
}

#[test]
fn service_tiers_are_independent_from_reasoning_and_withdraw_explicitly() {
    let initial = catalog(
        json!({"slug":"fixture-model","service_tiers":[{"id":"priority"}],"default_service_tier":"priority","supported_reasoning_levels":[{"effort":"high"}]}),
        None,
    );
    let reasoning = catalog(
        json!({"slug":"fixture-model","parameters":[{"name":"effort","candidates":["low"],"wire":{"low":{"set":[{"path":"reasoning.effort","value":"low"}]}}}]}),
        Some(&initial),
    );
    assert_eq!(reasoning[0].supported_efforts(), ["low"]);
    assert!(
        reasoning[0]
            .spec
            .parameters
            .iter()
            .any(|p| p.name == "service_tier")
    );
    let default_cleared = catalog(
        json!({"slug":"fixture-model","default_service_tier":null}),
        Some(&reasoning),
    );
    let tier = default_cleared[0]
        .spec
        .parameters
        .iter()
        .find(|p| p.name == "service_tier")
        .unwrap();
    assert_eq!(tier.candidates, ["priority"]);
    assert_eq!(tier.default, None);
    let cleared = catalog(
        json!({"slug":"fixture-model","service_tiers":[]}),
        Some(&reasoning),
    );
    assert_eq!(cleared[0].supported_efforts(), ["low"]);
    assert!(
        cleared[0]
            .spec
            .parameters
            .iter()
            .all(|p| p.name != "service_tier")
    );
    let mut merged = initial[0].clone();
    let mut reasoning_only = reasoning[0].clone();
    reasoning_only
        .spec
        .parameters
        .retain(|p| p.name == "effort");
    crate::model::observation::apply_field(
        &mut merged,
        &reasoning_only,
        crate::model::ModelMetadataField::Parameters,
    );
    assert!(
        merged
            .spec
            .parameters
            .iter()
            .any(|p| p.name == "service_tier")
    );
    crate::model::observation::apply_field(
        &mut merged,
        &cleared[0],
        crate::model::ModelMetadataField::ServiceTiers,
    );
    assert_eq!(merged.supported_efforts(), ["low"]);
    assert!(
        merged
            .spec
            .parameters
            .iter()
            .all(|p| p.name != "service_tier")
    );
}

#[test]
fn service_tier_request_is_exact_optional_and_validated_before_io() {
    let (_temp, mut runner) = fixture_for(true);
    runner.model = catalog(json!({"slug":"fixture-model","service_tiers":[{"id":"priority"},{"id":"ultrafast"},{"id":"custom-tier"}],"default_service_tier":"ultrafast","supported_reasoning_levels":[{"effort":"high"}]}), None).remove(0);
    assert!(body(&runner, request()).get("service_tier").is_none());
    for tier in ["priority", "ultrafast", "custom-tier"] {
        let mut request = request();
        request.service_tier = Some(tier.into());
        request.reasoning = Some(crate::completion::ReasoningConfig {
            effort: Some("high".into()),
            summary: None,
        });
        let body = body(&runner, request);
        assert_eq!(body["service_tier"], tier);
        assert_eq!(body["reasoning"]["effort"], "high");
    }
    for tier in ["", "standard", "auto", "Priority", " priority"] {
        let mut request = request();
        request.service_tier = Some(tier.into());
        assert!(matches!(
            runner.prepare_request_body(request, None, &InvocationPurpose::Completion),
            Err(PureError::ConfigError(_))
        ));
    }
    let mut selected = request();
    selected.service_tier = Some("priority".into());
    assert!(matches!(
        runner.prepare_request_body(selected, None, &InvocationPurpose::RemoteCompaction),
        Err(PureError::ConfigError(_))
    ));
    let mut selected = request();
    selected.service_tier = Some("priority".into());
    let summary = crate::completion::summary_request("summarize", selected, "keep facts", None);
    assert!(body(&runner, summary).get("service_tier").is_none());
    runner
        .model
        .spec
        .binding
        .request
        .body
        .insert("service_tier".into(), json!("explicit-raw"));
    assert_eq!(body(&runner, request())["service_tier"], "explicit-raw");
    let mut forged = runner.clone();
    let tier = forged
        .model
        .spec
        .parameters
        .iter_mut()
        .find(|p| p.name == "service_tier")
        .unwrap();
    tier.wire.get_mut("priority").unwrap().set[0].path = "model".into();
    let mut selected = request();
    selected.service_tier = Some("priority".into());
    assert!(matches!(
        forged.prepare_request(selected),
        Err(PureError::ConfigError(_))
    ));
}

#[test]
fn only_official_responses_reserve_streaming_and_continuation_fields() {
    for subscription in [false, true] {
        let (_temp, mut runtime) = fixture_for(subscription);
        for (field, value) in [
            ("previous_response_id", json!("unrelated-response")),
            ("stream_id", json!("unrelated-stream")),
            ("stream", json!(false)),
            ("store", json!(true)),
        ] {
            runtime.model.spec.binding.request.body =
                [(field.to_owned(), value)].into_iter().collect();
            let error = runtime
                .prepare_request_body(request(), None, &InvocationPurpose::Completion)
                .err()
                .expect("caller cannot replace a transport-owned field");
            assert!(error.to_string().contains(field), "{field}: {error}");
        }
    }

    let (_temp, mut gateway) = fixture_for(false);
    gateway.endpoint.base_url = "https://gateway.example/v1".into();
    gateway
        .model
        .spec
        .binding
        .request
        .body
        .insert("store".into(), json!(true));
    assert_eq!(body(&gateway, request())["store"], true);
}

fn request() -> CompletionRequest {
    CompletionRequest::builder()
        .system_prompt(SystemPrompt::new("trusted"))
        .messages(vec![message(MessageRole::User, "task")])
        .build()
}
fn body(runner: &ModelRuntime, request: CompletionRequest) -> serde_json::Value {
    serde_json::Value::Object(
        runner
            .prepare_request_body(request, None, &InvocationPurpose::Completion)
            .unwrap()
            .0
            .request
            .body,
    )
}

#[test]
fn siwc_tools_keep_sorted_declarations_and_match_history_results() {
    let (_temp, runner) = fixture();
    let mut request = request();
    let schema = json!({"type":"object","properties":{"q":{"type":"string"}},"required":["q"],"additionalProperties":false});
    request.tools = vec![
        crate::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json("lookup", "lookup", schema).unwrap(),
            crate::completion::ToolCallPolicy::DirectOnly,
        ),
        crate::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::grammar("edit", "edit", "lark", "start: WORD").unwrap(),
            crate::completion::ToolCallPolicy::DirectOnly,
        ),
    ];
    let mut assistant = message(MessageRole::Assistant, "");
    assistant.tool_calls = Some(vec![crate::completion::ToolCallRecord {
        item_id: "item-edit".into(),
        call_id: "call-edit".into(),
        name: "edit".into(),
        kind: ToolCallKind::Custom,
        arguments: json!("payload"),
        caller: None,
    }]);
    assistant
        .tool_calls
        .as_mut()
        .unwrap()
        .push(crate::completion::ToolCallRecord {
            item_id: "item-lookup".into(),
            call_id: "call-lookup".into(),
            name: "lookup".into(),
            kind: ToolCallKind::Function,
            arguments: json!({"q":"task"}),
            caller: None,
        });
    let mut output = message(MessageRole::Tool, "edited");
    output.tool_result = Some(crate::completion::ToolResultRecord {
        data: None,
        item_id: "item-edit".into(),
        call_id: "call-edit".into(),
        name: "edit".into(),
        kind: ToolCallKind::Custom,
    });
    let mut function_output = message(MessageRole::Tool, "found");
    function_output.tool_result = Some(crate::completion::ToolResultRecord {
        data: None,
        item_id: "item-lookup".into(),
        call_id: "call-lookup".into(),
        name: "lookup".into(),
        kind: ToolCallKind::Function,
    });
    request
        .input
        .extend([assistant.into(), output.into(), function_output.into()]);
    let encoded = body(&runner, request);
    assert!(encoded.get("tools").is_none());
    let declarations = &encoded["input"][1];
    // Retain the existing canonical tool-schema ordering, not a new SIWC registry.
    assert_eq!(declarations["tools"][1]["name"], "lookup");
    assert_eq!(declarations["tools"][0]["name"], "edit");

    assert_eq!(encoded["input"][3]["call_id"], "call-edit");
    assert_eq!(encoded["input"][4]["call_id"], "call-lookup");
    assert_eq!(encoded["input"][5]["call_id"], "call-edit");
    assert_eq!(
        encoded["input"][5]["output"],
        json!([{"type":"input_text", "text":"edited"}])
    );
    assert_eq!(encoded["input"][6]["call_id"], "call-lookup");
    assert_eq!(
        encoded["input"][6]["output"],
        json!([{"type":"input_text", "text":"found"}])
    );
    assert!(
        body(
            &runner,
            CompletionRequest::builder()
                .messages(vec![message(MessageRole::User, "task")])
                .build()
        )["input"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["type"] != "additional_tools")
    );
}

#[test]
fn siwc_rejects_explicit_parameters_and_all_override_sources_before_io() {
    let (_temp, runner) = fixture();
    let mut temperature = request();
    temperature.temperature = Some(0.1);
    let mut limit = request();
    limit.max_tokens = Some(10);
    for request in [temperature, limit] {
        assert!(
            runner
                .prepare_request_body(request, None, &InvocationPurpose::Completion)
                .is_err()
        );
    }
    let mut overrides = vec![
        json!({"store":true}),
        json!({"stream":false}),
        json!({"input":"not-array"}),
        json!({"input":[]}),
        json!({"tools":[{"type":"tool_search"}]}),
        json!({"tools":[{"type":"image_generation"}]}),
        json!({"instructions":"secret-value"}),
    ];
    for field in [
        "background",
        "conversation",
        "max_output_tokens",
        "max_tool_calls",
        "metadata",
        "moderation",
        "multi_agent",
        "prompt",
        "prompt_cache_options",
        "prompt_cache_retention",
        "safety_identifier",
        "temperature",
        "top_logprobs",
        "top_p",
        "truncation",
        "user",
        "previous_response_id",
        "programmatic_tool_calling",
    ] {
        overrides.push(json!({(field):null}));
    }
    for value in overrides {
        let overlay = value.as_object().unwrap().clone();
        let mut fixed = runner.clone();
        fixed.model.spec.binding.request.body = overlay.clone();
        assert!(
            fixed
                .prepare_request_body(request(), None, &InvocationPurpose::Completion)
                .is_err(),
            "{value}"
        );
        let mut parameter = runner.clone();
        let wire = crate::model::ParameterWire {
            set: overlay
                .into_iter()
                .map(|(path, value)| crate::model::WireAssignment { path, value })
                .collect(),
            remove: vec![],
        };
        parameter.model.spec.parameters = vec![crate::model::ModelParameter {
            candidate_display_names: Default::default(),
            name: "effort".into(),
            label: None,
            default: Some("low".into()),
            candidates: vec!["low".into()],
            wire: std::collections::BTreeMap::from([("low".into(), wire)]),
        }];
        let mut selected = request();
        selected.reasoning = Some(crate::completion::ReasoningConfig {
            effort: Some("low".into()),
            summary: None,
        });
        assert!(
            parameter
                .prepare_request_body(selected, None, &InvocationPurpose::Completion)
                .is_err(),
            "{value}"
        );
    }
    let mut supported = runner.clone();
    supported.model.spec.parameters = vec![crate::model::ModelParameter {
        candidate_display_names: Default::default(),
        name: "effort".into(),
        label: None,
        default: Some("low".into()),
        candidates: vec!["low".into()],
        wire: std::collections::BTreeMap::from([(
            "low".into(),
            crate::model::ParameterWire {
                set: vec![
                    crate::model::WireAssignment {
                        path: "reasoning.effort".into(),
                        value: json!("low"),
                    },
                    crate::model::WireAssignment {
                        path: "store".into(),
                        value: json!(false),
                    },
                    crate::model::WireAssignment {
                        path: "stream".into(),
                        value: json!(true),
                    },
                ],
                remove: vec![],
            },
        )]),
    }];
    let mut selected = request();
    selected.reasoning = Some(crate::completion::ReasoningConfig {
        effort: Some("low".into()),
        summary: None,
    });
    assert_eq!(body(&supported, selected)["reasoning"]["effort"], "low");
}

#[test]
fn siwc_rejects_unsupported_tools_without_downgrading_callers_or_native_history() {
    let (_temp, runner) = fixture();
    let mut unsupported_custom = runner.clone();
    unsupported_custom
        .model
        .spec
        .capabilities
        .tools
        .custom_tools = false;
    unsupported_custom
        .model
        .spec
        .capabilities
        .tools
        .freeform_tools = false;
    let mut selected = request();
    selected.tools = vec![crate::completion::tool_definition_to_spec(
        &pl_agent_tool::ToolDefinition::grammar("edit", "edit", "lark", "start: WORD").unwrap(),
        crate::completion::ToolCallPolicy::DirectOnly,
    )];
    assert!(
        unsupported_custom
            .prepare_request_body(selected, None, &InvocationPurpose::Completion)
            .is_err()
    );
    let mut search_request = request();
    search_request.tools = vec![ToolSpec::WebSearch {
        options: crate::completion::HostedWebSearchOptions::OpenAi {
            external_web_access: false,
            indexed_web_access: None,
            filters: None,
            user_location: None,
            search_context_size: None,
            search_content_types: None,
        },
    }];
    let mut search = runner.clone();
    search.model.spec.capabilities.web_search = true;
    search
        .endpoint
        .service_capabilities
        .web_search
        .hosted_responses = true;
    assert_eq!(
        body(&search, search_request.clone())["tools"][0]["type"],
        "web_search"
    );
    let mut unconfirmed = search.clone();
    unconfirmed.model.spec.capabilities.web_search = false;
    assert!(
        unconfirmed
            .prepare_request_body(search_request, None, &InvocationPurpose::Completion)
            .is_err()
    );
    let mut function_patch = request();
    function_patch.tools = vec![crate::completion::tool_definition_to_spec(
        &pl_agent_tool::ToolDefinition::json("apply_patch", "frozen", json!({"type":"object"}))
            .unwrap(),
        crate::completion::ToolCallPolicy::DirectOnly,
    )];
    let encoded = body(&runner, function_patch);
    assert_eq!(encoded["input"][1]["tools"][0]["type"], "function");
    assert_eq!(
        encoded["input"][1]["tools"][0]["parameters"],
        json!({"type":"object"})
    );
    let mut only_programmatic = crate::completion::tool_definition_to_spec(
        &pl_agent_tool::ToolDefinition::json("p", "p", json!({"type":"object"})).unwrap(),
        crate::completion::ToolCallPolicy::DirectOnly,
    );
    if let ToolSpec::Function {
        allowed_callers, ..
    } = &mut only_programmatic
    {
        *allowed_callers = vec![crate::completion::ToolCallerMode::Programmatic];
    }
    for tool in [ToolSpec::ProgrammaticToolCalling, only_programmatic] {
        let mut selected = request();
        selected.tools = vec![tool];
        assert!(
            runner
                .prepare_request_body(selected, None, &InvocationPurpose::Completion)
                .is_err()
        );
    }
    let mut mixed = crate::completion::tool_definition_to_spec(
        &pl_agent_tool::ToolDefinition::json("mixed", "mixed", json!({"type":"object"}))
            .unwrap()
            .with_output_schema(json!({"type":"string"}))
            .unwrap(),
        crate::completion::ToolCallPolicy::DirectOnly,
    );
    if let ToolSpec::Function {
        allowed_callers, ..
    } = &mut mixed
    {
        *allowed_callers = vec![
            crate::completion::ToolCallerMode::Direct,
            crate::completion::ToolCallerMode::Programmatic,
        ];
    }
    let mut selected = request();
    selected.tools = vec![mixed];
    assert!(
        runner
            .prepare_request_body(selected, None, &InvocationPurpose::Completion)
            .is_err()
    );
    for value in [
        json!({"type":"program","id":"p"}),
        json!({"type":"tool_search_call","id":"s"}),
        json!({"type":"message","role":"system","content":[]}),
        json!({"type":"additional_tools","role":"developer","tools":[]}),
    ] {
        let mut selected = request();
        // Test the opaque input path without introducing a second codec or network bypass.
        selected.input.push(
            crate::completion::ResponsesContextItem {
                kind: crate::completion::ResponsesContextItemKind::Unknown,
                value,
            }
            .into(),
        );
        assert!(
            runner
                .prepare_request_body(selected, None, &InvocationPurpose::Completion)
                .is_err()
        );
    }
    let mut selected = request();
    let reasoning =
        json!({"type":"reasoning","id":"r","encrypted_content":"opaque","status":"completed"});
    selected.input.push(
        crate::completion::ResponsesContextItem {
            kind: crate::completion::ResponsesContextItemKind::Reasoning,
            value: reasoning.clone(),
        }
        .into(),
    );
    let search = json!({"type":"web_search_call","id":"search","status":"completed",
        "action":{"type":"search","query":"rust","sources":[{"url":"https://example.com"}]},
        "results":[{"text":"search result"}]});
    selected.input.push(
        crate::completion::ResponsesContextItem::from_wire(search)
            .unwrap()
            .into(),
    );
    let error = runner
        .prepare_request_body(selected, None, &InvocationPurpose::Completion)
        .err()
        .expect("invalid encrypted reasoning");
    assert!(error.to_string().contains("encrypted reasoning"), "{error}");
}

#[tokio::test]
async fn siwc_thread_keeps_capacity_metadata_but_does_not_invent_an_output_limit() {
    use pl_model_types::{
        context::{ContextContent, ContextRecord, ContextSnapshot, ContextSource},
        model::{Model, ModelRequest, ToolCallMode},
    };
    let (_temp, mut runner) = fixture();
    runner.model.spec.max_output_tokens = Some(4096);
    if let crate::model::ProtocolModel::Responses(options) =
        &mut runner.model.spec.binding.request.protocol
    {
        options.max_tokens_field = crate::model::ResponsesMaxTokensField::MaxOutputTokens;
    }
    let runtime = crate::runtime::ModelRuntime::bind_with_files(
        "wire",
        runner.endpoint.clone(),
        runner.model.clone(),
        &pl_model_openai_wire::OPENAI_WIRE_CODEC,
        pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
        &pl_model_openai_wire::files::OpenAiFiles::new(),
    )
    .unwrap();
    assert_eq!(runtime.model().spec.max_output_tokens, Some(4096));
    let model = crate::runtime::ThreadModel::new(runtime, None);
    let mut session = model.open_session().await.unwrap();
    let prepared = session
        .prepare(ModelRequest {
            cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("t"),
            thread_id: "t".into(),
            turn_id: "turn".into(),
            attempt_id: "a".into(),
            context: ContextSnapshot {
                revision: 1,
                records: vec![ContextRecord {
                    tool_data: Default::default(),
                    id: "u".into(),
                    turn_id: None,
                    source: ContextSource::User,
                    content: vec![ContextContent::Text {
                        text: "task".into(),
                    }],
                    tool_calls: vec![],
                }]
                .into(),
            },
            tools: vec![].into(),
            tool_call_mode: ToolCallMode::Parallel,
            solo_tool_ids: Default::default(),
            committed_private_context: None,
            resources: None,
            cancellation: Default::default(),
            stream: None,
        })
        .await
        .unwrap();
    let metadata: serde_json::Value =
        serde_json::from_str(prepared.request_metadata().unwrap().content()).unwrap();
    assert_eq!(metadata["maxTokens"], serde_json::Value::Null);
    // Preparing must not poll the operation or access the protected storage.
    drop(prepared);
    session.close().await.unwrap();
}

#[test]
fn siwc_uses_public_responses_without_private_defaults() {
    let (_temp, runner) = fixture();
    let mut req = request();
    req.parallel_tool_calls = true;
    req.reasoning = Some(crate::completion::ReasoningConfig {
        effort: None,
        summary: Some(crate::completion::ReasoningSummary::Auto),
    });
    let (prepared, _) = runner
        .prepare_request_body(req.clone(), None, &InvocationPurpose::Completion)
        .unwrap();
    assert_eq!(runner.endpoint.base_url, "https://api.openai.com/v1");
    assert_eq!(
        runner.active_transport(&ModelSession::default(), &InvocationPurpose::Completion),
        crate::protocol::ConnectionMode::WebSocket
    );
    let prepared = prepared.request;
    assert_eq!(prepared.path_and_query, "/responses");
    assert!(prepared.extra_headers.is_empty());
    assert_eq!(prepared.body["model"], "fixture-model");
    assert_eq!(prepared.body["stream"], true);
    assert_eq!(prepared.body["store"], false);
    assert_eq!(prepared.body["parallel_tool_calls"], true);
    assert_eq!(prepared.body["reasoning"]["summary"], "auto");
    assert!(prepared.body["reasoning"].get("context").is_none());
    assert!(prepared.body.get("text").is_none());
    assert!(prepared.body.get("previous_response_id").is_none());

    let (_temp, api) = fixture_for(false);
    let standard = body(&api, req);
    assert_eq!(standard["reasoning"]["summary"], "auto");
    assert_eq!(standard["parallel_tool_calls"], true);
}

#[tokio::test]
async fn siwc_direct_completion_rejects_route_overrides_before_credential_io() {
    use crate::protocol::{FileUploadCapability, ImageGenerationCapabilities};

    let (_temp, runner) = fixture();
    for (label, invalid) in [
        ("base URL", {
            let mut invalid = runner.clone();
            invalid.endpoint.base_url = "http://127.0.0.1:1/v1".into();
            invalid
        }),
        ("Authorization", {
            let mut invalid = runner.clone();
            invalid.model.spec.binding.request.headers =
                [("aUtHoRiZaTiOn".into(), "Bearer override".into())].into();
            invalid
        }),
        ("files", {
            let mut invalid = runner.clone();
            invalid.endpoint.service_capabilities.files =
                FileUploadCapability::from_static("fixture-upload");
            invalid
        }),
        ("image_generation", {
            let mut invalid = runner.clone();
            invalid.endpoint.service_capabilities.image_generation =
                Some(ImageGenerationCapabilities::openai_images());
            invalid
        }),
        ("programmatic_tool_calling", {
            let mut invalid = runner.clone();
            invalid
                .endpoint
                .service_capabilities
                .responses_tools
                .programmatic_tool_calling = true;
            invalid
        }),
        ("model override", {
            let mut invalid = runner.clone();
            invalid.model.spec.binding.request.api_model = Some("outside-catalog".into());
            invalid
        }),
    ] {
        let error = invalid
            .complete(
                request(),
                ModelInvocationContext::new(ModelSession::default()),
            )
            .await
            .expect_err(label);
        assert!(
            matches!(error.source.as_ref(), PureError::ConfigError(_)),
            "{label}: {error}"
        );
        assert!(error.settlements.is_empty(), "{label}");
    }
    runner
        .endpoint
        .chatgpt_subscription()
        .unwrap()
        .invalidate_catalog();
    let error = runner
        .complete(
            request(),
            ModelInvocationContext::new(ModelSession::default()),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("current official catalog"),
        "{error}"
    );
    assert!(error.settlements.is_empty());
}

#[test]
fn responses_compaction_follows_the_same_policy_for_both_credentials() {
    use crate::config::{RemoteCompactionPolicy as Policy, resolve_compaction_mode};
    for subscription in [true, false] {
        let (_temp, runtime) = fixture_for(subscription);
        assert!(runtime.compaction().is_some());
        for (policy, native) in [
            (Policy::Auto, true),
            (Policy::Disabled, false),
            (Policy::Enabled, true),
        ] {
            let mut route = resolved_route(&runtime);
            route.remote_compaction_policy = policy;
            route.compaction_mode = resolve_compaction_mode(
                policy,
                route.model.spec.binding.api(),
                route.endpoint.service_capabilities.remote_compaction,
            );
            let bound = ModelRuntime::bind_route_with_files(
                route,
                &pl_model_openai_wire::OPENAI_WIRE_CODEC,
                pl_model_openai::adapter::ADAPTER.error_policy,
                &pl_model_openai_wire::files::OpenAiFiles::new(),
            )
            .unwrap();
            assert_eq!(bound.compaction().is_some(), native);
        }
    }
}

fn resolved_route(runtime: &ModelRuntime) -> crate::config::ResolvedModelRoute {
    crate::config::ResolvedModelRoute {
        billing_context: runtime.billing_context.clone(),
        role: crate::config::AgentRoleId::new("main").unwrap(),
        account_id: crate::config::AccountId::new(runtime.account_id.as_str()).unwrap(),
        endpoint: runtime.endpoint.clone(),
        model: runtime.model.clone(),
        context: runtime.context().clone(),
        effort: None,
        service_tier: None,
        response_idle_timeout: runtime.response_idle_timeout,
        remote_compaction_policy: runtime.remote_compaction_policy,
        compaction_mode: runtime.compaction_mode,
    }
}

#[test]
fn host_call_omits_max_tokens_on_chatgpt_subscription_routes() {
    for (subscription, expected) in [(true, None), (false, Some(16_384))] {
        let (_temp, mut runtime) = fixture_for(subscription);
        runtime.model.spec.max_output_tokens = Some(16_384);
        let route = resolved_route(&runtime);
        assert_eq!(
            crate::runtime::ModelTurnRequest::from_route(&route).max_tokens(),
            expected
        );
    }
}
