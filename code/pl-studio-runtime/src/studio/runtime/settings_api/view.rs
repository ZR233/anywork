//! Settings 只读投影：从 StudioConfig 派生 secret-free 的 snapshot 视图与展示标签。

use crate::WebSearchContextSize;
use crate::WebSearchMode;
use crate::{
    ModelCatalogSnapshot, SettingsConfigSnapshot, SettingsStateResponse, StudioAccountModelCatalog,
    StudioAccountSettings, StudioCustomModelSettings, StudioDeepSeekWebSearchSettings,
    StudioGeneralSettings, StudioInstructionsSettings, StudioModeModelSettings,
    StudioModelAutoCompactSettings, StudioModelConnectionSettings, StudioRoleSettings,
    StudioSettings, StudioSkillsSettings, StudioWebSearchSettings,
};
use anyhow::{Context, Result};
use pl_model::model::ModelDefinition;
use pl_model::protocol::ConnectionMode;

use crate::{ConfigRuntimeSnapshot, ModelCatalogRuntimeSnapshot};
use pl_model::config::{AccountCapabilitySelection, AccountModelCatalogConfig};
use pl_tool::search::{WebSearchAvailability, WebSearchDeepSeekOptions};

pub(crate) fn settings_config_snapshot(
    state: &ConfigRuntimeSnapshot,
    acp_accounts: Vec<crate::AcpAccountSettings>,
) -> Result<SettingsConfigSnapshot> {
    Ok(SettingsConfigSnapshot {
        revision: state.revision,
        updated_at: state.updated_at,
        settings: settings_view(state, acp_accounts)?,
    })
}

