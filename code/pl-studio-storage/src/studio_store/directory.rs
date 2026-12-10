//! 会话/成员目录事实：内存目录 owner 提交的 delta、write-behind 落库
//! applier 与 `catalog.toml` 冷分页查询。
//!
//! 目录 mutation 一律"内存先行 + delta 异步落库"（见 design/17 §17.2）；本模块
//! 只承载已经由 owner 决定的事实，不做业务校验或状态转换。目录的会话事实与
//! 成员事实在 [`SessionDirectoryRecord`]／[`AgentDirectoryRecord`] 中各自唯一
//! 归属，父子关系只保存在成员记录的 `parent_agent_id` 中。

use anyhow::Result;
use pl_studio_protocol::{
    AgentBackend, AgentThreadIdentity, NewThreadModelRoute, ThreadModeId, ThreadStatus,
    WorkspaceKind, WorkspaceRecord,
};
use pl_studio_protocol::{NativeAgentConfig, ThreadWorkspaceMode};

use crate::records::{AgentDirectoryRecord, SessionDirectoryRecord};
use crate::unix_seconds;
/// 一次目录事实提交。
///
/// 由内存目录 owner（StudioDirectoryState 侧命令）在更新热集合同一临界区构建；
/// FIFO 队列保证注册先于该成员的首个 state commit 落库。
#[derive(Debug, Clone, Default)]
pub struct DirectoryDelta {
    pub session_upserts: Vec<SessionDirectoryRecord>,
    pub agent_upserts: Vec<AgentDirectoryRecord>,
    pub session_removals: Vec<SessionRemoval>,
    pub unregistered_faults: Vec<UnregisteredChildFault>,
    pub thread_deletions: Vec<String>,
    pub project_upserts: Vec<ProjectDirectoryRecord>,
    pub project_removals: Vec<ProjectRemoval>,
}

fn non_empty_title(title: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        "新会话".to_string()
    } else {
        title.chars().take(80).collect()
    }
}

/// Facts required to register one session and its root member together.
#[derive(Debug, Clone)]
pub struct SessionDirectoryUpsert<'a> {
    pub session_id: String,
    pub workspace_id: &'a str,
    pub title: &'a str,
    pub mode: ThreadModeId,
    pub workspace_mode: ThreadWorkspaceMode,
    pub workspace_path: String,
    pub role: &'a str,
}

#[derive(Debug, Clone)]
pub struct UnregisteredChildFault {
    pub agent_id: String,
    pub state: crate::records::DirectoryState,
}

impl DirectoryDelta {
    pub fn is_empty(&self) -> bool {
        self.unregistered_faults.is_empty()
            && self.session_upserts.is_empty()
            && self.agent_upserts.is_empty()
            && self.session_removals.is_empty()
            && self.thread_deletions.is_empty()
            && self.project_upserts.is_empty()
            && self.project_removals.is_empty()
    }

    /// 注册一个新会话：会话事实与主成员事实一次提交，Thread ID 原字节保留。
    pub fn register_session(
        upsert: SessionDirectoryUpsert<'_>,
    ) -> (Self, SessionDirectoryRecord, AgentDirectoryRecord) {
        let id = upsert.session_id.clone();
        Self::register_root(upsert, id.clone(), id, unix_seconds())
    }

    pub fn register_session_with_identity(
        upsert: SessionDirectoryUpsert<'_>,
        identity: AgentThreadIdentity,
        created_at: i64,
    ) -> Result<(Self, SessionDirectoryRecord, AgentDirectoryRecord)> {
        anyhow::ensure!(
            identity.parent_agent_id.is_none() && identity.session_id.as_str() == upsert.session_id,
            "root session identity does not match directory registration"
        );
        Ok(Self::register_root(
            upsert,
            identity.agent_id.into_string(),
            identity.thread_id.into_string(),
            created_at,
        ))
    }

    fn register_root(
        upsert: SessionDirectoryUpsert<'_>,
        agent_id: String,
        thread_id: String,
        now: i64,
    ) -> (Self, SessionDirectoryRecord, AgentDirectoryRecord) {
        let SessionDirectoryUpsert {
            session_id,
            workspace_id,
            title,
            mode,
            workspace_mode,
            workspace_path,
            role,
        } = upsert;
        let session = SessionDirectoryRecord {
            session_id: session_id.clone(),
            root_agent_id: agent_id.clone(),
            workspace_id: workspace_id.to_string(),
            title: non_empty_title(title),
            acp_title: None,
            native_mode: Some(mode),
            workspace_mode,
            delegation_mode: Default::default(),
            delegation_preference: Default::default(),
            workspace_path,
            created_at: now,
            updated_at: now,
            last_user_message_at: None,
            archived: false,
        };
        let agent = AgentDirectoryRecord {
            agent_id,
            session_id,
            parent_agent_id: None,
            thread_id,
            role: role.to_string(),
            title: None,
            backend: AgentBackend::Native {
                config: NativeAgentConfig {
                    route: None,
                    system_instructions: None,
                },
                status: ThreadStatus::Idle,
            },
            explicitly_closed: false,
            created_at: now,
            updated_at: now,
        };
        (
            Self {
                session_upserts: vec![session.clone()],
                agent_upserts: vec![agent.clone()],
                ..Default::default()
            },
            session,
            agent,
        )
    }

