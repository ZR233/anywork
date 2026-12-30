//! 会话分发模式、模型查询与最终评价的共享 wire 类型。
//!
//! 这些类型只表达接口契约：候选资格、授权与持久化由 Studio 运行时拥有。
//! 查询结果是本地准入与参考资料的投影，不证明远端健康、订阅有效或额度充足。
//!
//! 完整模型选择复用 [`crate::NewThreadModelRoute`]（`accountId`/`modelId`/`effort`），
//! 新建会话草稿、child 派发输入与目录冻结身份共用同一定义，不建立第二份同义结构。

use std::{collections::BTreeMap, num::NonZeroU32};

use pl_model::{config::ModelUsdRates, model::pricing::ModelPriceQuote};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentTaskCategory, BillingKind, ModelCapabilitiesDto, ModelDescriptor};

pub use pl_protocol::{
    AGENT_EVALUATION_COMMENT_MAX_CHARS, AgentEvaluation, AgentEvaluationInput,
    AgentEvaluationOutcome, AgentEvaluationWrite, EvaluateAgentReceipt,
};

/// 单次详情查询的模型数量上限；完整候选目录没有分页或条数限制。
pub const DELEGATION_MODEL_DETAILS_MAX: usize = 10;
/// 评价详情与摘要统计的有效样本窗口。
pub const AGENT_EVALUATION_WINDOW: u32 = 10;

/// 列表查询可要求的模型声明能力；全部条件同时成立才入选。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DelegationModelCapability {
    /// 子代理候选的必要条件。
    ToolCalling,
    ParallelToolCalls,
    Reasoning,
    ImageInput,
    AudioInput,
    VideoInput,
    FileInput,
    CustomTools,
    FreeformTools,
    WebSearch,
    Streaming,
}

/// 完整候选目录的硬条件过滤；省略条件时返回全部合格模型。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListDelegationModelsRequest {
    #[serde(default)]
    pub capabilities: Vec<DelegationModelCapability>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub billing_kind: Option<BillingKind>,
    #[serde(default)]
    pub min_context_window: Option<u64>,
    /// Recheck one exact account from this candidate directory (requires accountId).
    #[serde(default)]
    pub refresh: bool,
}

/// 完整目录的一行；价格来源、适用区间和历史评价留在详情中。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationModelListItem {
    pub model_id: String,
    pub display_name: String,
    /// 短简介：优先使用选模资料；该型号未收录资料时复用既有 `CatalogModel` 描述并按
    /// 240 字符上限有界投影（投影与上限由运行时负责），两者都没有时留空，不伪造。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// 任务适配参考标注。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_suitability: Vec<AgentTaskCategory>,
    /// 内置选模资料中的适用限制，仅供比较，不改变模型准入。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limitations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    pub capabilities: ModelCapabilitiesDto,
    /// 该模型声明的 effort 候选；空表示没有 effort 参数。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    /// 当前公开 USD 参考单价。缺失为未知，零价仍显式返回。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub official_usd_per_mtok: Option<ModelUsdRates>,
    /// 显式提供的选模参考价，仅在没有当前官方报价时返回。与账号实际费率独立。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_usd_per_mtok: Option<ModelUsdRates>,
    /// Separate reference rates for a composite model's roles, never a total price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composite_reference_usd_per_mtok: Option<DelegationCompositeRates>,
    /// 仅在本地存在同账号、同模型的 Native 样本时返回。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub performance: Option<LocalModelPerformanceSummary>,
}

/// 仅包含通过筛选的模型。计费信息不包含账户私有费率或余额。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationAccountCandidates {
    pub account_id: String,
    pub account_name: String,
    /// Usable profile IDs in this root's dispatch catalog; empty in management reads.
    #[serde(default)]
    pub profile_ids: Vec<String>,
    /// Capabilities are grouped by usable profile identity, not copied into every model row.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profile_capabilities: BTreeMap<String, Vec<String>>,
    pub billing_kind: BillingKind,
    pub billing_policy_explicit: bool,
    /// 订阅超额是否按量；非订阅或规则未知时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metered_overage: Option<bool>,
    pub models: Vec<DelegationModelListItem>,
}

