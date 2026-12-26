//! Effective catalog origin, membership and catalog-declared discovery.
use pl_model::{
    config::{
        AccountConfig, AccountId, AccountModelOrigin, AccountTemplateId, AgentModelConfig,
        AgentRoleId, ModelCatalogId, ModelRouteConfig, builtin_account_catalog,
        builtin_model_catalog, model_descriptor,
    },
    model::{
        CatalogModel, ModelPricing, ModelTransportProfile, ModelType, bundled_model_definition,
    },
    protocol::{
        ProtocolId,
        discovery::{ModelCatalogQuery, ModelCatalogQueryResult},
    },
};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::time::Duration;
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
    async fn json(body: serde_json::Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let payload = body.to_string();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                bytes.push(byte[0]);
                assert!(bytes.len() < 16_384);
            }
            let response = format!(
                "HTTP/1.1 200 Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            vec![String::from_utf8(bytes).unwrap()]
        });
        Self { url, task }
    }

    async fn finish(mut self) -> Vec<String> {
        tokio::time::timeout(Duration::from_secs(5), &mut self.task)
            .await
            .unwrap()
            .unwrap()
    }
}

fn openai_provider(url: &str) -> AccountConfig {
    AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::openai::endpoint(Some(url.into())),
        ModelCatalogId::new("openai").unwrap(),
        Vec::new(),
    )
}

fn mimo_provider(url: &str) -> AccountConfig {
    AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::mimo::endpoint("MiMo API", url),
        ModelCatalogId::new("mimo").unwrap(),
        Vec::new(),
    )
}

fn updated(result: ModelCatalogQueryResult) -> Vec<CatalogModel> {
    match result {
        ModelCatalogQueryResult::Updated { models, .. } => models,
        _ => panic!("expected updated catalog"),
    }
}

/// 账号模板投影使用所属账号与目录的协议、能力和修订。
#[test]
fn account_template_descriptor_projects_owned_protocol_capabilities_and_revision() {
    let mut registry = builtin_account_catalog().unwrap();
    let snapshot = registry.snapshot().unwrap();
    // 用描述投影本身创建账号：协议来自 catalog，不按模板 ID 或地址猜测。
    let descriptor = snapshot
        .templates
        .iter()
        .find(|template| template.id == "deepseek")
        .unwrap();
    let kind: ProtocolId = descriptor.protocol.parse().unwrap();
    assert_eq!(kind, pl_model::protocol::providers::deepseek::ID);
    let account = AccountConfig::from_bundled_catalog(
        pl_model::protocol::ProtocolEndpoint::new(
            kind,
            descriptor.display_name.clone(),
            descriptor.base_url.clone(),
        ),
        ModelCatalogId::new(descriptor.model_catalog_id.clone()).unwrap(),
        Vec::new(),
    )
    .with_template(AccountTemplateId::new(descriptor.id.clone()).unwrap());
    assert!(
        account
            .effective_models(None)
            .unwrap()
            .iter()
            .any(|model| model.spec.metadata.model_id == descriptor.suggested_model_id)
    );

    // Metadata is projected from the owned account/catalog, not inferred from its template ID.
    registry
        .templates
        .iter_mut()
        .find(|template| template.id.as_str() == "deepseek")
        .unwrap()
        .account
        .billing_policy = Some(pl_model::model::BillingPolicy::NoCharge);
    let billing_changed = registry.snapshot().unwrap();
    let changed_template = billing_changed
        .templates
        .iter()
        .find(|template| template.id == "deepseek")
        .unwrap();
    assert_eq!(
        changed_template.default_billing_kind,
        pl_model::config::BillingKind::NoCharge
    );
    assert_ne!(billing_changed.revision, snapshot.revision);

    registry
        .model_catalogs
        .get_mut(&ModelCatalogId::new("deepseek").unwrap())
        .unwrap()
        .discovery = None;
    let discovery_changed = registry.snapshot().unwrap();
    assert!(
        !discovery_changed
            .templates
            .iter()
            .find(|template| template.id == "deepseek")
            .unwrap()
            .supports_model_discovery
    );
    assert_ne!(discovery_changed.revision, billing_changed.revision);
}

