//! Synthetic account inventory only; selection is left to production queries.

use super::super::*;
use pl_model::config::{AgentRoleId, ModelRouteConfig};
use pl_model::model::{
    Currency, Decimal, ModelParameter, ModelPricing, ParameterWire, TariffSource, TariffSourceKind,
    TokenPriceTier, WireAssignment,
};
use pl_provider_fixture::delegation::{OTHER_MODEL, SHARED_MODEL};
use pl_studio_runtime::config::{
    AcpDefinitionsSnapshot, ConfigPaths, UserAgentProfile, save_user_agent_profile,
};
use pl_studio_runtime::{
    AgentBinding, BillingPolicy, DelegationSettings, NativeAgentConfig, OveragePolicy,
};

pub(super) fn write(home: &Path, ready: &FixtureReady) -> Result<()> {
    let mut config = fixture_config(ready, ModelTransportProfile::responses_http())?;
    let environment_id = home
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .context("synthetic environment has no stable UTF-8 identity")?;
    let prefix = format!("delegation-{}-{environment_id}", std::process::id());
    let a_id = AccountId::new(format!("{prefix}-a"))?;
    let b_id = AccountId::new(format!("{prefix}-b"))?;
    let mut a_models = vec![model(SHARED_MODEL), model(OTHER_MODEL)];
    for index in 0..10 {
        a_models.push(model(&format!("delegation-candidate-{index:02}")));
    }
    let disabled = model("delegation-disabled");
    let mut no_text = model("delegation-no-text");
    no_text.spec.capabilities.output = vec![ModelModality::Image];
    let mut unknown = model("delegation-unknown-context");
    unknown.spec.metadata.context_window = None;
    unknown.spec.metadata.max_context_window = None;
    let mut no_tools = model("delegation-no-tools");
    no_tools.spec.capabilities.tools.function_calling = false;
    a_models.extend([disabled, no_text, unknown, no_tools]);
    let mut a = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint(
            "Delegation synthetic account A",
            format!("{}/delegation-a", ready.base_url),
        ),
        a_models,
    );
    a.billing_policy = Some(BillingPolicy::Subscription {
        overage: OveragePolicy::Unknown,
    });
    let mut b = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint(
            "Delegation synthetic account B — identical model ID, independent endpoint",
            format!("{}/delegation-b", ready.base_url),
        ),
        vec![model(SHARED_MODEL)],
    );
    b.billing_policy = Some(BillingPolicy::NoCharge);
    // Official-protocol account without a key is deliberately not admitted.
    // It is loopback-only and must never reach a completion endpoint.
    let mut no_credentials = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::endpoint(Some(format!(
            "{}/delegation-b",
            ready.base_url
        ))),
        vec![model("delegation-no-credentials")],
    );
    no_credentials.name = "Delegation missing credentials (must stay unavailable)".into();
    config.models.accounts.clear();
    config.models.accounts.insert(a_id.clone(), a);
    config.models.accounts.insert(b_id.clone(), b);
    config
        .models
        .accounts
        .insert(AccountId::new(format!("{prefix}-missing"))?, no_credentials);
    config.models.routes.insert(
        AgentRoleId::new("explorer")?,
        ModelRouteConfig {
            account_id: a_id.clone(),
            model_id: OTHER_MODEL.into(),
            effort: Some(pl_model::config::ReasoningEffort::new("high")),
        },
    );
    config.models.routes.insert(
        AgentRoleId::new("reviewer")?,
        ModelRouteConfig {
            account_id: b_id,
            model_id: SHARED_MODEL.into(),
            effort: None,
        },
    );
    for route in config.mode_model_routes.values_mut() {
        route.account_id = a_id.clone();
        route.model_id = SHARED_MODEL.into();
        route.effort = None;
    }
    config.delegation = DelegationSettings::default();
    // A disabled *old fixed route* must not erase an otherwise enabled role
    // from automatic dispatch. This is a real Profile config, not a new router.
    let profile = UserAgentProfile {
        enabled: true,
        display_name: "Delegation role with unavailable fixed route".into(),
        description: "Synthetic manual observation role".into(),
        when_to_use: "Automatic mode only; its fixed route is intentionally disabled".into(),
        binding: AgentBinding::Native(NativeAgentConfig {
            route: Some(pl_studio_runtime::NewThreadModelRoute {
                account_id: a_id.as_str().into(),
                model_id: "delegation-disabled".into(),
                effort: None,
            }),
            system_instructions: Some(
                "Read-only synthetic delivery. Do not change files or invoke external services."
                    .into(),
            ),
        }),
        workspace_mode: pl_studio_runtime::AgentWorkspaceMode::Unrestricted,
    };
    // Persist the valid Profile through its schema owner before disabling its
    // fixed model. The final config reproduces an existing now-unavailable
    // route without hand-encoding a legacy or unversioned Profile document.
    save_user_agent_profile(
        &ConfigPaths::from_config_dir(home),
        "obsolete_route",
        &profile,
        &config,
        // This synthetic inventory contains Native accounts and Profiles only.
        &AcpDefinitionsSnapshot::default(),
        &pl_studio_runtime::config::BuiltinAgentIds,
    )?;
    config
        .models
        .accounts
        .get_mut(&a_id)
        .context("synthetic account A")?
        .set_model_enabled("delegation-disabled", false)?;
    persist_config(home, &config)
}

