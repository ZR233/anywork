use super::ModelCatalogDiscovery;
use pl_model_openai_glm::models::{
    models as zhipu_models, responses_models as zhipu_responses_models, zhipu_default_model_ids,
    zhipu_responses_default_model_ids,
};
use pl_model_openai_minimax::{
    endpoint::{AccountKind as MiniMaxAccountKind, Region as MiniMaxRegion},
    models as minimax,
};
use std::collections::{BTreeMap, BTreeSet};

use crate::config::{
    ACCOUNT_CATALOG_SCHEMA_VERSION, AccountCatalogSnapshot, AccountServiceCapabilitiesDescriptor,
    AccountTemplateDescriptor, ConnectionModeDescriptor, CredentialDescriptorDto,
    ModelCapabilitiesDto, ModelCatalogDescriptor, ModelInputCapabilityDto, ModelInputSourceDto,
    ModelModalityDto, ModelReasoningDescriptor, ModelTransportDescriptor,
    WebSearchServiceCapabilitiesDescriptor,
};
use pl_protocol::{PureError, Result};

use super::{AccountConfig, AccountTemplateId, ModelCatalogId, ModelDescriptor};
use super::{AccountModelEntry, AccountModelOrigin};
use crate::model::{ModelDefinition, ModelModality};
use crate::protocol::{
    ConnectionMode, ProtocolEndpoint, ProtocolServiceCapabilities, wire_transport_profile_revision,
};

const MIMO_API_BASE_URL: &str = "https://api.xiaomimimo.com/v1";
const MIMO_TOKEN_PLAN_BASE_URL: &str = "https://token-plan-cn.xiaomimimo.com/v1";

/// 一组由 PL 维护且对产品只读的模型定义。
#[derive(Debug, Clone, PartialEq)]
pub struct ModelCatalog {
    pub id: ModelCatalogId,
    pub models: Vec<ModelDefinition>,
    pub discovery: Option<ModelCatalogDiscovery>,
}

/// 可由宿主直接实例化的内置 Account 预设。
#[derive(Debug, Clone, PartialEq)]
pub struct AccountTemplate {
    pub id: AccountTemplateId,
    pub display_name: String,
    pub description: Option<String>,
    pub account: AccountConfig,
    pub credential_label: String,
    pub credential_env: Option<String>,
    pub model_catalog: ModelCatalogId,
    /// Stable supplier of this declared deployment, independent of template, catalog and wire API.
    /// A compatible/custom template does not declare a supplier.
    pub supplier_id: Option<&'static str>,
    pub suggested_model_id: String,
    pub icon_key: Option<String>,
    pub service_capabilities: ProtocolServiceCapabilities,
}

/// PL 内置 Account 与模型目录注册表。
#[derive(Debug, Clone, PartialEq)]
pub struct AccountCatalogRegistry {
    pub templates: Vec<AccountTemplate>,
    pub model_catalogs: BTreeMap<ModelCatalogId, ModelCatalog>,
}

