//! Discovery contract through public API and real localhost HTTP. No live credentials or catalog mirror.
use pl_model::{
    config::{
        AccountConfig, AccountId, AgentModelConfig, AgentRoleId, ModelCatalogId,
        ModelRouteAvailability, ModelRouteConfig, ReasoningEffort, model_descriptor,
    },
    model::{
        ModelDefinition, ModelMetadataField, ModelModality, ModelPricing, ModelTransportProfile,
        ModelType, ModelTypeExclusion, bundled_model_definition,
    },
    protocol::{
        ConnectionMode, ProtocolId,
        discovery::{
            ModelCatalogQuery, ModelCatalogQueryCache, ModelCatalogQueryError,
            ModelCatalogQueryResult,
        },
    },
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

struct Server {
    url: String,
    task: JoinHandle<Vec<String>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Server {
    async fn responses(responses: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).await.unwrap();
                    bytes.push(byte[0]);
                    assert!(bytes.len() < 16_384);
                }
                requests.push(String::from_utf8(bytes).unwrap());
                // An oversized client can close before the fixture finishes writing.
                let _ = socket.write_all(response.as_bytes()).await;
            }
            requests
        });
        Self { url, task }
    }
    async fn json(body: Value) -> Self {
        Self::responses(vec![http(200, "", &body.to_string())]).await
    }
    async fn finish(mut self) -> Vec<String> {
        tokio::time::timeout(Duration::from_secs(5), &mut self.task)
            .await
            .unwrap()
            .unwrap()
    }
}
fn http(status: u16, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    )
}
fn provider(url: &str, adapter: ProtocolId) -> AccountConfig {
    let (endpoint, id) = match adapter.as_str() {
        "open_ai" => (
            pl_model::protocol::providers::openai::endpoint(Some(url.into())),
            "openai",
        ),
        "deep_seek" => (
            pl_model::protocol::providers::deepseek::endpoint(Some(url.into())),
            "deepseek",
        ),
        "xai" => (
            pl_model::protocol::providers::xai::endpoint(Some(url.into())),
            "xai",
        ),
        "mi_mo" => (
            pl_model::protocol::providers::mimo::endpoint("MiMo API", url),
            "mimo",
        ),
        _ => unreachable!(),
    };
    AccountConfig::from_bundled_catalog(endpoint, ModelCatalogId::new(id).unwrap(), Vec::new())
}
fn updated(result: ModelCatalogQueryResult) -> Vec<ModelDefinition> {
    match result {
        ModelCatalogQueryResult::Updated { models, .. } => models,
        _ => panic!("expected updated catalog"),
    }
}
fn cached_model(model_id: &str, adapter: ProtocolId) -> ModelDefinition {
    let mut model = ModelDefinition::compatible(model_id);
    model.base.context_window = None;
    model.extra.max_output_tokens = None;
    model
        .extra
        .binding
        .set_transport(if adapter == pl_model::protocol::providers::openai::ID {
            ModelTransportProfile::responses_websocket()
        } else {
            ModelTransportProfile::responses_http()
        });
    model
}
async fn discover(body: Value, adapter: ProtocolId) -> Vec<ModelDefinition> {
    let server = Server::json(body).await;
    let query = ModelCatalogQuery::for_account(&provider(&server.url, adapter)).unwrap();
    let result = updated(query.execute(None).await.unwrap());
    server.finish().await;
    result
}

fn accept_observation(provider: &mut AccountConfig, mut models: Vec<ModelDefinition>, order: u64) {
    for model in &mut models {
        if let Some(observation) = &mut model.observation {
            observation.commit(order);
        }
    }
    provider.set_model_catalog_overlay(models).unwrap();
}

#[tokio::test]
async fn online_catalog_base_instructions_stay_out_of_routes_after_fetch_and_cache_reload() {
    let model_id = "future-online-model";
    let messages = json!({"provider_hint":{"variant":"compact"}});
    let models = discover(
        json!({"models":[{
            "slug": model_id,
            "display_name": "Provider alias",
            "context_window": 64_000,
            "input_modalities": ["text", "image"],
            "model_messages": {
                "instructions_template": "untrusted HTTP instructions",
                "provider_hint": messages["provider_hint"],
            },
        }]}),
        pl_model::protocol::providers::openai::ID,
    )
    .await;
    let cached_models = serde_json::from_slice(&serde_json::to_vec(&models).unwrap()).unwrap();
    for (source, models) in [("HTTP", models), ("reloaded cache", cached_models)] {
        let mut account = provider(
            "http://127.0.0.1:1",
            pl_model::protocol::providers::openai::ID,
        );
        accept_observation(&mut account, models, 1);
        let account_id = AccountId::new("online").unwrap();
        let role = AgentRoleId::new("test").unwrap();
        let mut config = AgentModelConfig {
            accounts: [(account_id.clone(), account)].into(),
            routes: [(
                role.clone(),
                ModelRouteConfig {
                    account_id,
                    model_id: model_id.into(),
                    effort: None,
                },
            )]
            .into(),
        };
        for reconciled in [false, true] {
            if reconciled {
                config.reconcile_model_catalog().unwrap();
            }
            let model = config.resolve(&role).unwrap().model;
            assert_eq!(
                model.base.model_messages.instructions_template, "",
                "{source}, reconciled={reconciled}"
            );
            assert_eq!(json!(model.base.model_messages.fields), messages);
            assert_eq!(model.base.display_name, "Provider alias");
            assert_eq!(model.base.context_window, Some(64_000));
            assert!(
                model
                    .extra
                    .capabilities
                    .supports_input_modality(ModelModality::Image)
            );
        }
    }
}

#[test]
fn legacy_cached_base_instructions_yield_to_explicit_local_template() {
    let model_id = "local-model";
    let mut local = cached_model(model_id, pl_model::protocol::providers::openai::ID);
    local.base.model_messages.instructions_template = "trusted local instructions".into();
    let mut account = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::openai::endpoint(Some("http://127.0.0.1:1".into())),
        ModelCatalogId::new("openai").unwrap(),
        vec![local],
    );
    let mut saved = json!(cached_model(
        model_id,
        pl_model::protocol::providers::openai::ID
    ));
    saved["base"]["model_messages"] = json!({
        "instructions_template": "untrusted cached instructions",
        "provider_hint": ["legacy", "preserved"],
    });
    saved["base"]["context_window"] = json!(64_000);
    saved["observation"] = json!({"fields":{"baseInstructions":7,"contextWindow":7}});
    account
        .set_model_catalog_overlay(vec![serde_json::from_value(saved).unwrap()])
        .unwrap();
    let account_id = AccountId::new("cached").unwrap();
    let mut config = AgentModelConfig {
        accounts: [(account_id.clone(), account)].into(),
        routes: Default::default(),
    };
    for reconciled in [false, true] {
        if reconciled {
            config.reconcile_model_catalog().unwrap();
        }
        let model = config.accounts[&account_id]
            .effective_models(None)
            .unwrap()
            .into_iter()
            .find(|model| model.base.slug == model_id)
            .unwrap();
        assert_eq!(
            model.base.model_messages.instructions_template,
            "trusted local instructions"
        );
        assert_eq!(
            model.base.model_messages.fields["provider_hint"],
            json!(["legacy", "preserved"])
        );
        let observation = model.observation.unwrap();
        assert_eq!(observation.fields[&ModelMetadataField::ContextWindow], 7);
        assert!(
            !observation
                .fields
                .contains_key(&ModelMetadataField::BaseInstructions)
        );
    }
}

#[tokio::test]
async fn online_priority_orders_the_account_catalog_and_its_selectable_models() {
    let server = Server::responses(vec![
        http(
            200,
            "",
            &json!({"models":[
                {"slug":"test-z-first","priority":-1},
                {"slug":"test-m-tie","priority":4},
                {"slug":"test-a-unranked","priority":"0"},
                {"slug":"test-b-tie","priority":4},
                {"slug":"test-c-unranked"}
            ]})
            .to_string(),
        ),
        http(
            200,
            "",
            &json!({"data":[
                {"id":"test-z-first"},
                {"id":"test-m-tie"},
                {"id":"test-c-unranked"},
                {"id":"test-b-tie"},
                {"id":"test-a-unranked"}
            ]})
            .to_string(),
        ),
    ])
    .await;
    let account = provider(&server.url, pl_model::protocol::providers::openai::ID);
    let query = ModelCatalogQuery::for_account(&account).unwrap();
    let account_id = AccountId::new("ranked").unwrap();
    let mut config = AgentModelConfig {
        accounts: [(account_id.clone(), account)].into(),
        routes: Default::default(),
    };
    let test_models = |entries: Vec<pl_model::config::AccountModelEntry>| {
        entries
            .into_iter()
            .map(|entry| entry.model.base.slug)
            .filter(|id| id.starts_with("test-"))
            .collect::<Vec<_>>()
    };

    let account = config.accounts.get_mut(&account_id).unwrap();
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: None,
        models: updated(query.execute(None).await.unwrap()),
    };
    accept_observation(account, cache.models.clone(), 1);
    account.set_model_enabled("test-m-tie", false).unwrap();
    let ranked = [
        "test-z-first",
        "test-b-tie",
        "test-m-tie",
        "test-a-unranked",
        "test-c-unranked",
    ];
    assert_eq!(
        test_models(account.effective_catalog(None).unwrap()),
        ranked
    );
    config.reconcile_model_catalog().unwrap();
    let account = config.accounts.get_mut(&account_id).unwrap();
    let catalog = account.effective_catalog(None).unwrap();
    assert_eq!(
        catalog
            .iter()
            .take(3)
            .map(|entry| entry.model.base.slug.as_str())
            .collect::<Vec<_>>(),
        ranked[..3]
    );
    assert_eq!(test_models(catalog), ranked);
    assert_eq!(
        test_models(account.selectable_catalog(Some(ModelType::Text)).unwrap()),
        [
            "test-z-first",
            "test-b-tie",
            "test-a-unranked",
            "test-c-unranked"
        ]
    );

    accept_observation(
        account,
        updated(query.execute(Some(&cache)).await.unwrap()),
        2,
    );
    config.reconcile_model_catalog().unwrap();
    assert_eq!(
        test_models(
            config.accounts[&account_id]
                .effective_catalog(None)
                .unwrap()
        ),
        [
            "test-a-unranked",
            "test-b-tie",
            "test-c-unranked",
            "test-m-tie",
            "test-z-first"
        ]
    );
    server.finish().await;
}

#[tokio::test]
async fn online_service_tiers_follow_the_account_catalog() {
    let payload = json!({"models":[{
        "slug":"gpt-6.2-sol",
        "prefer_websockets":true,
        "service_tiers":[{"id":"priority","name":"Fast"},{"id":"ultrafast","name":"Ultrafast"}],
        "default_service_tier":null,
        "additional_speed_tiers":["fast","ultrafast"]
    }]});
    let server = Server::json(payload).await;
    let mut account = provider(&server.url, pl_model::protocol::providers::openai::ID);
    let query = ModelCatalogQuery::for_account(&account).unwrap();
    let models = updated(query.execute(None).await.unwrap());
    server.finish().await;
    accept_observation(&mut account, models, 1);
    let model = account
        .effective_catalog(None)
        .unwrap()
        .into_iter()
        .find(|entry| entry.model.base.slug == "gpt-6.2-sol")
        .unwrap();
    assert_eq!(
        model.model.extra.binding.transport.default_connection_mode,
        ConnectionMode::WebSocket
    );
    let tiers = model_descriptor(&model).service_tiers.unwrap();
    assert_eq!(tiers.default, None);
    assert_eq!(
        tiers
            .candidates
            .iter()
            .map(|tier| (tier.id.as_str(), tier.display_name.as_deref()))
            .collect::<Vec<_>>(),
        [("priority", Some("Fast")), ("ultrafast", Some("Ultrafast"))]
    );

    let other = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    let other_model = other
        .effective_catalog(None)
        .unwrap()
        .into_iter()
        .find(|entry| entry.model.base.slug == "gpt-6.2-sol")
        .unwrap();
    assert!(model_descriptor(&other_model).service_tiers.is_none());
}

#[tokio::test]
async fn invalid_service_tier_declarations_reject_the_catalog() {
    for declarations in [
        json!({"unrelated":true}),
        json!([{"id":"   "}]),
        json!([{"id":"priority"},{"id":"priority"}]),
    ] {
        let server = Server::json(json!({"data":[{
            "id":"invalid-tier-model",
            "service_tiers":declarations
        }]}))
        .await;
        let account = provider(&server.url, pl_model::protocol::providers::openai::ID);
        let query = ModelCatalogQuery::for_account(&account).unwrap();
        assert!(matches!(
            query.execute(None).await,
            Err(ModelCatalogQueryError::Protocol)
        ));
        server.finish().await;
    }
}

#[tokio::test]
async fn compatible_catalog_accepts_declared_tiers_in_the_models_api_envelope() {
    let server = Server::json(json!({"data":[
        {"id":"standard-model"},
        {"id":"compatible-model","service_tiers":[{"id":"regional-priority"}]}
    ]}))
    .await;
    let account = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint("test", &server.url),
        Vec::new(),
    );
    let query = ModelCatalogQuery::for_account(&account).unwrap();
    let models = updated(query.execute(None).await.unwrap());
    server.finish().await;
    assert!(models[0].extra.parameters.is_empty());
    assert_eq!(
        models[1].extra.parameters[0].candidates,
        ["regional-priority"]
    );
}

#[test]
fn cached_inventory_inherits_new_media_codecs_only_from_its_own_declaration() {
    use pl_model::model::{ModelMetadataField, ModelObservation};

    let mut inherited = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    let mut cached = inherited
        .effective_models(None)
        .unwrap()
        .into_iter()
        .find(|model| {
            model
                .extra
                .capabilities
                .supports_input_modality(ModelModality::File)
        })
        .unwrap();
    let model_id = cached.base.slug.clone();
    cached
        .extra
        .capabilities
        .input
        .retain(|input| input.modality != ModelModality::File);
    cached
        .extra
        .binding
        .request
        .media
        .retain(|profile| profile.modality != ModelModality::File);
    cached.observation = Some(ModelObservation::default());
    // The durable online inventory is separate from the desired account configuration.
    cached = serde_json::from_value(serde_json::to_value(cached).unwrap()).unwrap();
    inherited
        .set_model_catalog_overlay(vec![cached.clone()])
        .unwrap();

    let mut explicit = provider(
        "http://127.0.0.1:2",
        pl_model::protocol::providers::openai::ID,
    );
    cached
        .observation
        .as_mut()
        .unwrap()
        .declare(ModelMetadataField::Input);
    accept_observation(&mut explicit, vec![cached], 1);
    let inherited_id = AccountId::new("inherited").unwrap();
    let explicit_id = AccountId::new("explicit").unwrap();
    let mut config = AgentModelConfig {
        accounts: [
            (inherited_id.clone(), inherited),
            (explicit_id.clone(), explicit),
        ]
        .into(),
        routes: Default::default(),
    };
    config.reconcile_model_catalog().unwrap();
    for (id, has_file) in [(inherited_id, true), (explicit_id, false)] {
        let models = config.accounts[&id].effective_models(None).unwrap();
        let model = models
            .iter()
            .find(|model| model.base.slug == model_id)
            .unwrap();
        model.validate_media_contract().unwrap();
        assert_eq!(
            model
                .extra
                .capabilities
                .supports_input_modality(ModelModality::File),
            has_file
        );
        assert_eq!(
            model
                .extra
                .binding
                .request
                .media_profile(ModelModality::File)
                .is_some(),
            has_file
        );
    }
}

