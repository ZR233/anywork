use pl_studio_protocol::mode::ThreadModeId;
use pl_studio_protocol::{
    AgentBackend, AttachmentDomain, AttachmentLocationLifetime, AttachmentOriginKind,
    DelegationMode, DelegationPreference, NewThreadModelRoute, StudioAttachmentModality,
    ThreadStatus, ThreadWorkspaceMode,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDirectoryRecord {
    pub session_id: String,
    pub root_agent_id: String,
    pub workspace_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_title: Option<AcpDirectoryTitle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_mode: Option<ThreadModeId>,
    pub workspace_mode: ThreadWorkspaceMode,
    pub delegation_mode: DelegationMode,
    pub delegation_preference: DelegationPreference,
    pub workspace_path: String,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_message_at: Option<i64>,
    #[serde(default)]
    pub archived: bool,
}

impl SessionDirectoryRecord {
    pub fn display_title(&self) -> &str {
        match &self.acp_title {
            Some(AcpDirectoryTitle {
                label: AcpTitleLabel::Alias,
                ..
            })
            | None => &self.title,
            Some(acp) => match &acp.peer {
                Some(AcpPeerTitle::Listed { title })
                | Some(AcpPeerTitle::Pushed { title: Some(title) }) => title,
                Some(AcpPeerTitle::Pushed { title: None }) | None => &self.title,
            },
        }
    }

    pub fn directory_sort_time(&self) -> i64 {
        self.last_user_message_at.unwrap_or(self.created_at)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcpDirectoryTitle {
    pub label: AcpTitleLabel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<AcpPeerTitle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpTitleLabel {
    AwaitingInput,
    Fallback,
    Alias,
    Legacy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "camelCase", deny_unknown_fields)]
pub enum AcpPeerTitle {
    Listed {
        title: String,
    },
    Pushed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentDirectoryRecord {
    pub agent_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    pub thread_id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub backend: AgentBackend,
    pub explicitly_closed: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl AgentDirectoryRecord {
    pub fn native_status(&self) -> Option<ThreadStatus> {
        self.backend.native_status()
    }

    pub fn set_native_status(&mut self, next: ThreadStatus) {
        if let AgentBackend::Native { status, .. } = &mut self.backend {
            *status = next;
        }
    }

    pub fn is_root_agent(&self) -> bool {
        self.parent_agent_id.is_none()
    }

    pub fn frozen_model(&self) -> Option<NewThreadModelRoute> {
        match &self.backend {
            AgentBackend::Native { config, .. } => config.route.clone(),
            AgentBackend::Acp { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentRecord {
    pub id: String,
    pub thread_id: String,
    pub modality: StudioAttachmentModality,
    pub media_type: String,
    pub filename: Option<String>,
    pub storage: AttachmentStorage,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AttachmentStorage {
    /// The user's bytes own the attachment. A prepared image and its UI preview
    /// are independent derivatives, never substitutes for the original file.
    Retained {
        domain: AttachmentDomain,
        original: crate::resource_store::ResourceReference,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        normalized: Option<crate::resource_store::ResourceReference>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<LocationPreviewSnapshot>,
    },
    Snapshot {
        resource_id: String,
        byte_size: u64,
    },
    Location {
        domain: AttachmentDomain,
        locator_id: String,
        byte_size: Option<u64>,
        origin_kind: AttachmentOriginKind,
        lifetime: AttachmentLocationLifetime,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<LocationPreviewSnapshot>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocationPreviewSnapshot {
    pub resource_id: String,
    pub media_type: String,
    pub byte_size: u64,
}

impl AttachmentStorage {
    pub fn byte_size(&self) -> Option<u64> {
        match self {
            Self::Retained { original, .. } => Some(original.byte_len()),
            Self::Snapshot { byte_size, .. } => Some(*byte_size),
            Self::Location { byte_size, .. } => *byte_size,
        }
    }
}

/// A frozen directory read, without any Native execution or history projection.
#[derive(Debug, Clone)]
pub struct DirectoryMember {
    pub session: SessionDirectoryRecord,
    pub agent: AgentDirectoryRecord,
    pub root_thread_id: String,
    pub parent_thread_id: Option<String>,
}

impl DirectoryMember {
    pub fn resolve(
        session: SessionDirectoryRecord,
        agent: AgentDirectoryRecord,
        resolve: impl Fn(&str) -> Option<AgentDirectoryRecord>,
    ) -> anyhow::Result<Self> {
        let root = resolve(&session.root_agent_id)
            .ok_or_else(|| anyhow::anyhow!("directory root Agent is missing"))?;
        anyhow::ensure!(
            root.agent_id == session.root_agent_id
                && root.session_id == session.session_id
                && root.is_root_agent(),
            "directory root identity mismatch"
        );
        anyhow::ensure!(
            !agent.is_root_agent() || agent.agent_id == root.agent_id,
            "directory root membership mismatch"
        );
        let root_thread_id = root.thread_id;
        let parent_thread_id = agent
            .parent_agent_id
            .as_deref()
            .map(|id| {
                let parent = resolve(id)
                    .ok_or_else(|| anyhow::anyhow!("directory parent Agent is missing"))?;
                anyhow::ensure!(
                    parent.session_id == session.session_id && parent.agent_id == id,
                    "directory parent identity mismatch"
                );
                Ok(parent.thread_id)
            })
            .transpose()?;
        anyhow::ensure!(
            session.session_id == agent.session_id,
            "directory session mismatch"
        );
        Ok(Self {
            session,
            agent,
            root_thread_id,
            parent_thread_id,
        })
    }

    pub fn is_native(&self) -> bool {
        matches!(
            self.agent.backend,
            pl_studio_protocol::AgentBackend::Native { .. }
        )
    }
}

/// Product directory status; runtime state is projected from the Thread checkpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryState {
    pub kind: pl_studio_protocol::ThreadStatus,
    pub error: Option<String>,
}