#[tokio::test]
async fn overlay_enables_online_and_manual_members_and_keeps_exact_price_join() {
    let definition = bundled_model_definition("openai").unwrap();
    let known = &definition.models[0];
    let withdrawn = definition
        .models
        .iter()
        .find(|model| model.spec.metadata.model_id != known.spec.metadata.model_id)
        .unwrap();
    let server =
        Server::json(json!({"data":[{"id": known.spec.metadata.model_id}, {"id":"online-only"}]}))
            .await;
    let mut config = openai_provider(&server.url);
    let mut manual = CatalogModel::compatible("manual");
    manual.rates.pricing = known.rates.pricing.clone();
    {
        let catalog = &mut config.catalog;
        catalog.insert_manual(manual.clone());
    }
    let observed = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    config.set_model_catalog_overlay(observed).unwrap();
    let catalog = config.effective_catalog(None).unwrap();
    let missing = catalog
        .iter()
        .find(|entry| entry.model.spec.metadata.model_id == withdrawn.spec.metadata.model_id)
        .unwrap();
    assert_eq!(missing.origin, AccountModelOrigin::Bundled);
    assert!(!missing.enabled);
    assert!(
        catalog
            .iter()
            .all(|entry| entry.enabled == (entry.origin != AccountModelOrigin::Bundled))
    );
    let known_entry = catalog
        .iter()
        .find(|entry| entry.model.spec.metadata.model_id == known.spec.metadata.model_id)
        .unwrap();
    assert_eq!(known_entry.origin, AccountModelOrigin::Online);
    assert_eq!(known_entry.model.rates.pricing, known.rates.pricing);
    let unknown = catalog
        .iter()
        .find(|entry| entry.model.spec.metadata.model_id == "online-only")
        .unwrap();
    assert_eq!(unknown.origin, AccountModelOrigin::Online);
    assert_eq!(unknown.model.rates.pricing, ModelPricing::Unknown);
    let manual_entry = catalog
        .iter()
        .find(|entry| entry.model.spec.metadata.model_id == "manual")
        .unwrap();
    assert_eq!(manual_entry.origin, AccountModelOrigin::Manual);
    manual
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_websocket());
    manual.spec.metadata.display_name = manual.spec.metadata.model_id.clone();
    assert_eq!(manual_entry.model, manual);
    assert_eq!(
        model_descriptor(manual_entry).origin,
        pl_model::config::ModelOriginDto::Manual
    );
    server.finish().await;
}

#[test]
fn every_bundled_model_has_an_official_usd_base_quote() {
    let catalog = builtin_account_catalog().unwrap();
    assert!(!catalog.model_catalogs.is_empty());
    for (id, catalog) in catalog.model_catalogs {
        for model in &catalog.models {
            let tariffs = &model.rates.standard_tariffs;
            let verified_at = tariffs
                .iter()
                .map(|t| t.source.verified_at)
                .max()
                .unwrap_or_default();
            let quote = pl_model::model::official_usd_quote(
                model.rates.identity.as_ref(),
                tariffs,
                verified_at,
            )
            .unwrap_or_else(|reason| panic!("{id}/{}: {reason:?}", model.spec.metadata.model_id));
            assert_eq!(quote.currency, "USD");
            assert!(!quote.source.is_empty());
        }
    }
}

#[test]
fn astra_63_has_a_sourced_guide_and_standard_base_rates() {
    let catalog = builtin_model_catalog(&ModelCatalogId::new("openai").unwrap()).unwrap();
    let model = catalog
        .models
        .iter()
        .find(|model| model.spec.metadata.model_id == "gpt-6.3-astra")
        .unwrap();
    let guide =
        pl_model::model::bundled_selection_guide("openai", &model.spec.metadata.model_id).unwrap();
    assert!(
        guide
            .sources
            .iter()
            .any(|source| source.url.ends_with("/gpt-6.3-astra"))
    );
    assert_eq!(model.spec.metadata.context_window, Some(1_050_000));
    assert_eq!(model.spec.metadata.max_context_window, Some(1_050_000));
    assert_eq!(model.spec.max_output_tokens, Some(128_000));
    let rates = pl_model::model::official_usd_quote(
        model.rates.identity.as_ref(),
        &model.rates.standard_tariffs,
        1_797_206_400,
    )
    .unwrap()
    .rates;
    assert_eq!(rates.input_per_mtok.to_string(), "8");
    assert_eq!(rates.output_per_mtok.to_string(), "40");
    assert_eq!(rates.cache_read_per_mtok.unwrap().to_string(), "0.4");
    assert!(rates.cache_write_per_mtok.is_none());
}

