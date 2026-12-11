use serde::{Deserialize, Serialize};

pub use pl_studio_storage::records::{
    AcpDirectoryTitle, AcpPeerTitle, AcpTitleLabel, AgentDirectoryRecord, SessionDirectoryRecord,
};
pub use pl_studio_storage::records::{
    AttachmentRecord, AttachmentStorage, LocationPreviewSnapshot,
};

pub use pl_studio_storage::records::{DirectoryMember, DirectoryState};

pub fn projected_backend(agent: &AgentDirectoryRecord) -> pl_studio_protocol::AgentBackend {
    match &agent.backend {
        pl_studio_protocol::AgentBackend::Native { config, status } => {
            pl_studio_protocol::AgentBackend::Native {
                config: config.clone(),
                status: directory_status(*status, agent.explicitly_closed),
            }
        }
        backend @ pl_studio_protocol::AgentBackend::Acp { .. } => backend.clone(),
    }
}

/// 从会话与成员目录事实投影 wire 目录行 [`pl_studio_protocol::SessionDirectoryRow`]。
///
/// 目录帧、增量事件与元数据观察共用该投影：行身份是 typed 四元组，会话级事实
/// 随行携带；root/child 判定只读 `parent_agent_id`。
pub fn row_projection(
    session: &SessionDirectoryRecord,
    agent: &AgentDirectoryRecord,
) -> pl_studio_protocol::SessionDirectoryRow {
    pl_studio_protocol::SessionDirectoryRow {
        session_id: session.session_id.clone(),
        agent_id: agent.agent_id.clone(),
        parent_agent_id: agent.parent_agent_id.clone(),
        thread_id: agent.thread_id.clone(),
        workspace_id: session.workspace_id.clone(),
        title: if agent.is_root_agent() {
            session.display_title().to_owned()
        } else {
            agent
                .title
                .clone()
                .unwrap_or_else(|| session.display_title().to_owned())
        },
        mode: agent
            .is_root_agent()
            .then(|| session.native_mode.clone())
            .flatten(),
        workspace_mode: session.workspace_mode,
        delegation_mode: session.delegation_mode,
        delegation_preference: session.delegation_preference,
        workspace_path: session.workspace_path.clone(),
        role: agent.role.clone(),
        backend: projected_backend(agent),
        acp_activity: None,
        created_at: agent.created_at,
        updated_at: agent.updated_at,
        last_user_message_at: agent
            .is_root_agent()
            .then_some(session.last_user_message_at)
            .flatten(),
        archived: session.archived,
    }
}

/// 从会话与成员目录事实投影 Native 执行域的 [`pl_studio_protocol::Thread`]。
///
/// 投影只服务 Native 消费方；默认 Thread 地址由同一目录切面的成员解析，
/// 不假定 Session、Agent 和 Thread 的 ID 字节相同。
pub fn thread_projection(
    session: &SessionDirectoryRecord,
    agent: &AgentDirectoryRecord,
    resolve_thread: impl Fn(&str) -> Option<String>,
) -> anyhow::Result<pl_studio_protocol::Thread> {
    let pl_studio_protocol::AgentBackend::Native { status, .. } = projected_backend(agent) else {
        return Err(crate::ThreadAssemblyError::UnsupportedBackend {
            backend: pl_studio_protocol::AgentBackendKind::Acp,
        }
        .into());
    };
    let root_agent = agent.is_root_agent();
    anyhow::ensure!(
        !root_agent || session.native_mode.is_some(),
        "Native root has no workflow mode"
    );
    let root_thread_id = resolve_thread(&session.root_agent_id)
        .ok_or_else(|| anyhow::anyhow!("directory root member is missing"))?;
    let parent_thread_id = agent
        .parent_agent_id
        .as_deref()
        .map(|parent| {
            resolve_thread(parent)
                .ok_or_else(|| anyhow::anyhow!("directory parent member is missing"))
        })
        .transpose()?;
    Ok(pl_studio_protocol::Thread {
        id: agent.thread_id.clone(),
        workspace_id: session.workspace_id.clone(),
        title: agent.title.clone().unwrap_or_else(|| session.title.clone()),
        mode: agent
            .is_root_agent()
            .then(|| session.native_mode.clone())
            .flatten(),
        workspace_mode: session.workspace_mode,
        delegation_mode: session.delegation_mode,
        delegation_preference: session.delegation_preference,
        frozen_model: agent.frozen_model(),
        workspace_path: session.workspace_path.clone(),
        root_thread_id,
        parent_thread_id,
        role: agent.role.clone(),
        agent_path: agent.thread_id.clone(),
        status,
        created_at: agent.created_at,
        updated_at: agent.updated_at,
        last_user_message_at: root_agent.then_some(session.last_user_message_at).flatten(),
        archived: session.archived,
    })
}