fn model(id: &str) -> CatalogModel {
    let mut model = CatalogModel::compatible(id);
    model.spec.metadata.display_name = if id == SHARED_MODEL {
        "Delegation same-name model · 长名称用于窄窗口身份核对".into()
    } else {
        id.into()
    };
    model.spec.metadata.description = Some("DELEGATION_INVENTORY_ONLY: custom synthetic model; price, suitability and external benchmarks are unverified.".into());
    model.spec.metadata.context_window = Some(1_000_000);
    model.spec.metadata.max_context_window = Some(1_000_000);
    if matches!(id, SHARED_MODEL | OTHER_MODEL) {
        // Synthetic account rates are not official standard tariffs.
        model.rates.pricing = ModelPricing::rates(
            Currency::new("USD").expect("fixture currency"),
            vec![TokenPriceTier::flat(
                Decimal::new(2, 0),
                Decimal::new(8, 0),
                Some(Decimal::new(5, 1)),
                Some(Decimal::new(3, 0)),
            )],
        );
        model.rates.account_pricing_source = Some(TariffSource {
            kind: TariffSourceKind::AccountConfiguration,
            reference: "https://example.invalid/synthetic-reference-prices".into(),
            verified_at: 1,
            service_tier: None,
            version: None,
            effective_from: None,
            effective_until: None,
        });
    }
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    if id == OTHER_MODEL {
        model.spec.metadata.context_window = None;
        model.spec.metadata.auto_compact_token_limit = Some(700_000);
        model.spec.capabilities.reasoning = true;
        model.spec.parameters = vec![ModelParameter {
            name: "effort".into(),
            label: None,
            default: Some("low".into()),
            candidates: vec!["low".into(), "high".into()],
            candidate_display_names: Default::default(),
            wire: ["low", "high"]
                .into_iter()
                .map(|effort| {
                    (
                        effort.into(),
                        ParameterWire {
                            set: vec![WireAssignment {
                                path: "reasoning.effort".into(),
                                value: effort.into(),
                            }],
                            remove: Vec::new(),
                        },
                    )
                })
                .collect(),
        }];
    }
    model
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_inventory_round_trips_rates_and_reasoning() -> Result<()> {
        let original = model(OTHER_MODEL);
        let account = AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint(
                "delegation",
                "http://127.0.0.1:8080".to_owned(),
            ),
            vec![original.clone()],
        );
        let restored: AccountConfig = toml::from_str(&toml::to_string(&account)?)?;
        restored.validate_declarations(&AccountId::new("delegation")?)?;
        let models = restored.editable_models()?;
        let [restored] = models.as_slice() else {
            anyhow::bail!("expected one explicit delegation model")
        };
        assert_eq!(restored.rates.pricing, original.rates.pricing);
        assert_eq!(restored.default_effort().as_deref(), Some("low"));
        assert_eq!(restored.effort_parameter(), original.effort_parameter());
        Ok(())
    }
}
