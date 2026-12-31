use pl_model::config::{
    AccountConfig, AccountId, AgentModelConfig, AgentRoleId, ModelRouteAvailability,
    ModelRouteConfig, RemoteCompactionPolicy, builtin_account_catalog,
};
use pl_model::model::{CatalogModel, ModelTransportProfile};
use pl_model::protocol::discovery::ModelCatalogQuery;
use pl_protocol::PureError;
use serde_json::json;
use std::collections::HashMap;

#[path = "../support/siwc.rs"]
mod siwc;

use siwc::account;

fn observed(slug: &str) -> CatalogModel {
    let mut model = CatalogModel::compatible(slug);
    model
        .spec
        .binding
        .set_transport(pl_model::protocol::chatgpt::transport_profile());
    model
}

#[test]
fn subscription_uses_official_websocket_default_and_keeps_http_override() {
    let temp = tempfile::tempdir().unwrap();
    let mut account = account(
        &temp.path().join("account.lock"),
        "client-1",
        "generation-1",
    );
    let discovery = account.discovery_profile().unwrap().unwrap();
    assert_eq!(
        discovery.transport,
        pl_model::protocol::chatgpt::transport_profile()
    );
    assert_eq!(
        discovery.transport.default_connection_mode,
        pl_model::protocol::ConnectionMode::WebSocket
    );
    assert!(
        discovery
            .transport
            .supported_connection_modes
            .contains(&pl_model::protocol::ConnectionMode::Http)
    );

    let query = ModelCatalogQuery::for_account(&account).unwrap();
    account
        .set_chatgpt_catalog_overlay(
            query.identity(),
            vec![observed("subscription-http-override")],
        )
        .unwrap();
    let default = account
        .effective_catalog(None)
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
        .model;
    assert_eq!(
        default.spec.binding.default_connection_mode,
        pl_model::protocol::ConnectionMode::WebSocket
    );

    account
        .set_model_connection_mode(
            "subscription-http-override",
            pl_model::protocol::ConnectionMode::Http,
        )
        .unwrap();
    let overridden = account
        .effective_catalog(None)
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
        .model;
    assert_eq!(
        overridden.spec.binding.default_connection_mode,
        pl_model::protocol::ConnectionMode::Http
    );
    assert_eq!(
        overridden.spec.binding.supported_connection_modes,
        discovery.transport.supported_connection_modes
    );
    account.commit_chatgpt_catalog_overlay().unwrap();
    let account_id = pl_model::config::AccountId::new("subscription-http").unwrap();
    let role = pl_model::config::AgentRoleId::new("main").unwrap();
    let config = pl_model::config::AgentModelConfig {
        accounts: [(account_id.clone(), account.clone())].into(),
        routes: [(
            role.clone(),
            ModelRouteConfig {
                account_id,
                model_id: "subscription-http-override".into(),
                effort: None,
            },
        )]
        .into(),
    };
    let resolved = config.resolve(&role).unwrap();
    assert_eq!(
        resolved.model.spec.binding.default_connection_mode,
        pl_model::protocol::ConnectionMode::Http
    );
    assert_eq!(
        resolved.model.spec.binding.supported_connection_modes,
        discovery.transport.supported_connection_modes
    );

    let mut forged = observed("subscription-forged-profile");
    forged.spec.binding.supported_connection_modes = vec![pl_model::protocol::ConnectionMode::Http];
    assert!(
        account
            .set_chatgpt_catalog_overlay(query.identity(), vec![forged])
            .is_err()
    );
    let mut old_http_only = observed("subscription-old-http-profile");
    old_http_only
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    assert!(
        account
            .set_chatgpt_catalog_overlay(query.identity(), vec![old_http_only])
            .is_err()
    );
}

