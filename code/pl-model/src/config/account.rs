use std::collections::{BTreeMap, BTreeSet, HashMap};

use pl_protocol::{
    PureError, Result,
    credential::{BearerCredential, TokenFuture},
};
use serde::{Deserialize, Serialize};

use super::AccountModelOverride;
use super::{
    AccountAuthenticationMethod, AccountId, AccountTemplateId, ModelCatalogId,
    RemoteCompactionPolicy, builtin_model_catalog,
};
use crate::model::{ModelDefinition, ModelMetadataField, observation};
use crate::protocol::{
    ApplyPatchToolType, BearerKeyGuard, ConnectionMode, EndpointAuthorization,
    ImageGenerationCapabilities, ProtocolEndpoint, ProtocolServiceCapabilities, ToolWirePolicy,
    providers::minimax::{self, AccountKind as MiniMaxAccountKind},
};
use pl_model_auth::chatgpt::ChatGptAccountInfo;

/// Account 模型目录来源。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum AccountModelCatalogConfig {
    /// 引用 PL 内置只读目录；显式模型可补充成员或覆盖同 ID 的本地定义。
    Bundled {
        catalog: ModelCatalogId,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        additional_models: Vec<AccountModelOverride>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        connection_overrides: BTreeMap<String, ConnectionMode>,
        /// 按模型 model_id 索引的上下文压缩阈值用户覆盖；缺省表示使用模型默认值。
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        auto_compact_overrides: BTreeMap<String, u64>,
    },
    /// 完全由产品配置提供的模型目录。
    Explicit {
        models: Vec<AccountModelOverride>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        connection_overrides: BTreeMap<String, ConnectionMode>,
        /// 按模型 model_id 索引的上下文压缩阈值用户覆盖；缺省表示使用模型默认值。
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        auto_compact_overrides: BTreeMap<String, u64>,
    },
}

/// Account 服务能力的配置来源。
///
/// template 实例通常继承 registry 默认能力；显式配置可覆盖任意兼容 endpoint。
///
/// 当前支持 `template_defaults` 和 `explicit`。旧 `preset_defaults` 只在配置
/// 22→23 迁移边界转换，正常读取不接受。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum AccountCapabilitySelection {
    #[default]
    TemplateDefaults,
    Explicit(ProtocolServiceCapabilities),
}

/// 有效目录成员的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountModelOrigin {
    Bundled,
    Online,
    Manual,
}

/// 唯一有效目录中的一条成员，携带来源供投影与 GUI 区分。
#[derive(Debug, Clone, PartialEq)]
pub struct AccountModelEntry {
    /// Public reference supplied by this exact account declaration, never a billing tariff.
    pub reference_usd_per_mtok: Option<super::ModelUsdRates>,
    pub billing_policy: crate::model::BillingPolicy,
    pub billing_policy_explicit: bool,
    pub model: ModelDefinition,
    pub origin: AccountModelOrigin,
    pub context: crate::model::ModelContextResolution,
    /// 目录默认值与用户覆盖解析后的启用状态；禁用成员仍留在管理目录中。
    ///
    /// 它不改写 [`Self::type_support`]：类型资格与启用意图是两个独立事实。
    pub enabled: bool,
}

/// 一个 account 当前可用的图像生成服务。
///
/// `models` 只来自该 account 的有效目录成员（在线、手工或内置来源），不用模型名推断补齐。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageGenerationService {
    /// 声明的服务能力（方言、前缀与首选序）。
    pub capabilities: ImageGenerationCapabilities,
    /// 命中所声明前缀的模型 slug，按字典序去重；可为空。
    pub models: Vec<String>,
}

impl AccountModelEntry {
    pub fn new(model: ModelDefinition, origin: AccountModelOrigin) -> Self {
        let default_policy = match origin {
            AccountModelOrigin::Bundled => crate::model::AutoCompactDefaultPolicy::Bundled,
            AccountModelOrigin::Online | AccountModelOrigin::Manual => {
                crate::model::AutoCompactDefaultPolicy::UnbundledOrManual
            }
        };
        Self {
            billing_policy: crate::model::BillingPolicy::Unknown,
            billing_policy_explicit: false,
            reference_usd_per_mtok: None,
            context: model.resolve_context(None, default_policy),
            model,
            origin,
            enabled: true,
        }
    }

    pub fn type_support(
        &self,
        model_type: crate::model::ModelType,
    ) -> crate::model::ModelTypeSupport {
        use crate::model::{ModelModality, ModelType, ModelTypeExclusion as Exclusion};
        let mut exclusions = Vec::new();
        match model_type {
            ModelType::Text => {
                if !self
                    .model
                    .extra
                    .capabilities
                    .supports_input_modality(ModelModality::Text)
                {
                    exclusions.push(Exclusion::TextInputUnsupported);
                }
                if !self
                    .model
                    .extra
                    .capabilities
                    .supports_output_modality(ModelModality::Text)
                {
                    exclusions.push(Exclusion::TextOutputUnsupported);
                }
            }
        }
        if let Some(reason) = self.context.unavailable {
            exclusions.push(match reason {
                crate::model::ModelContextUnavailable::InvalidParameters => {
                    Exclusion::ContextParametersInvalid
                }
            });
        }
        crate::model::ModelTypeSupport {
            model_type,
            exclusions,
        }
    }
}

/// 可由产品配置文件组合使用的 Account 值对象。
///
/// 具体默认模型不属于 Account；调用方必须通过角色路由选择模型。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AccountConfig {
    /// Account-wide execution admission, independent of per-model enablement.
    #[serde(default = "default_enabled", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub authentication: AccountAuthenticationMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_account: Option<ChatGptAccountInfo>,
    /// Legacy connection retained for references until an explicit SIWC reauthorization.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chatgpt_needs_migration: bool,
    /// Rust-only pending/loaded protected record. Never serialized into configuration.
    #[serde(skip)]
    pub chatgpt_credentials: Option<pl_model_auth::chatgpt::ChatGptCredentialRecord>,
    #[serde(skip)]
    pub chatgpt_session: Option<pl_model_auth::chatgpt::ChatGptSession>,
    #[serde(skip)]
    pub delegated_authorization: Option<crate::protocol::EndpointAuthorization>,
    #[serde(default = "default_protocol")]
    pub protocol: crate::protocol::ProtocolId,
    /// Explicit actual-billing intent; None keeps template/endpoint inference dynamic.
    /// The display category is derived, never stored as a second mutable fact.
    /// Subscription authentication alone does not prove included overage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_policy: Option<crate::model::BillingPolicy>,
    #[serde(default, skip_serializing_if = "RemoteCompactionPolicy::is_auto")]
    pub remote_compaction_policy: RemoteCompactionPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_idle_timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<AccountTemplateId>,
    pub name: String,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token: Option<String>,
    /// 可选的凭证环境变量名；显式 token 始终优先。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_headers: Option<HashMap<String, String>>,
    #[serde(default)]
    pub tool_wire_policy: ToolWirePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply_patch_tool_type: Option<ApplyPatchToolType>,
    #[serde(default)]
    pub capabilities: AccountCapabilitySelection,
    pub catalog: AccountModelCatalogConfig,
    /// Successful endpoint observation, never persisted as desired user configuration.
    #[serde(skip)]
    model_catalog_overlay: Option<Vec<ModelDefinition>>,
    #[serde(skip)]
    chatgpt_catalog_state: Option<ChatGptCatalogState>,
    #[serde(skip)]
    chatgpt_availability: crate::protocol::chatgpt::ChatGptAvailability,
    /// 精确 model_id 的显式启用覆盖；缺项使用目录默认值，撤下成员仍保留意图。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    model_enabled_overrides: BTreeMap<String, bool>,
    #[serde(skip)]
    resolved_catalog: Option<Vec<AccountModelEntry>>,
}

#[derive(Debug, Clone, PartialEq)]
enum ChatGptCatalogState {
    Staged(String),
    Published(String),
}

impl ChatGptCatalogState {
    fn identity(&self) -> &str {
        match self {
            Self::Staged(identity) | Self::Published(identity) => identity,
        }
    }
}

fn default_enabled() -> bool {
    true
}

fn is_enabled(enabled: &bool) -> bool {
    *enabled
}

/// Explains which independent switch excludes a known model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSelectionDisabled {
    Account,
    Model,
}

impl ModelSelectionDisabled {
    pub(crate) fn error(self, account_id: &super::AccountId, model_id: &str) -> PureError {
        let message = match self {
            Self::Account => format!("model account {account_id} is disabled"),
            Self::Model => format!("disabled model {account_id}.{model_id}"),
        };
        PureError::ConfigError(message)
    }
}

pub const MIN_RESPONSE_IDLE_TIMEOUT_SECS: u64 = 15;
pub const MAX_RESPONSE_IDLE_TIMEOUT_SECS: u64 = 3600;

