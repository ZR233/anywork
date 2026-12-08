//! Catalog TOML 的冻结历史 DTO 与 8→9 类型迁移链。
//!
//! 历史条目的嵌套 enum / 冻结路由使用本模块的 wire 形状，不借用会演进的
//! `pl_protocol` 类型。库链输出最新冻结文件 DTO [`CatalogV9`]；owner 再
//! `TryFrom` 为运行期 [`super::CatalogDocument`]。早于 v8 的历史文件 fail-closed
//! 拒绝并保留原件。

use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Result, ensure};
use pl_studio_protocol::mode::ThreadModeId;
use pl_studio_protocol::{
    AcpSessionReference, AgentBackend, DelegationMode, DelegationPreference, NativeAgentConfig,
    NewThreadModelRoute, ThreadStatus, ThreadWorkspaceMode,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use version_migrate::{IntoDomain, MigratesTo, Migrator, Versioned};

use super::{CatalogDocument, validation::validate};
use crate::records::{
    AcpDirectoryTitle, AcpPeerTitle, AcpTitleLabel, AgentDirectoryRecord, SessionDirectoryRecord,
};
use crate::toml_schema::{self, LoadedDocument};

pub const ENTITY: &str = "catalog";
pub const SCHEMA_KEY: &str = "schemaVersion";

pub fn current_version() -> Result<u32> {
    toml_schema::integer_version(CatalogV9::VERSION)
        .map_err(|error| toml_schema::chain_error(ENTITY, error))
}

fn migrator() -> Result<&'static Migrator> {
    static MIGRATOR: OnceLock<Migrator> = OnceLock::new();
    if let Some(migrator) = MIGRATOR.get() {
        return Ok(migrator);
    }
    let mut migrator = Migrator::new();
    migrator
        .register(
            Migrator::define(ENTITY)
                .with_keys(SCHEMA_KEY, "data")
                .from::<CatalogV8>()
                .step::<CatalogV9>()
                .into::<CatalogV9>(),
        )
        .map_err(|error| toml_schema::chain_error(ENTITY, error))?;
    Ok(MIGRATOR.get_or_init(|| migrator))
}

pub fn load_document(path: &Path, content: &str) -> Result<LoadedDocument<CatalogDocument>> {
    let target = current_version()?;
    let value = toml_schema::parse(path, content, ENTITY, target)?;
    let source = toml_schema::integer_header(&value, SCHEMA_KEY);
    if source == Some(target) {
        let current: CatalogV9 =
            toml_schema::decode_current_table(path, value, ENTITY, SCHEMA_KEY)?;
        return finish_loaded(path, current, target, target, false);
    }
    let loaded = toml_schema::load_table::<CatalogV8, CatalogV9>(
        path,
        value,
        migrator()?,
        ENTITY,
        SCHEMA_KEY,
    )?;
    finish_loaded(
        path,
        loaded.document,
        loaded.source_version,
        target,
        loaded.migrated,
    )
}

fn finish_loaded(
    path: &Path,
    document: CatalogV9,
    source_version: u32,
    target: u32,
    migrated: bool,
) -> Result<LoadedDocument<CatalogDocument>> {
    let document = CatalogDocument::try_from(document).map_err(|error| {
        toml_schema::migration_error(
            path,
            ENTITY,
            Some(source_version),
            target,
            "construct",
            error,
        )
    })?;
    validate(&document).map_err(|error| {
        toml_schema::migration_error(
            path,
            ENTITY,
            Some(source_version),
            target,
            "validate",
            error,
        )
    })?;
    Ok(LoadedDocument {
        document,
        source_version,
        migrated,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CatalogAgentV7 {
    agent_id: String,
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_agent_id: Option<String>,
    thread_id: String,
    role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    backend: FrozenBackendV7,
    explicitly_closed: bool,
    created_at: i64,
    updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Versioned)]
#[versioned(version = "8.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CatalogV8 {
    revision: u64,
    sessions: Vec<CatalogSessionV8>,
    agents: Vec<CatalogAgentV7>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Versioned)]