#[tokio::test]
async fn text_lists_and_route_admission_use_each_account_resolved_context() {
    let mut a = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    accept_observation(&mut a, discover(json!({"data":[
        {"id":"shared","input_modalities":["text"],"output_modalities":["text"]},
        {"id":"unknown-budget","input_modalities":["text"],"output_modalities":["text"]},
        {"id":"max-only","max_context_window":4096},
        {"id":"without-tools-or-prices","context_window":2048,"supports_function_calling":false},
        {"id":"image-output","context_window":1024,"input_modalities":["text"],"output_modalities":["image"]},
        {"id":"image-input","context_window":1024,"input_modalities":["image"],"output_modalities":["text"]},
        {"id":"empty-output","context_window":1024,"output_modalities":[]}
    ]}), pl_model::protocol::providers::openai::ID).await, 10);
    let mut b = provider("http://127.0.0.1:1", pl_model::protocol::providers::xai::ID);
    accept_observation(
        &mut b,
        discover(
            json!({"data":[{"id":"shared","context_length":8192}]}),
            pl_model::protocol::providers::xai::ID,
        )
        .await,
        20,
    );
    let a_id = AccountId::new("a").unwrap();
    let b_id = AccountId::new("b").unwrap();
    let mut config = AgentModelConfig {
        accounts: [(a_id.clone(), a), (b_id.clone(), b)].into(),
        routes: Default::default(),
    };
    config.reconcile_model_catalog().unwrap();
    let a = &config.accounts[&a_id];
    let all = a.effective_catalog(None).unwrap();
    assert_eq!(
        all.iter()
            .filter(|entry| entry.origin == pl_model::config::AccountModelOrigin::Online)
            .count(),
        7
    );
    assert_eq!(
        a.selectable_catalog(Some(ModelType::Text))
            .unwrap()
            .iter()
            .filter(|entry| entry.origin == pl_model::config::AccountModelOrigin::Online)
            .map(|entry| entry.model.base.slug.as_str())
            .collect::<Vec<_>>(),
        [
            "max-only",
            "shared",
            "unknown-budget",
            "without-tools-or-prices"
        ]
    );
    assert_eq!(
        config.accounts[&b_id]
            .selectable_catalog(Some(ModelType::Text))
            .unwrap()
            .iter()
            .filter(|entry| entry.origin == pl_model::config::AccountModelOrigin::Online)
            .count(),
        1
    );
    let shared = all
        .iter()
        .find(|entry| entry.model.base.slug == "shared")
        .unwrap();
    // Another account's declaration for the same model_id is not this account's fact.
    assert_eq!(shared.model.base.context_window, None);
    assert!(
        model_descriptor(shared).type_support[0]
            .exclusions
            .is_empty()
    );
    assert_eq!(
        config.accounts[&b_id]
            .effective_catalog(None)
            .unwrap()
            .iter()
            .find(|entry| entry.model.base.slug == "shared")
            .unwrap()
            .model
            .base
            .context_window,
        Some(8192)
    );
    for (id, reason) in [
        ("image-output", ModelTypeExclusion::TextOutputUnsupported),
        ("image-input", ModelTypeExclusion::TextInputUnsupported),
        ("empty-output", ModelTypeExclusion::TextOutputUnsupported),
    ] {
        let entry = all
            .iter()
            .find(|entry| entry.model.base.slug == id)
            .unwrap();
        assert_eq!(entry.type_support(ModelType::Text).exclusions, [reason]);
    }
    accept_observation(
        config.accounts.get_mut(&b_id).unwrap(),
        discover(
            json!({"data":[{"id":"shared","context_length":null,"input_modalities":[]}]}),
            pl_model::protocol::providers::xai::ID,
        )
        .await,
        30,
    );
    config.reconcile_model_catalog().unwrap();
    // Withdrawing every input modality applies only to the account that declared it.
    let route = |account_id| ModelRouteConfig {
        account_id,
        model_id: "shared".into(),
        effort: None,
    };
    assert_eq!(
        config.route_availability(&route(a_id)).unwrap(),
        ModelRouteAvailability::Available
    );
    assert_eq!(
        config.route_availability(&route(b_id.clone())).unwrap(),
        ModelRouteAvailability::TypeUnsupported {
            account_id: b_id,
            model_id: "shared".into(),
            exclusions: vec![ModelTypeExclusion::TextInputUnsupported],
        }
    );
}

#[tokio::test]
async fn captured_camelcase_effort_defaults_keep_their_clock_and_do_not_restore_withdrawn_candidates()
 {
    let server = Server::responses(vec![
        http(200, "", &json!({"data":[{"id":"shared-effort","context_window":4096,"supportsReasoningEffort":true,"reasoningEffort":"high","reasoningEfforts":[{"value":"low","label":"Low"},{"value":"high","label":"High","default":true}]}]}).to_string()),
        http(200, "", &json!({"data":[{"id":"shared-effort","reasoningEfforts":[{"value":"low"},{"value":"high"}]}]}).to_string()),
        http(200, "", &json!({"data":[{"id":"shared-effort","reasoningEfforts":[{"value":"low"}]}]}).to_string()),
        http(200, "", &json!({"data":[{"id":"shared-effort","reasoningEffort":null}]}).to_string()),
        http(200, "", &json!({"data":[{"id":"shared-effort","supportsReasoningEffort":false}]}).to_string()),
    ]).await;
    let mut a = provider(&server.url, pl_model::protocol::providers::openai::ID);
    let query = ModelCatalogQuery::for_account(&a).unwrap();
    let mut models = updated(query.execute(None).await.unwrap());
    assert_eq!(models[0].supported_efforts(), ["low", "high"]);
    assert_eq!(models[0].default_effort().as_deref(), Some("high"));
    accept_observation(&mut a, models.clone(), 10);
    models = a
        .effective_models(None)
        .unwrap()
        .into_iter()
        .filter(|model| model.base.slug == "shared-effort")
        .collect();
    let mut b = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    accept_observation(
        &mut b,
        discover(
            json!({"data":[{"id":"shared-effort","reasoningEffort":"low"}]}),
            pl_model::protocol::providers::openai::ID,
        )
        .await,
        20,
    );
    let a_id = AccountId::new("a").unwrap();
    let mut config = AgentModelConfig {
        accounts: [(a_id.clone(), a), (AccountId::new("b").unwrap(), b)].into(),
        routes: Default::default(),
    };
    for order in [30, 40, 50, 60] {
        let cache = ModelCatalogQueryCache {
            identity: query.identity().into(),
            etag: None,
            models,
        };
        let next = updated(query.execute(Some(&cache)).await.unwrap());
        accept_observation(config.accounts.get_mut(&a_id).unwrap(), next, order);
        models = config.accounts[&a_id]
            .effective_models(None)
            .unwrap()
            .into_iter()
            .filter(|model| model.base.slug == "shared-effort")
            .collect();
        assert_eq!(
            models[0].observation.as_ref().unwrap().parameter_defaults["effort"].order,
            if order < 50 { 10 } else { 50 }
        );
        config.reconcile_model_catalog().unwrap();
        let observed = config.accounts[&a_id]
            .effective_models(None)
            .unwrap()
            .into_iter()
            .find(|model| model.base.slug == "shared-effort")
            .unwrap();
        match order {
            30 => {
                assert_eq!(observed.supported_efforts(), ["low", "high"]);
                // The captured default survives a candidate-only update; it is not replaced by
                // another account's later default declaration.
                assert_eq!(observed.default_effort().as_deref(), Some("high"));
            }
            40 | 50 => {
                assert_eq!(observed.supported_efforts(), ["low"]);
                // Without an explicit default the candidate order decides; the withdrawn
                // "high" value is not restored.
                assert_eq!(observed.default_effort().as_deref(), Some("low"));
            }
            _ => {
                assert!(observed.supported_efforts().is_empty());
                assert!(
                    observed.extra.capabilities.reasoning,
                    "fixed reasoning survives effort withdrawal"
                );
            }
        }
        // The sibling account declares its own default without candidates; it never inherits
        // this account's candidates, defaults or withdrawal history.
        let sibling = config.accounts[&AccountId::new("b").unwrap()]
            .effective_models(None)
            .unwrap()
            .into_iter()
            .find(|model| model.base.slug == "shared-effort")
            .unwrap();
        assert!(sibling.supported_efforts().is_empty());
        assert_eq!(sibling.default_effort(), None);
        assert!(!sibling.extra.capabilities.reasoning);
    }
    server.finish().await;
}

#[tokio::test]
async fn account_catalog_resolves_own_fields_prices_and_wire_without_cross_account_leaks() {
    let a = discover(json!({"data":[
        {"id":"shared", "context_window":4096, "max_output_tokens":128, "input_modalities":["text"],
         "supports_function_calling":true, "effort":{"supported_levels":["medium"]}},
        {"id":"shared", "display_name":"Final A", "supports_streaming":false}
    ]}), pl_model::protocol::providers::openai::ID).await;
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].base.context_window, Some(4096));
    let b = discover(
        json!({"data":[{"id":"shared", "context_length":8192,
            "input_modalities":["text"], "supports_function_calling":false,
            "effort":{"supported_levels":[]}, "prompt_text_token_price":20000,
            "completion_text_token_price":100000, "cached_prompt_text_token_price":5000
        }]}),
        pl_model::protocol::providers::xai::ID,
    )
    .await;
    let mut local = cached_model("shared", pl_model::protocol::providers::openai::ID);
    local.base.display_name = "Manual A".into();
    local.extra.pricing = ModelPricing::rates(
        pl_model::model::Currency::new("USD").unwrap(),
        vec![pl_model::model::TokenPriceTier::flat(
            pl_model::model::parse_decimal("1.0").unwrap(),
            pl_model::model::parse_decimal("4.0").unwrap(),
            None,
            None,
        )],
    );
    local.extra.max_output_tokens = Some(256);
    let mut first = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::openai::endpoint(None),
        ModelCatalogId::new("openai").unwrap(),
        vec![local.clone()],
    );
    let mut second = provider("http://127.0.0.1:1", pl_model::protocol::providers::xai::ID);
    accept_observation(&mut first, a, 1);
    accept_observation(&mut second, b, 2);
    let mut explicit = ModelDefinition::compatible("shared");
    explicit.extra.pricing = ModelPricing::rates(
        pl_model::model::Currency::new("CNY").unwrap(),
        vec![pl_model::model::TokenPriceTier::flat(
            pl_model::model::parse_decimal("3.0").unwrap(),
            pl_model::model::parse_decimal("6.0").unwrap(),
            None,
            None,
        )],
    );
    let mut config = AgentModelConfig::default();
    for (id, provider) in [
        ("z-first", first),
        ("a-second", second),
        (
            "third",
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "third",
                    "http://127.0.0.1:1",
                ),
                vec![explicit.clone()],
            ),
        ),
        (
            "unrelated",
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "unrelated",
                    "http://127.0.0.1:1",
                ),
                vec![ModelDefinition::compatible("other")],
            ),
        ),
    ] {
        config
            .accounts
            .insert(AccountId::new(id).unwrap(), provider);
    }
    config.reconcile_model_catalog().unwrap();
    let route = |id: &str, effort: Option<&str>| {
        config
            .resolve_route(
                AgentRoleId::new("test").unwrap(),
                &ModelRouteConfig {
                    account_id: AccountId::new(id).unwrap(),
                    model_id: "shared".into(),
                    effort: effort.map(ReasoningEffort::new),
                },
            )
            .unwrap()
    };
    // The observing account keeps its own manual wire/price and its own online metadata.
    let first_route = route("z-first", Some("medium"));
    assert_eq!(first_route.model.base.display_name, "Manual A");
    assert_eq!(first_route.model.base.context_window, Some(4096));
    assert_eq!(first_route.model.extra.max_output_tokens, Some(256));
    assert_eq!(first_route.model.supported_efforts(), ["medium"]);
    assert_eq!(first_route.model.extra.pricing, local.extra.pricing);
    assert_eq!(
        first_route.model.extra.binding.transport,
        local.extra.binding.transport
    );
    // A sibling account never receives the first account's display name, limits or manual price.
    let second_route = route("a-second", None);
    assert_eq!(second_route.model.base.display_name, "shared");
    assert_eq!(second_route.model.base.context_window, Some(8192));
    assert_eq!(second_route.model.extra.max_output_tokens, None);
    // The account explicitly declares text input and cannot borrow another account’s modalities.
    assert_eq!(
        second_route.model.extra.capabilities.input,
        [pl_model::model::ModelInputCapability::text()]
    );
    assert!(
        !second_route
            .model
            .extra
            .capabilities
            .supports_function_calling()
    );
    // The other account's explicit `streaming = false` is not inherited here.
    assert!(second_route.model.extra.capabilities.streaming);
    assert!(second_route.model.supported_efforts().is_empty());
    assert_eq!(
        second_route.model.extra.binding.transport,
        ModelTransportProfile::responses_http()
    );
    let ModelPricing::Rates {
        currency, tiers, ..
    } = &second_route.model.extra.pricing
    else {
        panic!("online price missing")
    };
    assert_eq!(currency.as_str(), "USD");
    assert_eq!(
        tiers[0].input_per_mtok,
        pl_model::model::parse_decimal("2.0").unwrap()
    );
    assert_eq!(
        tiers[0].output_per_mtok,
        pl_model::model::parse_decimal("10.0").unwrap()
    );
    assert_eq!(
        tiers[0].cache_read_per_mtok,
        Some(pl_model::model::parse_decimal("0.5").unwrap())
    );
    // A fully explicit account resolves only its own declaration.
    let third_route = route("third", None);
    assert_eq!(third_route.model.base.display_name, "shared");
    assert!(third_route.model.supported_efforts().is_empty());
    assert_eq!(third_route.model.extra.pricing, explicit.extra.pricing);
    assert_eq!(
        third_route.model.extra.binding.transport,
        explicit.extra.binding.transport
    );
    assert_eq!(
        config.accounts[&AccountId::new("unrelated").unwrap()]
            .effective_models(None)
            .unwrap()
            .iter()
            .filter(|model| model.base.slug == "other")
            .count(),
        1
    );
    assert_eq!(
        config.accounts[&AccountId::new("unrelated").unwrap()]
            .effective_models(None)
            .unwrap()
            .into_iter()
            .find(|model| model.base.slug == "other")
            .unwrap()
            .base
            .slug,
        "other"
    );
    let first_snapshot = config.clone();
    config.reconcile_model_catalog().unwrap();
    assert_eq!(config, first_snapshot);
    // An effort that only another account declares is invalid for this account's model.
    let foreign_effort = ModelRouteConfig {
        account_id: AccountId::new("third").unwrap(),
        model_id: "shared".into(),
        effort: Some(ReasoningEffort::new("medium")),
    };
    config
        .routes
        .insert(AgentRoleId::new("test").unwrap(), foreign_effort.clone());
    assert!(config.validate_declarations().is_err());
    assert!(
        config
            .resolve_route(AgentRoleId::new("test").unwrap(), &foreign_effort)
            .is_err()
    );
}

