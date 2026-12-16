//! Loopback transport through the real production host bindings and provider clients.
use crate::binding_host as host;
use any_agent::{
    context::OpaquePayload,
    model::DynModelSession,
    thread::{AgentHost, ToolOutcome},
    tool::opaque::CallContext,
};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::IntoResponse,
};
use pl_agent_tool::Tool;
use pl_model::{
    config::{AccountConfig, AccountId, AgentModelConfig, AgentRoleId, ModelRouteConfig},
    model::ModelDefinition,
};
use pl_model_openai_deepseek::tools::ToolsError;
use pl_tool::{binding::prepare_native_tool, lua::LuaTool, search::*};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn context() -> CallContext {
    CallContext {
        thread_id: "search-host".into(),
        turn_id: "turn".into(),
        call_id: "call".into(),
        cancellation: Default::default(),
        extensions: Default::default(),
        catalog: Arc::from([]),
        extension_sequence: 0,
        grant: Default::default(),
        context: Default::default(),
        history_fence: 0,
        model_projection: None,
        tasks: None,
    }
}
#[derive(Clone, Default)]
struct StateData(Arc<Mutex<Vec<(String, Value)>>>);
struct Server {
    url: String,
    state: StateData,
    task: tokio::task::JoinHandle<()>,
}
impl Server {
    async fn start() -> Self {
        async fn respond(
            State(state): State<StateData>,
            uri: Uri,
            headers: HeaderMap,
            Json(body): Json<Value>,
        ) -> impl IntoResponse {
            assert_eq!(headers["authorization"], "Bearer fixture-key");
            state
                .0
                .lock()
                .unwrap()
                .push((uri.path().into(), body.clone()));
            match uri.path() {
                "/alpha/search" if body["commands"]["open"].is_array() => {
                    let previous_search = state.0.lock().unwrap().iter().any(|(_, previous)| {
                        previous["id"] == body["id"]
                            && previous["commands"]["search_query"].is_array()
                    });
                    if previous_search {
                        (
                            StatusCode::OK,
                            Json(json!({"output":"opened search result"})),
                        )
                    } else {
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error":"invalid ref_id"})),
                        )
                    }
                }
                "/alpha/search" => (
                    StatusCode::OK,
                    Json(json!({"output":"search body","encrypted_output":"opaque","results":[]})),
                ),
                "/v1/tools/search" if body["query"] == "failure" => (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({"error":{"message":"fixture failure"},"observation":"retained"})),
                ),
                "/v1/tools/search" => (
                    StatusCode::OK,
                    Json(
                        json!({"results":[{"url":"https://example.org/","title":"Source","snippet":"excerpt","date":"2026-01-01"}]}),
                    ),
                ),
                "/v1/tools/fetch" => (
                    StatusCode::OK,
                    Json(json!({"content":"fetched body","title":"Page"})),
                ),
                _ => panic!("unexpected endpoint {uri}"),
            }
        }
        let state = StateData::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(respond).with_state(state.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self { url, state, task }
    }
    async fn close(self) {
        self.task.abort();
        assert!(self.task.await.unwrap_err().is_cancelled());
    }
}
fn args(value: Value) -> OpaquePayload {
    OpaquePayload::new("application/json", 1, value.to_string()).unwrap()
}

fn program_call(code: &str, args: Value) -> (String, String) {
    (
        "run_code".into(),
        format!(
            "--! wake_ms=-1\n{}",
            pl_provider_fixture::source_with_args(code, &args)
        ),
    )
}
#[tokio::test]
async fn standalone_search_host_preserves_frozen_options_commands_and_payload() {
    let server = Server::start().await;
    let client = WebSearchClient::new(&SearchEndpoint {
        base_url: server.url.clone(),
        bearer_token: Some("fixture-key".into()),
        http_headers: None,
    })
    .unwrap();
    let options = ThreadSearchOptions {
        model: "search-model".into(),
        settings: SearchSettings {
            user_location: None,
            search_context_size: None,
            filters: None,
            allowed_callers: vec![pl_model_openai::search::SearchAllowedCaller::Direct],
            external_web_access: pl_model_openai::search::ExternalWebAccess::Boolean(false),
        },
        max_output_tokens: Some(512),
    };
    let tool = prepare_native_tool()
        .unwrap()
        .attach(ThreadWebSearchTool::new(client, options));
    let output = tool.execute(args(json!({"search_query":[{"q":"question"}],"find":[{"ref_id":"page","pattern":"text"}]})), context()).await.unwrap();

    assert_eq!(output.details().unwrap()["providerState"], "opaque");
    assert!(output.data().unwrap().get("encrypted_output").is_none());
    let mut follow_up = context();
    follow_up.turn_id = "next-turn".into();
    follow_up.call_id = "open-call".into();
    let output = tool
        .execute(args(json!({"open":[{"ref_id":"turn0search0"}]})), follow_up)
        .await
        .unwrap();
    assert_eq!(
        output.data().unwrap().clone()["output"],
        "opened search result"
    );
    let requests = server.state.0.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].1["id"], "search-host");
    assert_eq!(requests[1].1["id"], requests[0].1["id"]);
    assert_eq!(requests[0].1["model"], "search-model");
    assert_eq!(requests[0].1["max_output_tokens"], 512);
    assert_eq!(requests[0].1["commands"]["find"][0]["pattern"], "text");
    assert_eq!(requests[0].1["settings"]["external_web_access"], false);
    server.close().await;
}

