use pl_model::{
    completion::{CompletionRequest, CompletionTraceContext, Message, MessageContent, MessageRole},
    config::{AccountId, AgentRoleId, ResolvedModelRoute},
    model::{ModelDefinition, ModelTransportProfile},
    protocol::PromptCacheDialect,
    runtime::{
        ModelInvocationContext, ModelSession, ModelTurnOptions, ModelTurnRequest, PromptCacheScope,
    },
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};

#[test]
fn openai_gateway_defaults_follow_the_wire_api_and_respect_explicit_opt_out() {
    use pl_model::config::{AccountConfig, AccountTemplateId};
    use pl_model::protocol::providers::openai;

    let url = "https://gateway.invalid/v1";
    for (template, endpoint) in [
        ("openai", openai::endpoint(Some(url.into()))),
        (
            "openai-compatible",
            openai::compatible_endpoint("gateway", url),
        ),
    ] {
        let mut account = AccountConfig::from_explicit_models(endpoint.clone(), vec![])
            .with_template(AccountTemplateId::new(template).unwrap());
        let mut resolved = endpoint;
        resolved.service_capabilities = account.service_capabilities().unwrap();
        let mut model = ModelDefinition::compatible("gateway-model");
        for (transport, expected) in [
            (ModelTransportProfile::responses_http(), true),
            (ModelTransportProfile::responses_websocket(), true),
            (ModelTransportProfile::chat_completions_http(), false),
        ] {
            model.extra.binding.set_transport(transport);
            assert_eq!(
                resolved
                    .effective_prompt_cache_policy(&model)
                    .uses_prompt_cache_key(),
                expected,
                "{template}"
            );
        }
        account.template = None;
        assert_eq!(
            account.service_capabilities().unwrap().prompt_cache.dialect,
            PromptCacheDialect::ExplicitKey
        );
        for declaration in [
            serde_json::json!({"source": "explicit"}),
            serde_json::json!({"source": "explicit", "prompt_cache": {"dialect": "none"}}),
        ] {
            account.capabilities = serde_json::from_value(declaration).unwrap();
            assert_eq!(
                account.service_capabilities().unwrap().prompt_cache.dialect,
                PromptCacheDialect::None
            );
        }
    }
}

fn request() -> CompletionRequest {
    CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::text("cache scope"),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }])
        .build()
}

#[test]
fn persisted_route_identity_is_unchanged_by_the_wire_key_format() {
    let binding = pl_model::runtime::ModelCallBinding {
        account_id: "account-a".into(),
        model_id: "model-a".into(),
        protocol: pl_model::protocol::providers::openai::COMPATIBLE_ID,
        wire_api: pl_model::protocol::WireApi::Responses,
        isolation: "binding-fixture".into(),
        purpose: "turn".into(),
        context_window: None,
        max_context_window: None,
        auto_compact_limit: None,
    };
    // Frozen before this refactor: history provenance must retain its exact persisted value.
    assert_eq!(
        binding.route_identity(),
        "pl:dcb4f9186d00ef89833781d7c25807d687d54874d1dcfdb93ca8e44fe2f5d408"
    );
}

