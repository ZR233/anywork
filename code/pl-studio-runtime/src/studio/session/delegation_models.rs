//! Read-only candidate projections over the config, performance and evaluation owners.

use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroU32,
};

use crate::config::{AcpDefinitionEntry, AcpServiceDefinition, AgentProfileCatalog, ConfigRuntime};
use crate::studio::runtime::acp_accounts::{AcpAccountRuntime, AcpModelChoice, is_agy_account};
use crate::{
    DelegationModelCapability as Capability, DelegationModelDetail, DelegationModelDetails,
    DelegationModelList, DelegationModelListItem, DelegationModelResult, GetDelegationModelRequest,
    GetDelegationModelsRequest, ListDelegationModelsRequest, LocalModelPerformanceSummary,
    ModelCapabilitiesDto, ModelModalityDto,
};
use anyhow::Result;
use futures::{StreamExt, stream};
use pl_model::{
    config::{
        AccountId, AccountModelEntry, AccountModelKey, ModelOriginDto, ModelReasoningDescriptor,
        ModelRouteConfig, ModelTransportDescriptor, ReasoningEffort,
    },
    external_pricing::{AgyModelReference, agy_model_reference},
    model::{ModelContextResolution, ModelType, pricing::ModelPriceQuote},
};
use pl_studio_protocol::prelude::{DelegationCompositeQuotes, DelegationCompositeRates};

#[derive(Clone)]
pub(crate) struct DelegationModels {
    pub(crate) config: crate::config::ConfigRuntime,
    pub(crate) account_usage: Option<crate::studio::runtime::AccountUsageRuntime>,
    pub(crate) store: crate::studio::StudioStore,
    pub(crate) statistics: crate::studio::runtime::StatisticsService,
    pub(crate) selection: Option<SelectionScope>,
}