/// 一次读取的完整合格候选目录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationModelList {
    pub accounts: Vec<DelegationAccountCandidates>,
    /// 本次读取的 canonical 模型目录快照 revision。
    pub catalog_revision: u64,
}

/// 单个精确账号模型的详情查询输入。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetDelegationModelRequest {
    /// Exact accountId from the candidate list, not the display name.
    #[schemars(length(min = 1))]
    pub account_id: String,
    /// Exact modelId from that account, not the display name.
    #[schemars(length(min = 1))]
    pub model_id: String,
}

/// 按精确账号模型身份批量读取详情；单项查询使用长度为一的数组。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GetDelegationModelsRequest {
    /// Copy distinct accountId/modelId pairs from each list_delegation_models account and its models.
    #[schemars(length(min = 1, max = DELEGATION_MODEL_DETAILS_MAX))]
    #[serde(deserialize_with = "deserialize_details_models")]
    pub models: Vec<GetDelegationModelRequest>,
    /// 整批共用的从 1 开始的评价页码；省略字段读取最新一页。
    ///
    /// 字段一旦出现就必须是正整数：显式 `null`、零、负数与非整数同样被拒绝，`null` 不被
    /// 当作省略。每页最多 [`AGENT_EVALUATION_WINDOW`] 条。页码只改变 `recentEvaluations`，
    /// 评分摘要始终按最新窗口计算。
    // 省略由 `default` 表达，字段因此不必填；`schema` 只声明正整数最小值，不接受 null。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_evaluation_page"
    )]
    #[schemars(with = "NonZeroU32")]
    pub evaluation_page: Option<NonZeroU32>,
}

/// 只在字段出现时反序列化页码，使缺字段走默认值而 `null` 与非法值明确失败。
fn deserialize_evaluation_page<'de, D>(deserializer: D) -> Result<Option<NonZeroU32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    NonZeroU32::deserialize(deserializer).map(Some)
}

fn deserialize_details_models<'de, D>(
    deserializer: D,
) -> Result<Vec<GetDelegationModelRequest>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let models = Vec::deserialize(deserializer)?;
    validate_details_models(&models).map_err(serde::de::Error::custom)?;
    Ok(models)
}

impl GetDelegationModelsRequest {
    /// 校验数量、非空身份和重复项；无效整批输入不会开始读取。
    pub fn validate(&self) -> crate::Result<()> {
        validate_details_models(&self.models)
    }
}