#[tokio::test]
async fn cache_scopes_isolate_agents_accounts_models_and_auxiliary_work_on_the_wire() {
    let cases = [
        ("account-a", "model-a", "root-a", None, false, None),
        ("account-a", "model-a", "root-a", None, true, None),
        ("account-a", "model-a", "child-a", None, false, None),
        ("account-a", "model-a", "child-b", None, false, None),
        ("account-a", "model-a", "root-b", None, false, None),
        ("account-b", "model-a", "root-a", None, false, None),
        ("account-a", "model-b", "root-a", None, false, None),
        ("account-a", "model-a", "root-a", Some("title"), false, None),
        (
            "account-a",
            "model-a",
            "root-a",
            Some("tool-review"),
            false,
            None,
        ),
        ("account-a", "model-a", "root-a", Some("title"), true, None),
        (
            "account-a",
            "model-a",
            "root-a",
            None,
            false,
            Some(PromptCacheDialect::None),
        ),
        (
            "account-a",
            "model-a",
            "root-a",
            None,
            true,
            Some(PromptCacheDialect::ImplicitPrefix),
        ),
    ];
    let fixture = FixtureServer::start(
        cases
            .iter()
            .enumerate()
            .map(|(index, case)| {
                Step::prompt(
                    if case.4 {
                        Protocol::ResponsesWebSocket
                    } else {
                        Protocol::ResponsesHttp
                    },
                    "cache scope",
                    index,
                    if case.4 {
                        Reply::WebSocket(responses_text(
                            "done",
                            &format!("response-{index}"),
                            case.1,
                        ))
                    } else {
                        Reply::Sse(responses_text("done", &format!("response-{index}"), case.1))
                    },
                )
            })
            .collect(),
    )
    .await
    .unwrap();
    for (index, (account, model, thread, purpose, websocket, dialect)) in
        cases.into_iter().enumerate()
    {
        let mut endpoint = pl_model::protocol::providers::openai::compatible_endpoint(
            format!("display-{index}"),
            fixture.base_url(),
        );
        if let Some(dialect) = dialect {
            endpoint.service_capabilities.prompt_cache.dialect = dialect;
        }
        let mut info = ModelDefinition::compatible(model);
        info.extra.binding.set_transport(if websocket {
            ModelTransportProfile::responses_websocket()
        } else {
            ModelTransportProfile::responses_http()
        });
        let route = ResolvedModelRoute {
            service_tier: None,
            response_idle_timeout: pl_model::config::DEFAULT_RESPONSE_IDLE_TIMEOUT,
            remote_compaction_policy: pl_model::config::RemoteCompactionPolicy::Auto,
            compaction_mode: pl_model::config::ResolvedCompactionMode::TextSummary,
            account_id: AccountId::new(account).unwrap(),
            role: AgentRoleId::new("cache-test").unwrap(),
            context: info.resolve_context(
                None,
                pl_model::model::AutoCompactDefaultPolicy::UnbundledOrManual,
            ),
            model: info,
            endpoint,
            billing_context: pl_model::model::BillingContext {
                account_id: AccountId::new("account").unwrap(),
                account_model_id: None,
                model_identity: pl_model::model::CanonicalModelId::new("unresolved", "model")
                    .unwrap(),
                started_at: 0,
                service_tier: None,
                standard_tariffs: Vec::new(),
                billing_policy: pl_model::model::BillingPolicy::NoCharge,
            },
            effort: None,
        };
        let runtime = pl_model::runtime::from_route(&route).unwrap();
        let scope = purpose.map_or_else(
            || PromptCacheScope::conversation(pl_model::runtime::CacheScopeId::for_thread(thread)),
            |purpose| PromptCacheScope::auxiliary(thread, purpose),
        );
        let physical = ModelSession::default();
        let trace = CompletionTraceContext {
            session_id: thread.into(),
            turn_id: format!("turn-{index}"),
            inference_id: format!("attempt-{index}"),
        };
        let text = if purpose.is_some() {
            pl_model::runtime::turn_client_from_route(&route)
                .unwrap()
                .complete_text(
                    &request().input,
                    ModelTurnRequest::new(),
                    ModelTurnOptions::default()
                        .with_session(physical.clone())
                        .with_prompt_cache_scope(scope)
                        .with_trace_metadata(trace),
                )
                .await
                .unwrap()
        } else {
            let invocation = ModelInvocationContext::new(physical.clone())
                .with_prompt_cache_scope(scope)
                .with_trace_metadata(trace);
            runtime
                .complete(request(), invocation)
                .await
                .unwrap_or_else(|error| {
                    panic!("case {index}: {error}; requests: {:?}", fixture.recorded())
                })
                .content
                .unwrap()
        };
        physical.close().await.unwrap();
        assert_eq!(text, "done");
    }
    let records = fixture.finish().await.unwrap();
    let keys = records
        .iter()
        .map(|r| r.body.get("prompt_cache_key").and_then(|v| v.as_str()))
        .collect::<Vec<_>>();
    assert!(keys[..10].iter().all(|key| key.is_some()));
    assert!(keys[..10].iter().all(|key| key.unwrap().len() == 64));
    assert_eq!(
        keys[0], keys[1],
        "transport, trace IDs and display names do not rotate affinity"
    );
    assert_eq!(
        keys[7], keys[9],
        "auxiliary scopes also survive transport changes"
    );
    let distinct = [0, 2, 3, 4, 5, 6, 7, 8]
        .map(|i| keys[i].unwrap())
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(distinct.len(), 8);
    assert!(
        keys[10..].iter().all(|key| key.is_none()),
        "unsupported and implicit endpoints omit the hint"
    );
}