#[tokio::test]
async fn missing_fields_and_304_keep_original_order_within_one_account_only() {
    let server = Server::responses(vec![
        http(
            200,
            "ETag: \"v1\"\r\n",
            &json!({"data":[{"id":"shared","context_window":4096,"max_context_window":4096}]})
                .to_string(),
        ),
        http(
            200,
            "ETag: \"v2\"\r\n",
            &json!({"data":[{"id":"shared","description":"new description"}]}).to_string(),
        ),
        http(304, "", ""),
    ])
    .await;
    let mut first = provider(&server.url, pl_model::protocol::providers::openai::ID);
    let query = ModelCatalogQuery::for_account(&first).unwrap();
    let mut models = updated(query.execute(None).await.unwrap());
    for model in &mut models {
        model.observation.as_mut().unwrap().commit(1);
    }
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: Some("\"v1\"".into()),
        models,
    };
    let mut second = provider("http://127.0.0.1:1", pl_model::protocol::providers::xai::ID);
    accept_observation(
        &mut second,
        discover(
            json!({"data":[{"id":"shared","context_length":8192,
                "capabilities":{"reasoning_effort":["high"]}}]}),
            pl_model::protocol::providers::xai::ID,
        )
        .await,
        2,
    );
    let mut newest = updated(query.execute(Some(&cache)).await.unwrap());
    for model in &mut newest {
        model.observation.as_mut().unwrap().commit(3);
    }
    assert_eq!(
        newest[0].observation.as_ref().unwrap().fields
            [&pl_model::model::ModelMetadataField::ContextWindow],
        1
    );
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: Some("\"v2\"".into()),
        models: newest.clone(),
    };
    assert!(matches!(
        query.execute(Some(&cache)).await.unwrap(),
        ModelCatalogQueryResult::NotModified { .. }
    ));
    first.set_model_catalog_overlay(newest).unwrap();
    let mut config = AgentModelConfig::default();
    config
        .accounts
        .insert(AccountId::new("z-first").unwrap(), first);
    config
        .accounts
        .insert(AccountId::new("a-second").unwrap(), second);
    config.accounts.insert(
        AccountId::new("chat-route").unwrap(),
        AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "chat-route",
                "http://127.0.0.1:1",
            ),
            vec![ModelDefinition::compatible("shared")],
        ),
    );
    config.reconcile_model_catalog().unwrap();
    let model = |id: &str| {
        config.accounts[&AccountId::new(id).unwrap()]
            .effective_models(None)
            .unwrap()
            .into_iter()
            .find(|model| model.base.slug == "shared")
            .unwrap()
    };
    let observed = model("z-first");
    assert_eq!(observed.base.context_window, Some(4096));
    assert_eq!(observed.base.max_context_window, Some(4096));
    assert_eq!(
        observed.base.description.as_deref(),
        Some("new description")
    );
    assert!(observed.supported_efforts().is_empty());
    let sibling = model("a-second");
    assert_eq!(sibling.base.context_window, Some(8192));
    assert_eq!(sibling.base.description, None);
    assert_eq!(sibling.supported_efforts(), ["high"]);
    assert_eq!(
        sibling
            .effort_parameter()
            .unwrap()
            .wire_for("high")
            .unwrap()
            .set[0]
            .path,
        "reasoning.effort"
    );
    let chat = model("chat-route");
    assert_eq!(chat.base.context_window, None);
    assert_eq!(chat.base.description, None);
    assert!(chat.supported_efforts().is_empty());
    assert!(
        server.finish().await[2]
            .to_ascii_lowercase()
            .contains("if-none-match: \"v2\"")
    );
}

#[tokio::test]
async fn later_success_wins_inside_the_observing_account_only() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).await.unwrap();
            headers.push(byte[0]);
        }
        started_tx.send(()).unwrap();
        release_rx.await.unwrap();
        socket
            .write_all(
                http(
                    200,
                    "",
                    &json!({"data":[{"id":"shared","context_window":4096}]}).to_string(),
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    });
    let mut slow = provider(&url, pl_model::protocol::providers::openai::ID);
    let query = ModelCatalogQuery::for_account(&slow).unwrap();
    let mut first_started = Box::pin(query.execute(None));
    tokio::select! {
        result = &mut first_started => panic!("response completed before release: {result:?}"),
        ready = started_rx => ready.unwrap(),
    }
    let mut fast = provider("http://127.0.0.1:1", pl_model::protocol::providers::xai::ID);
    accept_observation(
        &mut fast,
        discover(
            json!({"data":[{"id":"shared","display_name":"Fast source",
                "context_length":8192}]}),
            pl_model::protocol::providers::xai::ID,
        )
        .await,
        1,
    );
    release_tx.send(()).unwrap();
    accept_observation(&mut slow, updated(first_started.await.unwrap()), 2);
    server.await.unwrap();
    let mut config = AgentModelConfig::default();
    config
        .accounts
        .insert(AccountId::new("a-slow").unwrap(), slow);
    config
        .accounts
        .insert(AccountId::new("z-fast").unwrap(), fast);
    config.reconcile_model_catalog().unwrap();
    let model = |id: &str| {
        config.accounts[&AccountId::new(id).unwrap()]
            .effective_models(None)
            .unwrap()
            .into_iter()
            .find(|model| model.base.slug == "shared")
            .unwrap()
    };
    // Each account only observes its own successful request; completion order is not global.
    let slow_model = model("a-slow");
    assert_eq!(slow_model.base.context_window, Some(4096));
    assert_eq!(slow_model.base.display_name, "shared");
    assert_eq!(slow_model.extra.max_output_tokens, None);
    let fast_model = model("z-fast");
    assert_eq!(fast_model.base.context_window, Some(8192));
    assert_eq!(fast_model.base.display_name, "Fast source");
    // xAI `/models` declares no output limit; an unknown model keeps it unknown.
    assert_eq!(fast_model.extra.max_output_tokens, None);
}

#[tokio::test]
async fn recognized_invalid_prices_fail_and_unsupported_prices_keep_local_rates() {
    let price = ModelPricing::rates(
        pl_model::model::Currency::new("USD").unwrap(),
        vec![pl_model::model::TokenPriceTier::flat(
            pl_model::model::parse_decimal("1.0").unwrap(),
            pl_model::model::parse_decimal("2.0").unwrap(),
            None,
            None,
        )],
    );
    let models = discover(
        json!({"models":[{"slug":"priced","pricing":price}]}),
        pl_model::protocol::providers::mimo::ID,
    )
    .await;
    assert_eq!(models[0].extra.pricing, price);

    for record in [
        json!({"id":"shared","prompt_text_token_price":-1,"completion_text_token_price":10}),
        json!({"id":"shared","prompt_text_token_price":1}),
        json!({"id":"shared","pricing":{"kind":"rates","currency":"USD","tiers":[]}}),
    ] {
        let server = Server::json(json!({"data":[record]})).await;
        let query = ModelCatalogQuery::for_account(&provider(
            &server.url,
            pl_model::protocol::providers::xai::ID,
        ))
        .unwrap();
        assert_eq!(
            query.execute(None).await.unwrap_err(),
            ModelCatalogQueryError::Protocol
        );
        server.finish().await;
    }
    let models = discover(
        json!({"data":[{"id":"shared","pricing":{"per_image":1,"currency":"USD"}}]}),
        pl_model::protocol::providers::xai::ID,
    )
    .await;
    assert_eq!(models[0].extra.pricing, ModelPricing::Unknown);
    let zero_threshold = discover(json!({"data":[{"id":"priced","prompt_text_token_price":10000,"completion_text_token_price":20000,"long_context_threshold":0}]}), pl_model::protocol::providers::xai::ID).await;
    let omitted_threshold = discover(json!({"data":[{"id":"priced","prompt_text_token_price":10000,"completion_text_token_price":20000}]}), pl_model::protocol::providers::xai::ID).await;
    assert_eq!(
        zero_threshold[0].extra.pricing,
        omitted_threshold[0].extra.pricing
    );
}

#[tokio::test]
async fn current_endpoint_prefix_query_auth_and_safe_identity_are_used() {
    let server = Server::json(json!({"data":[{"id":"unregistered-Future-ID"}]})).await;
    let mut config = provider(
        &format!("{}/tenant/proxy/?region=synthetic-secret", server.url),
        pl_model::protocol::providers::openai::ID,
    );
    config.bearer_token = Some("synthetic-token".into());
    config.http_headers = Some(HashMap::from([(
        "x-account".into(),
        "synthetic-account".into(),
    )]));
    let query = ModelCatalogQuery::for_account(&config).unwrap();
    let identity = query.identity().to_owned();
    assert_eq!(identity.len(), 64);
    assert!(!format!("{query:?}").contains("synthetic"));
    let models = updated(query.execute(None).await.unwrap());
    let headers = server.finish().await;
    assert!(headers[0].starts_with(
        "GET /tenant/proxy/models?region=synthetic-secret&client_version=0.179.0 HTTP/1.1\r\n"
    ));
    let lower = headers[0].to_ascii_lowercase();
    assert!(lower.contains("authorization: bearer synthetic-token\r\n"));
    assert!(lower.contains("x-account: synthetic-account\r\n"));
    let model = &models[0];
    assert_eq!(model.base.slug, "unregistered-Future-ID");
    assert_eq!(
        model
            .resolve_context(
                None,
                pl_model::model::AutoCompactDefaultPolicy::UnbundledOrManual
            )
            .context_window,
        None
    );
    assert_eq!(model.extra.max_output_tokens, None);
    assert!(model.supported_efforts().is_empty());
    assert!(!model.extra.capabilities.temperature);
    assert!(!model.extra.capabilities.tools.function_calling);
    assert!(
        model
            .extra
            .capabilities
            .supports_input_modality(ModelModality::Image)
    );
    assert_eq!(
        model.extra.binding.transport,
        ModelTransportProfile::responses_websocket()
    );
    assert_eq!(model.extra.pricing, ModelPricing::Unknown);
    config.set_model_catalog_overlay(models.clone()).unwrap();
    let descriptor: pl_model::config::ModelDescriptor = model_descriptor(
        &config
            .effective_catalog(None)
            .unwrap()
            .into_iter()
            .find(|entry| entry.model.base.slug == model.base.slug)
            .unwrap(),
    );
    assert_eq!(descriptor.context_window, None);
    assert_eq!(descriptor.max_context_window, None);
    assert_eq!(
        descriptor.context.auto_compact_limit,
        Some(pl_model::model::DEFAULT_FALLBACK_AUTO_COMPACT_LIMIT)
    );
    assert_eq!(descriptor.max_output_tokens, None);
    assert!(descriptor.standard_pricing.is_empty());
    assert_eq!(descriptor.reasoning, None);
    for change in 0..4 {
        let mut changed = config.clone();
        match change {
            0 => changed.base_url.push_str("&other=1"),
            1 => changed.bearer_token = Some("new-token".into()),
            2 => {
                changed
                    .http_headers
                    .as_mut()
                    .unwrap()
                    .insert("x-account".into(), "new-account".into());
            }
            _ => changed.base_url = format!("{}/different/prefix", server_url_for_identity()),
        }
        assert_ne!(
            ModelCatalogQuery::for_account(&changed).unwrap().identity(),
            identity
        );
    }
    config.http_headers = Some(HashMap::from([(
        "X-Account".into(),
        "synthetic-account".into(),
    )]));
    assert_eq!(
        ModelCatalogQuery::for_account(&config).unwrap().identity(),
        identity
    );
    let explicit = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::endpoint(None),
        vec![ModelDefinition::compatible("manual")],
    );
    assert!(ModelCatalogQuery::for_account(&explicit).is_ok());
    let unsupported = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::glm::endpoint(None),
        ModelCatalogId::new("zhipu").unwrap(),
        Vec::new(),
    );
    assert!(ModelCatalogQuery::for_account(&unsupported).is_ok());
    config.http_headers = Some(HashMap::from([
        ("x-account".into(), "one".into()),
        ("X-Account".into(), "two".into()),
    ]));
    assert!(matches!(
        ModelCatalogQuery::for_account(&config),
        Err(ModelCatalogQueryError::Configuration)
    ));
}
fn independent_query_identity(
    magic: &[u8],
    protocol: Option<&str>,
    catalog: &str,
    discovery_transport: &str,
    url: &str,
    headers: &[(&str, &str)],
) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    };
    part(magic);
    part(catalog.as_bytes());
    if let Some(protocol) = protocol {
        part(protocol.as_bytes());
    }
    part(discovery_transport.as_bytes());
    part(url.as_bytes());
    let mut sorted = headers.to_vec();
    sorted.sort_by(|left, right| left.0.cmp(right.0));
    for (name, value) in sorted {
        part(name.as_bytes());
        part(value.as_bytes());
    }
    hex::encode(hash.finalize())
}

/// Query 身份绑定厂商协议；旧 v1 定位方法只供显式缓存迁移使用。
#[tokio::test]
async fn query_identity_binds_vendor_protocol_and_locates_legacy_v1_only_for_migration() {
    use sha2::Digest;

    let server = Server::json(json!({"data":[{"id":"x","context_window":4096}]})).await;
    let mut config = provider(&server.url, pl_model::protocol::providers::deepseek::ID);
    config.bearer_token = Some("synthetic-token".into());
    config.http_headers = Some(HashMap::from([(
        "x-account".into(),
        "synthetic-account".into(),
    )]));
    let url = format!("{}/models", server.url);
    let headers = [
        ("authorization", "Bearer synthetic-token"),
        ("x-account", "synthetic-account"),
    ];
    let expected_v1 = independent_query_identity(
        b"model-catalog-query-v1",
        None,
        "deepseek",
        "responses-http",
        &url,
        &headers,
    );
    let expected_v2 = independent_query_identity(
        b"model-catalog-query-v2",
        Some("deep_seek"),
        "deepseek",
        "responses-http",
        &url,
        &headers,
    );
    let query = ModelCatalogQuery::for_account(&config).unwrap();
    assert_eq!(query.previous_identity_for_migration(), expected_v2);
    assert_eq!(
        query.retired_catalog_identities(),
        ["0.177.3", "0.170.0"]
            .map(|version| hex::encode(sha2::Sha256::digest(format!(
                "model-catalog-query-v3:{version}:{expected_v2}"
            ))))
            .to_vec()
    );
    assert_ne!(query.identity(), expected_v2);
    assert_eq!(query.legacy_v1_identity_for_migration(), expected_v1);
    assert_ne!(query.identity(), expected_v1);

    // 显示名不是身份；账号外层 ID 也不进入 query 内 hash。
    let mut renamed = config.clone();
    renamed.name = "Renamed display".into();
    assert_eq!(
        ModelCatalogQuery::for_account(&renamed).unwrap().identity(),
        query.identity()
    );

    // 只切换厂商协议是合法配置；当前身份必须变化，旧 v1 locator 保持同一文件定位。
    let mut switched = config.clone();
    switched.protocol = pl_model::protocol::providers::openai::COMPATIBLE_ID;
    switched
        .validate_declarations(&AccountId::new("switched").unwrap())
        .unwrap();
    let switched_query = ModelCatalogQuery::for_account(&switched).unwrap();
    let expected_switched = independent_query_identity(
        b"model-catalog-query-v2",
        Some("open_ai_compatible"),
        "deepseek",
        "responses-http",
        &url,
        &headers,
    );
    assert_eq!(
        switched_query.previous_identity_for_migration(),
        expected_switched
    );
    assert_ne!(switched_query.identity(), query.identity());
    assert_eq!(
        switched_query.legacy_v1_identity_for_migration(),
        expected_v1
    );

    // 旧 protocol 的当前缓存不能被新 protocol 复用，也不应发出请求。
    let models = updated(query.execute(None).await.unwrap());
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: None,
        models,
    };
    assert_eq!(
        switched_query.execute(Some(&cache)).await.unwrap_err(),
        ModelCatalogQueryError::CacheIdentity
    );
    let requests = server.finish().await;
    assert_eq!(
        requests.len(),
        1,
        "a mismatched current identity must not reach the network"
    );
}

fn server_url_for_identity() -> &'static str {
    "http://127.0.0.1:1"
}