#[tokio::test]
async fn standalone_openai_search_sends_the_current_gpt_model_or_luna() {
    let server = Server::start().await;
    let openai_account = |models| {
        let mut endpoint = pl_model_openai::endpoint::endpoint(Some(server.url.clone()));
        endpoint.bearer_token = Some("fixture-key".into());
        AccountConfig::from_explicit_models(endpoint, models)
    };
    let fallback_id = AccountId::new("a-search").unwrap();
    let current_id = AccountId::new("b-conversation").unwrap();
    let external_id = AccountId::new("c-compatible").unwrap();
    let mut gpt = ModelDefinition::compatible("gpt-6.1-sol");
    gpt.extra.capabilities.tools.function_calling = true;
    let mut alias = ModelDefinition::compatible("custom-alias");
    alias.extra.binding.request.api_model = Some("gpt-6.2-sol".into());
    alias.extra.capabilities.tools.function_calling = true;
    let mut other = ModelDefinition::compatible("other-gpt-model");
    other.extra.capabilities.tools.function_calling = true;
    let models = AgentModelConfig {
        accounts: [
            (
                fallback_id.clone(),
                openai_account(vec![ModelDefinition::compatible("gpt-6-sol")]),
            ),
            (current_id.clone(), openai_account(vec![gpt, alias])),
            (
                external_id.clone(),
                AccountConfig::from_explicit_models(
                    pl_model_openai::endpoint::compatible_endpoint("compatible", &server.url),
                    vec![other],
                ),
            ),
        ]
        .into(),
        routes: Default::default(),
    };
    let config = WebSearchConfig::default();
    let deepseek = WebSearchDeepSeekOptions::default();
    let default = plan_web_search_services(&models, &config, &deepseek)
        .unwrap()
        .openai
        .resolution;
    assert_eq!(default.model_id.as_deref(), Some("gpt-6-luna"));
    assert_eq!(default.account_id.as_ref(), Some(&fallback_id));

    let cases = [
        (&current_id, "gpt-6.1-sol", &current_id, "gpt-6.1-sol"),
        (&current_id, "custom-alias", &current_id, "gpt-6.2-sol"),
        (&external_id, "other-gpt-model", &fallback_id, "gpt-6-luna"),
    ];
    for (account_id, model_id, search_account, search_model) in cases {
        let route = models
            .resolve_route(
                AgentRoleId::new("executor").unwrap(),
                &ModelRouteConfig {
                    account_id: account_id.clone(),
                    model_id: model_id.into(),
                    effort: None,
                },
            )
            .unwrap();
        let plan = plan_web_searches(&models, &route, &config, &deepseek).unwrap();
        assert_eq!(
            plan.openai.resolution.account_id.as_ref(),
            Some(search_account)
        );
        assert_eq!(
            plan.openai.resolution.model_id.as_deref(),
            Some(search_model)
        );
        let binding = plan.build_thread(&config).unwrap();
        let thread = AgentHost::start(
            model_id.into(),
            DynModelSession::new(host::Calls {
                calls: [
                    ("api".into(), json!({"query":"weather"}).to_string()),
                    program_call(
                        "return tools.web_search(args).output",
                        json!({"weather":[{"location":"济南"}]}),
                    ),
                ]
                .into(),
                requests: Default::default(),
            }),
        )
        .unwrap();
        thread
            .register_tools(host::native_tools(LuaTool::new(), binding.tools))
            .await
            .unwrap();
        thread.run_turn(host::turn("weather")).await.unwrap();
        let effects = thread.effects().await.unwrap();
        thread.close().await.unwrap();
        let discovery = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .find(|delivery| delivery.tool_id == "api")
            .expect("weather discovery");
        assert_eq!(
            discovery.output.data().unwrap()["tools"][0]["id"],
            "web_search"
        );
        let program = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .find(|delivery| delivery.tool_id == "run_code")
            .expect("search program terminal result");
        assert!(matches!(program.outcome, ToolOutcome::Succeeded));
        assert_eq!(program.output.data().unwrap()["output"], "search body");
        let requests = std::mem::take(&mut *server.state.0.lock().unwrap());
        let [(endpoint, request)] = requests.as_slice() else {
            panic!("expected one real search request: {requests:?}");
        };
        assert_eq!(endpoint, "/alpha/search");
        assert_eq!(
            request["model"], search_model,
            "conversation model {model_id}"
        );
        assert_eq!(request["commands"]["weather"][0]["location"], "济南");
    }
    server.close().await;
}

