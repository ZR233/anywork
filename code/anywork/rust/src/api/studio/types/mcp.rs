use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BridgeMcpScope {
    Host,
    Ssh {
        #[serde(rename = "sshAlias")]
        ssh_alias: String,
    },
}

impl From<BridgeMcpScope> for pl_studio_runtime::McpScope {
    fn from(value: BridgeMcpScope) -> Self {
        match value {
            BridgeMcpScope::Host => Self::Host,
            BridgeMcpScope::Ssh { ssh_alias } => Self::Ssh { ssh_alias },
        }
    }
}

impl From<pl_studio_runtime::McpScope> for BridgeMcpScope {
    fn from(value: pl_studio_runtime::McpScope) -> Self {
        match value {
            pl_studio_runtime::McpScope::Host => Self::Host,
            pl_studio_runtime::McpScope::Ssh { ssh_alias } => Self::Ssh { ssh_alias },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeMcpDocumentRef {
    pub scope: BridgeMcpScope,
    pub relative_path: String,
}

impl From<BridgeMcpDocumentRef> for pl_studio_runtime::McpDocumentRef {
    fn from(value: BridgeMcpDocumentRef) -> Self {
        Self {
            scope: value.scope.into(),
            relative_path: value.relative_path,
        }
    }
}

impl From<pl_studio_runtime::McpDocumentRef> for BridgeMcpDocumentRef {
    fn from(value: pl_studio_runtime::McpDocumentRef) -> Self {
        Self {
            scope: value.scope.into(),
            relative_path: value.relative_path,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeMcpConfigStatusKind {
    Enabled,
    Disabled,
    ShadowedDisable,
    MissingPrereq,
    InvalidDocument,
}

impl From<pl_studio_runtime::McpConfigStatusKind> for BridgeMcpConfigStatusKind {
    fn from(value: pl_studio_runtime::McpConfigStatusKind) -> Self {
        match value {
            pl_studio_runtime::McpConfigStatusKind::Enabled => Self::Enabled,
            pl_studio_runtime::McpConfigStatusKind::Disabled => Self::Disabled,
            pl_studio_runtime::McpConfigStatusKind::ShadowedDisable => Self::ShadowedDisable,
            pl_studio_runtime::McpConfigStatusKind::MissingPrereq => Self::MissingPrereq,
            pl_studio_runtime::McpConfigStatusKind::InvalidDocument => Self::InvalidDocument,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeMcpEffectiveSource {
    HostServer,
    HostBuiltin,
    InheritedHostServer,
    InheritedHostBuiltin,
    SshOverrideServer,
    SshOverrideBuiltin,
    SshDisabledTombstone,
    InvalidFile,
}

impl From<pl_studio_runtime::McpEffectiveSource> for BridgeMcpEffectiveSource {
    fn from(value: pl_studio_runtime::McpEffectiveSource) -> Self {
        match value {
            pl_studio_runtime::McpEffectiveSource::HostServer => Self::HostServer,
            pl_studio_runtime::McpEffectiveSource::HostBuiltin => Self::HostBuiltin,
            pl_studio_runtime::McpEffectiveSource::InheritedHostServer => Self::InheritedHostServer,
            pl_studio_runtime::McpEffectiveSource::InheritedHostBuiltin => {
                Self::InheritedHostBuiltin
            }
            pl_studio_runtime::McpEffectiveSource::SshOverrideServer => Self::SshOverrideServer,
            pl_studio_runtime::McpEffectiveSource::SshOverrideBuiltin => Self::SshOverrideBuiltin,
            pl_studio_runtime::McpEffectiveSource::SshDisabledTombstone => {
                Self::SshDisabledTombstone
            }
            pl_studio_runtime::McpEffectiveSource::InvalidFile => Self::InvalidFile,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BridgeMcpExecutionLocation {
    HostLocal,
    HostRemoteStreamableHttp,
    SshRemote {
        #[serde(rename = "sshAlias")]
        ssh_alias: String,
    },
    SshRemoteStreamableHttp {
        #[serde(rename = "sshAlias")]
        ssh_alias: String,
    },
}

impl From<pl_studio_runtime::McpExecutionLocation> for BridgeMcpExecutionLocation {
    fn from(value: pl_studio_runtime::McpExecutionLocation) -> Self {
        match value {
            pl_studio_runtime::McpExecutionLocation::HostLocal => Self::HostLocal,
            pl_studio_runtime::McpExecutionLocation::HostRemoteStreamableHttp => {
                Self::HostRemoteStreamableHttp
            }
            pl_studio_runtime::McpExecutionLocation::SshRemote { ssh_alias } => {
                Self::SshRemote { ssh_alias }
            }
            pl_studio_runtime::McpExecutionLocation::SshRemoteStreamableHttp { ssh_alias } => {
                Self::SshRemoteStreamableHttp { ssh_alias }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeMcpCatalogEntry {
    pub id: String,
    pub document: Option<BridgeMcpDocumentRef>,
    pub config_status: BridgeMcpConfigStatusKind,
    pub effective_source: BridgeMcpEffectiveSource,
    pub execution_location: Option<BridgeMcpExecutionLocation>,
    pub transport: Option<String>,
    pub endpoint_summary: Option<String>,
    pub built_in: bool,
    pub inherited_from_host: bool,
    pub overridden_in_scope: bool,
    pub can_override_in_ssh: bool,
    pub can_disable_in_ssh: bool,
    pub can_restore_inheritance: bool,
    pub message: Option<String>,
}

impl From<pl_studio_runtime::McpCatalogEntry> for BridgeMcpCatalogEntry {
    fn from(value: pl_studio_runtime::McpCatalogEntry) -> Self {
        Self {
            id: value.id,
            document: value.document.map(Into::into),
            config_status: value.config_status.into(),
            effective_source: value.effective_source.into(),
            execution_location: value.execution_location.map(Into::into),
            transport: value.transport,
            endpoint_summary: value.endpoint_summary,
            built_in: value.built_in,
            inherited_from_host: value.inherited_from_host,
            overridden_in_scope: value.overridden_in_scope,
            can_override_in_ssh: value.can_override_in_ssh,
            can_disable_in_ssh: value.can_disable_in_ssh,
            can_restore_inheritance: value.can_restore_inheritance,
            message: value.message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeMcpDocumentDiagnostic {
    pub document: BridgeMcpDocumentRef,
    pub id: Option<String>,
    pub code: String,
    pub message: String,
}

impl From<pl_studio_runtime::McpDocumentDiagnostic> for BridgeMcpDocumentDiagnostic {
    fn from(value: pl_studio_runtime::McpDocumentDiagnostic) -> Self {
        Self {
            document: value.document.into(),
            id: value.id,
            code: value.code,
            message: value.message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeMcpCatalogSnapshot {
    pub scope: BridgeMcpScope,
    pub revision: u64,
    pub entries: Vec<BridgeMcpCatalogEntry>,
    pub diagnostics: Vec<BridgeMcpDocumentDiagnostic>,
}

impl From<pl_studio_runtime::McpCatalogSnapshot> for BridgeMcpCatalogSnapshot {
    fn from(value: pl_studio_runtime::McpCatalogSnapshot) -> Self {
        Self {
            scope: value.scope.into(),
            revision: value.revision,
            entries: value.entries.into_iter().map(Into::into).collect(),
            diagnostics: value.diagnostics.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeMcpDocumentContent {
    pub document: BridgeMcpDocumentRef,
    pub id: Option<String>,
    pub revision: u64,
    pub raw_toml: String,
    pub diagnostic: Option<BridgeMcpDocumentDiagnostic>,
}

impl From<pl_studio_runtime::McpDocumentContent> for BridgeMcpDocumentContent {
    fn from(value: pl_studio_runtime::McpDocumentContent) -> Self {
        Self {
            document: value.document.into(),
            id: value.id,
            revision: value.revision,
            raw_toml: value.raw_toml,
            diagnostic: value.diagnostic.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCreateMcpDocumentInput {
    pub scope: BridgeMcpScope,
    pub id: String,
    pub raw_toml: String,
}

impl From<BridgeCreateMcpDocumentInput> for pl_studio_runtime::CreateMcpDocumentRequest {
    fn from(value: BridgeCreateMcpDocumentInput) -> Self {
        Self {
            scope: value.scope.into(),
            id: value.id,
            raw_toml: value.raw_toml,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeUpdateMcpDocumentInput {
    pub document: BridgeMcpDocumentRef,
    pub expected_revision: u64,
    pub raw_toml: String,
}

impl From<BridgeUpdateMcpDocumentInput> for pl_studio_runtime::UpdateMcpDocumentRequest {
    fn from(value: BridgeUpdateMcpDocumentInput) -> Self {
        Self {
            document: value.document.into(),
            expected_revision: value.expected_revision,
            raw_toml: value.raw_toml,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDeleteMcpDocumentInput {
    pub document: BridgeMcpDocumentRef,
    pub expected_revision: u64,
}

impl From<BridgeDeleteMcpDocumentInput> for pl_studio_runtime::DeleteMcpDocumentRequest {
    fn from(value: BridgeDeleteMcpDocumentInput) -> Self {
        Self {
            document: value.document.into(),
            expected_revision: value.expected_revision,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeMcpDocumentCommitReceipt {
    pub document: Option<BridgeMcpDocumentRef>,
    pub revision: u64,
    pub snapshot: BridgeMcpCatalogSnapshot,
}

impl From<pl_studio_runtime::McpDocumentCommitReceipt> for BridgeMcpDocumentCommitReceipt {
    fn from(value: pl_studio_runtime::McpDocumentCommitReceipt) -> Self {
        Self {
            document: value.document.map(Into::into),
            revision: value.revision,
            snapshot: value.snapshot.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeThreadMcpLifecycleKind {
    Connecting,
    Available,
    Unavailable,
    Unsupported,
    ShuttingDown,
}

impl From<pl_studio_runtime::ThreadMcpLifecycleKind> for BridgeThreadMcpLifecycleKind {
    fn from(value: pl_studio_runtime::ThreadMcpLifecycleKind) -> Self {
        match value {
            pl_studio_runtime::ThreadMcpLifecycleKind::Connecting => Self::Connecting,
            pl_studio_runtime::ThreadMcpLifecycleKind::Available => Self::Available,
            pl_studio_runtime::ThreadMcpLifecycleKind::Unavailable => Self::Unavailable,
            pl_studio_runtime::ThreadMcpLifecycleKind::Unsupported => Self::Unsupported,
            pl_studio_runtime::ThreadMcpLifecycleKind::ShuttingDown => Self::ShuttingDown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeThreadMcpServerState {
    pub id: String,
    pub effective_source: BridgeMcpEffectiveSource,
    pub execution_location: BridgeMcpExecutionLocation,
    pub transport: String,
    pub endpoint_summary: String,
    pub built_in: bool,
    pub lifecycle: BridgeThreadMcpLifecycleKind,
    pub tool_count: Option<u64>,
    pub message: Option<String>,
    pub last_checked_at: Option<i64>,
}

impl From<pl_studio_runtime::ThreadMcpServerState> for BridgeThreadMcpServerState {
    fn from(value: pl_studio_runtime::ThreadMcpServerState) -> Self {
        Self {
            id: value.id,
            effective_source: value.effective_source.into(),
            execution_location: value.execution_location.into(),
            transport: value.transport,
            endpoint_summary: value.endpoint_summary,
            built_in: value.built_in,
            lifecycle: value.lifecycle.into(),
            tool_count: value.tool_count.and_then(|count| u64::try_from(count).ok()),
            message: value.message,
            last_checked_at: value.last_checked_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeThreadMcpStateSnapshot {
    pub thread_id: String,
    pub scope: BridgeMcpScope,
    pub generation: u64,
    pub active: bool,
    pub servers: Vec<BridgeThreadMcpServerState>,
}

impl From<pl_studio_runtime::ThreadMcpStateSnapshot> for BridgeThreadMcpStateSnapshot {
    fn from(value: pl_studio_runtime::ThreadMcpStateSnapshot) -> Self {
        Self {
            thread_id: value.thread_id,
            scope: value.scope.into(),
            generation: value.generation,
            active: value.active,
            servers: value.servers.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeReconnectThreadMcpInput {
    pub thread_id: String,
    pub server_id: Option<String>,
}

impl From<BridgeReconnectThreadMcpInput> for pl_studio_runtime::ReconnectThreadMcpRequest {
    fn from(value: BridgeReconnectThreadMcpInput) -> Self {
        Self {
            thread_id: value.thread_id,
            server_id: value.server_id,
        }
    }
}

#[derive(Debug, Clone)]
pub enum BridgeComputerUseDetection {
    Unsupported,
    NotFound,
    Disabled,
    Configured { command: String, version: String },
}

#[derive(Debug, Clone)]
pub struct BridgeMcpForm {
    pub id: String,
    pub kind: String,
    pub enabled: bool,
    pub required: bool,
    pub transport: String,
    pub endpoint: String,
    pub args: Vec<String>,
    pub variables: std::collections::HashMap<String, String>,
    pub cwd: Option<String>,
    pub bearer_token_env_var: Option<String>,
    pub startup_mode: String,
    pub startup_timeout: Option<String>,
    pub tool_timeout: Option<String>,
    pub enabled_tools: Option<Vec<String>>,
    pub disabled_tools: Vec<String>,
}

pub struct BridgeMcpDraft {
    pub source: String,
    pub form: BridgeMcpForm,
}