#[test]
fn reference_price_never_changes_billing_or_supplies_an_official_tariff() {
    let edit = |price: &str| {
        serde_json::from_value::<pl_model::config::AccountModelConfig>(json!({
            "manual":true,
            "reference_usd_per_mtok":{"input":price,"output":"1","cacheRead":"0"}
        }))
        .unwrap()
    };
    let mut model = CatalogModel::compatible("manual");
    let original = model.clone();
    edit("0.03")
        .apply(
            &mut model,
            pl_model::protocol::discovery::DiscoveryPolicy::COMPATIBLE,
        )
        .unwrap();
    assert_eq!(model, original);
    assert!(
        edit("-0.02")
            .apply(
                &mut model,
                pl_model::protocol::discovery::DiscoveryPolicy::COMPATIBLE
            )
            .is_err()
    );
}

#[test]
fn glm_turbo_usd_reference_preserves_the_local_tariff() {
    let catalog = builtin_account_catalog().unwrap();
    let model = catalog.model_catalogs[&ModelCatalogId::new("zhipu").unwrap()]
        .models
        .iter()
        .find(|model| model.spec.metadata.model_id == "glm-5-turbo")
        .unwrap();
    let tariffs = &model.rates.standard_tariffs;
    let currency = |reference_only| {
        tariffs
            .iter()
            .filter(|t| t.reference_only == reference_only)
            .map(|t| t.pricing.currency().unwrap().as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(currency(false), ["CNY"]);
    assert_eq!(currency(true), ["USD"]);
    let rates =
        pl_model::model::official_usd_quote(model.rates.identity.as_ref(), tariffs, 1_797_206_400)
            .unwrap()
            .rates;
    assert_eq!(rates.input_per_mtok.to_string(), "1.2");
    assert_eq!(rates.output_per_mtok.to_string(), "4");
    assert_eq!(rates.cache_read_per_mtok.unwrap().to_string(), "0.24");
}

#[test]
fn bundled_without_overlay_keeps_bundled_origin_and_manual_members() {
    let mut config = openai_provider("http://127.0.0.1:1");
    let manual = CatalogModel::compatible("manual");
    {
        let catalog = &mut config.catalog;
        catalog.insert_manual(manual.clone());
    }
    let catalog = config.effective_catalog(None).unwrap();
    assert!(
        catalog
            .iter()
            .any(|entry| entry.origin == AccountModelOrigin::Bundled)
    );
    assert!(catalog.iter().any(|entry| {
        entry.origin == AccountModelOrigin::Manual && entry.model.spec.metadata.model_id == "manual"
    }));
    assert!(
        catalog
            .iter()
            .all(|entry| entry.origin != AccountModelOrigin::Online)
    );
}

#[tokio::test]
async fn same_id_manual_model_hides_online_entry() {
    let model_id = "shared-online";
    let server =
        Server::json(json!({"data":[{"id": model_id, "display_name":"Provider display"}]})).await;
    let mut config = openai_provider(&server.url);
    let mut manual = CatalogModel::compatible(model_id);
    manual.spec.metadata.display_name = "Authoritative manual".into();
    {
        let catalog = &mut config.catalog;
        catalog.insert_manual(manual.clone());
    }
    let observed = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    config.set_model_catalog_overlay(observed).unwrap();
    let catalog = config.effective_catalog(None).unwrap();
    let matches: Vec<_> = catalog
        .iter()
        .filter(|entry| entry.model.spec.metadata.model_id == model_id)
        .collect();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].origin, AccountModelOrigin::Manual);
    assert_eq!(
        matches[0].model.spec.metadata.display_name,
        "Authoritative manual"
    );

    let account_id = pl_model::config::AccountId::new("manual-display").unwrap();
    let mut canonical = AgentModelConfig {
        accounts: [(account_id.clone(), config)].into(),
        routes: Default::default(),
    };
    canonical.reconcile_model_catalog().unwrap();
    let canonical_model = canonical.accounts[&account_id]
        .effective_models(None)
        .unwrap()
        .into_iter()
        .find(|model| model.spec.metadata.model_id == model_id)
        .unwrap();
    assert_eq!(
        canonical_model.spec.metadata.display_name,
        "Authoritative manual"
    );
    server.finish().await;
}