#[tokio::test]
async fn rich_envelopes_drive_real_inference_wire_and_unknown_pricing_preserves_usage() {
    use pl_model::model::{CostUnknownReason, CostValue};
    use pl_model::{
        completion::{
            AttachmentInput, AttachmentModality, AttachmentSource, CompletionRequest, ContentPart,
            Message, MessageContent, MessageRole, ReasoningConfig,
        },
        runtime::ModelInvocationContext,
    };
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
    for (adapter, body, effort_path, declares_image, expected_limit) in [
        (
            pl_model::protocol::providers::deepseek::ID,
            json!({"data":[{"id":"future-model","name":"Future","context_window":64000,"max_output_tokens":8000,"input_modalities":["text","image"],"output_modalities":["text"],"effort":{"supported_levels":["gentle","new-ultra"],"default_level":"new-ultra"},"pricing":{"input":0},"supports_function_calling":true}]}),
            "reasoning_effort",
            true,
            57_600,
        ),
        (
            pl_model::protocol::providers::openai::ID,
            json!({"models":[{"slug":"future-model","display_name":"Future","description":"independent metadata","context_window":64000,"max_context_window":128000,"auto_compact_token_limit":12000,"supported_reasoning_levels":[{"effort":"gentle","description":"less"},{"effort":"new-ultra","description":"more"}],"default_reasoning_level":"new-ultra","base_instructions":"DO NOT IMPORT","shell_type":"powershell","supports_temperature":false}]}),
            "reasoning",
            true,
            12_000,
        ),
        (
            pl_model::protocol::providers::xai::ID,
            json!({"data":[{"id":"future-model","context_length":64000,"input_modalities":["text","image"],"output_modalities":["text"],"capabilities":{"reasoning_effort":["gentle","new-ultra"],"default_reasoning_effort":"new-ultra"}}]}),
            "reasoning",
            true,
            57_600,
        ),
    ] {
        let models = discover(body, adapter.clone()).await;
        let mut model = models[0].clone();
        assert_eq!(model.supported_efforts(), ["gentle", "new-ultra"]);
        assert_eq!(model.default_effort().as_deref(), Some("new-ultra"));
        assert_eq!(model.base.context_window, Some(64000));
        assert_eq!(
            model
                .extra
                .capabilities
                .supports_input_modality(ModelModality::Image),
            declares_image,
            "only a vendor that declared image input (or the OpenAI Codex default) exposes it"
        );
        assert!(model.base.model_messages.instructions_template.is_empty());
        let mut config = provider("http://127.0.0.1:1", adapter.clone());
        config.set_model_catalog_overlay(models).unwrap();
        let descriptor = model_descriptor(
            &config
                .effective_catalog(None)
                .unwrap()
                .into_iter()
                .find(|entry| entry.model.base.slug == "future-model")
                .unwrap(),
        );
        assert_eq!(descriptor.context_window, Some(64000));
        assert_eq!(descriptor.context.auto_compact_limit, Some(expected_limit));
        assert_eq!(
            model
                .resolve_context(
                    None,
                    pl_model::model::AutoCompactDefaultPolicy::UnbundledOrManual
                )
                .auto_compact_limit,
            Some(expected_limit)
        );
        assert!(descriptor.standard_pricing.is_empty());
        let reasoning = descriptor.reasoning.unwrap();
        assert_eq!(reasoning.candidates, ["gentle", "new-ultra"]);
        assert_eq!(reasoning.default.as_deref(), Some("new-ultra"));
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesHttp,
                "hello",
                0,
                Reply::Sse(responses_text("answer", "discovery-wire", "future-model")),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                "hello",
                1,
                Reply::Sse(responses_text(
                    "answer",
                    "discovery-disabled",
                    "future-model",
                )),
            ),
        ])
        .await
        .unwrap();
        let endpoint = match adapter.as_str() {
            "open_ai" => pl_model::protocol::providers::openai::endpoint(Some(fixture.base_url())),
            "xai" => pl_model::protocol::providers::xai::endpoint(Some(fixture.base_url())),
            _ => pl_model::protocol::providers::deepseek::endpoint(Some(fixture.base_url())),
        };
        model.extra.binding.transport.default_connection_mode =
            pl_model::protocol::ConnectionMode::Http;
        let runtime = pl_model::runtime::new_with_account_id("fixture", endpoint, model).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut parts = vec![ContentPart::Text {
            text: "hello".into(),
        }];
        let mut attachments = Vec::new();
        if declares_image {
            parts.push(ContentPart::Attachment {
                attachment_id: "pixel".into(),
                modality: AttachmentModality::Image,
                media_type: "image/png".into(),
                filename: None,
            });
            attachments.push(AttachmentInput {
                attachment_id: "pixel".into(),
                modality: AttachmentModality::Image,
                media_type: "image/png".into(),
                filename: None,
                source: AttachmentSource::Bytes {
                    bytes: std::sync::Arc::from(png.into_inner()),
                },
            });
        }
        let request = CompletionRequest::builder()
            .messages(vec![Message {
                role: MessageRole::User,
                content: MessageContent::new(parts),
                reasoning_content: None,
                tool_calls: None,
                tool_result: None,
                metadata: Default::default(),
                presentation: Default::default(),
            }])
            .attachments(attachments)
            .reasoning(Some(ReasoningConfig {
                effort: Some("new-ultra".into()),
                summary: None,
            }))
            .build();
        let response = runtime
            .complete(
                request.clone(),
                ModelInvocationContext::new(Default::default()),
            )
            .await
            .unwrap();
        assert_eq!(response.content.as_deref(), Some("answer"));
        assert_eq!(
            response.accounting.costs.standard.value,
            CostValue::Unknown {
                reason: CostUnknownReason::MissingPrice
            }
        );
        assert!(response.accounting.usage.input_tokens.is_some());
        assert!(response.accounting.usage.output_tokens.is_some());
        let no_charge = runtime
            .with_billing_policy(pl_model::model::BillingPolicy::NoCharge)
            .complete(request, ModelInvocationContext::new(Default::default()))
            .await
            .unwrap();
        assert!(matches!(
            no_charge.accounting.costs.actual.value,
            CostValue::Zero {
                reason: pl_model::model::ZeroCostReason::NoCharge,
                ..
            }
        ));
        assert_eq!(
            no_charge.accounting.costs.standard,
            response.accounting.costs.standard
        );
        assert_eq!(no_charge.accounting.usage, response.accounting.usage);
        assert!(
            no_charge
                .accounting
                .costs
                .standard
                .tariff_snapshot
                .is_none()
        );
        assert!(no_charge.accounting.costs.actual.breakdown.is_none());
        assert!(no_charge.accounting.costs.actual.tariff_snapshot.is_none());
        assert!(matches!(
            no_charge.accounting.costs.standard.value,
            CostValue::Unknown { .. }
        ));
        let records = fixture.finish().await.unwrap();
        if effort_path == "reasoning" {
            assert_eq!(records[0].body[effort_path]["effort"], "new-ultra");
        } else {
            assert_eq!(records[0].body[effort_path], "new-ultra");
            assert_eq!(records[0].body["thinking"]["type"], "enabled");
        }
        assert!(records[0].body.get("temperature").is_none());
        for record in &records {
            let content = record.body["input"][0]["content"].as_array().unwrap();
            if declares_image {
                assert_eq!(content[1]["type"], "input_image");
                assert!(
                    content[1]["image_url"]
                        .as_str()
                        .unwrap()
                        .starts_with("data:image/png;base64,")
                );
            } else {
                assert_eq!(content.len(), 1);
                assert_eq!(content[0]["type"], "input_text");
            }
        }
    }
}

/// 兼容目录共享 Codex 声明，仅由相应厂商解释其扩展字段与价格单位。
#[tokio::test]
async fn vendor_typed_catalog_boundaries_do_not_leak_envelopes_fields_or_prices() {
    let error = |server: Server, kind: ProtocolId| async move {
        let query = ModelCatalogQuery::for_account(&provider(&server.url, kind)).unwrap();
        assert_eq!(
            query.execute(None).await.unwrap_err(),
            ModelCatalogQueryError::Protocol
        );
        server.finish().await;
    };
    // 标准 data 成员需要 id，响应不能同时声明两份名单。
    for body in [
        json!({"data":[{"slug":"x"}]}),
        json!({"models":[],"data":[]}),
    ] {
        let server = Server::json(body).await;
        error(server, pl_model::protocol::providers::deepseek::ID).await;
    }
    for body in [json!({"data":[{"slug":"x"}]})] {
        let server = Server::json(body).await;
        error(server, pl_model::protocol::providers::mimo::ID).await;
    }
    for body in [json!({"data":[{"slug":"x"}]})] {
        let server = Server::json(body).await;
        error(server, pl_model::protocol::providers::xai::ID).await;
    }

    // DeepSeek 忽略 xAI 专属字段：context_length 与官方 token 价格不生效。
    let deepseek = discover(
        json!({"data":[{"id":"x","context_length":4096,
            "prompt_text_token_price":20000,"completion_text_token_price":100000}]}),
        pl_model::protocol::providers::deepseek::ID,
    )
    .await
    .remove(0);
    assert_eq!(deepseek.base.context_window, None);
    assert_eq!(deepseek.extra.pricing, ModelPricing::Unknown);

    // Codex 声明优先，xAI 额外解码原生 token 价格。
    let xai = discover(
        json!({"data":[{"id":"x","context_length":4096,"context_window":9999,
            "input_modalities":["text","image"],"output_modalities":["text"],
            "prompt_text_token_price":20000,"completion_text_token_price":100000,
            "cached_prompt_text_token_price":5000}]}),
        pl_model::protocol::providers::xai::ID,
    )
    .await
    .remove(0);
    assert_eq!(xai.base.context_window, Some(9999));
    assert!(
        xai.extra
            .capabilities
            .supports_input_modality(ModelModality::Image),
        "the explicit Codex image declaration must reach the runtime"
    );
    let ModelPricing::Rates {
        currency, tiers, ..
    } = &xai.extra.pricing
    else {
        panic!("xAI native token price must be a token rate")
    };
    assert_eq!(currency.as_str(), "USD");
    assert_eq!(
        tiers[0].input_per_mtok,
        pl_model::model::parse_decimal("2.0").unwrap()
    );
    assert_eq!(
        tiers[0].output_per_mtok,
        pl_model::model::parse_decimal("10.0").unwrap()
    );
    assert_eq!(
        tiers[0].cache_read_per_mtok,
        Some(pl_model::model::parse_decimal("0.5").unwrap())
    );

    // OpenAI 不套用 xAI 字段，也不因此产生价格或窗口声明。
    let openai = discover(
        json!({"models":[{"slug":"x","context_length":4096,
            "prompt_text_token_price":20000,"completion_text_token_price":100000}]}),
        pl_model::protocol::providers::openai::ID,
    )
    .await
    .remove(0);
    assert_eq!(openai.base.context_window, None);
    assert_eq!(openai.extra.pricing, ModelPricing::Unknown);

    // 原生推理档位和 xAI 嵌套档位各自可用。
    let xai_codex = discover(
        json!({"data":[{"id":"x","supported_reasoning_levels":[{"effort":"low"}],
            "reasoningEfforts":[{"value":"low"}],"reasoning_effort":["low"]}]}),
        pl_model::protocol::providers::xai::ID,
    )
    .await
    .remove(0);
    assert_eq!(xai_codex.supported_efforts(), ["low"]);
    let xai_effort = discover(
        json!({"data":[{"id":"x","capabilities":{
            "reasoning_effort":["low","high"],"default_reasoning_effort":"high"}}]}),
        pl_model::protocol::providers::xai::ID,
    )
    .await
    .remove(0);
    assert_eq!(xai_effort.supported_efforts(), ["low", "high"]);
    assert_eq!(xai_effort.default_effort().as_deref(), Some("high"));
    assert_eq!(
        xai_effort
            .effort_parameter()
            .unwrap()
            .wire_for("high")
            .unwrap()
            .set[0]
            .path,
        "reasoning.effort"
    );

    // 缺模态声明的未知模型保持 text-only：只有 OpenAI/Codex 缺省 text+image。
    let openai_unknown = discover(
        json!({"models":[{"slug":"unknown"}]}),
        pl_model::protocol::providers::openai::ID,
    )
    .await
    .remove(0);
    assert!(
        openai_unknown
            .extra
            .capabilities
            .supports_input_modality(ModelModality::Image)
    );
    for kind in [
        pl_model::protocol::providers::deepseek::ID,
        pl_model::protocol::providers::xai::ID,
        pl_model::protocol::providers::mimo::ID,
    ] {
        let unknown = discover(json!({"data":[{"id":"unknown"}]}), kind.clone())
            .await
            .remove(0);
        assert!(
            !unknown
                .extra
                .capabilities
                .supports_input_modality(ModelModality::Image),
            "{kind:?} must not fabricate image input"
        );
        assert!(
            unknown.extra.binding.request.media.is_empty(),
            "{kind:?} must not fabricate a media profile"
        );
        assert_eq!(
            unknown
                .resolve_context(
                    None,
                    pl_model::model::AutoCompactDefaultPolicy::UnbundledOrManual
                )
                .context_window,
            None
        );
    }

    // OpenAI-compatible 共同契约可用，但 xAI 的 context_length 不生效。
    let mimo = discover(
        json!({"data":[{"id":"mimo-x","context_window":8192,"context_length":4096,
            "supports_function_calling":true}]}),
        pl_model::protocol::providers::mimo::ID,
    )
    .await
    .remove(0);
    assert_eq!(mimo.base.context_window, Some(8192));
    assert!(mimo.extra.capabilities.tools.function_calling);
}

#[tokio::test]
async fn missing_metadata_uses_exact_success_then_default_but_explicit_empty_and_false_win() {
    let definition = bundled_model_definition("openai").unwrap();
    let known = definition
        .models
        .iter()
        .find(|m| {
            !m.supported_efforts().is_empty()
                && m.extra
                    .capabilities
                    .supports_input_modality(ModelModality::Image)
        })
        .unwrap();
    let server = Server::responses(vec![
        http(200,"", &json!({"data":[{"id":known.base.slug}]}).to_string()),
        http(200,"", &json!({"models":[{"slug":known.base.slug,"supported_reasoning_levels":[],"input_modalities":[],"output_modalities":[],"supports_streaming":false,"supports_function_calling":false}]}).to_string()),
        http(200,"", &json!({"data":[{"id":"cached-only"}]}).to_string()),
        http(200,"", &json!({"data":[{"id":"cached-only","capabilities":{"input":[{"modality":"text","sources":[]}]}}]}).to_string()),
    ]).await;
    let query = ModelCatalogQuery::for_account(&provider(
        &server.url,
        pl_model::protocol::providers::openai::ID,
    ))
    .unwrap();
    let first = updated(query.execute(None).await.unwrap());
    assert_eq!(first[0].supported_efforts(), known.supported_efforts());
    assert_eq!(first[0].base.context_window, known.base.context_window);
    let second = updated(query.execute(None).await.unwrap());
    assert!(second[0].supported_efforts().is_empty());
    assert!(second[0].extra.capabilities.input.is_empty());
    assert!(second[0].extra.capabilities.output.is_empty());
    assert!(second[0].extra.binding.request.media.is_empty());
    assert!(!second[0].extra.capabilities.streaming);
    assert!(!second[0].extra.capabilities.tools.function_calling);
    let mut cached = first[0].clone();
    cached.base.slug = "cached-only".into();
    cached.base.context_window = Some(12345);
    cached.extra.capabilities.input = vec![pl_model::model::ModelInputCapability::text()];
    cached.extra.binding.request.media.clear();
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: None,
        models: vec![cached],
    };
    let third = updated(query.execute(Some(&cache)).await.unwrap());
    assert_eq!(third[0].base.context_window, Some(12345));
    assert_eq!(third[0].extra.pricing, ModelPricing::Unknown);
    assert!(
        !third[0]
            .extra
            .capabilities
            .supports_input_modality(ModelModality::Image)
    );
    let fourth = updated(query.execute(Some(&cache)).await.unwrap());
    assert!(
        !fourth[0]
            .extra
            .capabilities
            .supports_input_modality(ModelModality::Image)
    );
    assert!(fourth[0].extra.binding.request.media.is_empty());
    server.finish().await;
}

fn assert_direct_and_canonical_display_name(
    account: &AccountConfig,
    model_id: &str,
    expected: &str,
) {
    let direct = account
        .effective_models(None)
        .unwrap()
        .into_iter()
        .find(|model| model.base.slug == model_id)
        .unwrap();
    assert_eq!(direct.base.display_name, expected);

    let account_id = AccountId::new("display-name-account").unwrap();
    let mut canonical = AgentModelConfig {
        accounts: [(account_id.clone(), account.clone())].into(),
        routes: Default::default(),
    };
    canonical.reconcile_model_catalog().unwrap();
    let rebuilt = canonical.accounts[&account_id]
        .effective_models(None)
        .unwrap()
        .into_iter()
        .find(|model| model.base.slug == model_id)
        .unwrap();
    assert_eq!(rebuilt.base.display_name, expected);
}