#[test]
fn affinity_defaults_follow_provider_and_protocol_and_respect_overrides() {
    use pl_model::model::{ModelProtocolOptions, SessionAffinityFormat};
    use pl_model::protocol::providers::{deepseek, glm, mimo, minimax, openai, xai};

    let gateway = |url: &str| openai::compatible_endpoint("gateway", url);
    let mut model = ModelDefinition::compatible("model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::chat_completions_http());
    for endpoint in [
        openai::endpoint(None),
        gateway("https://proxy.example/v1/openrouter.ai"),
        deepseek::endpoint(None),
        glm::endpoint(None),
        glm::coding_plan_endpoint(None),
        minimax::Region::Global.endpoint(),
        minimax::Region::China.endpoint(),
        mimo::endpoint("MiMo", "https://api.xiaomimimo.com/v1"),
    ] {
        assert!(
            endpoint.session_affinity_headers(&model).is_empty(),
            "{}",
            endpoint.name
        );
    }
    let router = gateway("https://openrouter.ai/api/v1");
    assert_eq!(router.session_affinity_headers(&model), ["x-session-id"]);
    let chat = ["session_id", "x-client-request-id", "x-session-affinity"];
    for url in [
        "https://api.fireworks.ai/inference/v1",
        "https://inference.baseten.co/v1",
        "https://gateway.ai.cloudflare.com/v1/account/gateway/compat",
        "https://api.cloudflare.com/client/v4/accounts/test/ai/v1",
    ] {
        assert_eq!(gateway(url).session_affinity_headers(&model), chat);
    }
    let ModelProtocolOptions::ChatCompletions(options) = &mut model.extra.binding.request.protocol
    else {
        unreachable!()
    };
    options.send_session_affinity_headers = Some(false);
    assert!(router.session_affinity_headers(&model).is_empty());

    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    assert_eq!(router.session_affinity_headers(&model), ["x-session-id"]);
    assert_eq!(
        gateway("https://opencode.ai/zen/v1").session_affinity_headers(&model),
        ["x-client-request-id"]
    );
    assert!(
        deepseek::endpoint(None)
            .session_affinity_headers(&model)
            .is_empty()
    );
    assert!(
        xai::endpoint(Some("https://custom.example".into()))
            .session_affinity_headers(&model)
            .is_empty()
    );
    for endpoint in [
        xai::endpoint(None),
        openai::endpoint(None),
        gateway("https://proxy.example/v1"),
    ] {
        assert_eq!(
            endpoint.session_affinity_headers(&model),
            ["session-id", "x-client-request-id"]
        );
    }
    let ModelProtocolOptions::Responses(options) = &mut model.extra.binding.request.protocol else {
        unreachable!()
    };
    options.session_affinity_format = Some(SessionAffinityFormat::OpenAiNoSession);
    assert_eq!(
        router.session_affinity_headers(&model),
        ["x-client-request-id"]
    );
}