impl AccountCatalogRegistry {
    /// 构造当前二进制内置的完整目录。
    pub fn builtin() -> Result<Self> {
        let openai = pl_model_openai::bundled_definition()?;
        let deepseek = pl_model_openai_deepseek::bundled_definition()?;
        let xai = pl_model_openai_xai::bundled_definition()?;
        let gemini = pl_model_gemini::bundled_definition()?;
        let model_catalogs = [
            ModelCatalog {
                id: ModelCatalogId::new("openai")?,
                models: openai.models,
                discovery: Some(ModelCatalogDiscovery {
                    transport: crate::model::ModelTransportProfile::responses_websocket(),
                }),
            },
            ModelCatalog {
                id: ModelCatalogId::new("deepseek")?,
                models: deepseek.models,
                discovery: Some(ModelCatalogDiscovery {
                    transport: crate::model::ModelTransportProfile::responses_http(),
                }),
            },
            ModelCatalog {
                id: ModelCatalogId::new("xai")?,
                models: xai.models,
                discovery: Some(ModelCatalogDiscovery {
                    transport: crate::model::ModelTransportProfile::responses_http(),
                }),
            },
            ModelCatalog {
                id: ModelCatalogId::new("gemini")?,
                models: gemini.models.clone(),
                discovery: Some(ModelCatalogDiscovery {
                    transport: crate::model::ModelTransportProfile::gemini_http(),
                }),
            },
            ModelCatalog {
                id: ModelCatalogId::new("vertex-ai")?,
                models: gemini.models,
                discovery: None,
            },
            model_catalog("zhipu", zhipu_models(), zhipu_default_model_ids())?,
            zhipu_responses_catalog(),
            model_catalog("mimo", Vec::new(), &[])?,
            model_catalog(
                MiniMaxRegion::Global.catalog_id(),
                minimax::models(MiniMaxRegion::Global),
                minimax::MODEL_IDS,
            )?,
            model_catalog(
                MiniMaxRegion::China.catalog_id(),
                minimax::models(MiniMaxRegion::China),
                minimax::MODEL_IDS,
            )?,
            model_catalog("openai-compatible", Vec::new(), &[])?,
        ]
        .into_iter()
        .map(|catalog| (catalog.id.clone(), catalog))
        .collect();

        let mut templates = vec![
            template(
                "openai",
                crate::protocol::providers::openai::endpoint(None),
                &openai.suggested_model,
                ("openai", Some("openai")),
                "OPENAI_API_KEY",
                "OpenAI models served through the Responses API.",
                "openai",
            ),
            template(
                "deepseek",
                crate::protocol::providers::deepseek::endpoint(None),
                &deepseek.suggested_model,
                ("deepseek", Some("deepseek")),
                "DEEPSEEK_API_KEY",
                "DeepSeek reasoning and coding models.",
                "deepseek",
            ),
            template(
                "xai",
                crate::protocol::providers::xai::endpoint(None),
                &xai.suggested_model,
                ("xai", Some("xai")),
                "XAI_API_KEY",
                "xAI Grok models served through the Responses API.",
                "xai",
            ),
            template(
                "zhipu",
                crate::protocol::providers::glm::endpoint(None),
                "glm-5.3",
                ("zhipu", Some("zhipu")),
                "ZAI_API_KEY",
                "Zhipu BigModel API.",
                "zhipu",
            ),
            template(
                "zhipu-coding-plan",
                crate::protocol::providers::glm::coding_plan_endpoint(None),
                "glm-5.3",
                ("zhipu-responses", Some("zhipu")),
                "ZAI_API_KEY",
                "Zhipu Coding Plan Responses API.",
                "zhipu",
            ),
            template(
                "mimo-api",
                crate::protocol::providers::mimo::endpoint("MiMo API", MIMO_API_BASE_URL),
                "",
                ("mimo", Some("mimo")),
                "MIMO_API_KEY",
                "Xiaomi MiMo public API.",
                "mimo",
            ),
            template(
                "mimo-token-plan",
                crate::protocol::providers::mimo::endpoint(
                    "MiMo Token Plan",
                    MIMO_TOKEN_PLAN_BASE_URL,
                ),
                "",
                ("mimo", Some("mimo")),
                "MIMO_TOKEN_PLAN_API_KEY",
                "Xiaomi MiMo Token Plan endpoint.",
                "mimo",
            ),
        ];

        for (region, kind, display_name, credential_env, description) in [
            (
                MiniMaxRegion::Global,
                MiniMaxAccountKind::Api,
                "MiniMax API",
                "MINIMAX_API_KEY",
                "MiniMax global pay-as-you-go API.",
            ),
            (
                MiniMaxRegion::China,
                MiniMaxAccountKind::Api,
                "MiniMax China API",
                "MINIMAX_CN_API_KEY",
                "MiniMax China pay-as-you-go API.",
            ),
            (
                MiniMaxRegion::Global,
                MiniMaxAccountKind::MPlan,
                "MiniMax M Plan",
                "MINIMAX_M_PLAN_API_KEY",
                "MiniMax global M Plan subscription.",
            ),
            (
                MiniMaxRegion::China,
                MiniMaxAccountKind::MPlan,
                "MiniMax China M Plan",
                "MINIMAX_CN_M_PLAN_API_KEY",
                "MiniMax China M Plan subscription.",
            ),
        ] {
            let mut endpoint = region.endpoint();
            endpoint.name = display_name.into();
            let mut preset = template(
                region.template_id(kind),
                endpoint,
                minimax::RECOMMENDED_MODEL,
                (region.catalog_id(), Some("minimax")),
                credential_env,
                description,
                "",
            );
            preset.icon_key = None;
            templates.push(preset);
        }

        let mut vertex_ai = template(
            "vertex-ai",
            crate::protocol::providers::gemini::vertex_endpoint(None),
            &gemini.suggested_model,
            ("vertex-ai", Some("google")),
            "GCP_API_KEY",
            "Vertex AI Gemini API.",
            "gemini",
        );
        vertex_ai.credential_label = "Vertex AI API key".to_owned();
        vertex_ai.icon_key = Some("vertex".to_owned());
        templates.push(vertex_ai);

        let mut gemini_api = template(
            "gemini",
            crate::protocol::providers::gemini::gemini_api_endpoint(None),
            &gemini.suggested_model,
            ("gemini", Some("google")),
            "GEMINI_API_KEY",
            "Google AI Studio Gemini API.",
            "gemini",
        );
        gemini_api.credential_label = "Gemini API key".to_owned();
        gemini_api.icon_key = Some("gemini".to_owned());
        templates.push(gemini_api);

        let mut compatible = template(
            "openai-compatible",
            crate::protocol::providers::openai::compatible_endpoint(
                "OpenAI API 兼容",
                "http://localhost:11434/v1",
            ),
            "",
            ("openai-compatible", None),
            "",
            "Connect a custom Chat Completions or Responses model.",
            "openai",
        );
        compatible.credential_label = "API Key (optional)".to_owned();
        compatible.credential_env = None;
        // openai-compatible 是自定义供应商入口，不属于任何品牌：
        // 不携带 icon_key，UI 对这类供应商回退到名称首字母。
        compatible.icon_key = None;
        compatible.account.bearer_token_env = None;
        compatible.account.catalog = super::AccountModelCatalogConfig::Explicit {
            models: Vec::new(),
            connection_overrides: BTreeMap::new(),
            auto_compact_overrides: BTreeMap::new(),
        };
        templates.push(compatible);

        Ok(Self {
            templates,
            model_catalogs,
        })
    }