/// 测试助手：把 Native `Thread` 拆回会话/成员目录事实（`thread_projection` 的逆）。
///
/// 供旧测试的 `Thread` 惯用法注册目录行：root `Thread` 产生会话 + 主成员记录，
/// child 只产生成员记录（其会话事实由同一测试先注册的父行建立）。
#[cfg(any(test, feature = "test-support"))]
pub fn directory_facts_from_thread(
    thread: &pl_studio_protocol::Thread,
) -> (Option<SessionDirectoryRecord>, AgentDirectoryRecord) {
    let session = thread
        .parent_thread_id
        .is_none()
        .then(|| SessionDirectoryRecord {
            session_id: thread.root_thread_id.clone(),
            root_agent_id: thread.id.clone(),
            workspace_id: thread.workspace_id.clone(),
            title: thread.title.clone(),
            acp_title: None,
            native_mode: thread.mode.clone(),
            workspace_mode: thread.workspace_mode,
            delegation_mode: thread.delegation_mode,
            delegation_preference: thread.delegation_preference,
            workspace_path: thread.workspace_path.clone(),
            created_at: thread.created_at,
            updated_at: thread.updated_at,
            last_user_message_at: thread.last_user_message_at,
            archived: thread.archived,
        });
    let agent = AgentDirectoryRecord {
        agent_id: thread.id.clone(),
        session_id: thread.root_thread_id.clone(),
        parent_agent_id: thread.parent_thread_id.clone(),
        thread_id: thread.id.clone(),
        role: thread.role.clone(),
        title: thread
            .parent_thread_id
            .is_some()
            .then(|| thread.title.clone()),
        backend: pl_studio_protocol::AgentBackend::Native {
            config: pl_studio_protocol::NativeAgentConfig {
                route: thread.frozen_model.clone(),
                system_instructions: None,
            },
            status: thread.status,
        },
        explicitly_closed: false,
        created_at: thread.created_at,
        updated_at: thread.updated_at,
    };
    (session, agent)
}

pub use pl_studio_protocol::WorkspaceRecord;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRecord {
    pub id: String,
    pub workspace_id: String,
    pub title: String,
    pub mode: Option<pl_studio_protocol::mode::ThreadModeId>,
    /// 会话工作区模式：Thread 的 canonical 产品事实，不由 GUI 或目录查询推导。
    pub workspace_mode: pl_studio_protocol::ThreadWorkspaceMode,
    pub delegation_mode: pl_studio_protocol::DelegationMode,
    pub delegation_preference: pl_studio_protocol::DelegationPreference,
    pub frozen_model: Option<pl_studio_protocol::NewThreadModelRoute>,
    /// 会话对外唯一 canonical 工作区地址，创建会话时写定、之后只读。
    pub workspace_path: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// 服务端最近一次成功受理用户消息的时间；缺失表示尚未回填或没有已受理用户消息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_message_at: Option<i64>,
    pub visibility: ThreadVisibility,
    pub parent_thread_id: Option<String>,
    pub root_thread_id: String,
    pub thread_kind: ThreadKind,
    pub agent_path: String,
    pub role: String,
    pub status: pl_studio_protocol::ThreadStatus,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub runtime_updated_at: Option<i64>,
}

impl ThreadRecord {
    /// 从目录事实构造记录（创建命令返回值用）；runtime 派生列取缺省值。
    pub fn from_directory_thread(thread: pl_studio_protocol::Thread) -> Self {
        let thread_kind = if thread.parent_thread_id.is_some() {
            ThreadKind::Agent
        } else {
            ThreadKind::Root
        };
        Self {
            thread_kind,
            visibility: if thread.archived {
                ThreadVisibility::Archived
            } else {
                ThreadVisibility::Active
            },
            id: thread.id,
            workspace_id: thread.workspace_id,
            title: thread.title,
            mode: thread.mode,
            workspace_mode: thread.workspace_mode,
            delegation_mode: thread.delegation_mode,
            delegation_preference: thread.delegation_preference,
            frozen_model: thread.frozen_model,
            workspace_path: thread.workspace_path,
            created_at: thread.created_at,
            updated_at: thread.updated_at,
            last_user_message_at: thread.last_user_message_at,
            parent_thread_id: thread.parent_thread_id,
            root_thread_id: thread.root_thread_id,
            agent_path: thread.agent_path,
            role: thread.role,
            status: thread.status,
            summary: None,
            error: None,
            runtime_updated_at: None,
        }
    }
}

impl From<ThreadRecord> for pl_studio_protocol::Thread {
    fn from(value: ThreadRecord) -> Self {
        Self {
            id: value.id,
            workspace_id: value.workspace_id,
            title: value.title,
            mode: value.mode,
            workspace_mode: value.workspace_mode,
            delegation_mode: value.delegation_mode,
            delegation_preference: value.delegation_preference,
            frozen_model: value.frozen_model,
            workspace_path: value.workspace_path,
            root_thread_id: value.root_thread_id,
            parent_thread_id: value.parent_thread_id,
            role: value.role,
            agent_path: value.agent_path,
            status: value.status,
            created_at: value.created_at,
            updated_at: value.updated_at,
            last_user_message_at: value.last_user_message_at,
            archived: value.visibility == ThreadVisibility::Archived,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ThreadKind {
    Root,
    Agent,
}

impl ThreadKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ThreadVisibility {
    Active,
    Archived,
}

impl ThreadVisibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }
}

/// Cold projections expose resumability, not the previous process owner's resource lifecycle.
pub fn directory_status(
    status: pl_studio_protocol::ThreadStatus,
    explicit: bool,
) -> pl_studio_protocol::ThreadStatus {
    use pl_studio_protocol::ThreadStatus;
    if explicit {
        match status {
            ThreadStatus::Closed | ThreadStatus::CloseFailed => status,
            _ => ThreadStatus::Closing,
        }
    } else if matches!(
        status,
        ThreadStatus::Closed | ThreadStatus::Closing | ThreadStatus::CloseFailed
    ) {
        ThreadStatus::Idle
    } else {
        status
    }
}