/// Raw Native IDs remain unchanged unless they occupy a reserved selector namespace.
/// The prefix is escaped recursively simply by prepending one `native:` level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SelectionAccount<'a> {
    Native(&'a str),
    Acp(&'a str),
}

impl<'a> SelectionAccount<'a> {
    pub(super) fn parse(id: &'a str) -> Option<Self> {
        let account = if let Some(raw) = id.strip_prefix("acp:") {
            Self::Acp(raw)
        } else if let Some(raw) = id.strip_prefix("native:") {
            Self::Native(raw)
        } else {
            Self::Native(id)
        };
        let (Self::Native(raw) | Self::Acp(raw)) = account;
        (!raw.is_empty() && account.tool_id() == id).then_some(account)
    }

    fn tool_id(self) -> String {
        match self {
            Self::Acp(id) => format!("acp:{id}"),
            Self::Native(id) if id.starts_with("acp:") || id.starts_with("native:") => {
                format!("native:{id}")
            }
            Self::Native(id) => id.to_owned(),
        }
    }
}

/// A frozen profile may select Native accounts, its own preset, or (only for
/// the shared executor) the published automatic accounts. Never union capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RoleAccounts<'a> {
    Native { shared: bool },
    Preset(&'a str),
}

impl<'a> RoleAccounts<'a> {
    pub(super) fn for_profile(
        profile: &'a crate::AgentProfile,
        parent: crate::AgentBackendKind,
    ) -> Option<Self> {
        if !profile.enabled
            || (profile.workspace_mode == crate::AgentWorkspaceMode::Review
                && (parent != crate::AgentBackendKind::Native
                    || profile.binding.backend() != crate::AgentBackendKind::Native))
        {
            return None;
        }
        Some(match &profile.binding {
            crate::AgentBinding::Native(_) => Self::Native {
                shared: super::agents::shared_executor(profile),
            },
            crate::AgentBinding::Acp(binding) => Self::Preset(&binding.account_id),
        })
    }

    pub(super) fn accepts_native(self) -> bool {
        matches!(self, Self::Native { .. })
    }

    pub(super) fn external(
        self,
        account: &str,
        automatic_acp: &'a BTreeMap<String, u64>,
    ) -> Option<(&'a str, u64)> {
        match self {
            Self::Native { shared: true } => {}
            Self::Preset(id) if id == account => {}
            _ => return None,
        }
        automatic_acp
            .get_key_value(account)
            .map(|(id, revision)| (id.as_str(), *revision))
    }
}

// Account eligibility and its advertised capabilities must never drift apart.
// The sorted role keys are also the wire `profileIds`.
type RoleCapabilities = BTreeMap<String, Vec<String>>;

#[derive(Clone)]
pub(crate) struct SelectionScope {
    native_profiles: RoleCapabilities,
    acp: Option<AcpAccountRuntime>,
    acp_accounts: BTreeMap<String, (AcpDefinitionEntry, RoleCapabilities)>,
}

impl SelectionScope {
    pub(super) fn new(
        config: &ConfigRuntime,
        frozen: &AgentProfileCatalog,
        automatic_acp: &BTreeMap<String, u64>,
        acp: Option<AcpAccountRuntime>,
        parent_backend: crate::AgentBackendKind,
    ) -> Result<Self> {
        // The caller's catalog reflects its real dispatch permissions (e.g. no
        // review under an ACP parent). Do not add profiles enabled after assembly.
        config.with_acp_snapshot(|_, accounts| -> Result<Self> {
            let current = config
                .agent_profiles_snapshot()?
                .catalog
                .executable(crate::DelegationMode::Automatic)?;
            Ok(Self::from_catalogs(
                &current,
                frozen,
                automatic_acp,
                accounts,
                acp,
                parent_backend,
            ))
        })?
    }

    fn from_catalogs(
        current: &AgentProfileCatalog,
        frozen: &AgentProfileCatalog,
        automatic_acp: &BTreeMap<String, u64>,
        accounts: &crate::config::AcpDefinitionsSnapshot,
        acp: Option<AcpAccountRuntime>,
        parent_backend: crate::AgentBackendKind,
    ) -> Self {
        let mut scope = Self {
            native_profiles: BTreeMap::new(),
            acp,
            acp_accounts: BTreeMap::new(),
        };
        for profile in &frozen.profiles {
            let id = &profile.definition.definition_id;
            let Some(role) = RoleAccounts::for_profile(profile, parent_backend) else {
                continue;
            };
            if !current.profiles.iter().any(|candidate| {
                candidate.definition.definition_id == *id
                    && candidate.workspace_mode == profile.workspace_mode
                    && candidate.system == profile.system
                    && RoleAccounts::for_profile(candidate, parent_backend) == Some(role)
            }) {
                continue;
            }
            let capabilities = |backend| {
                super::agents::dispatch_capabilities(
                    profile,
                    backend,
                    crate::DelegationMode::Automatic,
                    parent_backend,
                )
                .labels()
            };
            if role.accepts_native() {
                scope
                    .native_profiles
                    .insert(id.clone(), capabilities(crate::AgentBackendKind::Native));
            }
            if scope.acp.is_none() {
                continue;
            }
            for entry in accounts.definitions.values() {
                let account = &entry.definition.id;
                if entry.definition.enabled
                    && let Some((_, revision)) = role.external(account, automatic_acp)
                    && revision == entry.connection_revision
                {
                    scope
                        .acp_accounts
                        .entry(account.clone())
                        .or_insert_with(|| (entry.clone(), BTreeMap::new()))
                        .1
                        .insert(id.clone(), capabilities(crate::AgentBackendKind::Acp));
                }
            }
        }
        scope
    }
}

impl DelegationModels {
    pub(crate) async fn list_delegation_models(
        &self,
        request: ListDelegationModelsRequest,
    ) -> Result<DelegationModelList> {
        let filter = request;
        let (snapshot, catalog) = self.config.read_with_catalog()?;
        let at = crate::studio::ids::unix_seconds();
        if filter.refresh {
            let target = filter
                .account_id
                .as_deref()
                .and_then(SelectionAccount::parse);
            if !matches!((target, &self.selection), (Some(SelectionAccount::Acp(id)), Some(scope)) if scope.acp_accounts.contains_key(id))
            {
                return Err(crate::StudioError::invalid_argument(
                    "refresh requires one available external accountId from the candidate directory",
                ).into());
            }
        }
        let native_allowed = self
            .selection
            .as_ref()
            .is_none_or(|scope| !scope.native_profiles.is_empty());
        let account_matches = |id: &str| {
            filter
                .account_id
                .as_deref()
                .is_none_or(|expected| id == expected)
        };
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
            let tool_id = if self.selection.is_some() {
                SelectionAccount::Native(account_id.as_str()).tool_id()
            } else {
                account_id.to_string()
            };
            if !native_allowed || !account_matches(&tool_id) {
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
                if self.selection.is_some()
                    && self
                        .account_usage
                        .as_ref()
                        .is_some_and(|usage| usage.quota_blocked(account_id.as_str(), model_id))
                {
                    continue;
                }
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
                    composite_reference_usd_per_mtok: None,
                    performance: performance
                        .get(&(account_id.as_str(), model_id.as_str()))
                        .and_then(|summary| performance_summary(updated_at, summary)),
                });
            }
            if models.is_empty() {
                continue;
            }
            models.sort_by(|a, b| a.model_id.cmp(&b.model_id));
            let profile_capabilities = self
                .selection
                .as_ref()
                .map(|scope| scope.native_profiles.clone())
                .unwrap_or_default();
            accounts.push(crate::DelegationAccountCandidates {
                account_id: tool_id,
                account_name: account.name.clone(),
                profile_ids: profile_capabilities.keys().cloned().collect(),
                profile_capabilities,
                billing_kind: billing,
                billing_policy_explicit: account.billing_policy.is_some(),
                metered_overage: metered_overage(&policy),
                models,
            });
        }
        if let Some(scope) = &self.selection
            && let Some(acp) = &scope.acp
        {
            let pending = scope
                .acp_accounts
                .iter()
                .filter_map(|(account_id, (entry, profiles))| {
                    let tool_id = SelectionAccount::Acp(account_id).tool_id();
                    // An explicit refresh always rechecks the authorized named account.
                    // Ordinary reads can avoid probing accounts that cannot match.
                    if account_matches(&tool_id)
                        && (filter.refresh || acp_may_match_filters(&entry.definition, &filter))
                    {
                        Some((tool_id, entry.clone(), profiles.clone()))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            let config = self.config.clone();
            let acp = acp.clone();
            let mut external = stream::iter(pending)
                .map(move |(tool_id, entry, profile_capabilities)| {
                    let config = config.clone();
                    let acp = acp.clone();
                    let filter = filter.clone();
                    async move {
                        let definition = &entry.definition;
                        let result = acp_choices(&config, &acp, &entry, filter.refresh).await;
                        match result {
                            Ok(choices) => Ok(acp_candidates(
                                tool_id,
                                definition,
                                profile_capabilities,
                                choices,
                                &filter,
                                at,
                                Some(&acp),
                            )),
                            // Inventory tolerates an unavailable peer; explicit refresh
                            // names one account, so preserve its diagnosis instead.
                            Err(error) => {
                                tracing::debug!(account_id = %definition.id, %error, "ACP delegation model discovery unavailable");
                                if filter.refresh {
                                    Err(crate::StudioError::new(
                                        crate::StudioErrorCode::Unavailable,
                                        "Could not refresh this account's model choices",
                                        true,
                                    ))
                                } else {
                                    Ok(None)
                                }
                            }
                        }
                    }
                })
                .buffer_unordered(4);
            while let Some(group) = external.next().await {
                accounts.extend(group?);
            }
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
        let config = &snapshot.config;
        let results = stream::iter(request.models)
            .map(|model| async move {
                let account_id = model.account_id.clone();
                let model_id = model.model_id.clone();
                let detail = self.detail(config, model, at, true, evaluation_page).await;
                match detail {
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
                }
            })
            .buffered(4)
            .collect()
            .await;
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
        let raw_account_id = match self.selection.as_ref().filter(|_| selection_tool) {
            Some(scope) => match SelectionAccount::parse(&request.account_id) {
                Some(SelectionAccount::Acp(id)) => {
                    let entry = scope
                        .acp_accounts
                        .get(id)
                        .map(|(entry, _)| entry)
                        .ok_or_else(|| crate::StudioError::not_found("Delegation model account"))?;
                    let runtime = scope
                        .acp
                        .as_ref()
                        .ok_or_else(|| crate::StudioError::not_found("Delegation model account"))?;
                    return acp_detail(&self.config, runtime, entry, request, at).await;
                }
                Some(SelectionAccount::Native(id)) if !scope.native_profiles.is_empty() => id,
                _ => return Err(crate::StudioError::not_found("Delegation model account").into()),
            },
            None => &request.account_id,
        };
        let account_id = AccountId::new(raw_account_id)?;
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
        if self.selection.is_some() && selection_tool && availability.is_err() {
            return Err(crate::StudioError::new(
                crate::StudioErrorCode::Unavailable,
                "The Native model is not eligible for delegation",
                false,
            )
            .into());
        }
        if self.selection.is_some()
            && selection_tool
            && self
                .account_usage
                .as_ref()
                .is_some_and(|usage| usage.quota_blocked(account_id.as_str(), &request.model_id))
        {
            return Err(quota_unavailable_error("Native").into());
        }
        let key = AccountModelKey {
            account_id: account_id.to_string(),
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
            account_id: request.account_id,
            account_name: account.name.clone(),
            descriptor,
            official_usd_price,
            reference_usd_per_mtok,
            composite_reference_usd_price: None,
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

fn acp_policy(definition: &AcpServiceDefinition) -> &crate::BillingPolicy {
    definition
        .billing_policy
        .as_ref()
        .unwrap_or(&crate::BillingPolicy::Unknown)
}

fn metered_overage(policy: &crate::BillingPolicy) -> Option<bool> {
    match policy {
        crate::BillingPolicy::Subscription {
            overage: crate::OveragePolicy::Metered(_),
        } => Some(true),
        crate::BillingPolicy::Subscription {
            overage: crate::OveragePolicy::Included,
        } => Some(false),
        _ => None,
    }
}

pub(super) async fn acp_choices(
    config: &ConfigRuntime,
    runtime: &AcpAccountRuntime,
    entry: &AcpDefinitionEntry,
    refresh: bool,
) -> Result<Vec<AcpModelChoice>> {
    let definition = &entry.definition;
    let current = || {
        config
            .resolve_acp_definition(&definition.id, entry.connection_revision)
            .is_ok_and(|new| new == *definition)
    };
    anyhow::ensure!(
        current(),
        "ACP account definition changed; read the candidate directory again"
    );
    let choices = runtime
        .delegation_model_choices(&definition.id, entry.connection_revision, refresh)
        .await?;
    // A concurrent edit can replace the launch (including the provider) under
    // the same saved account ID. Never attach the old identity to that result.
    anyhow::ensure!(
        current(),
        "ACP account definition changed; read the candidate directory again"
    );
    Ok(choices)
}

fn acp_reference(
    definition: &AcpServiceDefinition,
    model_id: &str,
    at: i64,
) -> Option<AgyModelReference> {
    is_agy_account(definition)
        .then(|| agy_model_reference(model_id, at))
        .flatten()
}

fn acp_capabilities(choice: &AcpModelChoice) -> ModelCapabilitiesDto {
    // Capability flags describe evidence about this model, not what the ACP
    // transport or the service in general can do. Only effort is declared here.
    ModelCapabilitiesDto {
        input: Vec::new(),
        output: Vec::new(),
        streaming: false,
        temperature: false,
        reasoning: !choice.reasoning_efforts.is_empty(),
        web_search: false,
        function_calling: false,
        parallel_tool_calls: false,
        custom_tools: false,
        freeform_tools: false,
        instruction_snapshot_overrides: false,
        native_context_family: None,
    }
}

fn acp_may_match_filters(
    definition: &AcpServiceDefinition,
    filter: &ListDelegationModelsRequest,
) -> bool {
    // ACP choices expose no context window and only declare reasoning effort.
    filter.min_context_window.is_none()
        && filter
            .capabilities
            .iter()
            .all(|cap| *cap == Capability::Reasoning)
        && filter
            .billing_kind
            .is_none_or(|kind| kind == acp_policy(definition).billing_kind())
}

fn acp_candidates(
    account_id: String,
    definition: &AcpServiceDefinition,
    profile_capabilities: RoleCapabilities,
    choices: Vec<AcpModelChoice>,
    filter: &ListDelegationModelsRequest,
    at: i64,
    acp: Option<&AcpAccountRuntime>,
) -> Option<crate::DelegationAccountCandidates> {
    if !acp_may_match_filters(definition, filter) {
        return None;
    }
    let mut models = choices
        .into_iter()
        .filter_map(|choice| {
            if acp.is_some_and(|runtime| runtime.quota_blocked(&definition.id, &choice.model_id)) {
                return None;
            }
            let capabilities = acp_capabilities(&choice);
            if !filter
                .capabilities
                .iter()
                .all(|capability| supports(&capabilities, *capability))
            {
                return None;
            }
            let reference = acp_reference(definition, &choice.model_id, at);
            let composite = reference
                .as_ref()
                .filter(|r| r.planner.is_some() || r.executor.is_some())
                .map(|r| DelegationCompositeRates {
                    planner: r.planner.clone().map(Into::into),
                    executor: r.executor.clone().map(Into::into),
                });
            Some(DelegationModelListItem {
                model_id: choice.model_id,
                display_name: choice.display_name,
                summary: reference
                    .as_ref()
                    .map(|value| value.summary.chars().take(240).collect()),
                task_suitability: Vec::new(),
                limitations: Vec::new(),
                context_window: None,
                capabilities,
                reasoning_efforts: choice.reasoning_efforts,
                official_usd_per_mtok: None,
                reference_usd_per_mtok: reference.and_then(|value| value.quote).map(Into::into),
                composite_reference_usd_per_mtok: composite,
                performance: None,
            })
        })
        .collect::<Vec<_>>();
    if models.is_empty() {
        return None;
    }
    models.sort_by(|a, b| a.model_id.cmp(&b.model_id));
    let policy = acp_policy(definition);
    Some(crate::DelegationAccountCandidates {
        account_id,
        account_name: definition.display_name.clone(),
        profile_ids: profile_capabilities.keys().cloned().collect(),
        profile_capabilities,
        billing_kind: policy.billing_kind(),
        billing_policy_explicit: definition.billing_policy.is_some(),
        metered_overage: metered_overage(policy),
        models,
    })
}

async fn acp_detail(
    config: &ConfigRuntime,
    runtime: &AcpAccountRuntime,
    entry: &AcpDefinitionEntry,
    request: GetDelegationModelRequest,
    at: i64,
) -> Result<DelegationModelDetail> {
    let definition = &entry.definition;
    if runtime.quota_blocked(&definition.id, &request.model_id) {
        return Err(quota_unavailable_error("ACP").into());
    }
    let choice = acp_choices(config, runtime, entry, false)
        .await
        .map_err(|_| {
            crate::StudioError::new(
                crate::StudioErrorCode::Unavailable,
                "ACP delegation model choices could not be verified",
                true,
            )
        })?
        .into_iter()
        .find(|choice| choice.model_id == request.model_id)
        .ok_or_else(|| crate::StudioError::not_found("Current account model"))?;
    if runtime.quota_blocked(&definition.id, &choice.model_id) {
        return Err(quota_unavailable_error("ACP").into());
    }
    let reference = acp_reference(definition, &choice.model_id, at);
    let capabilities = acp_capabilities(&choice);
    let reasoning = choice
        .effort_config_id
        .map(|parameter| ModelReasoningDescriptor {
            parameter,
            label: "Reasoning effort".into(),
            default: None,
            candidates: choice.reasoning_efforts,
        });
    let (description, official_usd_price, composite_reference_usd_price) =
        reference.map_or((None, None, None), |r| {
            (
                Some(r.summary),
                r.quote,
                (r.planner.is_some() || r.executor.is_some()).then_some(
                    DelegationCompositeQuotes {
                        planner: r.planner,
                        executor: r.executor,
                    },
                ),
            )
        });
    Ok(DelegationModelDetail {
        account_id: request.account_id,
        account_name: definition.display_name.clone(),
        descriptor: crate::ModelDescriptor {
            model_id: choice.model_id,
            type_support: Vec::new(),
            origin: ModelOriginDto::Online,
            enabled: true,
            display_name: choice.display_name,
            description,
            context_window: None,
            max_context_window: None,
            context: ModelContextResolution {
                unavailable: None,
                context_window: None,
                auto_compact_limit: None,
                adjustment: None,
            },
            max_output_tokens: None,
            transport: ModelTransportDescriptor {
                protocol: "acp".into(),
                connection_modes: Vec::new(),
                default_connection_mode: String::new(),
            },
            capabilities,
            reasoning,
            service_tiers: None,
            standard_pricing: Vec::new(),
            billing_policy: crate::BillingPolicy::Unknown,
            billing_policy_explicit: definition.billing_policy.is_some(),
            account_pricing: None,
        },
        official_usd_price,
        reference_usd_per_mtok: None,
        composite_reference_usd_price,
        available: true,
        unavailable_reason: None,
        billing_kind: acp_policy(definition).billing_kind(),
        guide: None,
        performance: Default::default(),
        evaluations: Default::default(),
        recent_evaluations: Vec::new(),
        has_more_evaluations: false,
    })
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

fn quota_unavailable_error(backend: &str) -> crate::StudioError {
    crate::StudioError::new(
        crate::StudioErrorCode::Unavailable,
        format!("{backend} model is temporarily unavailable due to quota restrictions"),
        false,
    )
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

#[cfg(test)]
mod quota_tests {
    use super::*;
    use crate::config::{ConfigPaths, ConfigStore, StudioConfig};
    use crate::studio::runtime::{AccountUsageRuntime, statistics};
    use crate::studio::{StudioDirectoryState, StudioStore};
    use crate::{AccountQuotaRestriction, AccountQuotaRestrictionReason, StudioErrorCode};
    use pl_model::{
        config::{AccountConfig, AccountId, ModelRouteConfig},
        model::CatalogModel,
    };
    use pl_studio_statistics::ledger::calls::CallsStore;
    use pl_studio_storage::write_behind::ThreadWriteBehindWriter;

    #[tokio::test]
    async fn selection_filters_and_errors_on_quota_restrictions_while_management_stays_complete()
    -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        let inventory_id = AccountId::new("inventory")?;
        let second_id = AccountId::new("second")?;
        config.models.accounts.insert(
            inventory_id.clone(),
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "Inventory",
                    "http://127.0.0.1:1",
                ),
                vec![
                    CatalogModel::compatible("model-00"),
                    CatalogModel::compatible("model-01"),
                ],
            ),
        );
        config.models.accounts.insert(
            second_id.clone(),
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "Second",
                    "http://127.0.0.1:1",
                ),
                vec![CatalogModel::compatible("model-00")],
            ),
        );
        for route in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *route = ModelRouteConfig {
                account_id: inventory_id.clone(),
                model_id: "model-00".into(),
                effort: None,
            };
        }
        let config_runtime = ConfigRuntime::initialize_current_for_test(
            ConfigStore::transient(
                ConfigPaths::from_config_dir(home.path()),
                config,
                crate::config::test_config_environment(),
            ),
            crate::config::test_thread_mode_registry(crate::mode::ThreadModeManager::default()),
        )?;
        let store = StudioStore::open_memory().await?;
        let bus = pl_bus::Bus::new();
        let events = StudioDirectoryState::new(
            store.clone(),
            ThreadWriteBehindWriter::new(store.product().clone()),
            bus.clone(),
        );
        let calls =
            CallsStore::open_with_bus(&store.product().paths().calls_database(), bus.clone())
                .await?;
        let statistics =
            statistics::new_statistics_service(calls, events, "quota-projection-test".into(), bus);
        let account_usage =
            AccountUsageRuntime::new(store.product().clone(), config_runtime.clone());
        account_usage.load_cache().await?;
        let snapshot = config_runtime.read()?;

        for (account_id, model_id) in [(&inventory_id, "model-00"), (&second_id, "model-00")] {
            let query_revision = snapshot
                .usage_query_revision(account_id)
                .expect("query revision");
            let observed = account_usage
                .quota_observation_revision(account_id.as_str(), query_revision)
                .expect("observed revision");
            account_usage
                .record_model_outcome(
                    account_id.as_str(),
                    query_revision,
                    observed,
                    model_id,
                    Some(AccountQuotaRestriction {
                        reason: AccountQuotaRestrictionReason::Exhausted,
                        model_id: Some(model_id.into()),
                        next_check_at: None,
                        pending_verification: false,
                    }),
                )
                .await?;
        }

        let profiles = config_runtime.agent_profiles_snapshot()?.catalog;
        let automatic_acp = BTreeMap::new();
        let selection_models = DelegationModels {
            config: config_runtime.clone(),
            account_usage: Some(account_usage.clone()),
            store: store.clone(),
            statistics: statistics.clone(),
            selection: Some(SelectionScope::new(
                &config_runtime,
                &profiles,
                &automatic_acp,
                None,
                crate::AgentBackendKind::Native,
            )?),
        };
        let selected = selection_models
            .list_delegation_models(ListDelegationModelsRequest::default())
            .await?;
        assert_eq!(selected.accounts.len(), 1);
        assert_eq!(selected.accounts[0].account_id, "inventory");
        assert_eq!(
            selected.accounts[0]
                .models
                .iter()
                .map(|m| m.model_id.as_str())
                .collect::<Vec<_>>(),
            vec!["model-01"]
        );

        let details = selection_models
            .get_delegation_models(GetDelegationModelsRequest {
                models: vec![
                    GetDelegationModelRequest {
                        account_id: "inventory".into(),
                        model_id: "model-00".into(),
                    },
                    GetDelegationModelRequest {
                        account_id: "inventory".into(),
                        model_id: "model-01".into(),
                    },
                    GetDelegationModelRequest {
                        account_id: "second".into(),
                        model_id: "model-00".into(),
                    },
                ],
                evaluation_page: None,
            })
            .await?;
        assert_eq!(details.results.len(), 3);
        for index in [0, 2] {
            let DelegationModelResult::Error { error, .. } = &details.results[index] else {
                panic!("expected quota error at {index}");
            };
            assert_eq!(error.code, StudioErrorCode::Unavailable);
            assert!(!error.retryable);
        }
        assert!(matches!(
            &details.results[1],
            DelegationModelResult::Found { .. }
        ));

        let management_models = DelegationModels {
            config: config_runtime,
            account_usage: None,
            store,
            statistics,
            selection: None,
        };
        let managed = management_models
            .list_delegation_models(ListDelegationModelsRequest::default())
            .await?;
        assert_eq!(managed.accounts.len(), 2);
        assert_eq!(
            managed
                .accounts
                .iter()
                .find(|a| a.account_id == "inventory")
                .unwrap()
                .models
                .len(),
            2
        );
        let detail = management_models
            .get_delegation_model(GetDelegationModelRequest {
                account_id: "inventory".into(),
                model_id: "model-00".into(),
            })
            .await?;
        assert_eq!(detail.account_id, "inventory");
        assert_eq!(detail.descriptor.model_id, "model-00");
        Ok(())
    }
}