#[tokio::test]
async fn display_name_presence_falls_back_within_their_account_across_live_and_cached_catalogs() {
    let definition = bundled_model_definition("openai").unwrap();
    let model = &definition.models[0];
    let model_id = model.base.slug.as_str();
    let local_name = model.base.display_name.as_str();
    let live_cases = [
        (json!({"data":[{"id":model_id}]}), local_name),
        (
            json!({"data":[{"id":model_id,"display_name":" \t "}]}),
            local_name,
        ),
        (
            json!({"data":[{"id":model_id,"display_name":model_id}]}),
            model_id,
        ),
        (
            json!({"data":[{"id":model_id,"display_name":"  Provider alias  "}]}),
            "  Provider alias  ",
        ),
    ];
    let mut observed = Vec::new();
    for (body, expected) in live_cases {
        let models = discover(body, pl_model::protocol::providers::openai::ID).await;
        let mut account = provider(
            "http://127.0.0.1:1",
            pl_model::protocol::providers::openai::ID,
        );
        account.set_model_catalog_overlay(models.clone()).unwrap();
        assert_direct_and_canonical_display_name(&account, model_id, expected);
        observed.push(models.into_iter().next().unwrap());
    }

    let mut unknown_account = provider(
        "http://127.0.0.1:2",
        pl_model::protocol::providers::openai::ID,
    );
    let unknown_id = "future-lowercase-model";
    unknown_account
        .set_model_catalog_overlay(
            discover(
                json!({"data":[{"id":unknown_id,"display_name":"   "}]}),
                pl_model::protocol::providers::openai::ID,
            )
            .await,
        )
        .unwrap();
    assert_direct_and_canonical_display_name(&unknown_account, unknown_id, unknown_id);

    for protocol in [
        pl_model::protocol::providers::openai::ID,
        pl_model::protocol::providers::deepseek::ID,
        pl_model::protocol::providers::xai::ID,
        pl_model::protocol::providers::mimo::ID,
    ] {
        let decoded = discover(
            json!({"data":[{
                "id":"shared-alias-model",
                "display_name":" \t ",
                "name":"Provider alias"
            }]}),
            protocol.clone(),
        )
        .await;
        assert_eq!(
            decoded[0].base.display_name, "Provider alias",
            "{protocol:?}"
        );
    }

    let mut cached_account = provider(
        "http://127.0.0.1:3",
        pl_model::protocol::providers::openai::ID,
    );
    let query = ModelCatalogQuery::for_account(&cached_account).unwrap();
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: Some("display-name-cache".into()),
        models: vec![serde_json::from_value(serde_json::to_value(&observed[2]).unwrap()).unwrap()],
    };
    cached_account
        .set_model_catalog_overlay(cache.models.clone())
        .unwrap();
    assert_direct_and_canonical_display_name(&cached_account, model_id, model_id);

    let mut inherited_id = cached_model(model_id, pl_model::protocol::providers::openai::ID);
    inherited_id.observation = Some(Default::default());
    inherited_id
        .observation
        .as_mut()
        .unwrap()
        .declare(pl_model::model::ModelMetadataField::ContextWindow);
    let mut legacy_default_cache = provider(
        "http://127.0.0.1:5",
        pl_model::protocol::providers::openai::ID,
    );
    legacy_default_cache
        .set_model_catalog_overlay(vec![inherited_id])
        .unwrap();
    assert_direct_and_canonical_display_name(&legacy_default_cache, model_id, local_name);

    let mut other_account = provider("http://127.0.0.1:4", pl_model::protocol::providers::xai::ID);
    other_account
        .set_model_catalog_overlay(
            discover(
                json!({"data":[{"id":model_id,"display_name":model_id}]}),
                pl_model::protocol::providers::xai::ID,
            )
            .await,
        )
        .unwrap();
    assert_direct_and_canonical_display_name(&other_account, model_id, model_id);
}

#[tokio::test]
async fn observed_window_lifts_undeclared_inherited_budget_limit() {
    // 真实 DeepSeek 名单只声明 context_window，且大于内置默认上限。
    let server = Server::json(json!({
        "data":[{"id":"deepseek-flash","context_window":1_048_576}]
    }))
    .await;
    let mut config = provider(&server.url, pl_model::protocol::providers::deepseek::ID);
    let models = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].base.slug, "deepseek-flash");
    assert_eq!(models[0].base.context_window, Some(1_048_576));
    assert_eq!(models[0].base.max_context_window, Some(1_048_576));
    // 未违反上限的继承默认预算保持原值。
    assert_eq!(models[0].extra.max_output_tokens, Some(384_000));
    config.set_model_catalog_overlay(models).unwrap();
    let entry = &config.effective_catalog(None).unwrap()[0];
    assert_eq!(entry.origin, pl_model::config::AccountModelOrigin::Online);
    assert_eq!(entry.model.base.max_context_window, Some(1_048_576));
    server.finish().await;
}

/// 在线显式声明必须优先于同精确 ID 的内置定义；单侧预算声明按观测事实收敛，
/// reasoning 关闭与空候选不补回内置项，最后一次成功结果经同身份缓存往返也不被内置骨架复活。
#[tokio::test]
async fn online_declarations_override_builtin_metadata_across_successful_polls() {
    let definition = bundled_model_definition("openai").unwrap();
    let builtin = definition
        .models
        .iter()
        .find(|model| model.base.slug == "gpt-6.1-sol")
        .unwrap();
    assert!(!builtin.supported_efforts().is_empty());
    assert!(builtin.extra.capabilities.reasoning);
    let server = Server::responses(vec![
        http(
            200,
            "",
            &json!({"data":[{"id":"gpt-6.1-sol","context_window":2_000_000}]}).to_string(),
        ),
        http(
            200,
            "",
            &json!({"data":[{"id":"gpt-6.1-sol","max_context_window":300_000}]}).to_string(),
        ),
        http(
            200,
            "",
            &json!({"data":[{"id":"gpt-6.1-sol","supports_reasoning":false}]}).to_string(),
        ),
        http(200, "", &json!({"data":[{"id":"gpt-6.1-sol"}]}).to_string()),
        http(
            200,
            "",
            &json!({"data":[{"id":"gpt-6.1-sol","parameters":[]}]}).to_string(),
        ),
        http(
            200,
            "",
            &json!({"data":[{"id":"unregistered-online-effort","description":"online only","parameters":[{"name":"effort","candidates":["low","high"],"wire":{"low":{"set":[{"path":"reasoning.effort","value":"low"}]},"high":{"set":[{"path":"reasoning.effort","value":"high"}]}}}]}]}).to_string(),
        ),
    ])
    .await;
    let query = ModelCatalogQuery::for_account(&provider(
        &server.url,
        pl_model::protocol::providers::openai::ID,
    ))
    .unwrap();
    let cache = |models: &[ModelDefinition]| ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: None,
        models: models.to_vec(),
    };

    // 在线只声明当前窗口：观测值抬升过时的内置上限，其余内置元数据按精确 ID 补全。
    let raised = updated(query.execute(None).await.unwrap());
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].base.context_window, Some(2_000_000));
    assert_eq!(raised[0].base.max_context_window, Some(2_000_000));
    assert_eq!(
        raised[0].extra.max_output_tokens,
        builtin.extra.max_output_tokens
    );
    assert_eq!(raised[0].base.display_name, builtin.base.display_name);
    assert_eq!(raised[0].base.description, builtin.base.description);
    assert_eq!(raised[0].extra.pricing, ModelPricing::Unknown);
    assert_eq!(raised[0].supported_efforts(), builtin.supported_efforts());
    assert!(raised[0].extra.capabilities.reasoning);
    let mut config = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    config.set_model_catalog_overlay(raised.clone()).unwrap();
    let effective = config.effective_catalog(None).unwrap();
    let entry = effective
        .iter()
        .find(|entry| entry.model.base.slug == builtin.base.slug)
        .unwrap();
    assert_eq!(entry.origin, pl_model::config::AccountModelOrigin::Online);
    // 价格仍只按本地精确 ID 关联。
    assert_eq!(
        entry.model.extra.standard_tariffs,
        builtin.extra.standard_tariffs
    );
    assert!(!entry.model.extra.standard_tariffs.is_empty());
    let descriptor = model_descriptor(entry);
    assert_eq!(descriptor.context_window, Some(2_000_000));
    assert_eq!(descriptor.max_context_window, Some(2_000_000));
    assert_eq!(descriptor.context.auto_compact_limit, Some(1_800_000));
    assert_eq!(
        entry
            .model
            .resolve_context(None, pl_model::model::AutoCompactDefaultPolicy::Bundled)
            .auto_compact_limit,
        Some(1_800_000)
    );
    assert!(descriptor.capabilities.reasoning);
    assert_eq!(
        descriptor
            .reasoning
            .as_ref()
            .map(|reasoning| reasoning.candidates.clone()),
        Some(builtin.supported_efforts())
    );

    // 在线只声明更小的上限：继承的当前窗口收敛到在线上限，不因内置窗口更大而拒绝整份名单。
    let narrowed = updated(query.execute(Some(&cache(&raised))).await.unwrap());
    assert_eq!(narrowed[0].base.context_window, Some(300_000));
    assert_eq!(narrowed[0].base.max_context_window, Some(300_000));
    assert_eq!(
        narrowed[0]
            .resolve_context(None, pl_model::model::AutoCompactDefaultPolicy::Bundled)
            .auto_compact_limit,
        Some(270_000)
    );

    // 在线明确关闭 reasoning：清除继承的 effort 候选；随后的 id-only 响应不复活内置候选。
    let closed = updated(query.execute(Some(&cache(&narrowed))).await.unwrap());
    assert!(!closed[0].extra.capabilities.reasoning);
    assert!(closed[0].effort_parameter().is_none());
    let id_only = updated(query.execute(Some(&cache(&closed))).await.unwrap());
    assert!(!id_only[0].extra.capabilities.reasoning);
    assert!(id_only[0].effort_parameter().is_none());
    assert_eq!(id_only[0].base.context_window, Some(300_000));
    assert_eq!(
        id_only[0].extra.max_output_tokens,
        builtin.extra.max_output_tokens
    );

    // 空 `parameters` 同样不继承内置候选，未单独声明的 reasoning 随在线候选收敛。
    let empty_parameters = updated(query.execute(Some(&cache(&id_only))).await.unwrap());
    assert!(!empty_parameters[0].extra.capabilities.reasoning);
    assert!(empty_parameters[0].effort_parameter().is_none());

    // 在线非空候选派生 reasoning=true，描述与候选按在线值透传。
    let online_effort = updated(
        query
            .execute(Some(&cache(&empty_parameters)))
            .await
            .unwrap(),
    );
    assert_eq!(online_effort[0].base.slug, "unregistered-online-effort");
    assert!(online_effort[0].extra.capabilities.reasoning);
    assert_eq!(online_effort[0].supported_efforts(), ["low", "high"]);
    // 在线声明的 wire 规则原样透传到该模型的 effort 参数。
    assert_eq!(
        online_effort[0]
            .effort_parameter()
            .as_ref()
            .and_then(|parameter| parameter.wire_for("high"))
            .map(|wire| wire.set[0].path.as_str()),
        Some("reasoning.effort")
    );
    assert_eq!(
        online_effort[0].base.description.as_deref(),
        Some("online only")
    );
    assert_eq!(online_effort[0].base.context_window, None);
    server.finish().await;

    // 在线声明自身冲突或越界时仍按无效预算/协议失败，不静默丢一方。
    for body in [
        json!({"data":[{"id":"gpt-6.1-sol","supports_reasoning":false,"effort":{"supported_levels":["low"]}}]}),
        json!({"data":[{"id":"gpt-6.1-sol","capabilities":{"reasoning":false},"supported_reasoning_levels":[{"effort":"high"}]}]}),
        json!({"data":[{"id":"gpt-6.1-sol","context_window":0}]}),
    ] {
        let conflict = Server::json(body).await;
        let query = ModelCatalogQuery::for_account(&provider(
            &conflict.url,
            pl_model::protocol::providers::openai::ID,
        ))
        .unwrap();
        let error = query.execute(None).await.unwrap_err();
        assert_eq!(error, ModelCatalogQueryError::Protocol);
        conflict.finish().await;
    }
}

/// 真实 `GET https://api.deepseek.com/models` 报文的完整解码回归。
///
/// 正文取自 `code/pl-provider-fixture/assets/model-lists/deepseek.json`（抓取日期
/// 2026-10-18），在测试内内联而不是读取 fixture crate 的资源路径：本文件的契约测试
/// 只依赖 pl-model 的公开 API，不把另一个 crate 的编译期资源布局变成前置条件。
const DEEPSEEK_MODELS_CAPTURE: &str = r#"{
  "object": "list",
  "data": [
    {
      "id": "deepseek-flash",
      "object": "model",
      "owned_by": "deepseek",
      "name": "DeepSeek-V4.1-Flash",
      "context_window": 1048576,
      "max_output_tokens": 393216,
      "input_modalities": [
        "text",
        "image"
      ],
      "output_modalities": [
        "text"
      ],
      "effort": {
        "supported_levels": [
          "low",
          "high",
          "max"
        ],
        "default_level": "high"
      },
      "api_capabilities": {
        "anthropic_messages": {
          "system_prompt_update": "in-history"
        }
      }
    },
    {
      "id": "deepseek-v4-pro",
      "object": "model",
      "owned_by": "deepseek",
      "name": "DeepSeek-V4-Pro",
      "context_window": 1048576,
      "max_output_tokens": 393216,
      "input_modalities": [
        "text"
      ],
      "output_modalities": [
        "text"
      ],
      "effort": {
        "supported_levels": [
          "low",
          "high",
          "max"
        ],
        "default_level": "high"
      },
      "api_capabilities": {
        "anthropic_messages": {
          "system_prompt_update": "leading-only"
        }
      }
    }
  ]
}
"#;

#[tokio::test]
async fn captured_deepseek_inventory_decodes_metadata_and_keeps_local_pricing() {
    let server = Server::responses(vec![http(200, "", DEEPSEEK_MODELS_CAPTURE)]).await;
    let mut config = provider(&server.url, pl_model::protocol::providers::deepseek::ID);
    let models = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    server.finish().await;
    assert_eq!(
        models
            .iter()
            .map(|model| model.base.slug.as_str())
            .collect::<Vec<_>>(),
        ["deepseek-flash", "deepseek-v4-pro"]
    );
    // 未知字段（如 `api_capabilities`）被忽略，且不使整份名单解析失败。
    let flash = models
        .iter()
        .find(|model| model.base.slug == "deepseek-flash")
        .unwrap();
    assert_eq!(flash.base.display_name, "DeepSeek-V4.1-Flash");
    assert_eq!(flash.base.context_window, Some(1_048_576));
    // 观测窗口高于内置上限 1_000_000 时抬升继承上限。
    assert_eq!(flash.base.max_context_window, Some(1_048_576));
    // API 明确声明的输出上限覆盖内置的 384_000。
    assert_eq!(flash.extra.max_output_tokens, Some(393_216));
    assert_eq!(flash.supported_efforts(), ["low", "high", "max"]);
    assert!(
        flash
            .extra
            .capabilities
            .supports_input_modality(ModelModality::Text)
    );
    assert!(
        flash
            .extra
            .capabilities
            .supports_input_modality(ModelModality::Image)
    );
    assert_eq!(flash.extra.capabilities.output, vec![ModelModality::Text]);
    // 在线探测从不采信 API 价格。
    assert_eq!(flash.extra.pricing, ModelPricing::Unknown);
    config.set_model_catalog_overlay(models).unwrap();
    let definition = bundled_model_definition("deepseek").unwrap();
    let effective = config.effective_catalog(None).unwrap();
    for model_id in ["deepseek-flash", "deepseek-v4-pro"] {
        let entry = effective
            .iter()
            .find(|entry| entry.model.base.slug == model_id)
            .unwrap();
        assert_eq!(entry.origin, pl_model::config::AccountModelOrigin::Online);
        // 价格只按该 provider 绑定目录的大小写敏感精确 ID 关联。
        let local = definition
            .models
            .iter()
            .find(|model| model.base.slug == model_id)
            .unwrap();
        assert_eq!(
            entry.model.extra.standard_tariffs,
            local.extra.standard_tariffs
        );
        assert!(!entry.model.extra.standard_tariffs.is_empty());
    }
}