#[tokio::test]
async fn removing_same_id_manual_restores_online_entry() {
    let definition = bundled_model_definition("openai").unwrap();
    let known = &definition.models[0];
    let model_id = "shared-online";
    let server = Server::json(json!({
        "data":[
            {"id": model_id, "display_name":"Restored provider name"},
            {"id": known.spec.metadata.model_id}
        ]
    }))
    .await;
    let mut config = openai_provider(&server.url);
    let mut manual = CatalogModel::compatible(model_id);
    manual.spec.metadata.display_name = "Temporary manual".into();
    {
        let catalog = &mut config.catalog;
        catalog.insert_manual(manual);
    }
    let observed = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    config.set_model_catalog_overlay(observed).unwrap();
    let before = config.effective_catalog(None).unwrap();
    let matches: Vec<_> = before
        .iter()
        .filter(|entry| entry.model.spec.metadata.model_id == model_id)
        .collect();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].origin, AccountModelOrigin::Manual);

    let account_id = pl_model::config::AccountId::new("remove-manual").unwrap();
    let mut canonical = AgentModelConfig {
        accounts: [(account_id.clone(), config)].into(),
        routes: Default::default(),
    };
    canonical.reconcile_model_catalog().unwrap();
    let account = canonical.accounts.get_mut(&account_id).unwrap();
    account.remove_manual_model(model_id).unwrap();
    let after = account.effective_catalog(None).unwrap();
    let restored = after
        .iter()
        .filter(|entry| entry.model.spec.metadata.model_id == model_id)
        .collect::<Vec<_>>();
    // Restored same-model_id overlay members are not in the bundled membership/price
    // table, so pricing is Unknown. A bundled priced model_id cannot be used as the
    // same-model_id manual because catalog_membership rejects additional_models that
    // collide with bundled model_ids. Exact price join is asserted on the in-overlay
    // bundled priced model_id below.
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].origin, AccountModelOrigin::Online);
    assert_eq!(
        restored[0].model.spec.metadata.display_name,
        "Restored provider name"
    );
    assert_eq!(restored[0].model.rates.pricing, ModelPricing::Unknown);
    let priced = after
        .iter()
        .find(|entry| entry.model.spec.metadata.model_id == known.spec.metadata.model_id)
        .unwrap();
    assert_eq!(priced.origin, AccountModelOrigin::Online);
    assert_eq!(priced.model.rates.pricing, known.rates.pricing);
    server.finish().await;
}

#[test]
fn explicit_catalog_is_entirely_manual() {
    let models = vec![
        CatalogModel::compatible("one"),
        CatalogModel::compatible("two"),
    ];
    let config = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::endpoint(None),
        models.clone(),
    );
    let catalog = config.effective_catalog(None).unwrap();
    assert_eq!(
        catalog
            .iter()
            .map(|entry| (entry.model.spec.metadata.model_id.as_str(), entry.origin))
            .collect::<Vec<_>>(),
        vec![
            ("one", AccountModelOrigin::Manual),
            ("two", AccountModelOrigin::Manual)
        ]
    );
    assert!(config.discovery_profile().unwrap().is_some());

    // An unfinished account can be saved and reconstructed, but never supplies a route.
    let account_id = AccountId::new("unfinished").unwrap();
    let empty = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint(
            "Unfinished account",
            "http://127.0.0.1:1",
        ),
        Vec::new(),
    );
    empty.validate_declarations(&account_id).unwrap();
    let declarations = AgentModelConfig {
        accounts: [(account_id.clone(), empty)].into(),
        routes: Default::default(),
    };
    declarations.validate_declarations().unwrap();
    let mut restored: AgentModelConfig =
        serde_json::from_value(serde_json::to_value(&declarations).unwrap()).unwrap();
    restored.validate_declarations().unwrap();
    restored.reconcile_model_catalog().unwrap();
    restored.validate_declarations().unwrap();
    let account = &restored.accounts[&account_id];
    assert!(account.effective_catalog(None).unwrap().is_empty());
    assert!(
        account
            .selectable_catalog(Some(ModelType::Text))
            .unwrap()
            .is_empty()
    );
    assert!(account.discovery_profile().unwrap().is_some());
    assert!(matches!(
        restored.validate(),
        Err(pl_protocol::PureError::ConfigError(_))
    ));

    let role = AgentRoleId::new("unfinished-role").unwrap();
    let route = ModelRouteConfig {
        account_id,
        model_id: "not-declared".into(),
        effort: None,
    };
    assert!(matches!(
        restored.route_availability(&route),
        Ok(pl_model::config::ModelRouteAvailability::ModelUnavailable { .. })
    ));
    assert!(matches!(
        restored.resolve_route(role.clone(), &route),
        Err(pl_protocol::PureError::ConfigError(_))
    ));
    restored.routes.insert(role.clone(), route);
    restored.validate_declarations().unwrap();
    assert!(matches!(
        restored.resolve(&role),
        Err(pl_protocol::PureError::ConfigError(_))
    ));
}

