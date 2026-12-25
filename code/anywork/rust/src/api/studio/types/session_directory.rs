//! 会话目录行的 FRB 镜像：typed 身份四元组 + 目录事实。
//!
//! 行身份是 `session_id`/`agent_id`/`parent_agent_id`/`thread_id`；root/child 判定
//! 只读 `parent_agent_id`（主成员为 `None`），不从 ID 前缀或 Native 快照猜测。
//! `backend` 区分 Native 执行事实与 ACP 对端会话引用，不为 ACP 填补 Native 状态。

use serde::{Deserialize, Serialize};

use super::{
    BridgeAgentDirectoryState, BridgeChildInteractionSummary, BridgeDegradedResource,
    BridgeDelegationMode, BridgeDelegationPreference, BridgeFailedResource, BridgeLoadingResource,
    BridgeNewThreadModelRoute, BridgeReadyResource, BridgeRefreshingResource, BridgeStaleResource,
    BridgeStoppedResource, BridgeThreadStatus, BridgeUninitializedResource,
};

/// 成员后端绑定的 FRB 镜像；与 `pl_studio_runtime::AgentBinding` 的 tagged 形状一致。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BridgeAgentBinding {
    Native {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route: Option<BridgeNewThreadModelRoute>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_instructions: Option<String>,
    },
    Acp {
        account_id: String,
    },
}

impl From<pl_studio_runtime::AgentBinding> for BridgeAgentBinding {
    fn from(binding: pl_studio_runtime::AgentBinding) -> Self {
        match binding {
            pl_studio_runtime::AgentBinding::Native(config) => Self::Native {
                route: config.route.map(Into::into),
                system_instructions: config.system_instructions,
            },
            pl_studio_runtime::AgentBinding::Acp(config) => Self::Acp {
                account_id: config.account_id,
            },
        }
    }
}

impl From<BridgeAgentBinding> for pl_studio_runtime::AgentBinding {
    fn from(binding: BridgeAgentBinding) -> Self {
        match binding {
            BridgeAgentBinding::Native {
                route,
                system_instructions,
            } => Self::Native(pl_studio_runtime::NativeAgentConfig {
                route: route.map(Into::into),
                system_instructions,
            }),
            BridgeAgentBinding::Acp { account_id } => {
                Self::Acp(pl_studio_runtime::AcpAgentConfig { account_id })
            }
        }
    }
}

/// Native 后端的配置镜像；目录 owner 决定其投影内容，桥只保留字段。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeNativeAgentConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<BridgeNewThreadModelRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_instructions: Option<String>,
}

/// ACP 对端会话的冻结引用，不携带本机执行状态或连接修订。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAcpSessionReference {
    pub account_id: String,
    pub acp_session_id: String,
    pub cwd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BridgeAgentBackend {
    Native {
        config: BridgeNativeAgentConfig,
        status: BridgeThreadStatus,
    },
    Acp {
        reference: BridgeAcpSessionReference,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeAcpDirectoryActivity {
    Running,
    WaitingInteraction,
    Parked,
    Cancelling,
}

/// 会话目录行的 FRB 镜像（目录 owner 提交切面的轻量行投影）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeSessionDirectoryRow {
    pub session_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    pub thread_id: String,
    pub workspace_id: String,
    pub title: String,
    /// 仅 Native root 拥有完整 Thread Mode ID；child 与 ACP root 为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub delegation_mode: BridgeDelegationMode,
    pub delegation_preference: BridgeDelegationPreference,
    /// Canonical 会话工作区模式：`local` 或 `worktree`。
    pub workspace_mode: String,
    /// Canonical 会话工作区地址。
    pub workspace_path: String,
    /// 成员定义 ID：root 为内置根定义，child 为冻结 Profile ID。
    pub role: String,
    pub backend: BridgeAgentBackend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_activity: Option<BridgeAcpDirectoryActivity>,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_user_message_at: Option<i64>,
    pub archived: bool,
}

impl BridgeSessionDirectoryRow {
    pub fn is_root_row(&self) -> bool {
        self.parent_agent_id.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeSessionAgentsState {
    pub session_id: String,
    pub directory: BridgeAgentDirectoryState,
}

/// One host's pending-child resource; absent values are not committed empty collections.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeChildInteractionsState {
    pub host_thread_id: String,
    pub state: BridgeChildInteractionsResource,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum BridgeChildInteractionsResource {
    Uninitialized(BridgeUninitializedResource),
    Loading(BridgeLoadingResource),
    Ready {
        resource: BridgeReadyResource,
        value: BridgeChildInteractionsData,
    },
    Refreshing {
        resource: BridgeRefreshingResource,
        value: BridgeChildInteractionsData,
    },
    Stale {
        resource: BridgeStaleResource,
        value: BridgeChildInteractionsData,
    },
    Degraded {
        resource: BridgeDegradedResource,
        value: BridgeChildInteractionsData,
    },
    Failed(BridgeFailedResource),
    Stopped(BridgeStoppedResource),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeChildInteractionsData {
    pub items: Vec<BridgeChildInteractionSummary>,
}
