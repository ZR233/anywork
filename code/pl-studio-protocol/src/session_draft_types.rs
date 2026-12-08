use any_agent::context::ResourceReference;
use pl_acp::session::schema::{SessionConfigId, SessionConfigOptionValue, SessionModeId};
use pl_protocol::{
    AgentThreadIdentity, DelegationMode, DelegationPreference, NewThreadModelRoute, ThreadId,
};
use serde::{Deserialize, Serialize};

use crate::{ThreadModeId, ThreadWorkspaceMode};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftStartRequest {
    #[schema(value_type = String)]
    pub thread_id: ThreadId,
    pub workspace_id: String,
    pub expected_revision: u64,
    pub operation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDraft {
    #[schema(value_type = Object)]
    pub identity: AgentThreadIdentity,
    pub revision: u64,
    pub content: SessionDraftContent,
    pub attachments: Vec<DraftAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_start: Option<DraftStartRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftAttachment {
    pub id: String,
    pub filename: String,
    #[schema(value_type = Object)]
    pub resource: ResourceReference,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDraftContent {
    pub workspace_id: Option<String>,
    pub workspace_mode: ThreadWorkspaceMode,
    #[schema(value_type = String)]
    pub mode: ThreadModeId,
    pub delegation_mode: Option<DelegationMode>,
    pub delegation_preference: Option<DelegationPreference>,
    pub backend: DraftBackend,
    pub text: String,
}

impl Default for SessionDraftContent {
    fn default() -> Self {
        Self {
            workspace_id: None,
            workspace_mode: ThreadWorkspaceMode::Local,
            mode: ThreadModeId::auto(),
            delegation_mode: None,
            delegation_preference: None,
            backend: DraftBackend::Native {
                route: None,
                service_tier: None,
            },
            text: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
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
        #[schema(value_type = Option<String>)]
        legacy_mode: Option<SessionModeId>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftAcpSelection {
    #[schema(value_type = String)]
    pub id: SessionConfigId,
    #[schema(value_type = Object)]
    pub value: SessionConfigOptionValue,
}