#[test]
fn remove_manual_model_clears_overrides_and_rejects_non_manual_ids() {
    let mut config = openai_provider("http://127.0.0.1:1");
    let bundled_slug = config.effective_models(None).unwrap()[0]
        .spec
        .metadata
        .model_id
        .clone();
    let mut keep = CatalogModel::compatible("keep-manual");
    keep.spec.metadata.display_name = "Keep".into();
    let mut remove = CatalogModel::compatible("remove-manual");
    remove.spec.metadata.display_name = "Remove".into();
    {
        let catalog = &mut config.catalog;
        catalog.insert_manual(keep.clone());
        catalog.insert_manual(remove.clone());
        catalog
            .models
            .entry("remove-manual".into())
            .or_default()
            .connection = Some(pl_model::protocol::ConnectionMode::Http);
        catalog
            .models
            .entry("keep-manual".into())
            .or_default()
            .connection = Some(pl_model::protocol::ConnectionMode::Http);
        catalog
            .models
            .entry("remove-manual".into())
            .or_default()
            .auto_compact_limit = Some(1_234);
        catalog
            .models
            .entry("keep-manual".into())
            .or_default()
            .auto_compact_limit = Some(2_000);
    }
    let before = config.clone();
    config.remove_manual_model("remove-manual").unwrap();
    let catalog = config.effective_catalog(None).unwrap();
    assert!(
        catalog
            .iter()
            .all(|entry| entry.model.spec.metadata.model_id != "remove-manual")
    );
    assert!(catalog.iter().any(|entry| {
        entry.origin == AccountModelOrigin::Manual
            && entry.model.spec.metadata.model_id == "keep-manual"
    }));
    assert!(!config.connection_overrides().contains_key("remove-manual"));
    assert!(
        !config
            .auto_compact_overrides()
            .contains_key("remove-manual")
    );
    assert_eq!(
        config.connection_overrides()["keep-manual"],
        pl_model::protocol::ConnectionMode::Http
    );
    assert_eq!(config.auto_compact_overrides()["keep-manual"], 2_000);

    let after_remove = config.clone();
    let rejected = config.remove_manual_model(&bundled_slug).unwrap_err();
    assert!(matches!(
        rejected,
        pl_protocol::PureError::ConfigError(message)
            if message == format!("unknown model: {bundled_slug}")
    ));
    assert_eq!(config, after_remove);

    let missing = config.remove_manual_model("does-not-exist").unwrap_err();
    assert!(matches!(
        missing,
        pl_protocol::PureError::ConfigError(message) if message == "unknown model: does-not-exist"
    ));
    assert_eq!(config, after_remove);
    assert_ne!(config, before);
}

#[test]
fn remove_manual_model_applies_to_explicit_catalog() {
    let keep = CatalogModel::compatible("keep");
    let remove = CatalogModel::compatible("remove");
    let mut config = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::endpoint(None),
        vec![keep.clone(), remove.clone()],
    );
    {
        let catalog = &mut config.catalog;
        catalog
            .models
            .entry("remove".into())
            .or_default()
            .connection = Some(pl_model::protocol::ConnectionMode::Http);
        catalog
            .models
            .entry("remove".into())
            .or_default()
            .auto_compact_limit = Some(4_321);
        catalog
            .models
            .entry("keep".into())
            .or_default()
            .auto_compact_limit = Some(3_000);
    }
    config.remove_manual_model("remove").unwrap();
    let catalog = config.effective_catalog(None).unwrap();
    assert_eq!(
        catalog
            .iter()
            .map(|entry| entry.model.spec.metadata.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["keep"]
    );
    assert!(!config.connection_overrides().contains_key("remove"));
    assert!(!config.auto_compact_overrides().contains_key("remove"));
    assert_eq!(config.auto_compact_overrides()["keep"], 3_000);
    let missing = config.remove_manual_model("remove").unwrap_err();
    assert!(matches!(
        missing,
        pl_protocol::PureError::ConfigError(message) if message == "unknown model: remove"
    ));
}

fn manual_model(model_id: &str) -> CatalogModel {
    let mut model = CatalogModel::compatible(model_id);
    model.spec.metadata.context_window = None;
    model.spec.max_output_tokens = None;
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_websocket());
    model
}