#[tokio::test]
async fn deepseek_hosts_keep_real_client_wire_sources_and_observed_failures() {
    let server = Server::start().await;
    let mut endpoint = pl_model::protocol::providers::deepseek::endpoint(Some(server.url.clone()));
    endpoint.bearer_token = Some("fixture-key".into());
    endpoint.service_capabilities.web_search.standalone =
        Some(pl_model::protocol::providers::deepseek::SEARCH_DIALECT);
    let account_id = AccountId::new("deepseek-search").unwrap();
    let mut model = ModelDefinition::compatible("deepseek-v4-flash");
    model.extra.capabilities.tools.function_calling = true;
    let models = AgentModelConfig {
        accounts: [(
            account_id.clone(),
            AccountConfig::from_explicit_models(endpoint, vec![model]),
        )]
        .into(),
        routes: Default::default(),
    };
    let route = models
        .resolve_route(
            AgentRoleId::new("executor").unwrap(),
            &ModelRouteConfig {
                account_id,
                model_id: "deepseek-v4-flash".into(),
                effort: None,
            },
        )
        .unwrap();
    let config = WebSearchConfig::default();
    let plan = plan_web_searches(
        &models,
        &route,
        &config,
        &WebSearchDeepSeekOptions::default(),
    )
    .unwrap();
    assert_eq!(
        plan.deepseek.resolution.path,
        Some(WebSearchPath::Standalone)
    );
    let binding = plan.build_thread(&config).unwrap();
    let thread = AgentHost::start(
        "search-host".into(),
        DynModelSession::new(host::Calls {
            calls: [
                program_call("return tools.deepseek_web_search(args).responses[1].sources[1].title",
                    json!({"queries":["question","question"]})),
                program_call(
                    "local ok, err = pcall(tools.deepseek_web_search, args); assert(not ok and err.output and err.output.responses[1]); return 'observed failure'",
                    json!({"queries":["failure"]})),
                program_call("return tools.deepseek_web_fetch(args).content",
                    json!({"url":"https://example.org/"})),
            ].into(),
            requests: Default::default(),
        }),
    )
    .unwrap();
    thread
        .register_tools(host::native_tools(LuaTool::new(), binding.tools))
        .await
        .unwrap();
    thread
        .run_turn(host::turn("deepseek-search"))
        .await
        .unwrap();
    let effects = thread.effects().await.unwrap();
    thread.close().await.unwrap();
    let deliveries: Vec<_> = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .collect();
    let [success, failure]: [_; 2] = deliveries
        .iter()
        .copied()
        .filter(|delivery| delivery.tool_id == "deepseek_web_search")
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert!(matches!(success.outcome, ToolOutcome::Succeeded));
    let value = success.output.data().unwrap();
    assert_eq!(value["queries"], json!(["question"]));
    let source = &value["responses"][0]["sources"][0];
    assert_eq!(source["publishedAt"], "2026-01-01");
    assert_eq!(source["url"], "https://example.org/");
    assert_eq!(source["title"], "Source");
    let ToolOutcome::Failed(error) = &failure.outcome else {
        panic!("provider failure became success")
    };
    assert!(matches!(
        error.source.downcast_ref::<ToolsError>(),
        Some(ToolsError::HttpStatus { status: 502, .. })
    ));
    assert_eq!(
        failure.output.details().unwrap()["rawResponses"][0]["observation"],
        "retained"
    );
    assert!(
        failure.output.data().unwrap()["responses"][0]
            .get("rawResponse")
            .is_none()
    );
    let programs: Vec<_> = deliveries
        .iter()
        .copied()
        .filter(|delivery| delivery.tool_id == "run_code")
        .collect();
    assert_eq!(programs.len(), 3);
    for (program, expected) in
        programs
            .into_iter()
            .zip(["Source", "observed failure", "fetched body"])
    {
        assert!(
            matches!(program.outcome, ToolOutcome::Succeeded),
            "{program:?}"
        );
        assert_eq!(program.output.data().unwrap()["output"], expected);
    }
    let requests = server.state.0.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].0, "/v1/tools/search");
    assert_eq!(
        requests[0].1,
        json!({"query":"question","count":10,"need_content":false})
    );
    assert_eq!(
        requests[1],
        (
            "/v1/tools/search".into(),
            json!({"query":"failure","count":10,"need_content":false})
        )
    );
    assert_eq!(requests[2].0, "/v1/tools/fetch");
    assert_eq!(requests[2].1, json!({"url":"https://example.org/"}));
    server.close().await;
}