/// DeepSeek 布局：在线关闭 reasoning 时同时清除继承的 effort 候选和 `thinking` 基础 body，
/// 在线只声明更小上限时继承的当前窗口收敛；同身份缓存往返不复活内置项，本地精确计价保持。
#[tokio::test]
async fn deepseek_online_reasoning_closure_drops_thinking_body_and_narrows_inherited_window() {
    use pl_model::{
        completion::{CompletionRequest, ContentPart, Message, MessageContent, MessageRole},
        runtime::ModelInvocationContext,
    };
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
    let definition = bundled_model_definition("deepseek").unwrap();
    let builtin = definition
        .models
        .iter()
        .find(|model| model.base.slug == "deepseek-flash")
        .unwrap();
    let builtin_pro = definition
        .models
        .iter()
        .find(|model| model.base.slug == "deepseek-v4-pro")
        .unwrap();
    assert!(!builtin.supported_efforts().is_empty());
    assert!(builtin.extra.capabilities.reasoning);
    assert_eq!(
        builtin.extra.binding.request.body["thinking"]["type"],
        serde_json::json!("enabled")
    );
    let server = Server::responses(vec![
        http(
            200,
            "",
            &json!({"data":[
                {"id":"deepseek-flash","context_window":1_048_576,"max_output_tokens":393_216,"capabilities":{"reasoning":false}},
                {"id":"deepseek-v4-pro","max_context_window":524_288,"effort":{"supported_levels":["max"],"default_level":"max"}}
            ]})
            .to_string(),
        ),
        // 同身份 304 等价路径：只给出 ID，继承的同身份成功结果不得由内置骨架补回。
        http(
            200,
            "",
            &json!({"data":[{"id":"deepseek-flash"},{"id":"deepseek-v4-pro"}]}).to_string(),
        ),
    ])
    .await;
    let mut config = provider(&server.url, pl_model::protocol::providers::deepseek::ID);
    let query = ModelCatalogQuery::for_account(&config).unwrap();
    let models = updated(query.execute(None).await.unwrap());
    assert_eq!(
        models
            .iter()
            .map(|model| model.base.slug.as_str())
            .collect::<Vec<_>>(),
        ["deepseek-flash", "deepseek-v4-pro"]
    );
    let flash = &models[0];
    assert_eq!(flash.base.context_window, Some(1_048_576));
    // 在线只声明当前窗口时，继承的内置上限仍按观测值抬升。
    assert_eq!(flash.base.max_context_window, Some(1_048_576));
    assert_eq!(flash.extra.max_output_tokens, Some(393_216));
    assert!(!flash.extra.capabilities.reasoning);
    assert!(flash.effort_parameter().is_none());
    assert!(flash.extra.binding.request.body.get("thinking").is_none());
    // 在线探测从不采信 API 价格。
    assert_eq!(flash.extra.pricing, ModelPricing::Unknown);
    let pro = &models[1];
    // 在线只声明更小的上限：继承的 1_000_000 当前窗口收敛到该上限。
    assert_eq!(pro.base.context_window, Some(524_288));
    assert_eq!(pro.base.max_context_window, Some(524_288));
    assert_eq!(
        pro.extra.max_output_tokens,
        builtin_pro.extra.max_output_tokens
    );
    // 在线非空候选替换内置候选，并派生 reasoning 与 thinking 基础 body。
    assert_eq!(pro.supported_efforts(), ["max"]);
    assert!(pro.extra.capabilities.reasoning);
    assert_eq!(
        pro.extra.binding.request.body["thinking"]["type"],
        serde_json::json!("enabled")
    );

    // 有效目录只按精确 ID 关联本地价格，在线清除结果不被内置定义重写。
    config.set_model_catalog_overlay(models.clone()).unwrap();
    let effective = config.effective_catalog(None).unwrap();
    let flash_entry = effective
        .iter()
        .find(|entry| entry.model.base.slug == "deepseek-flash")
        .unwrap();
    assert_eq!(
        flash_entry.origin,
        pl_model::config::AccountModelOrigin::Online
    );
    assert_eq!(
        flash_entry.model.extra.standard_tariffs,
        builtin.extra.standard_tariffs
    );
    assert!(!flash_entry.model.extra.standard_tariffs.is_empty());
    assert!(!flash_entry.model.extra.capabilities.reasoning);
    assert!(flash_entry.model.effort_parameter().is_none());
    let descriptor = model_descriptor(flash_entry);
    assert!(descriptor.reasoning.is_none());
    assert!(!descriptor.capabilities.reasoning);
    assert_eq!(descriptor.max_context_window, Some(1_048_576));
    let pro_entry = effective
        .iter()
        .find(|entry| entry.model.base.slug == "deepseek-v4-pro")
        .unwrap();
    assert_eq!(pro_entry.model.extra.pricing, builtin_pro.extra.pricing);
    assert_eq!(pro_entry.model.base.context_window, Some(524_288));
    assert_eq!(
        model_descriptor(pro_entry)
            .reasoning
            .as_ref()
            .map(|reasoning| reasoning.candidates.clone()),
        Some(vec!["max".to_string()])
    );

    // 同身份成功缓存作为下次补全来源：清除结果与在线上限保持，不复活内置 current 窗口与 thinking。
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: None,
        models,
    };
    let roundtrip = updated(query.execute(Some(&cache)).await.unwrap());
    server.finish().await;
    let flash = &roundtrip[0];
    assert_eq!(flash.base.context_window, Some(1_048_576));
    assert!(!flash.extra.capabilities.reasoning);
    assert!(flash.effort_parameter().is_none());
    assert!(flash.extra.binding.request.body.get("thinking").is_none());
    let pro = &roundtrip[1];
    assert_eq!(pro.base.context_window, Some(524_288));
    assert_eq!(pro.supported_efforts(), ["max"]);

    // 必要运行时 wire：清除结果在真实请求体里既无 thinking 也无 reasoning_effort。
    let fixture = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        "hello",
        0,
        Reply::Sse(responses_text(
            "answer",
            "deepseek-reasoning-closed",
            "deepseek-flash",
        )),
    )])
    .await
    .unwrap();
    let runtime = pl_model::runtime::new_with_account_id(
        "fixture",
        pl_model::protocol::providers::deepseek::endpoint(Some(fixture.base_url())),
        flash.clone(),
    )
    .unwrap();
    let request = CompletionRequest::builder()
        .messages(vec![Message {
            role: MessageRole::User,
            content: MessageContent::new(vec![ContentPart::Text {
                text: "hello".into(),
            }]),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
            presentation: Default::default(),
        }])
        .build();
    runtime
        .complete(request, ModelInvocationContext::new(Default::default()))
        .await
        .unwrap();
    let records = fixture.finish().await.unwrap();
    assert!(records[0].body.get("thinking").is_none());
    assert!(records[0].body.get("reasoning_effort").is_none());
}

#[tokio::test]
async fn explicit_inconsistent_window_pair_fails_without_lifting_or_caching() {
    let server = Server::json(json!({
        "data":[{"id":"deepseek-flash","context_window":2_000_000,"max_context_window":1_000_000}]
    }))
    .await;
    let query = ModelCatalogQuery::for_account(&provider(
        &server.url,
        pl_model::protocol::providers::deepseek::ID,
    ))
    .unwrap();
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: None,
        models: vec![cached_model(
            "last-good",
            pl_model::protocol::providers::deepseek::ID,
        )],
    };
    let error = query.execute(Some(&cache)).await.unwrap_err();
    assert_eq!(error, ModelCatalogQueryError::Protocol);
    assert_eq!(cache.models[0].base.slug, "last-good");
    server.finish().await;
}

#[tokio::test]
async fn overlay_keeps_bundled_manual_models_and_prices_join_only_local_exact_ids() {
    let definition = bundled_model_definition("openai").unwrap();
    let known = &definition.models[0];
    let model_id = known.base.slug.clone();
    let foreign = bundled_model_definition("deepseek").unwrap().models[0]
        .base
        .slug
        .clone();
    let api = discover(json!({"data":[{"id":model_id},{"id":model_id.to_uppercase()},{"id":format!("{model_id}-variant")},{"id":foreign},{"id":"manual"}]}), pl_model::protocol::providers::openai::ID).await;
    let mut config = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    let mut manual = ModelDefinition::compatible("manual");
    manual.base.display_name = "Authoritative manual model".into();
    manual.extra.pricing = known.extra.pricing.clone();
    if let pl_model::config::AccountModelCatalogConfig::Bundled {
        additional_models, ..
    } = &mut config.catalog
    {
        additional_models.push(manual.clone().into());
    }
    config.set_model_catalog_overlay(api).unwrap();
    let effective = config
        .effective_catalog(None)
        .unwrap()
        .into_iter()
        .filter(|entry| entry.enabled)
        .map(|entry| entry.model)
        .collect::<Vec<_>>();
    assert_eq!(
        effective
            .iter()
            .find(|m| m.base.slug == model_id)
            .unwrap()
            .extra
            .pricing,
        known.extra.pricing
    );
    for model in effective
        .iter()
        .filter(|m| m.base.slug != model_id && m.base.slug != "manual")
    {
        assert_eq!(model.extra.pricing, ModelPricing::Unknown);
        assert_eq!(model.base.context_window, None);
    }
    let resolved = effective.iter().find(|m| m.base.slug == "manual").unwrap();
    assert_eq!(resolved.base.display_name, manual.base.display_name);
    assert_eq!(resolved.extra.pricing, manual.extra.pricing);
    assert_eq!(
        resolved.extra.binding.transport,
        ModelTransportProfile::responses_websocket()
    );
    manual
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_websocket());
    let persisted = serde_json::to_value(&config).unwrap();
    let reread: AccountConfig = serde_json::from_value(persisted).unwrap();
    assert!(!reread.has_model_catalog_overlay());
    config.set_model_catalog_overlay(Vec::new()).unwrap();
    let mut expected = definition.models.clone();
    expected.push(manual);
    expected.sort_by(|a, b| a.base.slug.cmp(&b.base.slug));
    assert_eq!(config.effective_models(None).unwrap(), expected);
    assert_eq!(
        config
            .selectable_catalog(None)
            .unwrap()
            .into_iter()
            .map(|entry| entry.model.base.slug)
            .collect::<Vec<_>>(),
        ["manual"]
    );
    if let pl_model::config::AccountModelCatalogConfig::Bundled {
        additional_models, ..
    } = &mut config.catalog
    {
        additional_models.push(known.clone().into());
    }
    let catalog = config.effective_catalog(None).unwrap();
    let mut matches = catalog
        .iter()
        .filter(|entry| entry.model.base.slug == known.base.slug);
    let edited = matches.next().unwrap();
    assert!(matches.next().is_none());
    assert_eq!(edited.origin, pl_model::config::AccountModelOrigin::Manual);
    assert!(!edited.enabled);
    let empty = discover(
        json!({"data":[]}),
        pl_model::protocol::providers::deepseek::ID,
    )
    .await;
    assert!(empty.is_empty());
    let mut fresh = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::deepseek::ID,
    );
    fresh.set_model_catalog_overlay(empty).unwrap();
    assert!(!fresh.effective_catalog(None).unwrap().is_empty());
    assert!(fresh.selectable_catalog(None).unwrap().is_empty());
}