#[test]
fn historical_cache_preserves_complete_membership() {
    // 修复前写入的在线缓存可能仍含已被排除的非对话 model_id。
    let mut config = openai_provider("http://127.0.0.1:1");
    config
        .set_model_catalog_overlay(vec![
            manual_model("gpt-6-astra"),
            manual_model("gpt-image-2"),
            manual_model("text-embedding-3-large"),
            manual_model("GPT-Image-2"),
        ])
        .unwrap();
    let ids = config
        .effective_catalog(None)
        .unwrap()
        .into_iter()
        .filter(|entry| entry.origin == AccountModelOrigin::Online)
        .map(|entry| entry.model.spec.metadata.model_id)
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        [
            "GPT-Image-2",
            "gpt-6-astra",
            "gpt-image-2",
            "text-embedding-3-large"
        ]
    );
}

#[test]
fn online_and_manual_members_share_one_route() {
    let mut config = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::openai::endpoint(Some("http://127.0.0.1:1".into())),
        ModelCatalogId::new("openai").unwrap(),
        vec![manual_model("gpt-image-manual")],
    );
    config
        .set_model_catalog_overlay(vec![
            manual_model("gpt-6-astra"),
            manual_model("gpt-image-manual"),
        ])
        .unwrap();
    assert_eq!(
        config
            .effective_catalog(None)
            .unwrap()
            .iter()
            .filter(|entry| entry.origin != AccountModelOrigin::Bundled)
            .map(|entry| (entry.model.spec.metadata.model_id.as_str(), entry.origin))
            .collect::<Vec<_>>(),
        vec![
            ("gpt-6-astra", AccountModelOrigin::Online),
            ("gpt-image-manual", AccountModelOrigin::Manual)
        ]
    );
}

#[test]
fn discovery_preserves_manual_members_of_all_compatible_accounts() {
    let mut zhipu = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::glm::endpoint(None),
        ModelCatalogId::new("zhipu").unwrap(),
        vec![CatalogModel::compatible("gpt-image-manual")],
    );
    assert!(zhipu.discovery_profile().unwrap().is_some());
    zhipu.set_model_catalog_overlay(Vec::new()).unwrap();
    assert!(zhipu.effective_catalog(None).unwrap().iter().any(|entry| {
        entry.model.spec.metadata.model_id == "gpt-image-manual"
            && entry.origin == AccountModelOrigin::Manual
    }));
    // openai-compatible 是用户完全自定义的显式目录，同样不排除任何条目。
    let mut compatible = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint("Custom", "http://127.0.0.1:1"),
        vec![
            CatalogModel::compatible("gpt-image-2"),
            CatalogModel::compatible("text-embedding-3-large"),
        ],
    );
    assert!(compatible.discovery_profile().unwrap().is_some());
    compatible.set_model_catalog_overlay(Vec::new()).unwrap();
    assert_eq!(
        compatible
            .effective_catalog(None)
            .unwrap()
            .iter()
            .map(|entry| entry.model.spec.metadata.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["gpt-image-2", "text-embedding-3-large"]
    );
}

#[tokio::test]
async fn discovery_keeps_all_model_families_and_exact_case() {
    let server = Server::json(json!({
        "data":[
            {"id":"gpt-6-astra"},
            {"id":"gpt-image-2"},
            {"id":"gpt-image-1.5"},
            {"id":"dall-e-3"},
            {"id":"text-embedding-3-large"},
            {"id":"tts-1"},
            {"id":"whisper-1"},
            {"id":"omni-moderation-latest"},
            {"id":"text-moderation-latest"},
            {"id":"GPT-Image-2"}
        ]
    }))
    .await;
    let config = openai_provider(&server.url);
    let discovery = config.discovery_profile().unwrap().unwrap();
    assert_eq!(
        discovery.transport,
        ModelTransportProfile::responses_websocket()
    );
    let models = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    // 前缀匹配大小写敏感：不缩小写家族之外的相似 model_id。
    assert_eq!(
        models
            .iter()
            .map(|model| model.spec.metadata.model_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "gpt-6-astra",
            "gpt-image-2",
            "gpt-image-1.5",
            "dall-e-3",
            "text-embedding-3-large",
            "tts-1",
            "whisper-1",
            "omni-moderation-latest",
            "text-moderation-latest",
            "GPT-Image-2"
        ]
    );
    server.finish().await;
}

