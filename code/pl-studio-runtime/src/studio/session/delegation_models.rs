//! Read-only candidate projections over the config, performance and evaluation owners.

use std::{collections::HashMap, num::NonZeroU32};

use crate::{
    DelegationModelCapability as Capability, DelegationModelDetail, DelegationModelDetails,
    DelegationModelList, DelegationModelListItem, DelegationModelResult, GetDelegationModelRequest,
    GetDelegationModelsRequest, ListDelegationModelsRequest, LocalModelPerformanceSummary,
    ModelCapabilitiesDto, ModelModalityDto,
};
use anyhow::Result;
use pl_model::{
    config::{AccountId, AccountModelEntry, AccountModelKey, ModelRouteConfig, ReasoningEffort},
    model::{ModelType, pricing::ModelPriceQuote},
};

#[derive(Clone)]
pub(crate) struct DelegationModels {
    pub(crate) config: crate::config::ConfigRuntime,
    pub(crate) store: crate::studio::StudioStore,
    pub(crate) statistics: crate::studio::runtime::StatisticsService,
}

impl DelegationModels {
    pub(crate) async fn list_delegation_models(
        &self,
        request: ListDelegationModelsRequest,
    ) -> Result<DelegationModelList> {
        let filter = request;
        let (snapshot, catalog) = self.config.read_with_catalog()?;
        let at = crate::studio::ids::unix_seconds();
        let (updated_at, summaries) = self.statistics.global().native_model_summaries().await;
        let performance: HashMap<_, _> = summaries
            .iter()
            .map(|summary| {
                (
                    (summary.account_id.as_str(), summary.model_id.as_str()),
                    summary,
                )
            })
            .collect();
        let mut accounts = Vec::new();
        for (account_id, account) in &snapshot.config.models.accounts {
            if filter
                .account_id
                .as_deref()
                .is_some_and(|id| id != account_id.as_str())
            {
                continue;
            }
            let policy = account.billing_policy()?;
            let billing = policy.billing_kind();
            let mut models = Vec::new();
            if filter.billing_kind.is_some_and(|kind| kind != billing) {
                continue;
            }
            // This is the model owner's only base qualification, not an automatic whitelist.
            for entry in account.selectable_catalog(Some(ModelType::Text))? {
                if admission(&snapshot.config, account_id, &entry).is_err() {
                    continue;
                }
                if filter.min_context_window.is_some_and(|minimum| {
                    entry
                        .context
                        .context_window
                        .is_none_or(|value| value < minimum)
                }) {
                    continue;
                }
                let descriptor = pl_model::config::model_descriptor(&entry);
                if !filter
                    .capabilities
                    .iter()
                    .all(|capability| supports(&descriptor.capabilities, *capability))
                {
                    continue;
                }
                let model_id = &entry.model.spec.metadata.model_id;
                let guide = account.model_selection_guide(model_id)?;
                let (official, reference) = selection_prices(&entry, at);
                models.push(DelegationModelListItem {
                    model_id: model_id.clone(),
                    display_name: descriptor.display_name,
                    summary: guide
                        .map(|value| value.summary)
                        .or(entry.model.spec.metadata.description.as_deref())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(|value| value.chars().take(240).collect()),
                    task_suitability: guide
                        .map(|value| value.task_suitability.to_vec())
                        .unwrap_or_default(),
                    limitations: guide
                        .map(|value| {
                            value
                                .limitations
                                .iter()
                                .copied()
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default(),
                    context_window: entry.context.context_window,
                    capabilities: descriptor.capabilities,
                    reasoning_efforts: entry.model.supported_efforts(),
                    official_usd_per_mtok: official.map(Into::into),
                    reference_usd_per_mtok: reference,
                    performance: performance
                        .get(&(account_id.as_str(), model_id.as_str()))
                        .and_then(|summary| performance_summary(updated_at, summary)),
                });
            }
            if models.is_empty() {
                continue;
            }
            models.sort_by(|a, b| a.model_id.cmp(&b.model_id));
            accounts.push(crate::DelegationAccountCandidates {
                account_id: account_id.to_string(),
                account_name: account.name.clone(),
                billing_kind: billing,
                billing_policy_explicit: account.billing_policy.is_some(),
                metered_overage: match policy {
                    crate::BillingPolicy::Subscription {
                        overage: crate::OveragePolicy::Metered(_),
                    } => Some(true),
                    crate::BillingPolicy::Subscription {
                        overage: crate::OveragePolicy::Included,
                    } => Some(false),
                    _ => None,
                },
                models,
            });
        }
        accounts.sort_by(|a, b| a.account_id.cmp(&b.account_id));
        Ok(DelegationModelList {
            accounts,
            catalog_revision: catalog.revision,
        })
    }

    pub(crate) async fn get_delegation_model(
        &self,
        request: GetDelegationModelRequest,
    ) -> Result<DelegationModelDetail> {
        let snapshot = self.config.read()?;
        self.detail(
            &snapshot.config,
            request,
            crate::studio::ids::unix_seconds(),
            false,
            NonZeroU32::MIN,
        )
        .await
    }

    pub(crate) async fn get_delegation_models(
        &self,
        request: GetDelegationModelsRequest,
    ) -> Result<DelegationModelDetails> {
        request
            .validate()
            .map_err(|error| crate::StudioError::invalid_argument(error.to_string()))?;
        // Every model of the batch reads the same page; omitting the page reads the newest one.
        let evaluation_page = request.evaluation_page.unwrap_or(NonZeroU32::MIN);
        let (snapshot, catalog) = self.config.read_with_catalog()?;
        let at = crate::studio::ids::unix_seconds();
        let mut results = Vec::with_capacity(request.models.len());
        for model in request.models {
            let account_id = model.account_id.clone();
            let model_id = model.model_id.clone();
            let detail = self
                .detail(&snapshot.config, model, at, true, evaluation_page)
                .await;
            results.push(match detail {
                Ok(detail) => DelegationModelResult::Found {
                    account_id,
                    model_id,
                    detail: Box::new(detail),
                },
                Err(error) => DelegationModelResult::Error {
                    account_id,
                    model_id,
                    error: crate::studio_error_from_anyhow(error),
                },
            });
        }
        Ok(DelegationModelDetails {
            results,
            catalog_revision: catalog.revision,
        })
    }

    async fn detail(
        &self,
        config: &crate::StudioConfig,
        request: GetDelegationModelRequest,
        at: i64,
        selection_tool: bool,
        evaluation_page: NonZeroU32,
    ) -> Result<DelegationModelDetail> {
        let account_id = AccountId::new(request.account_id.clone())?;
        let account = config
            .models
            .accounts
            .get(&account_id)
            .ok_or_else(|| crate::StudioError::not_found("Delegation model account"))?;
        let entry = account
            .effective_catalog(None)?
            .into_iter()
            .find(|entry| entry.model.spec.metadata.model_id == request.model_id)
            .ok_or_else(|| crate::StudioError::not_found("Current account model"))?;
        if selection_tool && let Some(disabled) = account.selection_disabled(&entry) {
            return Err(crate::studio::delegation::disabled_selection_error(disabled).into());
        }
        let availability = admission(config, &account_id, &entry);
        let key = AccountModelKey {
            account_id: request.account_id,
            model_id: request.model_id,
        };
        let mut guide = account
            .model_selection_guide(&key.model_id)?
            .map(pl_model::config::selection_guide_descriptor);
        if let Some(guide) = &mut guide {
            guide.sources.truncate(6);
        }
        let (recent_evaluations, has_more_evaluations, evaluations) =
            match crate::studio::evaluation_identity::EvaluationGroup::for_binding(
                account,
                &entry.model,
            )? {
                Some(group) => {
                    let page = self
                        .store
                        .product()
                        .evaluations()
                        .page(&group.storage_group(), evaluation_page)
                        .await?;
                    // The rating summary always describes the newest window: the first page is
                    // that window, so only later pages read it separately.
                    let latest = if evaluation_page.get() == 1 {
                        None
                    } else {
                        Some(
                            self.store
                                .product()
                                .evaluations()
                                .page(&group.storage_group(), NonZeroU32::MIN)
                                .await?,
                        )
                    };
                    let summary = pl_studio_storage::agent_evaluations::summarize_window(
                        &latest.as_ref().unwrap_or(&page).evaluations,
                    )?;
                    (page.evaluations, page.has_more, summary)
                }
                None => (Vec::new(), false, Default::default()),
            };
        let (official_usd_price, reference_usd_per_mtok) = selection_prices(&entry, at);
        let mut descriptor = pl_model::config::model_descriptor(&entry);
        if selection_tool {
            descriptor.standard_pricing.clear();
            descriptor.account_pricing = None;
            // Custom tariff definitions inside the account policy also contain unit prices.
            // Selectors receive the policy category via billingKind, not account rate terms.
            descriptor.billing_policy = pl_model::model::BillingPolicy::Unknown;
        }
        Ok(DelegationModelDetail {
            account_id: key.account_id.clone(),
            account_name: account.name.clone(),
            descriptor,
            official_usd_price,
            reference_usd_per_mtok,
            available: availability.is_ok(),
            unavailable_reason: availability.err().map(|error| error.to_string()),
            billing_kind: account.billing_kind()?,
            guide,
            performance: self
                .statistics
                .global()
                .model_summary(&key.account_id, &key.model_id)
                .await
                .and_then(|(updated_at, summary)| performance_summary(updated_at, &summary))
                .unwrap_or_default(),
            evaluations,
            recent_evaluations,
            has_more_evaluations,
        })
    }
}

fn admission(
    config: &crate::StudioConfig,
    account_id: &AccountId,
    entry: &AccountModelEntry,
) -> crate::Result<pl_model::config::ResolvedModelRoute> {
    let effort = entry
        .model
        .default_effort()
        .or_else(|| entry.model.supported_efforts().first().cloned());
    crate::studio::delegation::resolve_child_selection(
        config,
        crate::AgentRoleId::new("executor".to_string())?,
        &ModelRouteConfig {
            account_id: account_id.clone(),
            model_id: entry.model.spec.metadata.model_id.clone(),
            effort: effort.map(ReasoningEffort::new),
        },
    )
}

fn supports(model: &ModelCapabilitiesDto, capability: Capability) -> bool {
    let modality = match capability {
        Capability::ImageInput => Some(ModelModalityDto::Image),
        Capability::AudioInput => Some(ModelModalityDto::Audio),
        Capability::VideoInput => Some(ModelModalityDto::Video),
        Capability::FileInput => Some(ModelModalityDto::File),
        _ => None,
    };
    if let Some(modality) = modality {
        return model.input.iter().any(|input| input.modality == modality);
    }
    match capability {
        Capability::ToolCalling => model.function_calling,
        Capability::ParallelToolCalls => model.parallel_tool_calls,
        Capability::Reasoning => model.reasoning,
        Capability::CustomTools => model.custom_tools,
        Capability::FreeformTools => model.freeform_tools,
        Capability::WebSearch => model.web_search,
        Capability::Streaming => model.streaming,
        Capability::ImageInput
        | Capability::AudioInput
        | Capability::VideoInput
        | Capability::FileInput => false,
    }
}

fn selection_prices(
    entry: &AccountModelEntry,
    at: i64,
) -> (
    Option<ModelPriceQuote>,
    Option<pl_model::config::ModelUsdRates>,
) {
    match pl_model::model::official_usd_quote(
        entry.model.rates.identity.as_ref(),
        &entry.model.rates.standard_tariffs,
        at,
    ) {
        Ok(quote) => (Some(quote), None),
        Err(_) => (None, entry.reference_usd_per_mtok),
    }
}

fn performance_summary(
    updated_at: i64,
    summary: &pl_studio_statistics::StudioModelPerformanceSummary,
) -> Option<LocalModelPerformanceSummary> {
    (summary.sample_count > 0).then_some(LocalModelPerformanceSummary {
        sample_count: summary.sample_count,
        tokens_per_second: Some(summary.tokens_per_second),
        average_ttft_millis: summary.average_ttft_millis,
        ttft_sample_count: summary.ttft_sample_count,
        updated_at: Some(updated_at),
    })
}