#[versioned(version = "9.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CatalogV9 {
    revision: u64,
    sessions: Vec<CatalogSessionV8>,
    agents: Vec<CatalogAgentV9>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CatalogAgentV9 {
    agent_id: String,
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_agent_id: Option<String>,
    thread_id: String,
    role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    backend: FrozenBackendV9,
    explicitly_closed: bool,
    created_at: i64,
    updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum FrozenBackendV9 {
    Native {
        config: FrozenNativeConfigV7,
        status: FrozenThreadStatusV9,
    },
    Acp {
        reference: FrozenAcpReferenceV7,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CatalogSessionV8 {
    session_id: String,
    root_agent_id: String,
    workspace_id: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    acp_title: Option<FrozenAcpDirectoryTitleV8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_mode: Option<FrozenModeId>,
    workspace_mode: FrozenWorkspaceMode,
    delegation_mode: FrozenDelegationMode,
    delegation_preference: FrozenDelegationPreference,
    workspace_path: String,
    created_at: i64,
    updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_user_message_at: Option<i64>,
    archived: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FrozenAcpDirectoryTitleV8 {
    label: FrozenAcpTitleLabelV8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peer: Option<FrozenAcpPeerTitleV8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FrozenAcpTitleLabelV8 {
    AwaitingInput,
    Fallback,
    Alias,
    Legacy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "camelCase", deny_unknown_fields)]
enum FrozenAcpPeerTitleV8 {
    Listed {
        title: String,
    },
    Pushed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum FrozenBackendV7 {
    Native {
        config: FrozenNativeConfigV7,
        status: FrozenThreadStatus,
    },
    Acp {
        reference: FrozenAcpReferenceV7,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FrozenNativeConfigV7 {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route: Option<FrozenModelRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FrozenAcpReferenceV7 {
    account_id: String,
    acp_session_id: String,
    cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FrozenModeId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FrozenWorkspaceMode {
    Local,
    Worktree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FrozenThreadStatus {
    Idle,
    Queued,
    Running,
    WaitingTool,
    WaitingInteraction,
    Cancelling,
    Closing,
    Closed,
    Faulted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FrozenThreadStatusV9 {
    Idle,
    Queued,
    Running,
    WaitingInteraction,
    Cancelling,
    Closing,
    Closed,
    CloseFailed,
    Faulted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FrozenDelegationMode {
    Profile,
    Automatic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FrozenDelegationPreference {
    Economy,
    Balanced,
    Fast,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FrozenModelRoute {
    account_id: String,
    model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
}

impl Serialize for FrozenModeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for FrozenModeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let canonical = String::deserialize(deserializer)?;
        parse_frozen_mode_id(canonical).map_err(serde::de::Error::custom)
    }
}

fn parse_frozen_mode_id(canonical: String) -> Result<FrozenModeId, String> {
    let name = canonical.strip_prefix("mode.").unwrap_or_default();
    if name.is_empty()
        || canonical.len() > 64
        || !name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
    {
        return Err(format!("invalid catalog mode {canonical}"));
    }
    Ok(FrozenModeId(canonical))
}

impl FrozenWorkspaceMode {
    fn current(self) -> ThreadWorkspaceMode {
        match self {
            Self::Local => ThreadWorkspaceMode::Local,
            Self::Worktree => ThreadWorkspaceMode::Worktree,
        }
    }
}

impl FrozenThreadStatus {
    fn migrate_v9(self) -> FrozenThreadStatusV9 {
        match self {
            Self::Idle => FrozenThreadStatusV9::Idle,
            Self::Queued => FrozenThreadStatusV9::Queued,
            Self::Running | Self::WaitingTool => FrozenThreadStatusV9::Running,
            Self::WaitingInteraction => FrozenThreadStatusV9::WaitingInteraction,
            Self::Cancelling => FrozenThreadStatusV9::Cancelling,
            Self::Closing => FrozenThreadStatusV9::Closing,
            Self::Closed => FrozenThreadStatusV9::Closed,
            Self::Faulted => FrozenThreadStatusV9::Faulted,
        }
    }
}

impl FrozenThreadStatusV9 {
    fn current(self) -> ThreadStatus {
        match self {
            Self::Idle => ThreadStatus::Idle,
            Self::Queued => ThreadStatus::Queued,
            Self::Running => ThreadStatus::Running,
            Self::WaitingInteraction => ThreadStatus::WaitingInteraction,
            Self::Cancelling => ThreadStatus::Cancelling,
            Self::Closing => ThreadStatus::Closing,
            Self::Closed => ThreadStatus::Closed,
            Self::CloseFailed => ThreadStatus::CloseFailed,
            Self::Faulted => ThreadStatus::Faulted,
        }
    }
}

impl FrozenDelegationMode {
    fn current(self) -> DelegationMode {
        match self {
            Self::Profile => DelegationMode::Profile,
            Self::Automatic => DelegationMode::Automatic,
        }
    }
}

impl FrozenDelegationPreference {
    fn current(self) -> DelegationPreference {
        match self {
            Self::Economy => DelegationPreference::Economy,
            Self::Balanced => DelegationPreference::Balanced,
            Self::Fast => DelegationPreference::Fast,
        }
    }
}

impl FrozenModelRoute {
    fn current(self) -> NewThreadModelRoute {
        NewThreadModelRoute {
            account_id: self.account_id,
            model_id: self.model_id,
            effort: self.effort,
        }
    }
}

impl MigratesTo<CatalogV9> for CatalogV8 {
    fn migrate(self) -> CatalogV9 {
        CatalogV9 {
            revision: self.revision,
            sessions: self.sessions,
            agents: self
                .agents
                .into_iter()
                .map(|agent| CatalogAgentV9 {
                    agent_id: agent.agent_id,
                    session_id: agent.session_id,
                    parent_agent_id: agent.parent_agent_id,
                    thread_id: agent.thread_id,
                    role: agent.role,
                    title: agent.title,
                    backend: match agent.backend {
                        FrozenBackendV7::Native { config, status } => FrozenBackendV9::Native {
                            config,
                            status: status.migrate_v9(),
                        },
                        FrozenBackendV7::Acp { reference } => FrozenBackendV9::Acp { reference },
                    },
                    explicitly_closed: agent.explicitly_closed,
                    created_at: agent.created_at,
                    updated_at: agent.updated_at,
                })
                .collect(),
        }
    }
}

impl IntoDomain<CatalogV9> for CatalogV9 {
    fn into_domain(self) -> CatalogV9 {
        self
    }
}

impl TryFrom<CatalogV9> for CatalogDocument {
    type Error = anyhow::Error;

    fn try_from(document: CatalogV9) -> Result<Self> {
        Ok(Self {
            revision: document.revision,
            sessions: document
                .sessions
                .into_iter()
                .map(SessionDirectoryRecord::try_from)
                .collect::<Result<Vec<_>>>()?,
            agents: document
                .agents
                .into_iter()
                .map(AgentDirectoryRecord::try_from)
                .collect::<Result<Vec<_>>>()?,
        })
    }
}

impl TryFrom<CatalogSessionV8> for SessionDirectoryRecord {
    type Error = anyhow::Error;

    fn try_from(session: CatalogSessionV8) -> Result<Self> {
        Ok(Self {
            session_id: session.session_id,
            root_agent_id: session.root_agent_id,
            workspace_id: session.workspace_id,
            title: session.title,
            acp_title: session.acp_title.map(|acp| AcpDirectoryTitle {
                label: match acp.label {
                    FrozenAcpTitleLabelV8::AwaitingInput => AcpTitleLabel::AwaitingInput,
                    FrozenAcpTitleLabelV8::Fallback => AcpTitleLabel::Fallback,
                    FrozenAcpTitleLabelV8::Alias => AcpTitleLabel::Alias,
                    FrozenAcpTitleLabelV8::Legacy => AcpTitleLabel::Legacy,
                },
                peer: acp.peer.map(|peer| match peer {
                    FrozenAcpPeerTitleV8::Listed { title } => AcpPeerTitle::Listed { title },
                    FrozenAcpPeerTitleV8::Pushed { title } => AcpPeerTitle::Pushed { title },
                }),
            }),
            native_mode: session
                .native_mode
                .map(|mode| ThreadModeId::new(mode.0))
                .transpose()?,
            workspace_mode: session.workspace_mode.current(),
            delegation_mode: session.delegation_mode.current(),
            delegation_preference: session.delegation_preference.current(),
            workspace_path: session.workspace_path,
            created_at: session.created_at,
            updated_at: session.updated_at,
            last_user_message_at: session.last_user_message_at,
            archived: session.archived,
        })
    }
}

impl TryFrom<CatalogAgentV9> for AgentDirectoryRecord {
    type Error = anyhow::Error;

    fn try_from(agent: CatalogAgentV9) -> Result<Self> {
        Ok(Self {
            agent_id: agent.agent_id,
            session_id: agent.session_id,
            parent_agent_id: agent.parent_agent_id,
            thread_id: agent.thread_id,
            role: agent.role,
            title: agent.title,
            backend: match agent.backend {
                FrozenBackendV9::Native { config, status } => AgentBackend::Native {
                    config: NativeAgentConfig {
                        route: config.route.map(FrozenModelRoute::current),
                        system_instructions: None,
                    },
                    status: status.current(),
                },
                FrozenBackendV9::Acp { reference } => {
                    ensure!(
                        !reference.account_id.trim().is_empty()
                            && !reference.acp_session_id.trim().is_empty()
                            && !reference.cwd.trim().is_empty(),
                        "Studio catalog ACP reference is incomplete"
                    );
                    AgentBackend::Acp {
                        reference: AcpSessionReference {
                            account_id: reference.account_id,
                            acp_session_id: reference.acp_session_id,
                            cwd: reference.cwd,
                        },
                    }
                }
            },
            explicitly_closed: agent.explicitly_closed,
            created_at: agent.created_at,
            updated_at: agent.updated_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toml_schema::DocumentMigrationFailed;

    fn v8_document() -> CatalogV8 {
        CatalogV8 {
            revision: 7,
            sessions: vec![CatalogSessionV8 {
                session_id: "session-a".into(),
                root_agent_id: "agent-root".into(),
                workspace_id: "project-a".into(),
                title: "Root".into(),
                acp_title: None,
                native_mode: Some(FrozenModeId("mode.auto".into())),
                workspace_mode: FrozenWorkspaceMode::Local,
                delegation_mode: FrozenDelegationMode::Profile,
                delegation_preference: FrozenDelegationPreference::Balanced,
                workspace_path: "/tmp/a".into(),
                created_at: 1,
                updated_at: 2,
                last_user_message_at: None,
                archived: false,
            }],
            agents: vec![
                CatalogAgentV7 {
                    agent_id: "agent-root".into(),
                    session_id: "session-a".into(),
                    parent_agent_id: None,
                    thread_id: "thread-root".into(),
                    role: "root".into(),
                    title: None,
                    backend: FrozenBackendV7::Native {
                        config: FrozenNativeConfigV7 { route: None },
                        status: FrozenThreadStatus::Idle,
                    },
                    explicitly_closed: false,
                    created_at: 1,
                    updated_at: 2,
                },
                CatalogAgentV7 {
                    agent_id: "agent-child".into(),
                    session_id: "session-a".into(),
                    parent_agent_id: Some("agent-root".into()),
                    thread_id: "thread-child".into(),
                    role: "worker".into(),
                    title: Some("Child".into()),
                    backend: FrozenBackendV7::Native {
                        config: FrozenNativeConfigV7 { route: None },
                        status: FrozenThreadStatus::WaitingTool,
                    },
                    explicitly_closed: false,
                    created_at: 1,
                    updated_at: 2,
                },
            ],
        }
    }

    #[test]
    fn v8_migrates_waiting_tool_to_running_and_v9_accepts_close_failed() {
        let v8 = v8_document();
        let encoded_v8 = toml_schema::encode(&v8, SCHEMA_KEY).expect("V8 bytes");
        let loaded = load_document(Path::new("catalog.toml"), &encoded_v8).expect("upgrade V8");
        assert!(loaded.migrated);
        assert_eq!(loaded.source_version, 8);
        assert_eq!(
            loaded.document.agents[0].native_status(),
            Some(ThreadStatus::Idle)
        );
        assert_eq!(
            loaded.document.agents[1].native_status(),
            Some(ThreadStatus::Running)
        );

        let mut v9: CatalogV9 = v8.migrate();
        v9.agents[1].backend = FrozenBackendV9::Native {
            config: FrozenNativeConfigV7 { route: None },
            status: FrozenThreadStatusV9::CloseFailed,
        };
        let encoded_v9 = toml_schema::encode(&v9, SCHEMA_KEY).expect("V9 bytes");
        let loaded_v9 = load_document(Path::new("catalog.toml"), &encoded_v9).expect("load V9");
        assert!(!loaded_v9.migrated);
        assert_eq!(loaded_v9.source_version, 9);
        assert_eq!(
            loaded_v9.document.agents[1].native_status(),
            Some(ThreadStatus::CloseFailed)
        );
    }

    #[test]
    fn catalog_rejects_retired_and_future_versions_fail_closed() {
        let v9: CatalogV9 = v8_document().migrate();
        let encoded = toml_schema::encode(&v9, SCHEMA_KEY).expect("V9 bytes");
        for version in [0_i64, 1, 5, 7, 10, -1] {
            let replaced = encoded.replacen(
                "schemaVersion = 9",
                &format!("schemaVersion = {version}"),
                1,
            );
            let error = load_document(Path::new("catalog.toml"), &replaced)
                .err()
                .expect("unsupported version must fail closed");
            assert!(
                error.is::<DocumentMigrationFailed>(),
                "{version}: {error:#}"
            );
        }
    }
}