fn validate_details_models(models: &[GetDelegationModelRequest]) -> crate::Result<()> {
    if models.is_empty() || models.len() > DELEGATION_MODEL_DETAILS_MAX {
        return Err(crate::PureError::Protocol(format!(
            "model details require 1 to {DELEGATION_MODEL_DETAILS_MAX} models; received {}",
            models.len()
        )));
    }
    let mut identities = std::collections::BTreeSet::new();
    for model in models {
        if model.account_id.trim().is_empty() || model.model_id.trim().is_empty() {
            return Err(crate::PureError::Protocol(
                "model details require nonempty accountId and modelId".into(),
            ));
        }
        if !identities.insert((&model.account_id, &model.model_id)) {
            return Err(crate::PureError::Protocol(
                "model details require distinct account/model identities".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod details_validation {
    use super::*;

    fn identity(account: &str, model: &str) -> GetDelegationModelRequest {
        GetDelegationModelRequest {
            account_id: account.into(),
            model_id: model.into(),
        }
    }

    #[test]
    fn batch_details_reject_empty_duplicate_oversized_and_blank_identities() {
        let rejected = [
            Vec::new(),
            vec![identity("inventory", "model-00"); 2],
            (0..11)
                .map(|index| identity("inventory", &format!("model-{index:02}")))
                .collect(),
            vec![identity("", "model-00")],
            vec![identity("inventory", " ")],
        ];
        for models in rejected {
            let json = serde_json::to_string(&serde_json::json!({"models": models})).unwrap();
            assert!(
                GetDelegationModelsRequest {
                    models,
                    evaluation_page: None,
                }
                .validate()
                .is_err()
            );
            assert!(matches!(
                pl_agent_tool::typed::decode_json::<GetDelegationModelsRequest>(&json),
                Err(pl_agent_tool::typed::ArgumentError::Decode { path, .. }) if path == "models"
            ));
        }
        assert!(
            GetDelegationModelsRequest {
                models: vec![identity("inventory", "model-00")],
                evaluation_page: None,
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn omitted_evaluation_page_defaults_and_null_is_rejected() {
        let decode = |input: serde_json::Value| {
            pl_agent_tool::typed::decode_json::<GetDelegationModelsRequest>(&input.to_string())
        };
        let models = || serde_json::json!([{"accountId": "inventory", "modelId": "model-00"}]);
        let page = |input: serde_json::Value| {
            decode(input)
                .expect("valid evaluation page")
                .evaluation_page
                .map(|page| page.get())
        };

        // Only an absent field means the default first page; the field itself stays positive.
        assert_eq!(page(serde_json::json!({"models": models()})), None);
        assert_eq!(
            page(serde_json::json!({"models": models(), "evaluationPage": 1})),
            Some(1)
        );
        assert_eq!(
            page(serde_json::json!({"models": models(), "evaluationPage": 20})),
            Some(20)
        );
        for invalid in [
            serde_json::json!(null),
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(1.5),
            serde_json::json!("2"),
            serde_json::json!(4_294_967_296u64),
        ] {
            assert!(
                matches!(
                    decode(serde_json::json!({"models": models(), "evaluationPage": invalid})),
                    Err(pl_agent_tool::typed::ArgumentError::Decode { path, .. })
                        if path == "evaluationPage"
                ),
                "evaluation page {invalid} must be rejected"
            );
        }
    }

    #[test]
    fn batch_schema_describes_the_same_field_and_limits_as_the_tool() {
        let schema = pl_agent_tool::typed::input_schema_for::<GetDelegationModelsRequest>();
        assert_eq!(schema["required"], serde_json::json!(["models"]));
        assert_eq!(schema["properties"]["models"]["minItems"], 1);
        assert_eq!(
            schema["properties"]["models"]["maxItems"],
            DELEGATION_MODEL_DETAILS_MAX
        );
        // The published schema allows integers only, at least 1, and never null.
        assert_eq!(
            schema["properties"]["evaluationPage"]["type"],
            serde_json::json!("integer")
        );
        assert_eq!(schema["properties"]["evaluationPage"]["minimum"], 1);
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .all(|field| field != "evaluationPage")
        );
        assert_eq!(
            schema["$defs"]["GetDelegationModelRequest"]["required"],
            serde_json::json!(["accountId", "modelId"])
        );
    }
}

/// 同一目录快照上的批量详情，结果顺序与输入相同。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationModelDetails {
    pub results: Vec<DelegationModelResult>,
    pub catalog_revision: u64,
}

/// 单项失败保留身份和安全的类型化错误，不丢弃同批其他候选。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DelegationModelResult {
    Found {
        account_id: String,
        model_id: String,
        detail: Box<DelegationModelDetail>,
    },
    Error {
        account_id: String,
        model_id: String,
        error: crate::StudioError,
    },
}

/// 单个账号模型的完整资料与所请求页的评价窗口。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationModelDetail {
    pub account_id: String,
    pub account_name: String,
    /// 该账号有效目录中的模型投影；选模工具通过 officialUsdPrice 单独返回解析价。
    pub descriptor: ModelDescriptor,
    /// 当次批次时点与零 token 基线下的官方 USD 单价；缺失表示未知。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub official_usd_price: Option<ModelPriceQuote>,
    /// 显式提供的选模参考价，仅在没有当前官方报价时返回。与账号实际费率独立。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_usd_per_mtok: Option<ModelUsdRates>,
    /// Source-bearing, component-specific quotes, not an aggregate invocation price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composite_reference_usd_price: Option<DelegationCompositeQuotes>,
    /// 该模型当前是否可作为执行选择；与路由可用性来自同一次准入结果。
    pub available: bool,
    /// 不可用原因（禁用、类型不合格、缺少合法 effort 或连接、缺少凭据等）；
    /// `available` 为真时通常为 `None`。它只解释本地准入，不保证远端健康或额度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    pub billing_kind: BillingKind,
    /// 可追溯选模资料；未核实时为 `None`，不从同名模型补写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<crate::ModelSelectionGuideDto>,
    pub performance: LocalModelPerformanceSummary,
    pub evaluations: AgentEvaluationSummary,
    /// 所请求页的评价正文，至多 [`AGENT_EVALUATION_WINDOW`] 条，按更新时间与稳定身份降序。
    pub recent_evaluations: Vec<AgentEvaluation>,
    /// 该模型在本次请求页之后是否还有更旧的评价页；摘要与页码无关。
    pub has_more_evaluations: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationCompositeRates {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planner: Option<ModelUsdRates>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<ModelUsdRates>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationCompositeQuotes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planner: Option<ModelPriceQuote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<ModelPriceQuote>,
}

/// 本地计费样本的既有性能指标投影。
///
/// 字段精确承接 canonical 模型性能统计，不产生第二套汇总：`tokens_per_second` 以含首字
/// 等待的总响应耗时为分母；首字均值的分母是 `ttft_sample_count` 而不是 `sample_count`，
/// 因此没有首字样本时保持未知。它只描述本机已观察样本，不是供应商承诺，也不参与准入
/// 过滤；样本数为 0 时全部指标未知。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalModelPerformanceSummary {
    /// 参与统计的有效调用样本数。
    pub sample_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_second: Option<f64>,
    /// 已知首字样本的均值；没有首字样本时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_ttft_millis: Option<f64>,
    /// 首字均值的样本数；小于 `sample_count` 表示只有部分样本测到首字。
    pub ttft_sample_count: u64,
    /// 来源统计投影的更新时间；未知为 `None`，不是该模型的样本时间。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
}

/// 评价窗口摘要：只统计最近 [`AGENT_EVALUATION_WINDOW`] 条有效记录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentEvaluationSummary {
    /// 统计窗口大小，固定为 [`AGENT_EVALUATION_WINDOW`]。
    pub window: u32,
    /// 窗口内可评分样本数（`passed`、`failed`）。
    pub rated_samples: u32,
    pub passed: u32,
    pub failed: u32,
    pub not_rated: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_quality: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_instruction_following: Option<f32>,
}

impl Default for AgentEvaluationSummary {
    /// 空窗口摘要：窗口大小固定，样本与均分保持未知（未知不是零分）。
    fn default() -> Self {
        Self {
            window: AGENT_EVALUATION_WINDOW,
            rated_samples: 0,
            passed: 0,
            failed: 0,
            not_rated: 0,
            average_quality: None,
            average_instruction_following: None,
        }
    }
}

/// 独立评价入口与关闭入口使用同一个评价对象。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluateAgentRequest {
    /// Direct child's childId from the accepted terminal report.
    #[schemars(length(min = 1))]
    pub target: String,
    pub evaluation: AgentEvaluationInput,
}

pl_protocol::impl_labeled_enum!(
    DelegationModelCapability,
    "DelegationModelCapability",
    [
        DelegationModelCapability::ToolCalling => "toolCalling",
        DelegationModelCapability::ParallelToolCalls => "parallelToolCalls",
        DelegationModelCapability::Reasoning => "reasoning",
        DelegationModelCapability::ImageInput => "imageInput",
        DelegationModelCapability::AudioInput => "audioInput",
        DelegationModelCapability::VideoInput => "videoInput",
        DelegationModelCapability::FileInput => "fileInput",
        DelegationModelCapability::CustomTools => "customTools",
        DelegationModelCapability::FreeformTools => "freeformTools",
        DelegationModelCapability::WebSearch => "webSearch",
        DelegationModelCapability::Streaming => "streaming",
    ]
);