    /// 校验 template、catalog、transport 与 suggested model 的引用完整性。
    pub fn validate(&self) -> Result<()> {
        let mut template_ids = BTreeSet::new();
        for template in &self.templates {
            if !template_ids.insert(template.id.as_str()) {
                return Err(PureError::ConfigError(format!(
                    "duplicate account template: {}",
                    template.id
                )));
            }
            let catalog = self
                .model_catalogs
                .get(&template.model_catalog)
                .ok_or_else(|| {
                    PureError::ConfigError(format!(
                        "account template {} references missing catalog: {}",
                        template.id, template.model_catalog
                    ))
                })?;
            for model in &catalog.models {
                model
                    .extra
                    .binding
                    .transport
                    .validate(&model.base.slug)
                    .map_err(|error| PureError::ConfigError(error.to_string()))?;
            }
            if !template.suggested_model_id.is_empty()
                && !catalog
                    .models
                    .iter()
                    .any(|model| model.base.slug == template.suggested_model_id)
            {
                return Err(PureError::ConfigError(format!(
                    "account template {} references missing suggested model: {}",
                    template.id, template.suggested_model_id
                )));
            }
        }
        // 选模资料属于同一份内置目录：它必须命中真实成员并满足长度/来源上限，
        // 否则是打包缺陷而不是用户配置问题。
        let mut guides = BTreeSet::new();
        for bundled in crate::model::bundled_selection_guides() {
            bundled
                .guide
                .validate()
                .map_err(|error| PureError::ConfigError(error.to_string()))?;
            for catalog_id in bundled.catalogs {
                let catalog = self
                    .model_catalogs
                    .keys()
                    .find(|id| id.as_str() == *catalog_id)
                    .ok_or_else(|| {
                        PureError::ConfigError(format!(
                            "selection guide references unknown model catalog: {catalog_id}"
                        ))
                    })?;
                if !self.model_catalogs.get(catalog).is_some_and(|catalog| {
                    catalog
                        .models
                        .iter()
                        .any(|model| model.base.slug == bundled.model_id)
                }) {
                    return Err(PureError::ConfigError(format!(
                        "selection guide references unknown model: {catalog_id}/{}",
                        bundled.model_id
                    )));
                }
                if !guides.insert((*catalog_id, bundled.model_id)) {
                    return Err(PureError::ConfigError(format!(
                        "duplicate selection guide for {catalog_id}/{}",
                        bundled.model_id
                    )));
                }
            }
        }
        Ok(())
    }