    /// 注册一个 durable child 成员（executor/reviewer/explorer spawn）。
    pub fn register_child_agent(spec: RegisteredChildAgent) -> Self {
        let now = unix_seconds();
        Self {
            agent_upserts: vec![AgentDirectoryRecord {
                agent_id: spec.agent_id.clone(),
                session_id: spec.session_id,
                parent_agent_id: Some(spec.parent_agent_id),
                thread_id: spec.agent_id,
                role: spec.role,
                title: Some(non_empty_title(&spec.title)),
                backend: AgentBackend::Native {
                    config: NativeAgentConfig {
                        route: spec.frozen_model,
                        system_instructions: None,
                    },
                    status: ThreadStatus::Idle,
                },
                explicitly_closed: false,
                created_at: now,
                updated_at: now,
            }],
            ..Default::default()
        }
    }

    /// 归档若干会话树（调用方已确定全部会话 ID；成员归档事实随会话派生）。
    pub fn archive_sessions(session_ids: Vec<String>) -> Self {
        Self {
            session_removals: vec![SessionRemoval {
                session_ids,
                archived_at: unix_seconds(),
            }],
            ..Default::default()
        }
    }

    pub fn delete_threads(thread_ids: Vec<String>) -> Self {
        Self {
            thread_deletions: thread_ids,
            ..Default::default()
        }
    }

    pub fn upsert_project(record: ProjectDirectoryRecord) -> Self {
        Self {
            project_upserts: vec![record],
            ..Default::default()
        }
    }
}

/// child 成员注册事实；父成员与会话的目录事实由调用方（agent host）提供。
#[derive(Debug, Clone)]
pub struct RegisteredChildAgent {
    pub agent_id: String,
    pub parent_agent_id: String,
    pub session_id: String,
    pub role: String,
    pub title: String,
    pub frozen_model: Option<NewThreadModelRoute>,
}

#[derive(Debug, Clone)]
pub struct SessionRemoval {
    pub session_ids: Vec<String>,
    pub archived_at: i64,
}

#[derive(Debug, Clone)]
pub struct ProjectRemoval {
    pub workspace_id: String,
    pub session_ids: Vec<String>,
    pub closed_at: i64,
}

/// Project 目录行事实；插入时需要完整列，更新时只改目录列。
#[derive(Debug, Clone)]
pub struct ProjectDirectoryRecord {
    pub id: String,
    pub kind: WorkspaceKind,
    pub name: String,
    pub path: String,
    pub ssh_alias: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_opened_at: Option<i64>,
    pub closed: bool,
}

impl From<&ProjectDirectoryRecord> for WorkspaceRecord {
    fn from(record: &ProjectDirectoryRecord) -> Self {
        WorkspaceRecord::from_directory_projection(
            record.id.clone(),
            record.kind,
            record.name.clone(),
            record.path.clone(),
            record.ssh_alias.clone(),
            record.updated_at,
        )
    }
}

/// Thread 目录 keyset 分页游标：`v2:{sort_time}:{id}`。
///
/// `sort_time` 是 `(last_user_message_at ?? created_at)` 目录排序键。排序键语义与
/// v1（普通更新时间）不同，因此使用独立版本：旧 `v1:` 游标解码为 `None` 并回到
/// 首页重新读取，不会被解释成新排序键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadDirectoryCursor {
    pub sort_time: i64,
    pub id: String,
}

impl ThreadDirectoryCursor {
    pub fn encode(&self) -> String {
        format!("v2:{}:{}", self.sort_time, self.id)
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let rest = raw.strip_prefix("v2:")?;
        let (sort_time, id) = rest.split_once(':')?;
        if id.trim().is_empty() {
            return None;
        }
        Some(Self {
            sort_time: sort_time.parse().ok()?,
            id: id.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceDirectoryCursor {
    pub pinned: bool,
    pub updated_at: i64,
    pub id: String,
}

impl WorkspaceDirectoryCursor {
    pub fn encode(&self) -> String {
        format!(
            "workspaces-v1:{}:{}:{}",
            u8::from(self.pinned),
            self.updated_at,
            self.id
        )
    }

    pub fn decode(value: &str) -> Option<Self> {
        let (pinned, rest) = value.strip_prefix("workspaces-v1:")?.split_once(':')?;
        let (updated_at, id) = rest.split_once(':')?;
        if id.trim().is_empty() {
            return None;
        }
        Some(Self {
            pinned: match pinned {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            updated_at: updated_at.parse().ok()?,
            id: id.to_owned(),
        })
    }
}