pub(crate) fn model_catalog_snapshot(
    state: &ConfigRuntimeSnapshot,
    catalog: &ModelCatalogRuntimeSnapshot,
) -> Result<ModelCatalogSnapshot> {
    let accounts = state
        .config
        .models
        .accounts
        .iter()
        .map(|(id, account)| {
            let status = match catalog.catalogs.get(id).cloned() {
                Some(status) => status,
                None => crate::StudioModelCatalogStatus {
                    query_generation: 0,
                    operation_id: None,
                    supported: account.discovery_profile()?.is_some(),
                    source: crate::StudioModelCatalogSource::Default,
                    probing: false,
                    last_success_at: None,
                    checked_at: None,
                    error: None,
                    cache_warning: None,
                },
            };
            account_model_catalog(id.as_str(), account, status)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ModelCatalogSnapshot {
        revision: catalog.revision,
        updated_at: catalog.updated_at,
        accounts,
    })
}

pub(crate) fn account_model_catalog(
    account_id: &str,
    account: &pl_model::config::AccountConfig,
    model_catalog: crate::StudioModelCatalogStatus,
) -> Result<StudioAccountModelCatalog> {
    use pl_model::model::{TariffSource, TariffSourceKind};

    let catalog = account.effective_catalog(None)?;
    let mut effective_models = Vec::with_capacity(catalog.len());
    for entry in &catalog {
        let mut descriptor = pl_model::config::model_descriptor(entry);
        // Stage 2 assigns a generic source while applying sparse account
        // overrides. The persisted source is evidence about that same price,
        // not an official tariff or a substitute for the resulting rate table.
        let override_source = account
            .model_overrides()
            .iter()
            .find(|model| {
                model.base.slug == entry.model.base.slug && model.extra.contains_key("pricing")
            })
            .and_then(|model| model.extra.get("account_pricing_source"));
        if let Some(source) = override_source {
            let source: TariffSource = serde_json::from_value(source.clone())?;
            if source.kind == TariffSourceKind::AccountConfiguration {
                descriptor.account_pricing = entry
                    .model
                    .extra
                    .pricing
                    .catalog_pricing(&source)
                    .ok()
                    .flatten();
            }
        }
        effective_models.push(descriptor);
    }
    Ok(StudioAccountModelCatalog {
        account_id: account_id.to_owned(),
        effective_models,
        model_catalog,
    })
}

pub(crate) fn model_catalog_state(
    catalog: ModelCatalogSnapshot,
) -> crate::StudioModelCatalogStateSnapshot {
    crate::StudioModelCatalogStateSnapshot {
        state: crate::ObservedResource::ready(catalog.revision, catalog.updated_at, catalog),
    }
}

pub(crate) fn settings_state_response(
    state: &ConfigRuntimeSnapshot,
    catalog: &ModelCatalogRuntimeSnapshot,
    acp_accounts: Vec<crate::AcpAccountSettings>,
) -> Result<SettingsStateResponse> {
    Ok(SettingsStateResponse {
        config: settings_config_snapshot(state, acp_accounts)?,
        catalog: model_catalog_snapshot(state, catalog)?,
    })
}

fn settings_view(
    state: &ConfigRuntimeSnapshot,
    acp_accounts: Vec<crate::AcpAccountSettings>,
) -> Result<StudioSettings> {
    let config = state.canonical_config();
    let accounts = config
        .models
        .accounts
        .iter()
        .map(|(id, account)| account_settings(state, id, account))
        .collect::<Result<Vec<_>>>()?;
    let mode_model_routes = config
        .mode_model_routes
        .iter()
        .map(|(mode, route)| StudioModeModelSettings {
            mode_id: mode.to_string(),
            account_id: route.account_id.to_string(),
            model_id: route.model_id.clone(),
            effort: route
                .effort
                .as_ref()
                .map(|effort| effort.as_str().to_string())
                .unwrap_or_default(),
        })
        .collect();
    let roles = crate::config::system_agent_profiles(config)?
        .into_iter()
        .map(|profile| {
            let route = crate::config::effective_system_profile_route(
                config,
                &profile.definition.definition_id,
            )?;
            Ok(StudioRoleSettings {
                key: profile.definition.definition_id,
                account_id: route.account_id.to_string(),
                model_id: route.model_id,
                effort: route
                    .effort
                    .map(|value| value.as_str().to_string())
                    .unwrap_or_default(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let (web_search, deepseek_web_search) = search_settings(config)?;
    Ok(StudioSettings {
        delegation: config.delegation,
        default_account_id: config
            .mode_model_routes
            .get(&crate::mode::ThreadModeId::auto())
            .map(|route| route.account_id.to_string()),
        accounts,
        acp_accounts,
        mode_model_routes,
        roles,
        permission_mode: config.runtime.permission_mode.label().to_string(),
        instructions: StudioInstructionsSettings {
            base_override: config.instructions.base_override.clone(),
            developer: config.instructions.developer.clone(),
            user: config.instructions.user.clone(),
            project_doc_max_bytes: config.instructions.project_doc_max_bytes as u64,
            project_doc_fallback_filenames: config
                .instructions
                .project_doc_fallback_filenames
                .clone(),
        },
        skills: StudioSkillsSettings {
            enabled: config.skills.enabled,
            auto_learn: config.skills.auto_learn,
            system_enabled: config.skills.system.enabled,
            project_dir: config.skills.project_dir.clone(),
            external_dirs: config.skills.external_dirs.clone(),
            disabled: config.skills.disabled.clone(),
            auto_learn_min_tool_calls: config.skills.auto_learn_min_tool_calls,
        },
        general: StudioGeneralSettings {
            language: config.ui.language,
            follow_active_turn: config.ui.follow_active_turn,
            compact_timeline: config.ui.compact_timeline,
            sidebar_width: config.ui.sidebar_width,
            pinned_thread_ids: config.ui.pinned_thread_ids.clone(),
            pinned_project_ids: config.ui.pinned_project_ids.clone(),
        },
        web_search,
        deepseek_web_search,
    })
}

fn custom_model_settings(model: &ModelDefinition) -> StudioCustomModelSettings {
    StudioCustomModelSettings {
        input_capabilities: model
            .extra
            .capabilities
            .input
            .iter()
            .map(Into::into)
            .collect(),
        context_window: model.base.max_context_window,
        max_output_tokens: model.extra.max_output_tokens,
        model_id: model.base.slug.clone(),
        display_name: model.base.display_name.clone(),
        reasoning_efforts: model.supported_efforts(),
        base_instructions: model.base.model_messages.instructions_template.clone(),
        wire_api: model.extra.binding.transport.protocol.label().into(),
        supported_connection_modes: model
            .extra
            .binding
            .transport
            .supported_connection_modes
            .iter()
            .copied()
            .map(ConnectionMode::label)
            .map(str::to_string)
            .collect(),
        default_connection_mode: model
            .extra
            .binding
            .transport
            .default_connection_mode
            .label()
            .into(),
    }
}

fn search_settings(
    config: &crate::StudioConfig,
) -> Result<(StudioWebSearchSettings, StudioDeepSeekWebSearchSettings)> {
    // Search service availability is independent of any session/executor model; the shared
    // pl-tool service planner is the single source of truth used by Thread consumption too.
    let services = pl_tool::search::plan_web_search_services(
        &config.models,
        &config.web_search,
        &WebSearchDeepSeekOptions {
            enabled: config.deepseek_web_search.enabled,
            fetch_enabled: config.deepseek_web_search.fetch_enabled,
        },
    )?;
    let openai = services.openai.resolution;
    let deepseek = services.deepseek.resolution;
    let deepseek_available = deepseek.availability == WebSearchAvailability::Available;
    let location = config.web_search.location.as_ref();
    Ok((
        StudioWebSearchSettings {
            configured_mode: web_search_mode_label(openai.configured_mode).to_string(),
            effective_mode: web_search_mode_label(openai.effective_mode).to_string(),
            availability: web_search_availability_label(openai.availability).to_string(),
            context_size: config
                .web_search
                .context_size
                .map(|size| match size {
                    WebSearchContextSize::Low => "low",
                    WebSearchContextSize::Medium => "medium",
                    WebSearchContextSize::High => "high",
                })
                .map(str::to_string),
            allowed_domains: config.web_search.allowed_domains.clone(),
            country: location.and_then(|location| location.country.clone()),
            region: location.and_then(|location| location.region.clone()),
            city: location.and_then(|location| location.city.clone()),
            timezone: location.and_then(|location| location.timezone.clone()),
            account_id: openai.account_id.map(|account| account.to_string()),
            model_id: openai.model_id,
        },
        StudioDeepSeekWebSearchSettings {
            configured_enabled: config.deepseek_web_search.enabled,
            effective_enabled: config.deepseek_web_search.enabled && deepseek_available,
            configured_fetch_enabled: config.deepseek_web_search.fetch_enabled,
            effective_fetch_enabled: config.deepseek_web_search.fetch_enabled && deepseek_available,
            availability: web_search_availability_label(deepseek.availability).to_string(),
            account_id: deepseek.account_id.map(|account| account.to_string()),
        },
    ))
}

fn web_search_availability_label(availability: WebSearchAvailability) -> &'static str {
    match availability {
        WebSearchAvailability::Available => "available",
        WebSearchAvailability::Disabled => "disabled",
        WebSearchAvailability::MissingCredential => "missingCredential",
        WebSearchAvailability::AccountUnsupported => "accountUnsupported",
        WebSearchAvailability::ModelUnsupported => "modelUnsupported",
    }
}

pub(super) fn normalized_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(super) fn normalized_string_list(values: Vec<String>) -> Vec<String> {
    let mut values = values
        .into_iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    values.sort();
    values.dedup();
    values
}

fn web_search_mode_label(mode: WebSearchMode) -> &'static str {
    match mode {
        WebSearchMode::Disabled => "disabled",
        WebSearchMode::Cached => "cached",
        WebSearchMode::Indexed => "indexed",
        WebSearchMode::Live => "live",
    }
}

/// Projects only this account; list and usage observations never expand every model.
pub(crate) fn account_settings(
    state: &ConfigRuntimeSnapshot,
    id: &pl_model::config::AccountId,
    account: &pl_model::config::AccountConfig,
) -> Result<StudioAccountSettings> {
    let config = state.canonical_config();
    let models = account
        .effective_catalog(None)?
        .into_iter()
        .map(|entry| entry.model)
        .collect::<Vec<_>>();
    let default_model_id = config
        .models
        .routes
        .values()
        .find(|route| route.account_id == *id)
        .map(|route| route.model_id.clone())
        .or_else(|| models.first().map(|model| model.base.slug.clone()))
        .unwrap_or_default();
    let service_capabilities = account.service_capabilities()?;
    let catalog_id = match &account.catalog {
        AccountModelCatalogConfig::Bundled { catalog, .. } => Some(catalog.to_string()),
        AccountModelCatalogConfig::Explicit { .. } => None,
    };
    Ok(StudioAccountSettings {
        authentication: account.authentication,
        chatgpt_account: account.chatgpt_account.clone(),
        billing_kind: account.billing_kind()?,
        billing_policy: account.billing_policy()?,
        inferred_billing_policy: account.inferred_billing_policy()?,
        billing_policy_override: account.billing_policy.clone(),
        model_enabled_overrides: account.model_enabled_overrides().clone(),
        account_id: id.to_string(),
        template_id: account.template_id().map(ToString::to_string),
        protocol: account.protocol.as_str().to_string(),
        name: account.name.clone(),
        base_url: account.base_url.clone(),
        has_bearer_token: account.resolved_bearer_token().is_some(),
        usage_query_revision: state
            .usage_query_revision(id)
            .context("account usage query identity is missing")?,
        credential_required: account.protocol
            != pl_model::protocol::providers::openai::COMPATIBLE_ID,
        capability_source: match &account.capabilities {
            AccountCapabilitySelection::TemplateDefaults => "template_defaults",
            AccountCapabilitySelection::Explicit(_) => "explicit",
        }
        .to_string(),
        hosted_web_search: service_capabilities.web_search.hosted_responses,
        hosted_web_search_dialect: pl_model::protocol::builtin_protocols()
            .hosted_search_label(&service_capabilities.web_search.hosted_dialect)
            .to_owned(),
        standalone_web_search: service_capabilities
            .web_search
            .standalone
            .map(|dialect| dialect.as_str().to_string()),
        prompt_cache_dialect: service_capabilities
            .prompt_cache
            .dialect
            .as_str()
            .to_string(),
        responses_programmatic_tool_calling: service_capabilities
            .responses_tools
            .programmatic_tool_calling,
        default_model_id,
        custom_models: account
            .editable_models()?
            .iter()
            .map(custom_model_settings)
            .collect(),
        model_connection_modes: account
            .connection_overrides()
            .iter()
            .map(|(model_id, mode)| StudioModelConnectionSettings {
                model_id: model_id.clone(),
                connection_mode: mode.label().to_string(),
            })
            .collect(),
        model_auto_compact_limits: account
            .auto_compact_overrides()
            .iter()
            .map(|(model_id, limit)| StudioModelAutoCompactSettings {
                model_id: model_id.clone(),
                override_limit: Some(*limit),
            })
            .collect(),
        catalog_id,
    })
}

#[cfg(test)]
mod billing_catalog_tests {
    use super::*;
    use crate::config::{ConfigPaths, ConfigStore, StudioConfig};
    use pl_model::config::AccountId;
    use pl_model::model::Decimal;

    #[test]
    fn v35_account_override_source_and_exact_price_survive_v36_restart_and_catalog_projection()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(temp.path());
        let store = ConfigStore::new(paths.clone());
        const EXACT_RATE: &str = "0.1234567890123456789012345678";
        store.save(&StudioConfig::default_config()?)?;
        let config_path = paths.config_file();
        let mut historical: toml::Value = toml::from_str(&std::fs::read_to_string(config_path)?)?;
        historical["schema_version"] = 35.into();
        historical["models"]["accounts"]["deepseek"]["catalog"]
            .as_table_mut()
            .context("bundled DeepSeek fixture")?
            .insert(
                "additional_models".into(),
                toml::Value::Array(vec![toml::from_str(
                    r#"
[base]
slug = "deepseek-flash"
[extra.pricing]
kind = "rates"
currency = "EUR"
source = "account contract 2026-11"
verifiedAt = 1800
[[extra.pricing.tiers]]
inputFrom = 0
outputFrom = 0
inputPerMtok = "exact v35 rate"
outputPerMtok = 3
"#,
                )?]),
            );
        // A v35 numeric token must reach migration before any f64 decoding.
        let historical = toml::to_string(&historical)?;
        assert_eq!(historical.matches("\"exact v35 rate\"").count(), 1);
        let historical = historical.replace("\"exact v35 rate\"", EXACT_RATE);
        std::fs::write(config_path, historical)?;
        let migrated = store.load_for_startup()?;
        assert_eq!(migrated.schema_version, 36);
        let current = std::fs::read(config_path)?;
        let reopened = ConfigStore::new(paths.clone()).load_for_startup()?;
        assert_eq!(std::fs::read(config_path)?, current);
        let account = &reopened.models.accounts[&AccountId::new("deepseek")?];
        let catalog = account_model_catalog(
            "deepseek",
            account,
            crate::StudioModelCatalogStatus {
                query_generation: 0,
                operation_id: None,
                supported: true,
                source: crate::StudioModelCatalogSource::Default,
                probing: false,
                last_success_at: None,
                checked_at: None,
                error: None,
                cache_warning: None,
            },
        )?;
        let model = catalog
            .effective_models
            .iter()
            .find(|model| model.model_id == "deepseek-flash")
            .context("configured model in public catalog")?;
        let quote = model.account_pricing.as_ref().context("account quote")?;
        assert_eq!(quote.currency.as_str(), "EUR");
        assert_eq!(quote.source, "account contract 2026-11");
        assert_eq!(quote.verified_at, 1800);
        assert_eq!(
            quote.tiers[0].input_per_mtok,
            Decimal::from_str_exact(EXACT_RATE)?
        );
        let standard = model
            .standard_pricing
            .as_ref()
            .context("independent official quote")?;
        assert_ne!(standard.source, quote.source);
        assert_ne!(standard.currency, quote.currency);
        Ok(())
    }
}