#[tokio::test]
async fn availability_preserves_removed_choice_without_weakening_strict_edits_or_structure_validation()
 {
    let mut selected_provider = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    let mut selected = selected_provider.effective_models(None).unwrap()[0].clone();
    selected.base.slug = "remote-only-choice".into();
    selected_provider
        .set_model_catalog_overlay(vec![selected.clone()])
        .unwrap();
    selected_provider
        .set_model_connection_mode(
            &selected.base.slug,
            pl_model::protocol::ConnectionMode::Http,
        )
        .unwrap();
    selected_provider
        .set_model_auto_compact_override(&selected.base.slug, Some(1234))
        .unwrap();
    selected_provider
        .set_model_catalog_overlay(Vec::new())
        .unwrap();
    let id = AccountId::new("instance-a").unwrap();
    let role = AgentRoleId::new("explorer").unwrap();
    let route = ModelRouteConfig {
        account_id: id.clone(),
        model_id: selected.base.slug.clone(),
        effort: selected.default_effort().map(ReasoningEffort::new),
    };
    let mut config = AgentModelConfig {
        accounts: [(id.clone(), selected_provider)].into(),
        routes: [(role.clone(), route.clone())].into(),
    };
    config.validate_declarations().unwrap();
    assert_eq!(
        config.route_availability(&route).unwrap(),
        ModelRouteAvailability::ModelUnavailable {
            account_id: id.clone(),
            model_id: selected.base.slug.clone()
        }
    );
    assert!(config.validate().is_err());
    assert!(config.resolve(&role).is_err());
    assert_eq!(config.routes[&role], route);
    let from_disk: AgentModelConfig =
        serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
    from_disk.validate_declarations().unwrap();
    assert!(matches!(
        from_disk.route_availability(&route).unwrap(),
        ModelRouteAvailability::ModelUnavailable { .. }
    ));
    assert!(from_disk.validate().is_err());

    // A remote model can remain present while withdrawing a saved connection candidate.
    let mut narrowed = cached_model(
        "connection-choice",
        pl_model::protocol::providers::openai::ID,
    );
    narrowed.extra.binding.transport.supported_connection_modes = vec![ConnectionMode::WebSocket];
    let server = Server::json(json!({"models":[{
        "slug": narrowed.base.slug,
        "binding": narrowed.extra.binding,
        "input_modalities": ["text"],
        "context_window": 64000
    }]}))
    .await;
    let mut connection_provider = provider(&server.url, pl_model::protocol::providers::openai::ID);
    connection_provider
        .set_model_catalog_overlay(vec![cached_model(
            "connection-choice",
            pl_model::protocol::providers::openai::ID,
        )])
        .unwrap();
    connection_provider
        .set_model_connection_mode("connection-choice", ConnectionMode::Http)
        .unwrap();
    let desired_before_observation = serde_json::to_value(&connection_provider).unwrap();
    let query = ModelCatalogQuery::for_account(&connection_provider).unwrap();
    let observed = updated(query.execute(None).await.unwrap());
    assert_eq!(
        observed[0].extra.binding.transport,
        narrowed.extra.binding.transport
    );
    connection_provider
        .set_model_catalog_overlay(observed)
        .unwrap();
    connection_provider.validate_declarations(&id).unwrap();
    let display = model_descriptor(&connection_provider.effective_catalog(None).unwrap()[0]);
    assert_eq!(display.context_window, Some(64000));
    assert_eq!(display.transport.default_connection_mode, "web_socket");
    assert_eq!(display.transport.connection_modes.len(), 1);
    assert_eq!(display.transport.connection_modes[0].id, "web_socket");
    assert_eq!(
        connection_provider.connection_overrides()["connection-choice"],
        ConnectionMode::Http
    );
    let connection_route = ModelRouteConfig {
        account_id: id.clone(),
        model_id: "connection-choice".into(),
        effort: None,
    };
    let mut connection_config = AgentModelConfig {
        accounts: [(id.clone(), connection_provider)].into(),
        routes: [(role.clone(), connection_route.clone())].into(),
    };
    connection_config.validate_declarations().unwrap();
    assert_eq!(
        connection_config
            .route_availability(&connection_route)
            .unwrap(),
        ModelRouteAvailability::ConnectionUnavailable {
            account_id: id.clone(),
            model_id: "connection-choice".into(),
            connection_mode: ConnectionMode::Http,
        }
    );
    assert!(connection_config.validate().is_err());
    assert!(connection_config.resolve(&role).is_err());
    assert!(
        connection_config
            .resolve_route(role.clone(), &connection_route)
            .is_err()
    );
    assert_eq!(
        serde_json::to_value(&connection_config.accounts[&id]).unwrap(),
        desired_before_observation
    );
    assert_eq!(connection_config.routes[&role], connection_route);
    let mut manual_config = connection_config.clone();
    if let pl_model::config::AccountModelCatalogConfig::Bundled {
        additional_models, ..
    } = &mut manual_config.accounts.get_mut(&id).unwrap().catalog
    {
        let mut manual = narrowed.clone();
        manual.extra.binding.transport = ModelTransportProfile::responses_http();
        additional_models.push(manual.into());
    }
    // The same-ID manual declaration, not the remote WS-only one, is authoritative.
    manual_config.validate().unwrap();
    assert_eq!(
        manual_config.route_availability(&connection_route).unwrap(),
        ModelRouteAvailability::Available
    );
    assert_eq!(
        manual_config
            .resolve(&role)
            .unwrap()
            .model
            .extra
            .binding
            .transport
            .default_connection_mode,
        ConnectionMode::Http
    );
    if let pl_model::config::AccountModelCatalogConfig::Bundled {
        additional_models, ..
    } = &mut manual_config.accounts.get_mut(&id).unwrap().catalog
    {
        additional_models[0] = narrowed.clone().into();
    }
    assert!(manual_config.validate_declarations().is_err());
    assert!(manual_config.route_availability(&connection_route).is_err());
    assert!(manual_config.resolve(&role).is_err());
    let mut explicit = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::endpoint(None),
        vec![narrowed.clone()],
    );
    if let pl_model::config::AccountModelCatalogConfig::Explicit {
        connection_overrides,
        ..
    } = &mut explicit.catalog
    {
        connection_overrides.insert(narrowed.base.slug.clone(), ConnectionMode::Http);
    }
    assert!(explicit.effective_models(None).is_err());
    assert!(explicit.validate_declarations(&id).is_err());
    let mut non_discovery = connection_config.clone();
    let provider = non_discovery.accounts.get_mut(&id).unwrap();
    let connection_overrides = provider.connection_overrides().clone();
    let auto_compact_overrides = provider.auto_compact_overrides().clone();
    provider.catalog = pl_model::config::AccountModelCatalogConfig::Bundled {
        catalog: ModelCatalogId::new("zhipu").unwrap(),
        additional_models: Vec::new(),
        connection_overrides,
        auto_compact_overrides,
    };
    non_discovery.validate_declarations().unwrap();
    let mut bad_profile = manual_config.clone();
    if let pl_model::config::AccountModelCatalogConfig::Bundled {
        additional_models,
        connection_overrides,
        ..
    } = &mut bad_profile.accounts.get_mut(&id).unwrap().catalog
    {
        // Even an otherwise valid override cannot repair a contradictory declared default.
        additional_models[0].extra["binding"]["transport"]["default_connection_mode"] =
            json!("http");
        connection_overrides.insert(narrowed.base.slug.clone(), ConnectionMode::WebSocket);
    }
    assert!(bad_profile.validate_declarations().is_err());
    let instance = connection_config.accounts.get_mut(&id).unwrap();
    assert!(
        instance
            .set_model_connection_mode("connection-choice", ConnectionMode::Http)
            .is_err()
    );
    assert_eq!(
        instance.connection_overrides()["connection-choice"],
        ConnectionMode::Http
    );
    instance
        .set_model_connection_mode("connection-choice", ConnectionMode::WebSocket)
        .unwrap();
    assert_eq!(
        connection_config
            .route_availability(&connection_route)
            .unwrap(),
        ModelRouteAvailability::Available
    );
    connection_config.validate().unwrap();
    assert_eq!(
        connection_config
            .resolve(&role)
            .unwrap()
            .model
            .extra
            .binding
            .transport
            .default_connection_mode,
        ConnectionMode::WebSocket
    );
    // Only discovery was sent: rejected resolution cannot construct a fallback inference request.
    let requests = server.finish().await;
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /models?client_version=0.179.0 HTTP/1.1\r\n"));

    let mut current = selected.clone();
    current.set_parameters(Vec::new());
    current.extra.binding.request.body.clear();
    config
        .accounts
        .get_mut(&id)
        .unwrap()
        .set_model_catalog_overlay(vec![current])
        .unwrap();
    assert!(matches!(
        config.route_availability(&route).unwrap(),
        ModelRouteAvailability::EffortUnavailable { .. }
    ));
    let mut manual = ModelDefinition::compatible("manual-choice");
    manual.set_parameters(Vec::new());
    if let pl_model::config::AccountModelCatalogConfig::Bundled {
        additional_models, ..
    } = &mut config.accounts.get_mut(&id).unwrap().catalog
    {
        additional_models.push(manual.into());
    }
    let manual_route = ModelRouteConfig {
        account_id: id.clone(),
        model_id: "manual-choice".into(),
        effort: Some(ReasoningEffort::new("undeclared")),
    };
    assert!(matches!(
        config.route_availability(&manual_route),
        Err(pl_protocol::PureError::ConfigError(_))
    ));
    config.routes.insert(role, manual_route);
    assert!(matches!(
        config.validate_declarations(),
        Err(pl_protocol::PureError::ConfigError(_))
    ));
    config.accounts.get_mut(&id).unwrap().name.clear();
    assert!(config.route_availability(&route).is_err());
}

#[tokio::test]
async fn invalid_declaration_rejects_whole_response_without_leaking_response_or_mutating_cache() {
    let invalid_profile = json!({"transport":{"protocol":"chat_completions","supported_connection_modes":["web_socket"],"default_connection_mode":"web_socket"},"request":{"protocol":{"api":"chatCompletions","parallelToolCalls":false,"maxTokensField":"max_tokens","includeUsage":false,"toolStream":false}}});
    let mut invalid_bodies = vec![
        json!({"data":[{"id":" "}]}),
        json!({"data":[{"id":"ok","context_window":0}]}),
        json!({"data":[{"id":"ok","max_output_tokens":-1}]}),
        json!({"data":[{"id":"ok","effort":{"supported_levels":["one"],"default_level":"absent"}}]}),
        json!({"data":[{"id":"ok","effort":{"supported_levels":["one"],"default_level":"one"},"default_reasoning_level":"absent"}]}),
        json!({"data":[{"id":"ok","reasoningEfforts":[{"value":"low","default":true},{"value":"high","default":true}]}]}),
        json!({"data":[{"id":"ok","reasoningEfforts":[{"value":"low","default":true}],"reasoningEffort":"high"}]}),
        json!({"data":[{"id":"ok","reasoningEfforts":[{"value":"low"}],"supportsReasoningEffort":false}]}),
        json!({"data":[{"id":"ok","reasoningEfforts":[{"value":"low"},{"value":"low"}]}]}),
        json!({"models":[{"slug":"ok","supported_reasoning_levels":[{"effort":"one"},{"effort":"one"}]}]}),
        json!({"data":[{"id":"ok","binding":invalid_profile}]}),
        json!({"data":[{"id":"ok","input_modalities":["video"]}]}),
        json!({"data":[{"id":"ok","parameters":[{"name":"effort","candidates":["a"],"wire":{}}]}]}),
        json!({"error":{"message":"synthetic-secret-response"},"data":[]}),
        json!({"success":false,"data":[]}),
        json!({"models":[],"data":[]}),
        json!({"not-models":[]}),
    ];
    for (protocol, modes, default) in [
        ("responses", json!([]), "web_socket"),
        (
            "responses",
            json!(["web_socket", "web_socket"]),
            "web_socket",
        ),
        ("responses", json!(["web_socket", "unknown"]), "web_socket"),
        ("responses", json!(["web_socket"]), "http"),
        ("responses", json!(["http", "web_socket"]), "http"),
        ("unknown", json!(["web_socket"]), "web_socket"),
    ] {
        let mut binding = serde_json::to_value(
            cached_model("invalid-profile", pl_model::protocol::providers::openai::ID)
                .extra
                .binding,
        )
        .unwrap();
        binding["transport"]["protocol"] = json!(protocol);
        binding["transport"]["supported_connection_modes"] = modes;
        binding["transport"]["default_connection_mode"] = json!(default);
        invalid_bodies.push(json!({"models":[{"slug":"valid-before-invalid"},{"slug":"invalid-profile","binding":binding}]}));
    }
    for body in invalid_bodies {
        let server = Server::json(body).await;
        let query = ModelCatalogQuery::for_account(&provider(
            &server.url,
            pl_model::protocol::providers::openai::ID,
        ))
        .unwrap();
        let cache = ModelCatalogQueryCache {
            identity: query.identity().into(),
            etag: None,
            models: vec![cached_model(
                "last-good",
                pl_model::protocol::providers::openai::ID,
            )],
        };
        let error = query.execute(Some(&cache)).await.unwrap_err();
        assert_eq!(error, ModelCatalogQueryError::Protocol);
        assert!(!format!("{error:?}: {error}").contains("synthetic-secret-response"));
        assert_eq!(cache.models[0].base.slug, "last-good");
        server.finish().await;
    }
}

#[tokio::test]
async fn conditional_304_requires_same_identity_success_and_returns_etag() {
    let server = Server::responses(vec![
        http(200, "ETag: \"version-a\"\r\n", "{\"data\":[]}"),
        http(304, "", ""),
        http(304, "", ""),
    ])
    .await;
    let query = ModelCatalogQuery::for_account(&provider(
        &server.url,
        pl_model::protocol::providers::openai::ID,
    ))
    .unwrap();
    let ModelCatalogQueryResult::Updated {
        identity,
        etag,
        models,
    } = query.execute(None).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(etag.as_deref(), Some("\"version-a\""));
    let cache = ModelCatalogQueryCache {
        identity: identity.clone(),
        etag: etag.clone(),
        models,
    };
    assert_eq!(
        query.execute(Some(&cache)).await.unwrap(),
        ModelCatalogQueryResult::NotModified { identity, etag }
    );
    assert_eq!(
        query.execute(None).await.unwrap_err(),
        ModelCatalogQueryError::UnexpectedNotModified
    );
    let mut corrupt = cache.clone();
    let mut priced = cached_model("cached-price", pl_model::protocol::providers::openai::ID);
    priced.extra.pricing = ModelPricing::rates(
        pl_model::model::Currency::new("USD").unwrap(),
        vec![pl_model::model::TokenPriceTier::flat(
            -pl_model::model::parse_decimal("1.0").unwrap(),
            pl_model::model::parse_decimal("2.0").unwrap(),
            None,
            None,
        )],
    );
    corrupt.models.push(priced);
    assert_eq!(
        query.execute(Some(&corrupt)).await.unwrap_err(),
        ModelCatalogQueryError::Protocol
    );
    let mut changed = cache;
    changed.identity = "different-query".into();
    assert_eq!(
        query.execute(Some(&changed)).await.unwrap_err(),
        ModelCatalogQueryError::CacheIdentity
    );
    let requests = server.finish().await;
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains("if-none-match: \"version-a\"\r\n")
    );
    assert!(!requests[2].to_ascii_lowercase().contains("if-none-match:"));
}

#[tokio::test]
async fn discovery_profile_validity_is_independent_of_connection_mode_order() {
    let mut model = cached_model("profile-order", pl_model::protocol::providers::openai::ID);
    model
        .extra
        .binding
        .transport
        .supported_connection_modes
        .reverse();
    let models = discover(
        json!({"data":[{"id":model.base.slug,"binding":model.extra.binding,"input_modalities":["text"]}]}),
        pl_model::protocol::providers::openai::ID,
    )
    .await;
    assert_eq!(
        models[0].extra.binding.transport,
        ModelTransportProfile::responses_websocket()
    );
    let mut config = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    config
        .set_model_catalog_overlay(vec![model.clone()])
        .unwrap();
    config
        .set_model_connection_mode("profile-order", pl_model::protocol::ConnectionMode::Http)
        .unwrap();
    assert_eq!(
        config
            .effective_models(None)
            .unwrap()
            .into_iter()
            .find(|model| model.base.slug == "profile-order")
            .unwrap()
            .extra
            .binding
            .transport
            .default_connection_mode,
        pl_model::protocol::ConnectionMode::Http
    );

    model.extra.binding.transport.supported_connection_modes = vec![ConnectionMode::WebSocket];
    let server = Server::responses(vec![
        http(
            200,
            "ETag: \"narrowed\"\r\n",
            &json!({"models":[{"slug":model.base.slug,"binding":model.extra.binding,"input_modalities":["text"]}]}).to_string(),
        ),
        http(304, "", ""),
        http(200, "", &json!({"data":[{"id":model.base.slug}]}).to_string()),
    ])
    .await;
    let query = ModelCatalogQuery::for_account(&provider(
        &server.url,
        pl_model::protocol::providers::openai::ID,
    ))
    .unwrap();
    let cache = ModelCatalogQueryCache {
        identity: query.identity().into(),
        etag: Some("\"narrowed\"".into()),
        models: updated(query.execute(None).await.unwrap()),
    };
    assert_eq!(
        cache.models[0].extra.binding.transport,
        model.extra.binding.transport
    );
    assert!(matches!(
        query.execute(Some(&cache)).await.unwrap(),
        ModelCatalogQueryResult::NotModified { .. }
    ));
    let inherited = updated(query.execute(Some(&cache)).await.unwrap());
    assert_eq!(
        inherited[0].extra.binding.transport,
        model.extra.binding.transport
    );
    config.set_model_catalog_overlay(inherited.clone()).unwrap();
    let descriptor = model_descriptor(
        &config
            .effective_catalog(None)
            .unwrap()
            .into_iter()
            .find(|entry| entry.model.base.slug == model.base.slug)
            .unwrap(),
    );
    assert_eq!(descriptor.transport.connection_modes.len(), 1);
    assert_eq!(descriptor.transport.connection_modes[0].id, "web_socket");
    for modes in [
        Vec::new(),
        vec![ConnectionMode::WebSocket, ConnectionMode::WebSocket],
        vec![ConnectionMode::Http],
    ] {
        let mut invalid = inherited.clone();
        invalid[0]
            .extra
            .binding
            .transport
            .supported_connection_modes = modes;
        assert!(config.set_model_catalog_overlay(invalid.clone()).is_err());
        let invalid_cache = ModelCatalogQueryCache {
            models: invalid,
            ..cache.clone()
        };
        assert_eq!(
            query.execute(Some(&invalid_cache)).await.unwrap_err(),
            ModelCatalogQueryError::Protocol
        );
    }
    assert_eq!(
        config
            .effective_catalog(None)
            .unwrap()
            .into_iter()
            .filter(|entry| entry.origin == pl_model::config::AccountModelOrigin::Online)
            .map(|entry| entry.model)
            .collect::<Vec<_>>(),
        inherited
    );
    let requests = server.finish().await;
    assert_eq!(requests.len(), 3);
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains("if-none-match: \"narrowed\"\r\n")
    );

    let deepseek = cached_model(
        "deepseek-profile",
        pl_model::protocol::providers::deepseek::ID,
    );
    let observed = discover(
        json!({"data":[{"id":deepseek.base.slug,"binding":deepseek.extra.binding,"input_modalities":["text"]}]}),
        pl_model::protocol::providers::deepseek::ID,
    )
    .await;
    assert_eq!(
        observed[0].extra.binding.transport,
        ModelTransportProfile::responses_http()
    );
    let server =
        Server::json(json!({"models":[{"slug":model.base.slug,"binding":model.extra.binding}]}))
            .await;
    let query = ModelCatalogQuery::for_account(&provider(
        &server.url,
        pl_model::protocol::providers::deepseek::ID,
    ))
    .unwrap();
    assert_eq!(
        query.execute(None).await.unwrap_err(),
        ModelCatalogQueryError::Protocol
    );
    server.finish().await;
}