    /// 查找一个内置模型目录。
    pub fn model_catalog(&self, id: &ModelCatalogId) -> Option<&ModelCatalog> {
        self.model_catalogs.get(id)
    }

    /// 生成供 Web 与 Flutter 共用的无 secret 快照。
    pub fn snapshot(&self) -> Result<AccountCatalogSnapshot> {
        self.validate()?;
        let templates = self
            .templates
            .iter()
            .map(|template| {
                let catalog = self.model_catalog(&template.model_catalog).ok_or_else(|| {
                    PureError::ConfigError(format!(
                        "account template {} references missing catalog: {}",
                        template.id, template.model_catalog
                    ))
                })?;
                account_template_descriptor(template, catalog)
            })
            .collect::<Result<Vec<_>>>()?;
        let model_catalogs = self
            .model_catalogs
            .iter()
            .map(|(id, catalog)| {
                (
                    id.to_string(),
                    ModelCatalogDescriptor {
                        id: id.to_string(),
                        models: catalog
                            .models
                            .iter()
                            .map(|model| {
                                model_descriptor(&AccountModelEntry::new(
                                    model.clone(),
                                    AccountModelOrigin::Bundled,
                                ))
                            })
                            .collect(),
                    },
                )
            })
            .collect();
        let mut snapshot = AccountCatalogSnapshot {
            schema_version: ACCOUNT_CATALOG_SCHEMA_VERSION,
            revision: String::new(),
            templates,
            model_catalogs,
        };
        let mut canonical = serde_json::to_vec(&snapshot)
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
        for catalog in self.model_catalogs.values() {
            for model in &catalog.models {
                for mode in &model.extra.binding.transport.supported_connection_modes {
                    canonical.push(0);
                    canonical.extend_from_slice(
                        wire_transport_profile_revision(
                            model.extra.binding.transport.protocol,
                            *mode,
                        )
                        .as_bytes(),
                    );
                }
            }
        }
        snapshot.revision = stable_revision(&canonical);
        Ok(snapshot)
    }
}

/// 返回当前 PL 内置 Account 目录。
pub fn builtin_account_catalog() -> Result<AccountCatalogRegistry> {
    AccountCatalogRegistry::builtin()
}

/// 返回一个内置模型目录的副本。
pub fn builtin_model_catalog(id: &ModelCatalogId) -> Result<ModelCatalog> {
    AccountCatalogRegistry::builtin()?
        .model_catalog(id)
        .cloned()
        .ok_or_else(|| PureError::ConfigError(format!("unknown model catalog: {id}")))
}

