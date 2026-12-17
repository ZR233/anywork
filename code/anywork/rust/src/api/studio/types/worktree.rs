use serde::{Deserialize, Serialize};

use super::BridgeWorktreeInspection;

/// 一个本地分支及它指向的提交。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeBranchInfoDto {
    pub name: String,
    pub commit: String,
    /// 仅当检出点 `HEAD` 正指向该分支时为真。
    pub is_head: bool,
}

/// 仓库的本地分支列表与当前检出点事实。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeRepositoryBranchListingDto {
    /// 未诞生分支保留其名称；detached `HEAD` 为 `None`。
    pub current_branch: Option<String>,
    /// `HEAD` 尚未诞生时为 `None`。
    pub head_commit: Option<String>,
    pub branches: Vec<BridgeBranchInfoDto>,
}

/// 单个会话工作树的当前状态：物理检查结论、Git 事实与归属迁移状态。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeThreadWorktreeStatusDto {
    /// 受管路径的物理检查结论；缺失或身份不符不代表租约事实丢失。
    pub inspection: BridgeWorktreeInspection,
    pub path: String,
    pub repository_root: String,
    /// 创建时选择的起始分支或引用；`None` 表示当时使用仓库 `HEAD`。
    pub base_ref: Option<String>,
    pub base_commit: String,
    pub head_commit: Option<String>,
    /// 当前检出或归档前的具名分支；detached 时为 `None`。
    pub branch_name: Option<String>,
    /// 仅当能够确认检出点状态时给出。
    pub dirty: Option<bool>,
    /// 已修改、未跟踪文件数量（不含忽略内容）。
    pub changed_count: Option<u32>,
    /// 主仓库是否保留该会话的归档恢复快照引用。
    pub has_snapshot: bool,
    /// 旧工作树池的一次性位置迁移状态标签。
    pub migration_state: String,
    /// 租约状态标签，便于界面区分活动、已保留与已清理。
    pub state: String,
}