fn default_protocol() -> crate::protocol::ProtocolId {
    crate::protocol::providers::openai::COMPATIBLE_ID
}

impl AccountConfig {
    /// 构造内置 DeepSeek account template，不附带任何产品角色默认值。
    pub fn deepseek_template() -> Self {
        Self::from_bundled_catalog(
            crate::protocol::providers::deepseek::endpoint(None),
            ModelCatalogId::new("deepseek").expect("static model catalog id is valid"),
            Vec::new(),
        )
        .with_template(
            AccountTemplateId::new("deepseek").expect("static account template id is valid"),
        )
    }

    /// 从 PL 内置模型目录创建 account 配置。
    pub fn from_bundled_catalog(
        info: ProtocolEndpoint,
        catalog: ModelCatalogId,
        additional_models: Vec<ModelDefinition>,
    ) -> Self {
        Self::from_parts(
            info,
            AccountModelCatalogConfig::Bundled {
                catalog,
                additional_models: additional_models.into_iter().map(Into::into).collect(),
                connection_overrides: BTreeMap::new(),
                auto_compact_overrides: BTreeMap::new(),
            },
        )
    }

    /// 从完全显式的模型目录创建 account 配置。
    pub fn from_explicit_models(info: ProtocolEndpoint, models: Vec<ModelDefinition>) -> Self {
        Self::from_parts(
            info,
            AccountModelCatalogConfig::Explicit {
                models: models.into_iter().map(Into::into).collect(),
                connection_overrides: BTreeMap::new(),
                auto_compact_overrides: BTreeMap::new(),
            },
        )
    }

    fn from_parts(info: ProtocolEndpoint, catalog: AccountModelCatalogConfig) -> Self {
        let service_capabilities = info.service_capabilities.clone();
        Self {
            enabled: true,
            authentication: Default::default(),
            chatgpt_account: None,
            chatgpt_needs_migration: false,
            chatgpt_credentials: None,
            chatgpt_session: None,
            delegated_authorization: info.authorization,
            protocol: info.protocol,
            template: None,
            billing_policy: None,
            remote_compaction_policy: RemoteCompactionPolicy::Auto,
            response_idle_timeout_secs: None,
            name: info.name,
            base_url: info.base_url,
            bearer_token: info.bearer_token,
            bearer_token_env: None,
            http_headers: info.http_headers,
            tool_wire_policy: info.tool_wire_policy,
            apply_patch_tool_type: info.apply_patch_tool_type,
            capabilities: AccountCapabilitySelection::Explicit(service_capabilities),
            catalog,
            model_catalog_overlay: None,
            chatgpt_catalog_state: None,
            chatgpt_availability: Default::default(),
            model_enabled_overrides: BTreeMap::new(),
            resolved_catalog: None,
        }
    }

    /// 记录创建该实例所使用的内置 template。
    ///
    /// 模板本身不写入计费类别：推导只在读取时按 canonical endpoint 判定（见
    /// [`Self::billing_kind`]），因此用同一个模板配非 canonical 地址不会被记成订阅或按量
    /// 计价。
    pub fn with_template(mut self, template: AccountTemplateId) -> Self {
        self.template = Some(template);
        self.capabilities = AccountCapabilitySelection::TemplateDefaults;
        self
    }

    /// 解析 template 默认值或实例显式覆盖后的服务能力。
    ///
    /// 这是服务能力的唯一解析入口：声明不一致在此处失败，调用方不会拿到无效声明。
    pub fn service_capabilities(&self) -> Result<ProtocolServiceCapabilities> {
        self.service_capabilities_with_registry(crate::protocol::builtin_protocols())
    }

    fn service_capabilities_with_registry(
        &self,
        registry: crate::protocol::ProtocolRegistry<'_>,
    ) -> Result<ProtocolServiceCapabilities> {
        self.validate_authentication_binding()?;
        let mut capabilities = self.resolve_service_capabilities(registry)?;
        capabilities.chatgpt_subscription = None;
        if self.uses_chatgpt_subscription() {
            capabilities.files = Default::default();
            capabilities.image_generation = None;
            capabilities.web_search.standalone = None;
            capabilities.responses_tools.programmatic_tool_calling = false;
            capabilities.bearer_key_guard = None;
        }
        validate_image_generation_declaration(capabilities.image_generation.as_ref())?;
        Ok(capabilities)
    }

    /// Authentication, never billing, endpoint or model spelling, selects this policy.
    pub fn uses_chatgpt_subscription(&self) -> bool {
        self.authentication == AccountAuthenticationMethod::ChatGpt
    }

