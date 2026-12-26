use any_agent::context::ResourceReference;
use pl_acp::session::schema::{SessionConfigId, SessionConfigOptionValue, SessionModeId};
use pl_protocol::{
    AgentThreadIdentity, DelegationMode, DelegationPreference, NewThreadModelRoute, ThreadId,
};
use serde::{Deserialize, Serialize};

use crate::{ThreadModeId, ThreadWorkspaceMode};

/// Display identity of an explicitly selected Native root session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionReference {
    pub thread_id: String,
    pub title: String,
    pub workspace_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftStartRequest {
    pub thread_id: ThreadId,
    pub workspace_id: String,
    pub expected_revision: u64,
    pub operation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDraft {
    pub identity: AgentThreadIdentity,
    pub revision: u64,
    pub content: SessionDraftContent,
    pub attachments: Vec<DraftAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_start: Option<DraftStartRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftAttachment {
    pub id: String,
    pub filename: String,

    pub resource: ResourceReference,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDraftContent {
    pub workspace_id: Option<String>,
    pub workspace_mode: ThreadWorkspaceMode,
    /// 创建 `worktree` 会话时的起始分支或引用；`local` 与切换项目后不作为状态保留。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_ref: Option<String>,

    pub mode: ThreadModeId,
    pub delegation_mode: Option<DelegationMode>,
    pub delegation_preference: Option<DelegationPreference>,
    pub backend: DraftBackend,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_references: Vec<SessionReference>,
}

impl Default for SessionDraftContent {
    fn default() -> Self {
        Self {
            workspace_id: None,
            workspace_mode: ThreadWorkspaceMode::Local,
            worktree_base_ref: None,
            mode: ThreadModeId::auto(),
            delegation_mode: None,
            delegation_preference: None,
            backend: DraftBackend::Native {
                route: None,
                service_tier: None,
            },
            text: String::new(),
            session_references: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DraftBackend {
    Native {
        route: Option<NewThreadModelRoute>,
        service_tier: Option<String>,
    },
    Acp {
        account_id: String,
        expected_connection_revision: u64,
        selections: Vec<DraftAcpSelection>,

        legacy_mode: Option<SessionModeId>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftAcpSelection {
    pub id: SessionConfigId,

    pub value: SessionConfigOptionValue,
}
