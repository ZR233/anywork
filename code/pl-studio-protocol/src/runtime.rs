//! Runtime health projections shared by the Studio bridge.
//!
//! Workflow state is intentionally not duplicated here: it is projected from the
//! canonical `AgentWorkingState` into `crate::ThreadRuntimeSnapshot`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioAgentDirectoryEntry {
    pub agent_id: String,
    pub session_id: String,
    /// 所属会话内的父成员；主成员为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    pub thread_id: String,
    pub role: String,
    pub delegation_mode: crate::DelegationMode,
    pub delegation_preference: crate::DelegationPreference,
    pub frozen_model: Option<crate::NewThreadModelRoute>,
    pub task: String,
    pub summary: Option<String>,
    pub activity: StudioAgentActivity,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum StudioAgentActivity {
    Native {
        state: crate::AgentState,
        /// 该成员当前拥有的执行；未装载、无当前执行时为 `None`。
        ///
        /// 它来自会话执行事实，不是 `activeTurn` 的可空投影：准备、等待准入与清理期同样有身份，
        /// 所以列表可以在没有轮次编号时仍给出正确的停止目标。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution: Option<crate::AgentExecution>,
        /// 用户是否可以对这一行发起精确停止。
        ///
        /// 由当前执行、生命周期与显式关闭意图派生；`state` 仍是业务状态，两者不互相推断。
        can_stop: bool,
        /// 该成员存在继续点且尚未被任何操作认领：用户已停止/执行被中断，等待主智能体调度。
        ///
        /// 只表达这一个执行事实，`false` 同时覆盖「从未运行」「正常完成」和「继续已受理」。它是
        /// 目录级轻状态，完整继续点视图仍只在该会话自己的运行时快照里发布。
        awaiting_scheduling: bool,
    },
    Acp {
        /// 目录显式关闭意图；不证明执行或工作树清理完成。
        explicitly_closed: bool,
        /// 仅由持久关闭记录投影，缺失时不推测清理结果。
        #[serde(skip_serializing_if = "Option::is_none")]
        close_status: Option<crate::ThreadStatus>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioLspHealth {
    pub workspaces: Vec<StudioLspWorkspace>,
    pub active_lsp_servers: Vec<String>,
}

/// One physical LSP directory. Project associations are admitted users or an
/// explicit retained probe, not inferred from the path or server identities.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioLspWorkspace {
    pub executor_id: Option<String>,
    pub workspace_root: String,
    pub project_ids: Vec<String>,
    pub servers: Vec<StudioLspServer>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioLspServer {
    pub id: String,
    pub configuration_path: Option<String>,
    pub phase: String,
    pub display_name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub language_ids: Vec<String>,
    pub state: crate::StudioLspServerState,
}

/// The currently published LSP association projection for one Thread.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StudioThreadLspStateSnapshot {
    pub thread_id: String,
    pub revision: u64,
    pub binding_id: Option<String>,
    pub servers: Vec<StudioLspServer>,
}

/// Observable startup milestones before the normal product stream is available.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StudioStartupStage {
    Preparing,
    WaitingForSteps,
    ClosingResources,
    BackingUp,
    Resetting,
    StartingServices,
    OpeningStorage,
    LoadingConfiguration,
    ReadingProjects,
    PreparingResources,
    Ready,
    Failed,
}
