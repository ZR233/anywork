//! 账号模板与模型目录的对外 wire 描述。
//!
//! 这些类型只用于 HTTP/FRB 投影，全部使用 camelCase；配置 TOML 与厂商原始 JSON 不在
//! 这里定义，也不与本模块共享字段拼写。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::BillingKind;
use crate::model::{AgentTaskCategory, ModelContextResolution, ModelPricingDto, ModelTypeSupport};

/// Account/模型目录跨产品传输协议版本。
pub const ACCOUNT_CATALOG_SCHEMA_VERSION: u32 = 21;

/// 无敏感信息、可供 Web 与桌面端直接渲染的账号模板目录快照。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountCatalogSnapshot {
    pub schema_version: u32,
    pub revision: String,
    pub templates: Vec<AccountTemplateDescriptor>,
    pub model_catalogs: BTreeMap<String, ModelCatalogDescriptor>,
}

/// 一个可创建账号实例的内置账号模板。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountTemplateDescriptor {
    pub id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub base_url: String,
    pub credential: CredentialDescriptorDto,
    pub model_catalog_id: String,
    /// 模板默认的厂商协议选择；与 `ProtocolId` 的 wire 值一致，不从模板 ID/URL 推断。
    pub protocol: String,
    pub default_billing_kind: BillingKind,
    #[schema(schema_with = billing_policy_schema)]
    pub default_billing_policy: crate::model::BillingPolicy,
    pub supports_model_discovery: bool,
    /// None means this catalog publisher does not provide runtime usage-query capability.
    pub supports_usage_query: Option<bool>,
    /// 模板推荐的默认模型；不是账号 runtime 的第二份模型选择。
    pub suggested_model_id: String,
    pub icon_key: Option<String>,
    pub service_capabilities: AccountServiceCapabilitiesDescriptor,
}

/// 无敏感信息的 endpoint 外部服务能力。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountServiceCapabilitiesDescriptor {
    pub web_search: WebSearchServiceCapabilitiesDescriptor,
    #[serde(default)]
    pub prompt_cache_dialect: String,
    #[serde(default)]
    pub responses_programmatic_tool_calling: bool,
}

/// UI 可直接渲染的 Web Search 服务能力。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchServiceCapabilitiesDescriptor {
    pub hosted_responses: bool,
    pub hosted_dialect: String,
    pub standalone: Option<String>,
}

/// UI 可直接渲染的模型连接模式选项。
#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionModeDescriptor {
    pub id: String,
    pub display_name: String,
}

/// 账号凭证输入提示；不包含真实 secret。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CredentialDescriptorDto {
    pub label: String,
    pub env_var: Option<String>,
}

/// 一组共享同一模型语义的内置目录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogDescriptor {
    pub id: String,
    pub models: Vec<ModelDescriptor>,
}

/// 有效目录成员的来源，供 GUI 区分内置、在线与手动模型。
#[derive(
    schemars::JsonSchema,
    Debug,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ModelOriginDto {
    Bundled,
    Online,
    Manual,
}

/// UI 和外部宿主需要的模型元数据投影。
#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelDescriptor {
    pub model_id: String,
    #[serde(rename = "typeSupport")]
    pub type_support: Vec<ModelTypeSupport>,
    pub origin: ModelOriginDto,
    /// 用户启用意图；禁用成员仍保留在目录中，选择入口必须排除它。
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_context_window: Option<u64>,
    pub context: ModelContextResolution,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    pub transport: ModelTransportDescriptor,
    pub capabilities: ModelCapabilitiesDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ModelReasoningDescriptor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tiers: Option<ModelServiceTierParameterDescriptor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub standard_pricing: Vec<ModelPricingDto>,
    #[schemars(with = "serde_json::Value")]
    #[schema(schema_with = billing_policy_schema)]
    pub billing_policy: crate::model::BillingPolicy,
    pub billing_policy_explicit: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_pricing: Option<ModelPricingDto>,
}

const fn enabled_by_default() -> bool {
    true
}

/// Read-only Codex tier metadata; the default never implies an active selection.
#[derive(
    Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelServiceTierParameterDescriptor {
    pub default: Option<String>,
    pub candidates: Vec<ModelServiceTierDescriptor>,
}

#[derive(
    Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelServiceTierDescriptor {
    pub id: String,
    pub display_name: Option<String>,
}

/// 模型选模资料的只读投影：有界短简介、适配任务、局限与可追溯来源。
///
/// 它是参考元数据，不是能力声明、不是模型指令，也不在查询时联网或调用模型生成。
#[derive(
    Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelSelectionGuideDto {
    /// 短简介，最多 240 个 Unicode 字符。
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_suitability: Vec<AgentTaskCategory>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ModelSelectionSourceDto>,
}

/// 一条可追溯来源；测量条件不完整时必须如实标注，不能合成网络总分。
#[derive(
    Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelSelectionSourceDto {
    pub kind: ModelSelectionSourceKindDto,
    pub url: String,
    /// 核验日期（Unix 秒）。
    pub verified_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<ModelSelectionMeasurementDto>,
}

/// 来源类型：官方说明、独立基准或社区反馈。
#[derive(
    Debug,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    schemars::JsonSchema,
    utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ModelSelectionSourceKindDto {
    Official,
    Benchmark,
    Community,
}

/// 基准测量条件：被测型号、effort、指标与分数必须成组出现。
#[derive(
    Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelSelectionMeasurementDto {
    /// 被测量的精确型号或版本，不能用别名冒充。
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub metric: String,
    /// 指标版本；给出分数时必须明确，否则分数不可比。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}

/// UI 可直接渲染的模型 API 协议与连接策略。
#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelTransportDescriptor {
    pub protocol: String,
    pub connection_modes: Vec<ConnectionModeDescriptor>,
    pub default_connection_mode: String,
}

