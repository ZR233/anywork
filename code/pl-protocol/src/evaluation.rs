//! Shared final evaluation input, persisted record and accepted receipt.

use crate::{DelegationMode, DelegationPreference, NewThreadModelRoute};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub const AGENT_EVALUATION_COMMENT_MAX_CHARS: usize = 300;

/// 任务类别；用于选模参考标注与评价分类，不覆盖真实能力判定。
#[derive(
    Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, ToSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum AgentTaskCategory {
    Reasoning,
    Coding,
    /// 工具调用与多步编排为主的任务。
    Tooling,
    LongContext,
    /// 需要图片、音频或文件输入的任务。
    Multimodal,
    #[default]
    General,
}

crate::impl_labeled_enum!(
    AgentTaskCategory,
    "AgentTaskCategory",
    [
        AgentTaskCategory::Reasoning => "reasoning",
        AgentTaskCategory::Coding => "coding",
        AgentTaskCategory::Tooling => "tooling",
        AgentTaskCategory::LongContext => "longContext",
        AgentTaskCategory::Multimodal => "multimodal",
        AgentTaskCategory::General => "general",
    ]
);

/// 最终任务评价的结果分类。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum AgentEvaluationOutcome {
    Passed,
    Failed,
    /// 无法判断时不参与均分，也不冒充能力结论。
    NotRated,
}

/// 主代理对自己直接 child 的最终评价记录。
///
/// 账号、模型、effort、Profile 与分发策略由宿主从冻结事实写入，不接受调用者指定。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentEvaluation {
    /// 被评价 child 的 Thread 身份。
    pub agent_id: String,
    /// 作为评价者的父 Thread 身份。
    pub parent_agent_id: String,
    /// 创建时冻结的最终模型选择。
    pub model: NewThreadModelRoute,
    pub profile_id: String,
    pub mode: DelegationMode,
    pub preference: DelegationPreference,
    /// 被评价的最终 Turn。
    pub turn_id: String,
    /// 记录版本；首次写入为 1。
    pub revision: u64,
    pub task_category: AgentTaskCategory,
    pub outcome: AgentEvaluationOutcome,
    /// 质量分项，1–5；`notRated` 时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u8>,
    /// 指令遵循分项，1–5；`notRated` 时为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_following: Option<u8>,
    pub comment: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 评价的是已经完成全部跟进工作的最后一轮。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentEvaluationInput {
    /// The turnId in that same report, after all follow-up work has finished.
    #[schemars(length(min = 1))]
    pub expected_turn_id: String,
    /// Use 0 for the first evaluation. Use the receipt's evaluation.revision after rework.
    pub expected_revision: u64,
    pub task_category: AgentTaskCategory,
    pub outcome: AgentEvaluationOutcome,
    /// Integer 1–5 for passed or failed. Omit for notRated.
    #[schemars(range(min = 1, max = 5))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u8>,
    /// Integer 1–5 for passed or failed. Omit for notRated.
    #[schemars(range(min = 1, max = 5))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_following: Option<u8>,
    /// Evidence for the outcome, up to 300 Unicode characters.
    #[schemars(length(min = 1, max = AGENT_EVALUATION_COMMENT_MAX_CHARS))]
    pub comment: String,
}

impl AgentEvaluationInput {
    /// 校验评价输入自身的一致性；授权、Turn 终态与 revision 冲突由拥有者裁决。
    ///
    /// # Errors
    /// 最终轮次或评论为空、评论超长、分项不在 1–5、以及结果与分项不匹配时失败。
    pub fn validate(&self) -> crate::Result<()> {
        if self.expected_turn_id.trim().is_empty() {
            return Err(crate::PureError::Protocol(
                "evaluation requires an expected turn".into(),
            ));
        }
        // 空白只用于判断「是否有正文」，长度按原始正文计数：不能用首尾空白稀释上限。
        if self.comment.trim().is_empty() {
            return Err(crate::PureError::Protocol(
                "evaluation requires a non-empty comment".into(),
            ));
        }
        if self.comment.chars().count() > AGENT_EVALUATION_COMMENT_MAX_CHARS {
            return Err(crate::PureError::Protocol(format!(
                "evaluation comment exceeds {AGENT_EVALUATION_COMMENT_MAX_CHARS} characters"
            )));
        }
        for score in [self.quality, self.instruction_following]
            .into_iter()
            .flatten()
        {
            if !(1..=5).contains(&score) {
                return Err(crate::PureError::Protocol(
                    "evaluation scores must be between 1 and 5".into(),
                ));
            }
        }
        match self.outcome {
            AgentEvaluationOutcome::NotRated => {
                if self.quality.is_some() || self.instruction_following.is_some() {
                    return Err(crate::PureError::Protocol(
                        "notRated evaluation cannot carry scores".into(),
                    ));
                }
            }
            AgentEvaluationOutcome::Passed | AgentEvaluationOutcome::Failed => {
                if self.quality.is_none() || self.instruction_following.is_none() {
                    return Err(crate::PureError::Protocol(
                        "rated evaluation requires quality and instructionFollowing".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// 评价写入的落库后果。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum AgentEvaluationWrite {
    Created,
    Updated,
    /// 同一终态同一内容重复提交：返回原记录，不增加样本或改变排序。
    Unchanged,
}

/// 评价写入收据；成功持久化后才发布。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluateAgentReceipt {
    pub target: String,
    pub write: AgentEvaluationWrite,
    /// 权威记录（含 revision 与时间戳）。
    pub evaluation: AgentEvaluation,
}

crate::impl_labeled_enum!(
    AgentEvaluationOutcome,
    "AgentEvaluationOutcome",
    [
        AgentEvaluationOutcome::Passed => "passed",
        AgentEvaluationOutcome::Failed => "failed",
        AgentEvaluationOutcome::NotRated => "notRated",
    ]
);

crate::impl_labeled_enum!(
    AgentEvaluationWrite,
    "AgentEvaluationWrite",
    [
        AgentEvaluationWrite::Created => "created",
        AgentEvaluationWrite::Updated => "updated",
        AgentEvaluationWrite::Unchanged => "unchanged",
    ]
);