    fn validate_authentication_binding(&self) -> Result<()> {
        if !self.uses_chatgpt_subscription() {
            if self.chatgpt_account.is_some()
                || self.chatgpt_session.is_some()
                || self.chatgpt_credentials.is_some()
                || self.chatgpt_needs_migration
            {
                return Err(PureError::ConfigError(
                    "API account contains ChatGPT authentication".into(),
                ));
            }
            return Ok(());
        }
        if self.template.as_ref().map(|id| id.as_str()) != Some("openai")
            || self.protocol != crate::protocol::providers::openai::ID
            || self.base_url != pl_model_auth::chatgpt::CHATGPT_RESOURCE
            || self.bearer_token.is_some()
            || self.bearer_token_env.is_some()
            || self.delegated_authorization.is_some()
            || (self.chatgpt_needs_migration
                && (self.chatgpt_session.is_some() || self.chatgpt_credentials.is_some()))
        {
            return Err(PureError::ConfigError(
                "invalid ChatGPT account binding".into(),
            ));
        }
        // Inactive legacy model declarations are only retained intent. Validate these
        // request overrides when the SIWC binding is made active, not during migration.
        if self.chatgpt_needs_migration || !self.enabled {
            return Ok(());
        }
        if let Some(headers) = &self.http_headers {
            crate::protocol::chatgpt::validate_headers(headers)?;
        }
        let registered = self.subscription_registration().is_ok();
        for model in self.editable_models()? {
            crate::protocol::chatgpt::validate_headers(&model.extra.binding.request.headers)?;
            if registered
                && model
                    .extra
                    .binding
                    .request
                    .api_model
                    .as_deref()
                    .is_some_and(|id| id != model.base.slug)
            {
                return Err(PureError::ConfigError(
                    "ChatGPT model overrides must keep the official catalog slug".into(),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn subscription_registration(
        &self,
    ) -> Result<(&ChatGptAccountInfo, &pl_model_auth::chatgpt::ChatGptSession)> {
        if self.chatgpt_needs_migration {
            return Err(PureError::PermissionDenied(
                "ChatGPT account is unavailable: this connection needs migration; sign in with ChatGPT again"
                    .into(),
            ));
        }
        if !self.enabled {
            return Err(PureError::PermissionDenied(
                "ChatGPT account is unavailable: this connection is disabled".into(),
            ));
        }
        let identity = self.chatgpt_account.as_ref().ok_or_else(|| {
            PureError::ConfigError("Sign in with ChatGPT to register this account".into())
        })?;
        if !identity.plan_usage_enabled() {
            return Err(PureError::ConfigError(
                "ChatGPT plan usage is not authorized".into(),
            ));
        }
        let session = self.chatgpt_session.as_ref().ok_or_else(|| {
            PureError::ConfigError("ChatGPT credentials are unavailable; sign in again".into())
        })?;
        if let Some(record) = &self.chatgpt_credentials
            && (record.state != pl_model_auth::chatgpt::ChatGptCredentialState::Connected
                || record.credential_generation != session.registration_id()
                || record.account.as_ref().is_none_or(|account| {
                    !account.plan_usage_enabled()
                        || account.issuer != identity.issuer
                        || account.issued_client_id != identity.issued_client_id
                        || account.subject != identity.subject
                }))
        {
            return Err(PureError::ConfigError(
                "ChatGPT credential registration is not active".into(),
            ));
        }
        Ok((identity, session))
    }

    fn current_subscription_overlay(&self) -> Option<&[ModelDefinition]> {
        let (registered, session) = self.subscription_registration().ok()?;
        let state = self.chatgpt_catalog_state.as_ref()?;
        if matches!(state, ChatGptCatalogState::Published(_))
            && !self
                .chatgpt_availability
                .has_catalog(&registered.issued_client_id, session.registration_id())
        {
            return None;
        }
        let key = crate::protocol::discovery::subscription_catalog_identity(self).ok()?;
        (state.identity() == key.as_str())
            .then_some(self.model_catalog_overlay.as_deref())
            .flatten()
    }

    pub(super) fn validate_catalog_committed_for_binding(&self) -> Result<()> {
        if matches!(
            self.chatgpt_catalog_state,
            Some(ChatGptCatalogState::Staged(_))
        ) {
            return Err(PureError::PermissionDenied(
                "ChatGPT model catalog is not available for binding until publication commits"
                    .into(),
            ));
        }
        Ok(())
    }

    fn resolve_service_capabilities(
        &self,
        registry: crate::protocol::ProtocolRegistry<'_>,
    ) -> Result<ProtocolServiceCapabilities> {
        let override_policy = registry.resolve(&self.protocol)?.on_base_url_override;
        if let AccountCapabilitySelection::Explicit(capabilities) = &self.capabilities {
            return Ok(capabilities.clone());
        }

        // A template-less account also uses a custom endpoint. Only canonical
        // template URLs can inherit all service capabilities unchanged.
        let mut capabilities = if let Some(template_id) = self.template_id() {
            let template = super::builtin_account_catalog()?
                .templates
                .into_iter()
                .find(|template| &template.id == template_id)
                .ok_or_else(|| {
                    PureError::ConfigError(format!("unknown account template: {template_id}"))
                })?;
            if self.base_url.trim_end_matches('/')
                == template.account.base_url.trim_end_matches('/')
            {
                return Ok(template.service_capabilities);
            }
            let mut capabilities = template.service_capabilities;
            capabilities.remote_compaction = false;
            capabilities.history_instruction_role = Default::default();
            capabilities.files = Default::default();
            capabilities.responses_tools = Default::default();
            capabilities.web_search.hosted_responses = false;
            capabilities.prompt_cache = Default::default();
            capabilities
        } else {
            ProtocolServiceCapabilities::default()
        };
        if let Some(apply_defaults) = override_policy {
            apply_defaults(&mut capabilities);
        }
        Ok(capabilities)
    }

    /// 返回该 account 的图像生成服务及其可用模型；未声明能力时返回 `None`。
    ///
    /// 候选只来自当前选择资格目录（类型合格且启用）中命中声明前缀的模型，来源不限；
    /// 目录为空时返回空名单，由调用方按不可用处理，不能凭模型名或配置补造名单。
    ///
    /// # Errors
    /// 服务能力或目录声明不一致时返回配置定义错误。
    pub fn image_generation_service(&self) -> Result<Option<ImageGenerationService>> {
        let Some(capabilities) = self.service_capabilities()?.image_generation else {
            return Ok(None);
        };
        let models = self
            .selectable_catalog(None)?
            .into_iter()
            .map(|entry| entry.model.base.slug)
            .filter(|slug| {
                capabilities
                    .model_prefixes
                    .iter()
                    .any(|prefix| slug.starts_with(prefix.as_str()))
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(Some(ImageGenerationService {
            capabilities,
            models,
        }))
    }

    /// 返回实例绑定的内置 template；自定义 account 返回 `None`。
    pub fn template_id(&self) -> Option<&AccountTemplateId> {
        self.template.as_ref()
    }

    /// 查询有效模型列表；None 返回全部。类型条件须在全局目录合并后使用。
    /// 远程目录撤下的旧连接 override 保留在配置中，不注入当前声明；展示可继续发布，
    /// 实际请求必须经过 `AgentModelConfig::resolve_route` 的严格连接选择校验。
    pub fn effective_models(
        &self,
        model_type: Option<crate::model::ModelType>,
    ) -> Result<Vec<ModelDefinition>> {
        Ok(self
            .effective_catalog(model_type)?
            .into_iter()
            .map(|entry| entry.model)
            .collect())
    }

    /// 管理目录查询；保留全部绑定内置定义，合并当前在线与手工成员。
    ///
    /// 当前在线目录的整数优先级按升序排列，同级和未标记成员沿用模型 ID 顺序。
    /// 类型筛选消费已合并的定义，不用于发现阶段或改变供应商成员。启用意图在每次读取时
    /// 从 desired 配置投影，因此已解析目录缓存不会把禁用成员漏成可用。
    pub fn effective_catalog(
        &self,
        model_type: Option<crate::model::ModelType>,
    ) -> Result<Vec<AccountModelEntry>> {
        self.effective_catalog_with_registry(model_type, crate::protocol::builtin_protocols())
    }

    /// Resolve the effective model inventory with the protocol registry used for discovery.
    pub fn effective_catalog_with_registry(
        &self,
        model_type: Option<crate::model::ModelType>,
        registry: crate::protocol::ProtocolRegistry<'_>,
    ) -> Result<Vec<AccountModelEntry>> {
        Ok(self
            .catalog_with_defaults(registry)?
            .into_iter()
            .map(|mut entry| {
                entry.enabled = self.member_enabled(&entry);
                entry
            })
            .filter(|entry| {
                model_type.is_none_or(|kind| entry.type_support(kind).exclusions.is_empty())
            })
            .collect())
    }

    pub(super) fn catalog_with_defaults(
        &self,
        registry: crate::protocol::ProtocolRegistry<'_>,
    ) -> Result<Vec<AccountModelEntry>> {
        if !self.uses_chatgpt_subscription()
            && let Some(catalog) = &self.resolved_catalog
        {
            let mut entries = catalog.clone();
            self.resolve_entries_billing(&mut entries)?;
            return Ok(entries);
        }
        let mut entries = apply_connection_overrides(
            self.catalog_membership(registry)?,
            self.connection_overrides(),
            self.has_dynamic_model_membership()?,
            self.model_overrides(),
        )?;
        self.resolve_entries_context(&mut entries)?;
        self.resolve_entries_billing(&mut entries)?;
        Ok(entries)
    }

    fn resolve_entries_billing(&self, entries: &mut [AccountModelEntry]) -> Result<()> {
        for entry in entries {
            entry.billing_policy = self.model_billing_policy(&entry.model)?;
            entry.billing_policy_explicit = self.billing_policy.is_some();
        }
        Ok(())
    }

    /// 会话、固定 Profile 与自动子代理共用的选择资格入口。
    ///
    /// 先应用模型自身的类型资格（文本输入输出、上下文与预算），再排除未启用的成员；
    /// 启用、价格或评价不能绕过类型资格。管理页仍用 [`Self::effective_catalog`] 读取完整
    /// 目录，自动分发的凭据、连接与任务能力追加过滤由调用方完成。
    pub fn selectable_catalog(
        &self,
        model_type: Option<crate::model::ModelType>,
    ) -> Result<Vec<AccountModelEntry>> {
        Ok(self
            .effective_catalog(model_type)?
            .into_iter()
            .filter(|entry| self.selection_disabled(entry).is_none())
            .collect())
    }

    /// Checks the enablement layer without changing this member's management state.
    pub fn selection_disabled(&self, entry: &AccountModelEntry) -> Option<ModelSelectionDisabled> {
        if !self.enabled {
            Some(ModelSelectionDisabled::Account)
        } else if !self.member_enabled(entry) {
            Some(ModelSelectionDisabled::Model)
        } else {
            None
        }
    }

    fn member_enabled(&self, entry: &AccountModelEntry) -> bool {
        self.model_enabled_overrides
            .get(&entry.model.base.slug)
            .copied()
            .unwrap_or(entry.enabled)
    }

    /// Explains current disablement without cloning the reconciled directory.
    /// Unknown models in an enabled account are not reported as disabled.
    pub fn current_selection_disabled(
        &self,
        model_id: &str,
    ) -> Result<Option<ModelSelectionDisabled>> {
        if !self.enabled {
            return Ok(Some(ModelSelectionDisabled::Account));
        }
        self.with_catalog_member(model_id, |entry| {
            entry.and_then(|entry| self.selection_disabled(entry))
        })
    }

    pub(super) fn with_catalog_member<T>(
        &self,
        model_id: &str,
        read: impl FnOnce(Option<&AccountModelEntry>) -> T,
    ) -> Result<T> {
        let uncached;
        let catalog = match &self.resolved_catalog {
            Some(catalog) if !self.uses_chatgpt_subscription() => catalog,
            _ => {
                uncached = self.catalog_with_defaults(crate::protocol::builtin_protocols())?;
                &uncached
            }
        };
        Ok(read(
            catalog
                .iter()
                .find(|entry| entry.model.base.slug == model_id),
        ))
    }

    /// 切换一个目录成员的启用状态。
    ///
    /// 这是模型启用的唯一 mutation：只改该精确 `model_id` 的显式意图，保留成员来源、
    /// 连接覆盖、压缩阈值覆盖、凭据与其他模型；把在线成员切换为启用不会把它转成手工成员。
    /// 已禁用的成员被目录撤下后覆盖仍保留，重新出现时继续生效。
    ///
    /// # Errors
    /// `model_id` 不是当前有效目录成员时返回类型化配置错误，且状态零修改。
    pub fn set_model_enabled(&mut self, model_id: &str, enabled: bool) -> Result<()> {
        if !self
            .effective_catalog(None)?
            .iter()
            .any(|entry| entry.model.base.slug == model_id)
        {
            return Err(PureError::ConfigError(format!("unknown model: {model_id}")));
        }
        self.model_enabled_overrides
            .insert(model_id.to_string(), enabled);
        Ok(())
    }

    /// 返回当前保存的显式启用覆盖；缺项使用目录默认值。
    ///
    /// 调用方据此投影管理页开关与配置保存，不需要第二份自动分发白名单。
    pub fn model_enabled_overrides(&self) -> &BTreeMap<String, bool> {
        &self.model_enabled_overrides
    }

    /// 由明确模板与 canonical endpoint 推导的计费类别。
    ///
    /// 只有模板自身的 canonical endpoint 才预置类别；改过地址、未知模板或自定义账号返回
    /// [`crate::config::BillingKind::Unknown`]。推导只描述计量方式，不证明订阅有效或额度充足。
    /// 显式设置值不参与推导，见 [`Self::billing_kind`]。
    ///
    /// # Errors
    /// 引用未知模板时返回配置定义错误。
    pub fn inferred_billing_kind(&self) -> Result<crate::config::BillingKind> {
        if self.uses_chatgpt_subscription() {
            return Ok(crate::config::BillingKind::Subscription);
        }
        let Some(template_id) = self.template_id() else {
            return Ok(crate::config::BillingKind::Unknown);
        };
        let template = super::builtin_account_catalog()?
            .templates
            .into_iter()
            .find(|template| &template.id == template_id)
            .ok_or_else(|| {
                PureError::ConfigError(format!("unknown account template: {template_id}"))
            })?;
        if self.base_url.trim_end_matches('/') != template.account.base_url.trim_end_matches('/') {
            return Ok(crate::config::BillingKind::Unknown);
        }
        Ok(template_billing_kind(template_id))
    }

    /// 生效的计费类别：显式设置优先，否则按明确模板与 canonical endpoint 推导。
    ///
    /// 这是唯一供投影与查询消费的取值入口。显式值与推导值不一致不是错误：它表示用户选择了
    /// 与模板默认不同的计量方式（例如自建代理），修改 endpoint 时不得静默覆盖显式值。
    ///
    /// # Errors
    /// 引用未知模板时返回配置定义错误。
    pub fn billing_kind(&self) -> Result<crate::config::BillingKind> {
        Ok(self.billing_policy()?.billing_kind())
    }

    /// Template inference is separate from explicit account intent and may change with endpoint.
    pub fn inferred_billing_policy(&self) -> Result<crate::model::BillingPolicy> {
        if self.uses_chatgpt_subscription() {
            return Ok(crate::model::BillingPolicy::Subscription {
                overage: crate::model::OveragePolicy::Unknown,
            });
        }
        Ok(super::legacy_billing_policy(
            self.inferred_billing_kind()?,
            true,
            None,
        ))
    }

    /// The sole effective actual-billing policy. Explicit Unknown remains an override.
    pub fn billing_policy(&self) -> Result<crate::model::BillingPolicy> {
        if self.uses_chatgpt_subscription() {
            return self.inferred_billing_policy();
        }
        self.billing_policy
            .clone()
            .map(Ok)
            .unwrap_or_else(|| self.inferred_billing_policy())
    }

    /// Resolves the account/model-specific actual tariff without touching the standard directory.
    pub fn model_billing_policy(
        &self,
        model: &ModelDefinition,
    ) -> Result<crate::model::BillingPolicy> {
        use crate::model::{AccountTariff, AccountTariffDefinition, BillingPolicy};
        let mut policy = self.billing_policy()?;
        if let BillingPolicy::Metered { tariff } = &mut policy
            && (self.billing_policy.is_none() || matches!(tariff, AccountTariff::Unknown))
            && let Some(source) = &model.extra.account_pricing_source
        {
            *tariff = AccountTariff::Custom(Box::new(AccountTariffDefinition {
                pricing: model.extra.pricing.clone(),
                source: source.clone(),
            }));
        }
        Ok(policy)
    }

    /// 按本账号绑定的精确内置目录查找只读选模资料。
    ///
    /// 资料只按「目录 + model_id」精确命中，并要求该 model_id 仍是当前有效目录成员：显式
    /// （自定义）目录没有内置资料，手工覆盖同 ID 的成员由用户定义语义而不附内置资料，
    /// 内置成员即使默认关闭仍可读取资料。资料不是能力声明，也不进入 runtime 载荷。
    ///
    /// # Errors
    /// 读取当前有效目录失败时返回配置错误，不把失败伪装成「没有资料」。
    pub fn model_selection_guide(
        &self,
        model_id: &str,
    ) -> Result<Option<&'static crate::model::ModelSelectionGuide>> {
        let catalog = match &self.catalog {
            AccountModelCatalogConfig::Bundled { catalog, .. } => catalog,
            AccountModelCatalogConfig::Explicit { .. } => return Ok(None),
        };
        let Some(entry) = self
            .effective_catalog(None)?
            .into_iter()
            .find(|entry| entry.model.base.slug == model_id)
        else {
            return Ok(None);
        };
        if entry.origin == AccountModelOrigin::Manual {
            return Ok(None);
        }
        Ok(crate::model::bundled_selection_guide(
            catalog.as_str(),
            model_id,
        ))
    }

    pub(crate) fn bundled_models(&self, catalog: &ModelCatalogId) -> Result<Vec<ModelDefinition>> {
        let mut models = builtin_model_catalog(catalog)?.models;
        if let Some(region) = minimax_catalog_region(catalog)
            && (self.protocol != crate::protocol::providers::minimax::ID
                || !region.matches_base_url(&self.base_url))
        {
            // The catalog remains useful for model limits, but a gateway (or a differently
            // priced region) cannot inherit the template's official token rates.
            for model in &mut models {
                model.extra.standard_tariffs = Vec::new();
            }
        }
        Ok(models)
    }

    fn catalog_membership(
        &self,
        registry: crate::protocol::ProtocolRegistry<'_>,
    ) -> Result<Vec<AccountModelEntry>> {
        let subscription = self.uses_chatgpt_subscription();
        let overlay = if subscription {
            let Some(models) = self.current_subscription_overlay() else {
                return Ok(Vec::new());
            };
            Some(models)
        } else {
            self.model_catalog_overlay.as_deref()
        };
        let (defaults, additional) = match &self.catalog {
            AccountModelCatalogConfig::Bundled {
                catalog,
                additional_models,
                ..
            } => (self.bundled_models(catalog)?, additional_models.as_slice()),
            AccountModelCatalogConfig::Explicit { models, .. } => (Vec::new(), models.as_slice()),
        };
        let mut local = defaults
            .iter()
            .cloned()
            .map(|model| {
                let id = model.base.slug.clone();
                let mut entry = AccountModelEntry::new(model, AccountModelOrigin::Bundled);
                // Once an online inventory exists, only a matching observation
                // replaces this disabled default. A local edit preserves it.
                entry.enabled = self.model_catalog_overlay.is_none();
                (id, entry)
            })
            .collect::<BTreeMap<_, _>>();
        let discovery = self.discovery_profile()?;
        for model in additional {
            let mut entry = local.remove(&model.base.slug).unwrap_or_else(|| {
                let mut member = ModelDefinition::compatible(&model.base.slug);
                if let Some(discovery) = &discovery {
                    member
                        .extra
                        .binding
                        .set_transport(discovery.transport.clone());
                }
                AccountModelEntry::new(member, AccountModelOrigin::Manual)
            });
            model.apply(&mut entry.model)?;
            entry.reference_usd_per_mtok = model.reference_usd_per_mtok;
            entry.origin = AccountModelOrigin::Manual;
            local.insert(model.base.slug.clone(), entry);
        }
        // Speed candidates come from this account's online catalog.
        for entry in local.values_mut() {
            entry
                .model
                .extra
                .parameters
                .retain(|parameter| parameter.name != "service_tier");
        }
        let Some(overlay) = overlay else {
            return Ok(local.into_values().collect());
        };
        let online_priorities: HashMap<_, _> = overlay
            .iter()
            .filter_map(|model| {
                let priority = model.base.fields.get("priority")?.as_i64()?;
                Some((model.base.slug.as_str(), priority))
            })
            .collect();
        let mut entries = local.clone();
        let mut subscription_entries = Vec::new();
        let policy = registry.resolve(&self.protocol)?.discovery;
        for observed in overlay {
            let declared = local.get(&observed.base.slug);
            let enriched = declared.and_then(|entry| {
                discovery.as_ref().and_then(|discovery| {
                    crate::protocol::discovery::enrich_unknown_model_fallback(
                        observed,
                        &entry.model,
                        &discovery.transport,
                        policy,
                    )
                })
            });
            let observed = enriched.as_ref().unwrap_or(observed);
            let is_manual =
                declared.is_some_and(|entry| entry.origin == AccountModelOrigin::Manual);
            let mut model = observed.clone();
            if let Some(declared) = declared {
                observation::apply_field(
                    &mut model,
                    &declared.model,
                    ModelMetadataField::BaseInstructions,
                );
            }
            model.base.display_name =
                observation::resolve_display_name(observed, declared.map(|entry| &entry.model));
            model.extra.standard_tariffs = declared
                .map(|entry| entry.model.extra.standard_tariffs.clone())
                .unwrap_or_default();
            if self.protocol == minimax::ID {
                // The online list has no price evidence. Resolve rates under the current
                // endpoint and region, independently of when the overlay was collected.
                model.extra.pricing = Default::default();
                model.extra.account_pricing_source = None;
            }
            if let Some(manual) = additional
                .iter()
                .find(|model| model.base.slug == observed.base.slug)
            {
                manual.apply(&mut model)?;
            }
            let origin = if is_manual {
                AccountModelOrigin::Manual
            } else {
                AccountModelOrigin::Online
            };
            let mut entry = AccountModelEntry::new(model, origin);
            entry.reference_usd_per_mtok = declared.and_then(|entry| entry.reference_usd_per_mtok);
            if subscription {
                entry
                    .model
                    .extra
                    .binding
                    .set_transport(crate::model::ModelTransportProfile::responses_http());
                // Never advertise an override that broadens a SIWC service capability.
                pl_model_wire::protocol::chatgpt::restrict_inputs(&mut entry.model);
                entry
                    .model
                    .extra
                    .capabilities
                    .tools
                    .programmatic_tool_calling = false;
                if let crate::model::ModelProtocolOptions::Responses(options) =
                    &mut entry.model.extra.binding.request.protocol
                {
                    options.programmatic_tool_calling = false;
                }
                subscription_entries.push(entry);
            } else {
                entries.insert(entry.model.base.slug.clone(), entry);
            }
        }
        if subscription {
            return Ok(subscription_entries);
        }
        let mut entries: Vec<_> = entries.into_values().collect();
        if !online_priorities.is_empty() {
            // Stable sorting preserves the existing model ID order within ties and unranked rows.
            entries.sort_by_key(|entry| {
                let priority = online_priorities.get(entry.model.base.slug.as_str());
                (priority.is_none(), priority)
            });
        }
        Ok(entries)
    }

    /// Publish a successful online inventory without changing user enablement intent.
    /// The host owns query identity/generation checks and durable publication ordering.
    /// # Errors
    /// Explicit/unsupported catalogs or any invalid declaration reject the whole observation.
    pub fn set_model_catalog_overlay(&mut self, models: Vec<ModelDefinition>) -> Result<()> {
        if self.uses_chatgpt_subscription() {
            return Err(PureError::ConfigError(
                "ChatGPT catalog publication requires its official query identity".into(),
            ));
        }
        self.install_catalog_overlay(models, None)
    }

    /// Stage an official observation for this account's current credential registration.
    ///
    /// The candidate is visible to declaration validation on this account only. Dropping a
    /// failed candidate has no effect on live bindings. After validation and durable persistence,
    /// the owner must call [`Self::commit_chatgpt_catalog_overlay`] before exposing it to callers.
    pub fn set_chatgpt_catalog_overlay(
        &mut self,
        identity: &str,
        models: Vec<ModelDefinition>,
    ) -> Result<()> {
        self.validate_chatgpt_catalog_overlay(identity, &models)?;
        self.install_catalog_overlay(models, Some(ChatGptCatalogState::Staged(identity.into())))
    }

    /// Check a cached observation without publishing or affecting existing runtime bindings.
    pub fn validate_chatgpt_catalog_overlay(
        &self,
        identity: &str,
        models: &[ModelDefinition],
    ) -> Result<()> {
        self.validate_chatgpt_catalog_identity(identity)?;
        self.validate_catalog_observation(models)
    }

    fn validate_chatgpt_catalog_identity(&self, identity: &str) -> Result<()> {
        let current = crate::protocol::discovery::subscription_catalog_identity(self)
            .map_err(|_| PureError::ConfigError("no active ChatGPT catalog identity".into()))?;
        if !self.uses_chatgpt_subscription() || current != identity {
            return Err(PureError::ConfigError(
                "ChatGPT catalog observation belongs to a different registration".into(),
            ));
        }
        Ok(())
    }

    /// Commit a staged official observation to existing and future bindings.
    ///
    /// The account owner serializes verification, persistence and publication of observations.
    /// Call this only after the candidate observation has been durably accepted; a config clone
    /// shares the runtime admission handle even though its staged declaration is independent.
    /// A missing/already committed candidate is a no-op, not permission to restore a stale cache.
    pub fn commit_chatgpt_catalog_overlay(&mut self) -> Result<()> {
        let Some(ChatGptCatalogState::Staged(identity)) = &self.chatgpt_catalog_state else {
            return Ok(());
        };
        self.validate_authentication_binding()?;
        self.validate_chatgpt_catalog_identity(identity)?;
        let (registered, session) = self.subscription_registration()?;
        let models = self.model_catalog_overlay.as_deref().ok_or_else(|| {
            PureError::Protocol("missing staged ChatGPT catalog observation".into())
        })?;
        let admitted = models
            .iter()
            .map(|model| {
                (
                    model.base.slug.clone(),
                    model.extra.capabilities.supports_web_search()
                        && model.observation.as_ref().is_some_and(|obs| {
                            obs.fields.contains_key(&ModelMetadataField::WebSearch)
                        }),
                )
            })
            .collect();
        self.chatgpt_availability.publish_catalog(
            registered.issued_client_id.clone(),
            session.registration_id().into(),
            admitted,
        )?;
        self.chatgpt_catalog_state = Some(ChatGptCatalogState::Published(identity.clone()));
        Ok(())
    }

    fn install_catalog_overlay(
        &mut self,
        mut models: Vec<ModelDefinition>,
        chatgpt_state: Option<ChatGptCatalogState>,
    ) -> Result<()> {
        if chatgpt_state.is_none() {
            self.validate_catalog_observation(&models)?;
        }
        // System prompt templates come from local declarations. Old caches can still decode
        // their observation marker, which must be discarded along with the template.
        for model in &mut models {
            model.base.model_messages.instructions_template.clear();
            if let Some(observation) = &mut model.observation {
                observation
                    .fields
                    .remove(&ModelMetadataField::BaseInstructions);
                observation
                    .budgets
                    .remove(&ModelMetadataField::BaseInstructions);
            }
        }
        self.resolved_catalog = None;
        self.chatgpt_catalog_state = chatgpt_state;
        self.model_catalog_overlay = Some(models);
        Ok(())
    }

    fn validate_catalog_observation(&self, models: &[ModelDefinition]) -> Result<()> {
        let Some(discovery) = self.discovery_profile()? else {
            return Err(PureError::Protocol(
                "model catalog observation is unsupported".into(),
            ));
        };
        crate::model::validate_inventory(models)
            .map_err(|_| PureError::Protocol("invalid model catalog observation".into()))?;
        if models.iter().any(|model| {
            !crate::protocol::discovery::valid_discovery_transport(
                &model.extra.binding.transport,
                &discovery.transport,
            )
        }) {
            return Err(PureError::Protocol(
                "invalid model catalog observation profile".into(),
            ));
        }
        Ok(())
    }

    pub fn has_model_catalog_overlay(&self) -> bool {
        if self.uses_chatgpt_subscription() {
            self.current_subscription_overlay().is_some()
        } else {
            self.model_catalog_overlay.is_some()
        }
    }

    /// Pure capability check, independent of credential resolution or network availability.
    pub fn discovery_profile(&self) -> Result<Option<super::ModelCatalogDiscovery>> {
        if self.uses_chatgpt_subscription() {
            return Ok(
                (!self.chatgpt_needs_migration).then(|| super::ModelCatalogDiscovery {
                    transport: crate::model::ModelTransportProfile::responses_http(),
                }),
            );
        }
        match &self.catalog {
            AccountModelCatalogConfig::Bundled { catalog, .. } => {
                Ok(builtin_model_catalog(catalog)?.discovery)
            }
            AccountModelCatalogConfig::Explicit { .. } => Ok(Some(super::ModelCatalogDiscovery {
                transport: crate::model::ModelTransportProfile::chat_completions_http(),
            })),
        }
    }

    /// Whether a saved model reference can outlive current catalog membership.
    /// Disabling SIWC discovery until reauthorization does not remove that saved intent.
    pub(super) fn has_dynamic_model_membership(&self) -> Result<bool> {
        Ok(self.uses_chatgpt_subscription() || self.discovery_profile()?.is_some())
    }

    /// Clear an old-identity observation when changing an endpoint; the host may then attach
    /// that identity's cache. This does not delete a cache or mutate desired configuration.
    pub fn clear_model_catalog_overlay(&mut self) {
        self.model_catalog_overlay = None;
        self.chatgpt_catalog_state = None;
        self.resolved_catalog = None;
    }

    pub(crate) fn model_observations(&self) -> &[ModelDefinition] {
        self.model_catalog_overlay.as_deref().unwrap_or_default()
    }

    pub(crate) fn clear_resolved_catalog(&mut self) {
        self.resolved_catalog = None;
    }
    pub(crate) fn set_resolved_catalog(&mut self, entries: Vec<AccountModelEntry>) {
        self.resolved_catalog = Some(entries);
    }

    /// Structural validation for saving declarations, startup and reconciliation.
    /// Empty model declarations are valid, but strict availability checks and route resolution
    /// still reject missing models. Declared models, overrides and references remain validated;
    /// missing observed models or withdrawn connection candidates are not corruption.
    pub fn validate_declarations(&self, account_id: &AccountId) -> Result<()> {
        self.validate_structure(account_id, false)
    }

    /// 返回按模型 model_id 保存的当前连接方式 override。
    pub fn connection_overrides(&self) -> &BTreeMap<String, ConnectionMode> {
        match &self.catalog {
            AccountModelCatalogConfig::Bundled {
                connection_overrides,
                ..
            }
            | AccountModelCatalogConfig::Explicit {
                connection_overrides,
                ..
            } => connection_overrides,
        }
    }

    /// 返回按模型 model_id 保存的上下文压缩阈值用户覆盖。
    ///
    /// 覆盖值独立于 [`ModelDefinition::auto_compact_token_limit`] 默认元信息，缺省表示使用模型默认值。
    pub fn auto_compact_overrides(&self) -> &BTreeMap<String, u64> {
        match &self.catalog {
            AccountModelCatalogConfig::Bundled {
                auto_compact_overrides,
                ..
            }
            | AccountModelCatalogConfig::Explicit {
                auto_compact_overrides,
                ..
            } => auto_compact_overrides,
        }
    }

    /// 返回可由产品编辑的模型列表，不包含 PL 内置只读模型。
    pub fn editable_models(&self) -> Result<Vec<ModelDefinition>> {
        let discovery = self.discovery_profile()?;
        self.model_overrides()
            .iter()
            .map(|patch| {
                let mut model = ModelDefinition::compatible(&patch.base.slug);
                if let Some(profile) = &discovery {
                    model.extra.binding.set_transport(profile.transport.clone());
                }
                patch.apply(&mut model)?;
                Ok(model)
            })
            .collect()
    }

    pub fn model_overrides(&self) -> &[AccountModelOverride] {
        match &self.catalog {
            AccountModelCatalogConfig::Bundled {
                additional_models, ..
            } => additional_models,
            AccountModelCatalogConfig::Explicit { models, .. } => models,
        }
    }

    /// 删除一个手动模型（`additional_models` / `Explicit.models`）。
    ///
    /// 同时删除该 model_id 的 connection override 与 auto-compact override。
    /// 非手动条目（在线或内置模型）与不存在的 model_id 返回类型化配置错误，不改变任何状态。
    ///
    /// # Errors
    ///
    /// 仅接受 `Bundled.additional_models` 或 `Explicit.models` 中的精确 model_id。成功时删除该
    /// 手动条目及其 `connection_overrides`、`auto_compact_overrides`，不修改 overlay 与
    /// 角色路由选择。非手动或不存在的 model_id 返回 `PureError::ConfigError`，且状态零修改。
    pub fn remove_manual_model(&mut self, model_id: &str) -> Result<()> {
        if !self
            .model_overrides()
            .iter()
            .any(|model| model.base.slug == model_id)
        {
            return Err(PureError::ConfigError(format!("unknown model: {model_id}")));
        }
        match &mut self.catalog {
            AccountModelCatalogConfig::Bundled {
                additional_models,
                connection_overrides,
                auto_compact_overrides,
                ..
            } => {
                additional_models.retain(|model| model.base.slug != model_id);
                connection_overrides.remove(model_id);
                auto_compact_overrides.remove(model_id);
            }
            AccountModelCatalogConfig::Explicit {
                models,
                connection_overrides,
                auto_compact_overrides,
                ..
            } => {
                models.retain(|model| model.base.slug != model_id);
                connection_overrides.remove(model_id);
                auto_compact_overrides.remove(model_id);
            }
        }
        // 手工成员被删除后，移除对应的显式启用覆盖。
        self.model_enabled_overrides.remove(model_id);
        self.resolved_catalog = None;
        Ok(())
    }

    /// 为 account 实例中的某个模型选择连接方式。
    pub fn set_model_connection_mode(&mut self, model: &str, mode: ConnectionMode) -> Result<()> {
        let catalog = self.catalog_membership(crate::protocol::builtin_protocols())?;
        let selected = catalog
            .iter()
            .find(|candidate| candidate.model.base.slug == model)
            .map(|candidate| &candidate.model)
            .ok_or_else(|| PureError::ConfigError(format!("unknown model: {model}")))?;
        if !selected
            .extra
            .binding
            .transport
            .supported_connection_modes
            .contains(&mode)
        {
            return Err(PureError::ConfigError(format!(
                "model {model} does not support connection mode {mode:?}"
            )));
        }
        if selected.extra.binding.transport.default_connection_mode == mode {
            self.connection_overrides_mut().remove(model);
        } else {
            self.connection_overrides_mut()
                .insert(model.to_string(), mode);
        }
        Ok(())
    }

    fn connection_overrides_mut(&mut self) -> &mut BTreeMap<String, ConnectionMode> {
        match &mut self.catalog {
            AccountModelCatalogConfig::Bundled {
                connection_overrides,
                ..
            }
            | AccountModelCatalogConfig::Explicit {
                connection_overrides,
                ..
            } => connection_overrides,
        }
    }

    /// 保存或清除某模型的上下文压缩阈值用户覆盖。
    ///
    /// `limit` 为 `None` 或等于该模型默认阈值时删除覆盖项（恢复默认）；覆盖值必须为正整数，
    /// 模型必须存在于当前声明目录中。
    pub fn set_model_auto_compact_override(
        &mut self,
        model: &str,
        limit: Option<u64>,
    ) -> Result<()> {
        let catalog = self.effective_catalog(None)?;
        let selected = catalog
            .iter()
            .find(|candidate| candidate.model.base.slug == model)
            .map(|candidate| &candidate.model)
            .ok_or_else(|| PureError::ConfigError(format!("unknown model: {model}")))?;
        let restore_default = match limit {
            None => true,
            Some(0) => {
                return Err(PureError::ConfigError(format!(
                    "model {model} auto compact limit must be a positive integer"
                )));
            }
            Some(limit) => {
                if let Some(max) = selected.max_auto_compact_override()
                    && limit > max
                {
                    return Err(PureError::ConfigError(format!(
                        "model {model} auto compact limit must be at most {max}"
                    )));
                }
                false
            }
        };
        if restore_default {
            self.auto_compact_overrides_mut().remove(model);
        } else {
            self.auto_compact_overrides_mut().insert(
                model.to_string(),
                limit.expect("positive override is present"),
            );
        }
        self.refresh_resolved_catalog_context(Some(model))?;
        Ok(())
    }

    /// Replaces one account's override intent atomically and normalizes model defaults here.
    /// Unobserved discovery members retain only an already saved, unchanged override.
    pub fn replace_model_auto_compact_overrides(
        &mut self,
        overrides: BTreeMap<String, u64>,
    ) -> Result<()> {
        let catalog = self.effective_catalog(None)?;
        let previous = self.auto_compact_overrides().clone();
        let mut candidate = self.clone();
        candidate.auto_compact_overrides_mut().clear();
        for (model, limit) in overrides {
            if limit == 0 {
                return Err(PureError::ConfigError(
                    "model auto compact limit must be a positive integer".into(),
                ));
            }
            if previous.get(&model) == Some(&limit) {
                candidate.auto_compact_overrides_mut().insert(model, limit);
            } else if catalog.iter().any(|entry| entry.model.base.slug == model) {
                candidate.set_model_auto_compact_override(&model, Some(limit))?;
            } else {
                return Err(PureError::ConfigError(format!("unknown model: {model}")));
            }
        }
        candidate.refresh_resolved_catalog_context(None)?;
        *self = candidate;
        Ok(())
    }

    pub(crate) fn resolve_entries_context(&self, entries: &mut [AccountModelEntry]) -> Result<()> {
        let bundled_slugs = self.bundled_model_slugs()?;
        apply_entries_context(entries, &bundled_slugs, self.auto_compact_overrides(), None);
        Ok(())
    }

    fn refresh_resolved_catalog_context(&mut self, only_model: Option<&str>) -> Result<()> {
        if self.resolved_catalog.is_none() {
            return Ok(());
        }
        let bundled_slugs = self.bundled_model_slugs()?;
        let overrides = self.auto_compact_overrides().clone();
        if let Some(catalog) = &mut self.resolved_catalog {
            apply_entries_context(catalog, &bundled_slugs, &overrides, only_model);
        }
        Ok(())
    }

    fn bundled_model_slugs(&self) -> Result<BTreeSet<String>> {
        match &self.catalog {
            AccountModelCatalogConfig::Bundled { catalog, .. } => {
                Ok(builtin_model_catalog(catalog)?
                    .models
                    .into_iter()
                    .map(|model| model.base.slug)
                    .collect())
            }
            AccountModelCatalogConfig::Explicit { .. } => Ok(BTreeSet::new()),
        }
    }

    fn auto_compact_default_policy(
        model_id: &str,
        bundled_slugs: &BTreeSet<String>,
    ) -> crate::model::AutoCompactDefaultPolicy {
        if bundled_slugs.contains(model_id) {
            crate::model::AutoCompactDefaultPolicy::Bundled
        } else {
            crate::model::AutoCompactDefaultPolicy::UnbundledOrManual
        }
    }

    fn auto_compact_overrides_mut(&mut self) -> &mut BTreeMap<String, u64> {
        match &mut self.catalog {
            AccountModelCatalogConfig::Bundled {
                auto_compact_overrides,
                ..
            }
            | AccountModelCatalogConfig::Explicit {
                auto_compact_overrides,
                ..
            } => auto_compact_overrides,
        }
    }

    /// 解析不包含模型与 transport 事实的 runtime endpoint。
    pub fn to_endpoint(&self) -> Result<ProtocolEndpoint> {
        self.to_endpoint_with_registry(crate::protocol::builtin_protocols())
    }

    pub fn to_endpoint_with_registry(
        &self,
        registry: crate::protocol::ProtocolRegistry<'_>,
    ) -> Result<ProtocolEndpoint> {
        self.validate_authentication_binding()?;
        let adapter = registry.resolve(&self.protocol)?;
        let mut endpoint = ProtocolEndpoint {
            protocol: self.protocol.clone(),
            responses_instruction_role: adapter.responses_instruction_role,
            api_key_header: adapter.api_key_header,
            name: self.name.clone(),
            base_url: self.base_url.clone(),
            bearer_token: self.resolved_bearer_token(),
            authorization: None,
            http_headers: self.http_headers.clone(),
            tool_wire_policy: self.tool_wire_policy,
            apply_patch_tool_type: self.apply_patch_tool_type,
            service_capabilities: self.service_capabilities_with_registry(registry)?,
        };
        if self.uses_chatgpt_subscription() {
            let (identity, session) = self.subscription_registration()?;
            let hosted_search = endpoint.service_capabilities.web_search.hosted_responses
                || matches!(
                    self.capabilities,
                    AccountCapabilitySelection::TemplateDefaults
                );
            endpoint.service_capabilities.web_search.hosted_responses = hosted_search;
            endpoint.service_capabilities.chatgpt_subscription =
                Some(crate::protocol::chatgpt::ChatGptSubscription::new(
                    identity.issued_client_id.clone(),
                    session.registration_id().into(),
                    self.chatgpt_availability.clone(),
                    hosted_search,
                ));
            endpoint.authorization = Some(EndpointAuthorization::new(session.clone()));
            endpoint.catalog_identity_headers()?;
            return Ok(endpoint);
        }
        let authorization = self.delegated_authorization.clone();
        let guard = self
            .minimax_template()
            .map(|(_, kind)| kind.bearer_key_guard());
        endpoint.service_capabilities.bearer_key_guard = guard;
        endpoint.authorization = if let Some(guard) = guard {
            // An account service may use the resolved key separately from custom headers.
            let token = endpoint.bearer_token.as_deref();
            if let Some(token) = token {
                guard.validate_key(token)?;
            }
            endpoint.request_headers(token, &HashMap::new())?;
            authorization
                .map(|inner| EndpointAuthorization::new(GuardedAuthorization { inner, guard }))
        } else {
            authorization
        };
        Ok(endpoint)
    }

    pub(super) fn minimax_template(&self) -> Option<(minimax::Region, MiniMaxAccountKind)> {
        self.template_id()
            .and_then(|id| minimax::account_template(id.as_str()))
    }

    /// 解析运行时凭证；配置中的显式 secret 优先于环境变量。
    pub fn resolved_bearer_token(&self) -> Option<String> {
        if self.uses_chatgpt_subscription() {
            return None;
        }
        self.bearer_token
            .clone()
            .filter(|token| !token.trim().is_empty())
            .or_else(|| {
                self.bearer_token_env
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .and_then(|name| std::env::var(name).ok())
                    .filter(|token| !token.trim().is_empty())
            })
    }

    pub fn response_idle_timeout(&self) -> std::time::Duration {
        use pl_model_wire::transport::DEFAULT_RESPONSE_IDLE_TIMEOUT_SECS;

        std::time::Duration::from_secs(
            self.response_idle_timeout_secs
                .unwrap_or(DEFAULT_RESPONSE_IDLE_TIMEOUT_SECS),
        )
    }

    pub(super) fn validate(&self, account_id: &AccountId) -> Result<()> {
        self.validate_structure(account_id, true)
    }

    fn validate_structure(&self, account_id: &AccountId, strict_availability: bool) -> Result<()> {
        if let Some(seconds) = self.response_idle_timeout_secs
            && !(MIN_RESPONSE_IDLE_TIMEOUT_SECS..=MAX_RESPONSE_IDLE_TIMEOUT_SECS).contains(&seconds)
        {
            return Err(PureError::ConfigError(format!(
                "account {account_id}: response_idle_timeout_secs must be between {MIN_RESPONSE_IDLE_TIMEOUT_SECS} and {MAX_RESPONSE_IDLE_TIMEOUT_SECS} seconds (got {seconds})"
            )));
        }
        self.validate_authentication_binding()?;
        if self.name.trim().is_empty() {
            return Err(PureError::ConfigError(format!(
                "account {account_id} has empty name"
            )));
        }
        if self.base_url.trim().is_empty() {
            return Err(PureError::ConfigError(format!(
                "account {account_id} has empty base_url"
            )));
        }
        self.service_capabilities()?;
        if self
            .bearer_token_env
            .as_deref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return Err(PureError::ConfigError(format!(
                "account {account_id} has empty bearer_token_env"
            )));
        }
        self.validate_template_binding(account_id)?;
        // SIWC's catalog contains only currently authorized members. Even on a strict
        // validation pass, withdrawn overrides are harmless; the routes themselves
        // must still resolve before they can be used.
        let allow_unavailable = self.uses_chatgpt_subscription()
            || (!strict_availability && self.has_dynamic_model_membership()?);
        let models = apply_connection_overrides(
            self.catalog_membership(crate::protocol::builtin_protocols())?,
            self.connection_overrides(),
            allow_unavailable,
            self.model_overrides(),
        )?
        .into_iter()
        .map(|entry| entry.model)
        .collect::<Vec<_>>();
        if models.is_empty() && strict_availability && !self.uses_chatgpt_subscription() {
            return Err(PureError::ConfigError(format!(
                "account {account_id} must define at least one model"
            )));
        }
        let mut model_ids = BTreeSet::new();
        for model in &models {
            model
                .validate()
                .map_err(|error| PureError::ConfigError(error.to_string()))?;
            model
                .validate_media_contract()
                .map_err(|error| PureError::ConfigError(error.to_string()))?;
            if model.base.slug.trim().is_empty() {
                return Err(PureError::ConfigError(format!(
                    "account {account_id} contains a model with empty model_id"
                )));
            }
            if !model_ids.insert(model.base.slug.as_str()) {
                return Err(PureError::ConfigError(format!(
                    "account {account_id} contains duplicate model: {}",
                    model.base.slug
                )));
            }
        }
        for (model_id, limit) in self.auto_compact_overrides() {
            if *limit == 0 {
                return Err(PureError::ConfigError(format!(
                    "account {account_id} model {model_id} auto compact limit must be a positive integer"
                )));
            }
            if !allow_unavailable && !model_ids.contains(model_id.as_str()) {
                return Err(PureError::ConfigError(format!(
                    "account {account_id} auto compact override references unknown model: {model_id}"
                )));
            }
        }
        for model_id in self.model_enabled_overrides.keys() {
            if model_id.trim().is_empty() {
                return Err(PureError::ConfigError(format!(
                    "account {account_id} contains an empty model enablement override"
                )));
            }
            // 在线目录撤下的成员保留启用覆盖属于合法 desired 状态，不视为配置损坏。
            if !allow_unavailable && !model_ids.contains(model_id.as_str()) {
                return Err(PureError::ConfigError(format!(
                    "account {account_id} model enablement override references unknown model: {model_id}"
                )));
            }
        }
        Ok(())
    }

    fn validate_template_binding(&self, account_id: &AccountId) -> Result<()> {
        let Some(template_id) = self.template_id() else {
            return Ok(());
        };
        let template = super::builtin_account_catalog()?
            .templates
            .into_iter()
            .find(|template| &template.id == template_id)
            .ok_or_else(|| {
                PureError::ConfigError(format!(
                    "account {account_id} references unknown template: {template_id}"
                ))
            })?;
        match &self.catalog {
            AccountModelCatalogConfig::Bundled { catalog, .. }
                if catalog == &template.model_catalog =>
            {
                Ok(())
            }
            AccountModelCatalogConfig::Bundled { catalog, .. } => {
                Err(PureError::ConfigError(format!(
                    "account {account_id} catalog {catalog} does not match template {template_id}"
                )))
            }
            AccountModelCatalogConfig::Explicit { .. } => {
                if matches!(
                    template.account.catalog,
                    AccountModelCatalogConfig::Explicit { .. }
                ) {
                    Ok(())
                } else {
                    Err(PureError::ConfigError(format!(
                        "account {account_id} cannot combine template {template_id} with an explicit catalog"
                    )))
                }
            }
        }
    }
}

fn apply_entries_context(
    entries: &mut [AccountModelEntry],
    bundled_slugs: &BTreeSet<String>,
    overrides: &BTreeMap<String, u64>,
    only_model: Option<&str>,
) {
    for entry in entries {
        if only_model.is_some_and(|model| entry.model.base.slug != model) {
            continue;
        }
        let policy =
            AccountConfig::auto_compact_default_policy(&entry.model.base.slug, bundled_slugs);
        let override_limit = overrides.get(&entry.model.base.slug).copied();
        entry.context = entry.model.resolve_context(override_limit, policy);
    }
}

fn apply_connection_overrides(
    mut entries: Vec<AccountModelEntry>,
    overrides: &BTreeMap<String, ConnectionMode>,
    allow_unavailable: bool,
    editable_models: &[AccountModelOverride],
) -> Result<Vec<AccountModelEntry>> {
    for entry in &entries {
        // A user override must never repair an invalid declared transport profile.
        entry
            .model
            .extra
            .binding
            .transport
            .validate(&entry.model.base.slug)
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
    }
    for (model_id, mode) in overrides {
        if model_id.trim().is_empty() {
            return Err(PureError::ConfigError(
                "connection override has empty model".into(),
            ));
        }
        let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry.model.base.slug == *model_id)
        else {
            if allow_unavailable {
                continue;
            }
            return Err(PureError::ConfigError(format!(
                "connection override references unknown model: {model_id}"
            )));
        };
        if !entry
            .model
            .extra
            .binding
            .transport
            .supported_connection_modes
            .contains(mode)
        {
            if allow_unavailable
                && !editable_models
                    .iter()
                    .any(|manual| manual.base.slug == *model_id)
            {
                // Preserve desired state, but keep the current display profile valid.
                // Route availability/strict resolution must reject this saved selection.
                continue;
            }
            return Err(PureError::ConfigError(format!(
                "model {model_id} does not support connection mode {mode:?}"
            )));
        }
        entry.model.extra.binding.transport.default_connection_mode = *mode;
    }
    Ok(entries)
}

fn minimax_catalog_region(
    catalog: &ModelCatalogId,
) -> Option<crate::protocol::providers::minimax::Region> {
    use crate::protocol::providers::minimax::Region;
    [Region::Global, Region::China]
        .into_iter()
        .find(|region| region.catalog_id() == catalog.as_str())
}

/// 模板默认计费类别。
///
/// 只有订阅制模板预置 `subscription`，品牌 API 模板是 `metered`，自定义兼容入口保持未知。
fn template_billing_kind(template: &AccountTemplateId) -> crate::config::BillingKind {
    use crate::config::BillingKind;
    if let Some((_, kind)) = minimax::account_template(template.as_str()) {
        return match kind {
            MiniMaxAccountKind::Api => BillingKind::Metered,
            MiniMaxAccountKind::MPlan => BillingKind::Subscription,
        };
    }
    match template.as_str() {
        "zhipu-coding-plan" | "mimo-token-plan" => BillingKind::Subscription,
        "openai-compatible" => BillingKind::Unknown,
        _ => BillingKind::Metered,
    }
}

struct GuardedAuthorization {
    inner: EndpointAuthorization,
    guard: BearerKeyGuard,
}

impl BearerCredential for GuardedAuthorization {
    fn registration_id(&self) -> &str {
        self.inner.registration_id()
    }

    fn workspace_id(&self) -> Option<&str> {
        self.inner.workspace_id()
    }

    fn token<'a>(&'a self, resource: &'a str) -> TokenFuture<'a> {
        Box::pin(async move {
            let token = self.inner.token(resource).await?;
            self.guard.validate_key(&token)?;
            Ok(token)
        })
    }
}

/// 校验图像生成能力声明。
///
/// 声明只描述 endpoint 的外部服务能力：前缀必须非空且不含空串，首选序的每个 slug 必须
/// 命中某个声明前缀。生图模型是否真实存在由当前目录候选决定，不在这里补齐或拒绝。
fn validate_image_generation_declaration(
    declaration: Option<&ImageGenerationCapabilities>,
) -> Result<()> {
    let Some(declaration) = declaration else {
        return Ok(());
    };
    if declaration.model_prefixes.is_empty() {
        return Err(PureError::ConfigError(
            "account image generation declaration requires at least one model prefix".into(),
        ));
    }
    for prefix in &declaration.model_prefixes {
        if prefix.trim().is_empty() {
            return Err(PureError::ConfigError(
                "account image generation declaration contains an empty model prefix".into(),
            ));
        }
    }
    for slug in &declaration.preferred_models {
        if !declaration
            .model_prefixes
            .iter()
            .any(|prefix| slug.starts_with(prefix.as_str()))
        {
            return Err(PureError::ConfigError(format!(
                "account image generation preferred model does not match a declared prefix: {slug}"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod remote_compaction_policy_tests {
    use super::{AccountConfig, RemoteCompactionPolicy};

    #[test]
    fn account_response_idle_timeout_validates_bounds_and_distinguishes_default() {
        let id = super::AccountId::new("fixture").unwrap();
        let mut account = AccountConfig::deepseek_template();
        for (seconds, effective, valid) in [
            (None, 300, true),
            (Some(0), 0, false),
            (Some(14), 14, false),
            (Some(15), 15, true),
            (Some(300), 300, true),
            (Some(3600), 3600, true),
            (Some(3601), 3601, false),
        ] {
            account.response_idle_timeout_secs = seconds;
            let result = account.validate(&id);
            if valid {
                result.unwrap();
                assert_eq!(account.response_idle_timeout().as_secs(), effective);
            } else {
                let error = result.unwrap_err().to_string();
                assert!(
                    error.contains("response_idle_timeout_secs") && error.contains("15 and 3600"),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn account_policy_defaults_to_auto_and_only_serializes_explicit_overrides() {
        let mut account = AccountConfig::from_explicit_models(
            crate::protocol::providers::openai::compatible_endpoint(
                "fixture",
                "https://example.test/v1",
            ),
            vec![crate::model::ModelDefinition::compatible("fixture-model")],
        );
        let default = serde_json::to_value(&account).unwrap();
        assert_eq!(
            account.remote_compaction_policy,
            RemoteCompactionPolicy::Auto
        );
        assert!(default.get("remote_compaction_policy").is_none());
        let decoded: AccountConfig = serde_json::from_value(default).unwrap();
        assert_eq!(
            decoded.remote_compaction_policy,
            RemoteCompactionPolicy::Auto
        );

        account.remote_compaction_policy = RemoteCompactionPolicy::Auto;
        assert!(
            serde_json::to_value(&account)
                .unwrap()
                .get("remote_compaction_policy")
                .is_none()
        );

        let official = super::super::builtin_account_catalog()
            .unwrap()
            .templates
            .into_iter()
            .find(|template| template.id.as_str() == "openai")
            .unwrap()
            .account;
        assert!(official.service_capabilities().unwrap().remote_compaction);

        account.remote_compaction_policy = RemoteCompactionPolicy::Enabled;
        let encoded = serde_json::to_value(&account).unwrap();
        assert_eq!(encoded["remote_compaction_policy"], "enabled");
        let decoded: AccountConfig = serde_json::from_value(encoded).unwrap();
        assert_eq!(
            decoded.remote_compaction_policy,
            RemoteCompactionPolicy::Enabled
        );

        account.remote_compaction_policy = RemoteCompactionPolicy::Disabled;
        let encoded = serde_json::to_value(&account).unwrap();
        assert_eq!(encoded["remote_compaction_policy"], "disabled");
    }
}