#[test]
fn subscription_catalog_controls_selection_and_isolated_binding() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("account.lock");
    let mut selected = account(&path, "client-1", "generation-1");
    let query = ModelCatalogQuery::for_account(&selected).unwrap();
    let identity = query.identity();
    assert!(selected.effective_catalog(None).unwrap().is_empty());
    assert!(
        selected
            .set_model_catalog_overlay(vec![observed("unverified")])
            .is_err()
    );
    selected
        .set_chatgpt_catalog_overlay(identity, vec![observed("z-first"), observed("a-second")])
        .unwrap();
    selected.commit_chatgpt_catalog_overlay().unwrap();
    let slugs = |account: &AccountConfig| {
        account
            .effective_catalog(None)
            .unwrap()
            .into_iter()
            .map(|entry| entry.model.spec.metadata.model_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(slugs(&selected), ["z-first", "a-second"]);
    let endpoint = selected.to_endpoint().unwrap();
    assert!(
        endpoint
            .validate_chatgpt_binding(&observed("z-first").spec)
            .is_ok()
    );
    assert!(
        endpoint
            .validate_chatgpt_binding(&observed("unlisted").spec)
            .is_err()
    );
    assert!(
        endpoint
            .chatgpt_subscription()
            .unwrap()
            .validate_model("z-first", true)
            .is_err()
    );

    let same_owner = account(&path, "client-1", "generation-1");
    assert_eq!(
        ModelCatalogQuery::for_account(&same_owner)
            .unwrap()
            .identity(),
        identity
    );
    for (client, generation) in [("client-2", "generation-1"), ("client-1", "generation-2")] {
        let mut other = account(&path, client, generation);
        assert_ne!(
            ModelCatalogQuery::for_account(&other).unwrap().identity(),
            identity
        );
        assert!(
            other
                .set_chatgpt_catalog_overlay(identity, vec![observed("z-first")])
                .is_err()
        );
        assert!(slugs(&other).is_empty());
    }
    let mut invalid = selected.clone();
    assert!(
        invalid
            .set_chatgpt_catalog_overlay(
                identity,
                vec![observed("a-second"), observed("a-second")],
            )
            .is_err()
    );
    assert!(
        endpoint
            .validate_chatgpt_binding(&observed("z-first").spec)
            .is_ok()
    );

    // A candidate built from a config clone is evaluated before the owner persists it.
    // Discarding it on failure cannot change the already-frozen binding.
    {
        let mut rejected = selected.clone();
        rejected
            .set_chatgpt_catalog_overlay(identity, vec![observed("a-second")])
            .unwrap();
        assert_eq!(slugs(&rejected), ["a-second"]);
        assert!(
            endpoint
                .validate_chatgpt_binding(&observed("z-first").spec)
                .is_ok()
        );
        let account_id = AccountId::new("candidate").unwrap();
        let role = AgentRoleId::new("main").unwrap();
        let route = ModelRouteConfig {
            account_id: account_id.clone(),
            model_id: "a-second".into(),
            effort: None,
        };
        let config = AgentModelConfig {
            accounts: [(account_id, rejected)].into(),
            routes: [(role.clone(), route)].into(),
        };
        config.validate_declarations().unwrap();
        assert!(
            matches!(config.resolve(&role), Err(PureError::PermissionDenied(message))
            if message.contains("publication commits"))
        );
    }
    assert_eq!(slugs(&selected), ["z-first", "a-second"]);
    assert!(
        endpoint
            .validate_chatgpt_binding(&observed("z-first").spec)
            .is_ok()
    );

    let mut accepted = selected.clone();
    accepted
        .set_chatgpt_catalog_overlay(identity, vec![observed("a-second")])
        .unwrap();
    assert!(
        endpoint
            .validate_chatgpt_binding(&observed("z-first").spec)
            .is_ok()
    );
    accepted.commit_chatgpt_catalog_overlay().unwrap();
    selected = accepted;
    assert_eq!(slugs(&selected), ["a-second"]);
    assert!(
        endpoint
            .validate_chatgpt_binding(&observed("z-first").spec)
            .is_err()
    );
    assert!(
        selected
            .to_endpoint()
            .unwrap()
            .validate_chatgpt_binding(&observed("z-first").spec)
            .is_err()
    );
    selected
        .chatgpt_account
        .as_mut()
        .unwrap()
        .granted_scopes
        .clear();
    assert!(slugs(&selected).is_empty());
    assert!(ModelCatalogQuery::for_account(&selected).is_err());
}

#[test]
fn subscription_rejects_header_and_url_overrides_and_caps_native_services() {
    let temp = tempfile::tempdir().unwrap();
    let mut account = account(&temp.path().join("lock"), "client-1", "generation-1");
    account.capabilities = pl_model::config::AccountCapabilitySelection::Explicit(
        pl_model::protocol::providers::openai::endpoint(None).service_capabilities,
    );
    let capabilities = account.service_capabilities().unwrap();
    assert_eq!(capabilities.files, Default::default());
    assert!(capabilities.image_generation.is_none());
    assert!(capabilities.web_search.standalone.is_none());
    assert!(capabilities.remote_compaction);
    assert!(!capabilities.responses_tools.programmatic_tool_calling);
    account.remote_compaction_policy = RemoteCompactionPolicy::Enabled;
    let endpoint = account.to_endpoint().unwrap();
    let headers = endpoint
        .request_headers(Some("test-access"), &HashMap::new())
        .unwrap();
    assert_eq!(
        headers[reqwest::header::AUTHORIZATION],
        "Bearer test-access"
    );
    assert!(!headers.contains_key("chatgpt-account-id"));
    assert!(!headers.contains_key("originator"));
    for name in ["Authorization", "chatgpt-account-id", "Host"] {
        let headers = HashMap::from([(name.into(), "override".into())]);
        assert!(
            endpoint
                .request_headers(Some("test-access"), &headers)
                .is_err()
        );
        account.http_headers = Some(headers);
        assert!(ModelCatalogQuery::for_account(&account).is_err());
    }
    account.http_headers = None;
    for base in [
        "https://custom.example/v1",
        "https://api.openai.com/v1?client_version=1",
    ] {
        account.base_url = base.into();
        assert!(account.to_endpoint().is_err());
        assert!(ModelCatalogQuery::for_account(&account).is_err());
    }
}

#[test]
fn subscription_config_rejects_custom_headers_in_account_and_model_declarations() {
    let temp = tempfile::tempdir().unwrap();
    let binding = account(&temp.path().join("lock"), "client-1", "generation-1");
    let account_id = AccountId::new("subscription").unwrap();
    for names in [
        &["User-Agent", "uSeR-aGeNt"][..],
        &["AuThOrIzAtIoN", "authorization"],
        &["user_agent"],
        &["Forwarded"],
        &["OpenAI-Project"],
        &["Originator"],
        &["Client_Version"],
        &["x-CoDeX-Future"],
        &["x-OpenAI-Internal-Future"],
        &["Accept"],
        &["Content-Type"],
    ] {
        let headers: HashMap<String, String> = names
            .iter()
            .map(|&name| (name.into(), "untrusted".into()))
            .collect();
        let mut account = binding.clone();
        account.http_headers = Some(headers.clone());
        assert!(
            matches!(
                account.validate_declarations(&account_id),
                Err(PureError::ConfigError(message)) if message.contains("does not permit header")
            ),
            "account header {names:?}"
        );
        assert!(
            ModelCatalogQuery::for_account(&account).is_err(),
            "{names:?}"
        );

        let mut account = binding.clone();
        let mut model = observed("configured");
        model.spec.binding.request.headers = headers;
        assert!(account.catalog.bundled.is_some());
        account.catalog.insert_manual(model);
        assert!(
            matches!(
                account.validate_declarations(&account_id),
                Err(PureError::ConfigError(message)) if message.contains("does not permit header")
            ),
            "model header {names:?}"
        );
        // A disabled declaration is inert retained intent: configuration still loads and the
        // account stays unusable, while re-enabling it returns the same validator error.
        account.enabled = false;
        account.validate_declarations(&account_id).unwrap();
        assert!(
            ModelCatalogQuery::for_account(&account).is_err(),
            "{names:?}"
        );
    }
}

#[test]
fn migrated_legacy_connection_persists_without_credentials_or_inference() {
    let temp = tempfile::tempdir().unwrap();
    let mut legacy = account(&temp.path().join("lock"), "client-1", "generation-1");
    legacy.chatgpt_needs_migration = true;
    legacy.chatgpt_session = None;
    legacy.chatgpt_account = None;

    let account_id = AccountId::new("legacy").unwrap();
    let role = AgentRoleId::new("main").unwrap();
    let model_id = "retained-model";
    let route = ModelRouteConfig {
        account_id: account_id.clone(),
        model_id: model_id.into(),
        effort: None,
    };
    let mut encoded = serde_json::to_value(AgentModelConfig {
        accounts: [(account_id.clone(), legacy)].into(),
        routes: [(role.clone(), route.clone())].into(),
    })
    .unwrap();
    let legacy = &mut encoded["accounts"]["legacy"];
    assert_eq!(legacy["chatgpt_needs_migration"], true);
    let mut old_alias = observed(model_id);
    old_alias.spec.binding.request.api_model = Some("old-wire-model-alias".into());
    old_alias
        .spec
        .binding
        .request
        .headers
        .insert("ChatGPT-Account-Id".into(), "old-workspace".into());
    let mut patch = pl_model::config::AccountModelConfig::from(old_alias);
    patch.enabled = Some(true);
    patch.connection = Some(pl_model::protocol::ConnectionMode::Http);
    patch.auto_compact_limit = Some(32000);
    legacy["catalog"]["models"] = json!({(model_id):patch});
    let mut config: AgentModelConfig = serde_json::from_value(encoded.clone()).unwrap();
    config.validate_declarations().unwrap();
    config.reconcile_model_catalog().unwrap();

    let account = &config.accounts[&account_id];
    assert!(account.discovery_profile().unwrap().is_none());
    assert!(ModelCatalogQuery::for_account(account).is_err());
    assert!(account.effective_catalog(None).unwrap().is_empty());
    assert!(account.selectable_catalog(None).unwrap().is_empty());
    assert!(
        config
            .validate_model_selection(&account_id, model_id)
            .is_err()
    );
    assert_eq!(
        config.route_availability(&route).unwrap(),
        ModelRouteAvailability::ModelUnavailable {
            account_id,
            model_id: model_id.into()
        }
    );
    assert!(
        matches!(config.resolve(&role), Err(PureError::PermissionDenied(message))
            if message.contains("unavailable") && message.contains("needs migration"))
    );
    assert!(account.to_endpoint().is_err());
    assert_eq!(serde_json::to_value(&config).unwrap(), encoded);

    // A user-disabled (not migrated) subscription also keeps older local aliases inert.
    encoded["accounts"]["legacy"]["chatgpt_needs_migration"] = json!(false);
    encoded["accounts"]["legacy"]["enabled"] = json!(false);
    let disabled: AgentModelConfig = serde_json::from_value(encoded).unwrap();
    disabled.validate_declarations().unwrap();
    assert!(
        disabled
            .accounts
            .values()
            .next()
            .unwrap()
            .effective_catalog(None)
            .unwrap()
            .is_empty()
    );
    assert!(
        matches!(disabled.resolve(&role), Err(PureError::PermissionDenied(message))
        if message.contains("disabled"))
    );
}

#[test]
fn static_api_key_catalog_rejects_an_unknown_enablement_override() {
    let account = builtin_account_catalog().unwrap();
    let account = account
        .templates
        .into_iter()
        .find(|template| template.id.as_str() == "vertex-ai")
        .unwrap()
        .account;
    assert!(account.discovery_profile().unwrap().is_none());
    let id = AccountId::new("static").unwrap();
    account.validate_declarations(&id).unwrap();
    let mut encoded = serde_json::to_value(account).unwrap();
    encoded["catalog"]["models"]["retained-model"]["enabled"] = true.into();
    let account: AccountConfig = serde_json::from_value(encoded).unwrap();
    assert!(
        matches!(account.validate_declarations(&id), Err(PureError::ConfigError(message))
            if message.contains("model enablement override references unknown model: retained-model"))
    );
}