/// UI 可直接判断的模型能力摘要。
#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilitiesDto {
    pub input: Vec<ModelInputCapabilityDto>,
    pub output: Vec<ModelModalityDto>,
    pub streaming: bool,
    pub temperature: bool,
    pub reasoning: bool,
    pub web_search: bool,
    pub function_calling: bool,
    pub parallel_tool_calls: bool,
    pub custom_tools: bool,
    pub freeform_tools: bool,
    #[serde(default, rename = "instructionSnapshotOverrides")]
    pub instruction_snapshot_overrides: bool,
    #[serde(default, rename = "nativeContextFamily")]
    pub native_context_family: Option<String>,
}

#[derive(
    schemars::JsonSchema,
    Debug,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ModelModalityDto {
    Text,
    Image,
    Audio,
    Video,
    File,
}

#[derive(
    schemars::JsonSchema,
    Debug,
    Clone,
    Copy,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ModelInputSourceDto {
    Local,
    RemoteUrl,
}

#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelInputCapabilityDto {
    pub modality: ModelModalityDto,
    pub sources: Vec<ModelInputSourceDto>,
    pub max_count: Option<u32>,
    pub max_bytes: Option<u64>,
    pub max_total_bytes: Option<u64>,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub media_types: Vec<String>,
}

/// reasoning/effort 下拉的完整动态描述。
#[derive(
    schemars::JsonSchema, Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub struct ModelReasoningDescriptor {
    pub parameter: String,
    pub label: String,
    pub default: Option<String>,
    pub candidates: Vec<String>,
}

/// OpenAPI-only view of the canonical serde policy. The policy itself belongs to
/// the model types crate and does not use the HTTP schema types as wire DTOs.
fn billing_policy_schema() -> utoipa::openapi::schema::Schema {
    use serde_json::{Value, json};

    fn object(properties: Value, required: &[&str]) -> Value {
        json!({"type": "object", "properties": properties, "required": required})
    }

    fn variant(kind: &str, field: Option<(&str, Value)>) -> Value {
        let mut properties = json!({"kind": {"type": "string", "enum": [kind]}});
        let mut required = vec!["kind"];
        if let Some((name, schema)) = field {
            properties[name] = schema;
            required.push(name);
        }
        object(properties, &required)
    }

    let text = json!({"type": "string"});
    let optional_text = json!({"type": ["string", "null"]});
    let unsigned = json!({"type": "integer", "minimum": 0});
    let decimal = json!({"type": "string", "pattern": "^(0|[1-9][0-9]*)([.][0-9]*[1-9])?$"});
    let tier = object(
        json!({
            "serviceTier": optional_text,
            "inputFrom": unsigned,
            "inputUntil": {"type": ["integer", "null"], "minimum": 0},
            "outputFrom": unsigned,
            "outputUntil": {"type": ["integer", "null"], "minimum": 0},
            "inputPerMtok": decimal,
            "outputPerMtok": decimal,
            "cacheReadPerMtok": {"anyOf": [decimal, {"type": "null"}]},
            "cacheWritePerMtok": {"anyOf": [decimal, {"type": "null"}]}
        }),
        &["inputFrom", "outputFrom", "inputPerMtok", "outputPerMtok"],
    );
    let window = object(
        json!({"startMinute": unsigned, "endMinute": unsigned}),
        &["startMinute", "endMinute"],
    );
    let adjustment = object(
        json!({
            "utcOffsetMinutes": {"type": "integer"},
            "timeZone": text,
            "excludedDates": {"type": "array", "items": {"type": "string", "format": "date"}},
            "effectiveFrom": {"type": "integer"},
            "effectiveUntil": {"type": "integer"},
            "weekdays": {"type": "array", "items": {"type": "integer", "minimum": 1, "maximum": 7}},
            "windows": {"type": "array", "items": window},
            "multiplier": decimal
        }),
        &["weekdays", "windows", "multiplier"],
    );
    let rates = object(
        json!({
            "kind": {"type": "string", "enum": ["rates"]},
            "currency": text,
            "tiers": {"type": "array", "items": tier},
            "weeklyAdjustment": {"anyOf": [adjustment, {"type": "null"}]}
        }),
        &["kind", "currency", "tiers"],
    );
    let source = object(
        json!({
            "kind": {"type": "string", "enum": ["official", "accountConfiguration", "providerDiscovery", "accountContract"]},
            "reference": text,
            "effectiveFrom": {"type": "integer"},
            "effectiveUntil": {"type": "integer"},
            "verifiedAt": {"type": "integer"},
            "serviceTier": optional_text,
            "version": optional_text
        }),
        &["kind", "reference", "verifiedAt"],
    );
    let custom = object(
        json!({
            "pricing": {"oneOf": [variant("unknown", None), rates]},
            "source": source
        }),
        &["pricing", "source"],
    );
    let tariff = json!({"oneOf": [
        variant("standard", None),
        variant("custom", Some(("value", custom))),
        variant("unknown", None)
    ]});
    let overage = json!({"oneOf": [
        variant("included", None),
        variant("metered", Some(("value", tariff.clone()))),
        variant("unknown", None)
    ]});
    serde_json::from_value(json!({"oneOf": [
        variant("metered", Some(("tariff", tariff))),
        variant("subscription", Some(("overage", overage))),
        variant("noCharge", None),
        variant("unknown", None)
    ]}))
    .expect("static billing policy OpenAPI schema")
}
