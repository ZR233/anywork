use crate::{ObservedResource, SessionDirectoryRow};
use serde::{Deserialize, Serialize};

use crate::{
    PersistenceStateSnapshot, SkillsStateSnapshot, StudioAgentDirectoryEntry, StudioLspHealth,
    StudioRecoveryIssue, WorkspaceRecord,
};

/// A member directory committed for one SessionId.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioSessionAgentsState {
    pub session_id: String,
    pub directory: StudioAgentDirectoryState,
}

/// 一个根会话当前可见的直接 child 待决交互集合。
///
/// revision 属于该 host 的集合领域，与 Thread commit sequence、interaction revision 和
/// transport sequence 相互独立。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioChildInteractionsState {
    pub host_thread_id: String,
    pub state: ObservedResource<Vec<crate::ChildInteractionSummary>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioProjectDirectoryState {
    pub state: ObservedResource<StudioProjectDirectoryData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioProjectDirectoryData {
    pub projects: Vec<WorkspaceRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioThreadDirectoryState {
    pub state: ObservedResource<StudioThreadDirectoryData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioThreadDirectoryData {
    pub rows: Vec<SessionDirectoryRow>,
}

/// Thread directory 增量事件 payload：由常驻内存目录索引派生，不再携带全量列表。
///
/// `upserted` 按成员身份原位替换，`removed` 携带已归档/删除的成员 Thread id；
/// 未加载进分页窗口的增量由消费端忽略。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioThreadDirectoryDelta {
    pub revision: u64,
    pub updated_at: i64,
    pub upserted: Vec<SessionDirectoryRow>,
    pub removed: Vec<String>,
}

/// Thread directory 的 keyset 分页页（按 `updatedAt` 倒序、id 倒序）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioThreadDirectoryPage {
    pub state: ObservedResource<StudioThreadDirectoryPageData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioThreadDirectoryPageData {
    pub rows: Vec<SessionDirectoryRow>,
    /// `None` 表示没有更旧的页。
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioAgentDirectoryState {
    pub state: ObservedResource<StudioAgentDirectoryData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioAgentDirectoryData {
    pub agents: Vec<StudioAgentDirectoryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioSettingsConfigStateSnapshot {
    pub state: ObservedResource<crate::SettingsConfigSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioModelCatalogStateSnapshot {
    pub state: ObservedResource<crate::ModelCatalogSnapshot>,
}

/// 一个根会话的作用域费用事实，修订只在同一所有者纪元内比较。
///
/// `cost == None` 表示没有费用材料。真实零值、未知和不完整账目由费用覆盖状态表达。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioSessionCostsState {
    /// The historical wire field rootThreadId carries the SessionId.
    pub root_thread_id: String,
    pub revision: u64,
    pub updated_at: i64,
    #[serde(default)]
    pub statistics_pending: bool,
    #[serde(default)]
    pub statistics_gap: bool,
    #[serde(default)]
    pub read_failed: bool,
    pub cost: Option<StudioSessionCostSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<StudioSessionCostsSource>,
}

/// Authoritative cuts underlying the compatible scalar costs revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioSessionCostsSource {
    pub owner_epoch: String,
    pub session_id: Option<String>,
    pub archived: bool,
    pub ledger_revision: u64,
    pub directory_revision: u64,
    pub admitted_ticket: u64,
    pub processed_ticket: u64,
    pub writer_status_revision: u64,
}

/// 进程级持久化队列快照：协调器真实观测值加上发布 revision 与时间戳基线。
///
/// `updated_at` 是本次发布的时间基线；本地展示"最老待保存年龄"由该基线与 payload
/// 携带的现有 age 字段共同表达，不驱动每秒事件或轮询。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioPersistenceQueueStateSnapshot {
    pub revision: u64,
    pub updated_at: i64,
    pub queue: crate::PersistenceQueueSnapshot,
}

/// 配置级 Agent Profiles 的 canonical 资源快照（完整配置与逐文件诊断）。
///
/// 由配置 owner 持有；与运行期 Agent directory 是两个领域，互不替代。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioAgentProfilesStateSnapshot {
    pub state: ObservedResource<StudioAgentProfilesData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioAgentProfilesData {
    pub profiles: Vec<crate::AgentProfile>,
    pub diagnostics: Vec<StudioAgentProfileDiagnostic>,
}

/// 单个 Profile 文件的诊断；只排除对应 Profile，不阻断其余配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioAgentProfileDiagnostic {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioSessionCostSnapshot {
    /// The historical wire field rootThreadId carries the SessionId.
    pub root_thread_id: String,
    pub purpose_costs: Vec<StudioPurposeCostSnapshot>,
    pub costs: crate::CostSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioPurposeCostSnapshot {
    pub purpose: Option<String>,
    pub costs: crate::CostSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioRecoveryStateSnapshot {
    pub state: ObservedResource<Vec<StudioRecoveryIssue>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioLspStateSnapshot {
    pub state: ObservedResource<StudioLspHealth>,
}

/// Transport-neutral published Skills state with an owned catalog payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioSkillsStateSnapshot {
    pub workspace_id: String,
    pub state: ObservedResource<StudioSkillsStateData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioSkillsStateData {
    pub config_fingerprint: String,
    pub catalog_revision: u64,
    pub catalog: pl_tool::skill::SkillCatalog,
}

impl From<SkillsStateSnapshot> for StudioSkillsStateSnapshot {
    fn from(value: SkillsStateSnapshot) -> Self {
        Self {
            workspace_id: value.workspace_id,
            state: value.state.map(|data| StudioSkillsStateData {
                config_fingerprint: data.config_fingerprint,
                catalog_revision: data.catalog_revision,
                catalog: data.catalog.snapshot().clone(),
            }),
        }
    }
}

/// Startup facts used by the embedded desktop transport.
pub struct StudioBootstrapSnapshot {
    pub owner_epoch: String,
    pub runtime: crate::StudioRuntimeSnapshot,
    pub project_directory: StudioProjectDirectoryState,
    pub thread_directory: StudioThreadDirectoryPage,
    pub settings_config: StudioSettingsConfigStateSnapshot,
    pub recovery: StudioRecoveryStateSnapshot,
    pub persistence: PersistenceStateSnapshot,
}