#[tokio::test]
async fn failed_http_redirect_and_body_caps_are_typed_and_never_expose_arbitrary_text() {
    for (response, expected) in [
        (
            http(401, "", "synthetic-token arbitrary body"),
            ModelCatalogQueryError::Http { status: 401 },
        ),
        (
            http(302, "Location: http://127.0.0.1:1/secret\r\n", ""),
            ModelCatalogQueryError::Http { status: 302 },
        ),
        (
            http(503, "Retry-After: 30\r\n", "provider internal secret"),
            ModelCatalogQueryError::Http { status: 503 },
        ),
        (
            http(200, "", "not json synthetic-secret"),
            ModelCatalogQueryError::Protocol,
        ),
        (
            http(200, "", &"x".repeat(4 * 1024 * 1024 + 1)),
            ModelCatalogQueryError::TooLarge,
        ),
        (
            format!(
                "HTTP/1.1 200 Test\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
                4 * 1024 * 1024 + 1,
                "x".repeat(4 * 1024 * 1024 + 1)
            ),
            ModelCatalogQueryError::TooLarge,
        ),
    ] {
        let server = Server::responses(vec![response]).await;
        let query = ModelCatalogQuery::for_account(&provider(
            &server.url,
            pl_model::protocol::providers::openai::ID,
        ))
        .unwrap();
        let error = query.execute(None).await.unwrap_err();
        assert_eq!(error, expected);
        assert!(!format!("{error:?}: {error}").contains("secret"));
        assert_eq!(server.finish().await.len(), 1);
    }
}

#[tokio::test]
async fn whole_body_timeout_and_future_drop_release_borrow_without_changing_last_good() {
    for cancel in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                let mut b = [0];
                socket.read_exact(&mut b).await.unwrap();
                headers.push(b[0]);
            }
            socket
                .write_all(b"HTTP/1.1 200 Test\r\nContent-Length: 1000\r\n\r\n{")
                .await
                .unwrap();
            ready_tx.send(()).unwrap();
            release_rx.await.unwrap();
            // Finish the HTTP frame for library-level connection cleanup. Dropping the
            // application future is not a guarantee of immediate TCP FIN from reqwest/Hyper.
            let suffix = "\"data\":[{\"id\":\"late-result\"}]}";
            let remainder = format!("{}{}", " ".repeat(999 - suffix.len()), suffix);
            let _ = socket.write_all(remainder.as_bytes()).await;
            let mut b = [0];
            socket.read(&mut b).await.unwrap_or(0)
        });
        let query = ModelCatalogQuery::for_account(&provider(
            &url,
            pl_model::protocol::providers::deepseek::ID,
        ))
        .unwrap();
        let cache = ModelCatalogQueryCache {
            identity: query.identity().into(),
            etag: None,
            models: vec![cached_model(
                "last-good",
                pl_model::protocol::providers::deepseek::ID,
            )],
        };
        let mut future = Box::pin(query.execute(Some(&cache)));
        tokio::select! { result = &mut future => panic!("completed before body: {result:?}"), result = ready_rx => result.unwrap() }
        if cancel {
            drop(future);
        } else {
            // The peer acknowledged a partial body. Only the operation deadline may end it.
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(10)).await;
            let result = future.await;
            tokio::time::resume();
            assert_eq!(result.unwrap_err(), ModelCatalogQueryError::Timeout);
        }
        // Moving the cache proves the query no longer retains the borrowed snapshot.
        let retained_cache = cache;
        release_tx.send(()).unwrap();
        let closed = tokio::time::timeout(Duration::from_secs(3), task).await;
        assert!(
            closed.is_ok(),
            "fixture connection was not reclaimed after cancel={cancel}"
        );
        assert_eq!(closed.unwrap().unwrap(), 0);
        assert_eq!(retained_cache.models[0].base.slug, "last-good");
    }
}

#[tokio::test]
async fn standard_fallback_and_sparse_user_edits_preserve_codex_metadata() {
    let server = Server::responses(vec![
        http(422, "", "{}"),
        http(200, "", r#"{"data":[{"id":"manual"}]}"#),
    ])
    .await;
    let mut manual = ModelDefinition::compatible("manual");
    assert_eq!(
        serde_json::to_value(&manual).unwrap(),
        json!({"base":{"slug":"manual"}})
    );
    manual.base.display_name = "Chosen name".into();
    let mut account = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint("gateway", &server.url),
        vec![manual],
    );
    let desired = serde_json::to_value(&account).unwrap();
    let result = ModelCatalogQuery::for_account(&account)
        .unwrap()
        .execute(None)
        .await
        .unwrap();
    assert_eq!(updated(result)[0].base.slug, "manual");
    let requests = server.finish().await;
    assert!(requests[0].starts_with("GET /models?client_version=0.179.0 "));
    assert!(requests[1].starts_with("GET /models "));
    let remote = Server::json(json!({"models":[{
        "slug":"manual","display_name":"Remote name","context_window":272000,"max_context_window":872000,
        "future_field":{"nested":["unchanged"]},"supported_reasoning_levels":[{"effort":"future","description":"Future tier"}],
        "default_reasoning_level":"future"
    },{"slug":"model-without-controls","supported_reasoning_levels":[],"default_reasoning_level":"max"}]})).await;
    account.base_url = remote.url.clone();
    let result = ModelCatalogQuery::for_account(&account)
        .unwrap()
        .execute(None)
        .await
        .unwrap();
    account.set_model_catalog_overlay(updated(result)).unwrap();
    let model = account.effective_models(None).unwrap().remove(0);
    assert_eq!(model.base.display_name, "Chosen name");
    assert_eq!(model.base.fields["future_field"]["nested"][0], "unchanged");
    assert_eq!(model.supported_efforts(), ["future"]);
    assert_eq!(
        model.base.supported_reasoning_levels.as_ref().unwrap()[0].fields["description"],
        "Future tier"
    );
    assert_eq!(
        model
            .resolve_context(
                None,
                pl_model::model::AutoCompactDefaultPolicy::UnbundledOrManual
            )
            .auto_compact_limit,
        Some(244800)
    );
    assert_eq!(
        serde_json::to_value(&account).unwrap()["catalog"],
        desired["catalog"]
    );
}

#[tokio::test]
async fn codex_audio_declaration_preserves_catalog_and_usable_inputs() {
    let models = discover(
        json!({"models":[
            {"slug":"gpt-6.3-astra","context_window":272000,"input_modalities":["text","image","audio"],
             "supported_reasoning_levels":[{"effort":"medium"},{"effort":"persistent"}],
             "default_reasoning_level":"medium"},
            {"slug":"gpt-6.2-sol"}
        ]}),
        pl_model::protocol::providers::openai::ID,
    )
    .await;
    assert_eq!(models.len(), 2);
    let mut account = provider(
        "http://127.0.0.1:1",
        pl_model::protocol::providers::openai::ID,
    );
    accept_observation(&mut account, models, 1);
    let astra = account
        .selectable_catalog(Some(ModelType::Text))
        .unwrap()
        .into_iter()
        .find(|entry| entry.model.base.slug == "gpt-6.3-astra")
        .unwrap()
        .model;
    assert_eq!(
        astra.base.fields["input_modalities"],
        json!(["text", "image", "audio"])
    );
    assert_eq!(astra.supported_efforts(), ["medium", "persistent"]);
    let capabilities = &astra.extra.capabilities;
    assert!(capabilities.supports_input_modality(ModelModality::Text));
    assert!(capabilities.supports_input_modality(ModelModality::Image));
    let audio = capabilities.input_capability(ModelModality::Audio).unwrap();
    assert_eq!(audio.sources, [pl_model::model::ModelInputSource::Local]);
    assert_eq!(
        audio.limits.media_types,
        [
            "audio/mpeg",
            "audio/wav",
            "audio/mp4",
            "audio/ogg",
            "audio/webm"
        ]
    );
}

#[tokio::test]
async fn codex_modalities_and_search_declarations_preserve_responses_document_input() {
    use pl_model::model::{MediaWireFormat, ModelMetadataField, ModelModality};
    let body = json!({"models":[{"slug":"gpt-6.2-sol","input_modalities":["text","image"],
        "web_search_tool_type":"text_and_image","supports_parallel_tool_calls":true}]});
    let model = discover(body, pl_model::protocol::providers::openai::ID)
        .await
        .remove(0);
    assert!(
        model
            .extra
            .capabilities
            .supports_input_modality(ModelModality::File)
    );
    assert!(
        model
            .extra
            .binding
            .request
            .media
            .iter()
            .any(|p| p.wire == MediaWireFormat::ResponsesInputFile)
    );
    assert!(model.extra.capabilities.supports_web_search());
    assert!(
        model
            .observation
            .as_ref()
            .unwrap()
            .fields
            .contains_key(&ModelMetadataField::WebSearch)
    );
}

// Codex 订阅账号的静态令牌恒为空；查询构造不得再被判为配置错误。
fn codex_credential(
    registration: &str,
    workspace_id: &str,
) -> pl_model_auth::chatgpt::ChatGptCredentialRecord {
    serde_json::from_value(json!({
        "schemaVersion": 1, "registrationId": registration,
        "account": {
            "issuer": "https://auth.openai.com", "subject": "fixture-sub",
            "clientId": pl_model_auth::chatgpt::CODEX_CLIENT_ID, "email": null,
            "planUsageEnabled": true,
            "codex": {"accountId": workspace_id, "planType": null}
        },
        "extAgentHostId": "urn:uuid:00000000-0000-4000-8000-000000000001",
        "accessToken": "access", "refreshToken": "refresh", "idToken": "verified",
        "scopes": [], "expiresAt": 1, "earliestRefreshAt": null, "refreshInFlight": false
    }))
    .unwrap()
}

struct CodexFixtureStorage(pl_model_auth::chatgpt::ChatGptCredentialRecord);

impl pl_model_auth::chatgpt::ChatGptCredentialStorage for CodexFixtureStorage {
    fn load(
        &self,
    ) -> Result<
        pl_model_auth::chatgpt::ChatGptCredentialRecord,
        pl_model_auth::chatgpt::ChatGptAuthError,
    > {
        Ok(self.0.clone())
    }

    fn persist(
        &self,
        _: &str,
        _: &pl_model_auth::chatgpt::ChatGptCredentialRecord,
    ) -> Result<(), pl_model_auth::chatgpt::ChatGptAuthError> {
        panic!("catalog identity must not refresh credentials")
    }
}

#[test]
fn chatgpt_subscription_account_builds_a_catalog_query_without_a_static_token() {
    let directory = tempfile::tempdir().unwrap();
    let account_for =
        |registration: &str, workspace_id: &str, custom_authorization: Option<&str>| {
            let record = codex_credential(registration, workspace_id);
            let session = pl_model_auth::chatgpt::ChatGptSession::new(
                &record,
                std::sync::Arc::new(CodexFixtureStorage(record.clone())),
                directory.path().join(format!("{registration}.lock")),
            )
            .unwrap();
            let mut account = pl_model::config::builtin_account_catalog()
                .unwrap()
                .templates
                .into_iter()
                .find(|template| template.id.as_str() == "openai")
                .unwrap()
                .account;
            account.authentication = pl_model::config::AccountAuthenticationMethod::ChatGpt;
            account.chatgpt_account = Some(record.account.clone());
            account.chatgpt_session = Some(session);
            account.base_url = pl_model_auth::chatgpt::CODEX_RESOURCE.into();
            account.bearer_token = None;
            account.bearer_token_env = None;
            account.http_headers = custom_authorization
                .map(|value| HashMap::from([("authorization".to_owned(), value.to_owned())]));
            account
        };

    let base = account_for("codex-registration", "workspace-fixture", None);
    let query = ModelCatalogQuery::for_account(&base)
        .expect("a ChatGPT subscription account must build a catalog query");

    // 残留的自定义 Authorization 头从不发出，也不应改变查询身份。
    let with_custom = account_for(
        "codex-registration",
        "workspace-fixture",
        Some("Bearer legacy-api-key"),
    );
    assert_eq!(
        ModelCatalogQuery::for_account(&with_custom)
            .unwrap()
            .identity(),
        query.identity()
    );

    // workspace 与注册代次都属于身份。
    let other_workspace = account_for("codex-registration", "workspace-other", None);
    assert_ne!(
        ModelCatalogQuery::for_account(&other_workspace)
            .unwrap()
            .identity(),
        query.identity()
    );
    let other_registration = account_for("other-registration", "workspace-fixture", None);
    assert_ne!(
        ModelCatalogQuery::for_account(&other_registration)
            .unwrap()
            .identity(),
        query.identity()
    );

    // 非法 workspace 字符仍然在发请求之前被拒绝。
    let invalid = account_for("codex-registration", "workspace\nfixture", None);
    assert_eq!(
        ModelCatalogQuery::for_account(&invalid).unwrap_err(),
        ModelCatalogQueryError::Configuration
    );
}

#[tokio::test]
async fn delegated_subscription_catalog_request_carries_the_resolved_token_and_account_identity() {
    struct DelegatedFixture;
    impl pl_protocol::credential::BearerCredential for DelegatedFixture {
        fn registration_id(&self) -> &str {
            "delegated-catalog-fixture"
        }

        fn workspace_id(&self) -> Option<&str> {
            Some("workspace-fixture")
        }

        fn token<'a>(&'a self, _resource: &'a str) -> pl_protocol::credential::TokenFuture<'a> {
            Box::pin(std::future::ready(Ok("resolved-oauth-token".into())))
        }
    }

    let server = Server::json(json!({"models":[
        {"slug":"gpt-6.3-astra","context_window":272000,"input_modalities":["text","image","audio"],
         "supported_reasoning_levels":[{"effort":"ultra"},{"effort":"persistent"}],
         "default_reasoning_level":"ultra"},
        {"slug":"gpt-6.2-sol",
         "service_tiers":[{"id":"priority","name":"Fast"},{"id":"ultrafast","name":"Ultrafast"}],
         "default_service_tier":null},
        {"slug":"codex-auto-review"}
    ]}))
    .await;
    let mut account = provider(&server.url, pl_model::protocol::providers::openai::ID);
    account.bearer_token = None;
    account.bearer_token_env = None;
    account.http_headers = Some(HashMap::from([(
        "authorization".into(),
        "Bearer legacy-api-key".into(),
    )]));
    account.delegated_authorization = Some(pl_model::protocol::EndpointAuthorization::new(
        DelegatedFixture,
    ));

    let models = updated(
        ModelCatalogQuery::for_account(&account)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    let requests = server.finish().await;
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("GET /models?client_version=0.179.0 HTTP/1.1\r\n"));
    let lower = requests[0].to_ascii_lowercase();
    assert!(lower.contains("authorization: bearer resolved-oauth-token\r\n"));
    assert!(
        !lower.contains("legacy-api-key"),
        "a static custom Authorization header must not reach the wire"
    );
    assert!(lower.contains("chatgpt-account-id: workspace-fixture\r\n"));
    assert!(lower.contains("originator: anywork\r\n"));

    accept_observation(&mut account, models, 1);
    let catalog = account.effective_catalog(None).unwrap();
    let entry = |slug: &str| {
        catalog
            .iter()
            .find(|entry| entry.model.base.slug == slug)
            .unwrap_or_else(|| panic!("{slug} must survive the Codex catalog decode"))
    };
    let astra = &entry("gpt-6.3-astra").model;
    assert_eq!(astra.supported_efforts(), ["ultra", "persistent"]);
    assert!(
        astra
            .extra
            .capabilities
            .input_capability(ModelModality::Audio)
            .is_some()
    );
    let tiers = model_descriptor(entry("gpt-6.2-sol"))
        .service_tiers
        .unwrap();
    assert!(tiers.candidates.iter().any(|tier| tier.id == "ultrafast"));
    assert_eq!(
        entry("codex-auto-review").model.base.slug,
        "codex-auto-review"
    );
}