#[tokio::test]
async fn discovery_keeps_manual_members_and_complete_online_inventory() {
    let server = Server::json(json!({
        "data":[{"id":"gpt-6-astra"},{"id":"gpt-image-2"}]
    }))
    .await;
    let catalog_id = ModelCatalogId::new("openai").unwrap();
    let bundled = builtin_model_catalog(&catalog_id).unwrap();
    let mut config = AccountConfig::from_bundled_catalog(
        pl_model::protocol::providers::openai::endpoint(Some(server.url.clone())),
        catalog_id,
        vec![manual_model("gpt-image-manual")],
    );
    // 尚无在线成功观察时，内置默认名单完整保留；排除声明只作用于在线结果。
    let defaults = config.effective_catalog(None).unwrap();
    assert_eq!(
        defaults
            .iter()
            .filter(|entry| entry.origin == AccountModelOrigin::Bundled)
            .count(),
        bundled.models.len()
    );
    assert!(defaults.iter().any(|entry| {
        entry.origin == AccountModelOrigin::Manual
            && entry.model.spec.metadata.model_id == "gpt-image-manual"
    }));
    let models = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    config.set_model_catalog_overlay(models).unwrap();
    let catalog = config.effective_catalog(None).unwrap();
    assert_eq!(
        catalog
            .iter()
            .filter(|entry| entry.origin != AccountModelOrigin::Bundled)
            .map(|entry| (entry.model.spec.metadata.model_id.as_str(), entry.origin))
            .collect::<Vec<_>>(),
        vec![
            ("gpt-6-astra", AccountModelOrigin::Online),
            ("gpt-image-2", AccountModelOrigin::Online),
            ("gpt-image-manual", AccountModelOrigin::Manual)
        ]
    );
    server.finish().await;
}

#[tokio::test]
async fn discovery_keeps_mimo_media_models() {
    let server = Server::json(json!({
        "data":[
            {"id":"fixture-mimo-chat"},
            {"id":"mimo-v2.5-asr"},
            {"id":"mimo-v2.5-tts"},
            {"id":"mimo-v2.5-tts-voiceclone"},
            {"id":"mimo-v2.5-tts-voicedesign"}
        ]
    }))
    .await;
    let config = mimo_provider(&server.url);
    let discovery = config.discovery_profile().unwrap().unwrap();
    assert_eq!(
        discovery.transport,
        ModelTransportProfile::chat_completions_http()
    );
    // MiMo 仍只按精确 model_id 排除语音模型，不声明前缀家族。

    let models = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    assert_eq!(
        models
            .iter()
            .map(|model| model.spec.metadata.model_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "fixture-mimo-chat",
            "mimo-v2.5-asr",
            "mimo-v2.5-tts",
            "mimo-v2.5-tts-voiceclone",
            "mimo-v2.5-tts-voicedesign"
        ]
    );
    server.finish().await;
}

#[tokio::test]
async fn media_only_inventory_remains_selectable() {
    let server = Server::json(json!({
        "data":[
            {"id":"mimo-v2.5-asr"},
            {"id":"mimo-v2.5-tts"}
        ]
    }))
    .await;
    let mut config = mimo_provider(&server.url);
    let models = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    assert_eq!(models.len(), 2);
    config.set_model_catalog_overlay(models).unwrap();
    assert_eq!(
        config
            .effective_catalog(None)
            .unwrap()
            .iter()
            .filter(|entry| entry.origin == AccountModelOrigin::Online)
            .count(),
        2
    );
    server.finish().await;
}

#[tokio::test]
async fn chat_discovery_profile_accepts_chat_transport_and_joins_exact_prices() {
    let price = ModelPricing::rates(
        pl_model::model::Currency::new("CNY").unwrap(),
        vec![pl_model::model::TokenPriceTier::flat(
            pl_model::model::Decimal::ONE,
            pl_model::model::Decimal::TWO,
            None,
            None,
        )],
    );
    let server = Server::json(json!({"data":[
        {"id":"fixture-mimo-chat", "pricing":price},
        {"id":"mimo-chat-only"}
    ]}))
    .await;
    let mut config = mimo_provider(&server.url);
    let models = updated(
        ModelCatalogQuery::for_account(&config)
            .unwrap()
            .execute(None)
            .await
            .unwrap(),
    );
    assert_eq!(
        models[0].spec.binding.transport(),
        ModelTransportProfile::chat_completions_http()
    );
    config.set_model_catalog_overlay(models).unwrap();
    let catalog = config.effective_catalog(None).unwrap();
    let joined = catalog
        .iter()
        .find(|entry| entry.model.spec.metadata.model_id == "fixture-mimo-chat")
        .unwrap();
    assert_eq!(joined.origin, AccountModelOrigin::Online);
    assert_eq!(joined.model.rates.pricing, price);
    let unknown = catalog
        .iter()
        .find(|entry| entry.model.spec.metadata.model_id == "mimo-chat-only")
        .unwrap();
    assert_eq!(unknown.model.rates.pricing, ModelPricing::Unknown);
    server.finish().await;
}