fn model_catalog(
    id: &str,
    models: Vec<ModelDefinition>,
    model_ids: &[&str],
) -> Result<ModelCatalog> {
    let models = models
        .into_iter()
        .filter(|model| model_ids.contains(&model.base.slug.as_str()))
        .collect();
    Ok(ModelCatalog {
        id: ModelCatalogId::new(id).expect("static model catalog id is valid"),
        models,
        discovery: Some(ModelCatalogDiscovery {
            transport: crate::model::ModelTransportProfile::chat_completions_http(),
        }),
    })
}

/// Coding Plan 的 Responses 目录与通用 Chat 目录共用模型 model_id，因此独立构造而不是按 model_id 过滤。
fn zhipu_responses_catalog() -> ModelCatalog {
    let model_ids = zhipu_responses_default_model_ids();
    let models = zhipu_responses_models()
        .into_iter()
        .filter(|model| model_ids.contains(&model.base.slug.as_str()))
        .collect();
    ModelCatalog {
        id: ModelCatalogId::new("zhipu-responses").expect("static model catalog id is valid"),
        models,
        discovery: Some(ModelCatalogDiscovery {
            transport: crate::model::ModelTransportProfile::responses_http(),
        }),
    }
}

fn template(
    id: &str,
    info: ProtocolEndpoint,
    suggested_model_id: &str,
    (catalog, supplier_id): (&str, Option<&'static str>),
    credential_env: &str,
    description: &str,
    icon_key: &str,
) -> AccountTemplate {
    let service_capabilities = info.service_capabilities.clone();
    let display_name = info.name.clone();
    let model_catalog = ModelCatalogId::new(catalog).expect("static model catalog id is valid");
    let template_id = AccountTemplateId::new(id).expect("static account template id is valid");
    let mut account = AccountConfig::from_bundled_catalog(info, model_catalog.clone(), Vec::new())
        .with_template(template_id.clone());
    account.bearer_token_env = Some(credential_env.to_string());
    AccountTemplate {
        id: template_id.clone(),
        display_name,
        description: Some(description.to_string()),
        account,
        credential_label: "API Key".to_string(),
        credential_env: Some(credential_env.to_string()),
        model_catalog,
        supplier_id,
        suggested_model_id: suggested_model_id.to_string(),
        icon_key: Some(icon_key.to_string()),
        service_capabilities,
    }
}

fn account_template_descriptor(
    template: &AccountTemplate,
    catalog: &ModelCatalog,
) -> Result<AccountTemplateDescriptor> {
    Ok(AccountTemplateDescriptor {
        id: template.id.to_string(),
        display_name: template.display_name.clone(),
        description: template.description.clone(),
        base_url: template.account.base_url.clone(),
        credential: CredentialDescriptorDto {
            label: template.credential_label.clone(),
            env_var: template.credential_env.clone(),
        },
        model_catalog_id: template.model_catalog.to_string(),
        protocol: template.account.protocol.as_str().to_string(),
        default_billing_kind: template.account.billing_kind()?,
        default_billing_policy: template.account.billing_policy()?,
        supports_model_discovery: catalog.discovery.is_some(),
        supports_usage_query: None,
        suggested_model_id: template.suggested_model_id.clone(),
        icon_key: template.icon_key.clone(),
        service_capabilities: account_service_capabilities_descriptor(
            &template.service_capabilities,
        ),
    })
}

/// 将运行时服务能力投影为无凭证公共 DTO。
pub fn account_service_capabilities_descriptor(
    capabilities: &ProtocolServiceCapabilities,
) -> AccountServiceCapabilitiesDescriptor {
    AccountServiceCapabilitiesDescriptor {
        web_search: WebSearchServiceCapabilitiesDescriptor {
            hosted_responses: capabilities.web_search.hosted_responses,
            hosted_dialect: crate::protocol::builtin_protocols()
                .hosted_search_label(&capabilities.web_search.hosted_dialect)
                .to_owned(),
            standalone: capabilities
                .web_search
                .standalone
                .as_ref()
                .map(|dialect| dialect.as_str().to_string()),
        },
        prompt_cache_dialect: capabilities.prompt_cache.dialect.as_str().to_string(),
        responses_programmatic_tool_calling: capabilities.responses_tools.programmatic_tool_calling,
    }
}

fn connection_mode_descriptor(mode: ConnectionMode) -> ConnectionModeDescriptor {
    ConnectionModeDescriptor {
        id: mode.label().to_owned(),
        display_name: match mode {
            ConnectionMode::WebSocket => "WebSocket".to_string(),
            ConnectionMode::Http => "HTTP".to_string(),
        },
    }
}

/// Project a model into a secret-free display DTO shared by catalog and Settings snapshots.
///
/// This projection must not be used to resolve routes or write configuration: it omits
/// runtime binding details. Unknown budgets and pricing remain `None`.
pub fn model_descriptor(entry: &AccountModelEntry) -> ModelDescriptor {
    let model = &entry.model;
    let capabilities = &model.extra.capabilities;
    let reasoning = model
        .effort_parameter()
        .map(|parameter| ModelReasoningDescriptor {
            parameter: parameter.name.clone(),
            label: parameter
                .label
                .clone()
                .unwrap_or_else(|| "Reasoning effort".to_string()),
            default: parameter.default_candidate(None),
            candidates: parameter.candidates.clone(),
        });
    let standard_pricing = model
        .extra
        .standard_tariffs
        .iter()
        .filter(|tariff| tariff.source.kind == crate::model::TariffSourceKind::Official)
        .filter_map(|tariff| {
            tariff
                .pricing
                .catalog_pricing(&tariff.source)
                .ok()
                .flatten()
        })
        .collect();
    let account_pricing = model
        .extra
        .account_pricing_source
        .as_ref()
        .and_then(|source| model.extra.pricing.catalog_pricing(source).ok().flatten());
    ModelDescriptor {
        model_id: model.base.slug.clone(),
        type_support: vec![entry.type_support(crate::model::ModelType::Text)],
        origin: match entry.origin {
            AccountModelOrigin::Bundled => crate::config::ModelOriginDto::Bundled,
            AccountModelOrigin::Online => crate::config::ModelOriginDto::Online,
            AccountModelOrigin::Manual => crate::config::ModelOriginDto::Manual,
        },
        enabled: entry.enabled,
        display_name: if model.base.display_name.is_empty() {
            model.base.slug.clone()
        } else {
            model.base.display_name.clone()
        },
        description: model.base.description.clone(),
        context_window: model.base.context_window,
        max_context_window: entry.context.context_window,
        context: entry.context.clone(),
        max_output_tokens: model.extra.max_output_tokens,
        transport: ModelTransportDescriptor {
            protocol: model.extra.binding.transport.protocol.label().to_owned(),
            connection_modes: model
                .extra
                .binding
                .transport
                .supported_connection_modes
                .iter()
                .copied()
                .map(connection_mode_descriptor)
                .collect(),
            default_connection_mode: model
                .extra
                .binding
                .transport
                .default_connection_mode
                .label()
                .to_owned(),
        },
        capabilities: ModelCapabilitiesDto {
            input: capabilities.input.iter().map(Into::into).collect(),
            output: capabilities
                .output
                .iter()
                .copied()
                .map(modality_descriptor)
                .collect(),
            streaming: capabilities.streaming,
            temperature: capabilities.temperature,
            reasoning: capabilities.reasoning,
            web_search: capabilities.web_search,
            function_calling: capabilities.tools.function_calling,
            parallel_tool_calls: model.base.supports_parallel_tool_calls.unwrap_or_default(),
            custom_tools: capabilities.tools.custom_tools,
            freeform_tools: capabilities.tools.freeform_tools,
            instruction_snapshot_overrides: capabilities.instruction_snapshot_overrides,
            native_context_family: capabilities.native_context_family.clone(),
        },
        reasoning,
        service_tiers: model
            .extra
            .parameters
            .iter()
            .find(|parameter| parameter.name == "service_tier" && !parameter.candidates.is_empty())
            .map(|parameter| super::ModelServiceTierParameterDescriptor {
                default: parameter
                    .default
                    .clone()
                    .filter(|value| parameter.has_candidate(value)),
                candidates: parameter
                    .candidates
                    .iter()
                    .map(|id| super::ModelServiceTierDescriptor {
                        id: id.clone(),
                        display_name: parameter
                            .candidate_display_names
                            .get(id)
                            .filter(|name| !name.trim().is_empty())
                            .cloned(),
                    })
                    .collect(),
            }),
        billing_policy: entry.billing_policy.clone(),
        billing_policy_explicit: entry.billing_policy_explicit,
        standard_pricing,
        account_pricing,
    }
}

/// 把内置只读选模资料投影为跨产品 wire。
///
/// 投影只做字段搬运：长度上限、来源与测量条件在 [`crate::model::ModelSelectionGuide::validate`]
/// 中校验，调用方不得静默截断简介或伪造分数。
pub fn selection_guide_descriptor(
    guide: &crate::model::ModelSelectionGuide,
) -> crate::config::ModelSelectionGuideDto {
    crate::config::ModelSelectionGuideDto {
        summary: guide.summary.to_string(),
        task_suitability: guide.task_suitability.to_vec(),
        limitations: guide
            .limitations
            .iter()
            .map(|limitation| (*limitation).to_string())
            .collect(),
        sources: guide
            .sources
            .iter()
            .map(|source| crate::config::ModelSelectionSourceDto {
                kind: match source.kind {
                    crate::model::ModelSelectionSourceKind::Official => {
                        crate::config::ModelSelectionSourceKindDto::Official
                    }
                    crate::model::ModelSelectionSourceKind::Benchmark => {
                        crate::config::ModelSelectionSourceKindDto::Benchmark
                    }
                    crate::model::ModelSelectionSourceKind::Community => {
                        crate::config::ModelSelectionSourceKindDto::Community
                    }
                },
                url: source.url.to_string(),
                verified_at: source.verified_at,
                measurement: source.measurement.as_ref().map(|measurement| {
                    crate::config::ModelSelectionMeasurementDto {
                        model: measurement.model.to_string(),
                        effort: measurement.effort.map(ToString::to_string),
                        metric: measurement.metric.to_string(),
                        metric_version: measurement.metric_version.map(ToString::to_string),
                        score: measurement.score,
                    }
                }),
            })
            .collect(),
    }
}

fn modality_descriptor(modality: ModelModality) -> ModelModalityDto {
    match modality {
        ModelModality::Text => ModelModalityDto::Text,
        ModelModality::Image => ModelModalityDto::Image,
        ModelModality::Audio => ModelModalityDto::Audio,
        ModelModality::Video => ModelModalityDto::Video,
        ModelModality::File => ModelModalityDto::File,
    }
}

fn input_source_descriptor(source: crate::model::ModelInputSource) -> ModelInputSourceDto {
    match source {
        crate::model::ModelInputSource::Local => ModelInputSourceDto::Local,
        crate::model::ModelInputSource::RemoteUrl => ModelInputSourceDto::RemoteUrl,
    }
}

fn stable_revision(bytes: &[u8]) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

impl From<&crate::model::ModelInputCapability> for ModelInputCapabilityDto {
    fn from(capability: &crate::model::ModelInputCapability) -> Self {
        Self {
            modality: modality_descriptor(capability.modality),
            sources: capability
                .sources
                .iter()
                .copied()
                .map(input_source_descriptor)
                .collect(),
            max_count: capability.limits.max_count,
            max_bytes: capability.limits.max_bytes,
            max_total_bytes: capability.limits.max_total_bytes,
            max_width: capability.limits.max_width,
            max_height: capability.limits.max_height,
            media_types: capability.limits.media_types.clone(),
        }
    }
}