#[test]
fn unknown_online_price_is_not_zero_and_descriptor_keeps_origin() {
    let mut config = openai_provider("http://127.0.0.1:1");
    let mut observed = CatalogModel::compatible("online-only");
    observed
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_websocket());
    observed.spec.metadata.context_window = None;
    observed.spec.max_output_tokens = None;
    config.set_model_catalog_overlay(vec![observed]).unwrap();
    let catalog = config.effective_catalog(None).unwrap();
    let entry = catalog
        .iter()
        .find(|entry| entry.model.spec.metadata.model_id == "online-only")
        .unwrap();
    assert_eq!(entry.origin, AccountModelOrigin::Online);
    assert_eq!(entry.model.rates.pricing, ModelPricing::Unknown);
    let descriptor = model_descriptor(entry);
    assert_eq!(descriptor.origin, pl_model::config::ModelOriginDto::Online);
    assert!(descriptor.standard_pricing.is_empty());
}

#[test]
fn alias_only_shares_reference_material_and_keeps_prices_account_local() {
    use pl_model::{
        model::{AccountTariff, BillingPolicy},
        protocol::WireApi,
    };
    let alias = "fast-gemini";
    let mut account = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint("Gateway", "http://127.0.0.1:1"),
        vec![],
    );
    account.billing_policy = Some(BillingPolicy::Metered {
        tariff: AccountTariff::Unknown,
    });
    let reference = json!({"catalog":"gemini","model_id":"gemini-4-hydrogen"});
    account.catalog.models.insert(
        alias.into(),
        serde_json::from_value(json!({"reference":reference})).unwrap(),
    );
    assert!(account.effective_catalog(None).unwrap().is_empty());
    assert!(account.model_selection_guide(alias).unwrap().is_none());
    let mut online = CatalogModel::compatible(alias);
    online.spec.metadata.context_window = Some(12345);
    let mut priced = account.clone();
    let pricing: ModelPricing = serde_json::from_value(json!({"kind":"rates","currency":"USD",
        "tiers":[{"inputFrom":0,"outputFrom":0,"inputPerMtok":"0.20","outputPerMtok":"0.80"}]}))
    .unwrap();
    priced.catalog.models.get_mut(alias).unwrap().pricing = Some(pricing.clone());
    for a in [&mut account, &mut priced] {
        a.set_model_catalog_overlay(vec![online.clone()]).unwrap();
        let entry = a.effective_catalog(None).unwrap().pop().unwrap();
        assert_eq!(entry.origin, AccountModelOrigin::Online);
        assert_eq!(entry.model.spec.binding.api(), WireApi::ChatCompletions);
        assert_eq!(entry.model.spec.metadata.model_id, alias);
        assert_eq!(entry.model.spec.metadata.context_window, Some(12345));
        let rates = &entry.model.rates;
        assert_eq!(rates.identity.as_ref().unwrap().provider_id(), "google");
        assert!(!rates.standard_tariffs.is_empty());
        assert!(rates.standard_tariffs.iter().all(|t| t.reference_only));
        assert!(a.model_selection_guide(alias).unwrap().is_some());
    }
    let unpriced = account.effective_catalog(None).unwrap().pop().unwrap();
    assert_eq!(
        unpriced.billing_policy,
        BillingPolicy::Metered {
            tariff: AccountTariff::Unknown
        }
    );
    let custom = priced.effective_catalog(None).unwrap().pop().unwrap();
    assert!(
        matches!(custom.billing_policy,BillingPolicy::Metered{tariff:AccountTariff::Custom(t)} if t.pricing == pricing)
    );
    assert_eq!(
        serde_json::to_value(&priced.catalog.models[alias]).unwrap(),
        json!({"reference":reference,"pricing":pricing})
    );
    priced.set_model_catalog_overlay(vec![]).unwrap();
    assert!(priced.effective_catalog(None).unwrap().is_empty());
    priced
        .catalog
        .models
        .get_mut(alias)
        .unwrap()
        .reference
        .as_mut()
        .unwrap()
        .model_id = "Gemini-4-Hydrogen".into();
    assert!(
        priced
            .validate_declarations(&AccountId::new("gateway").unwrap())
            .is_err()
    );
}
